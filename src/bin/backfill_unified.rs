//! Unified Sweep 16 + Lookout v2 + BlockExtendedStats historical backfill CLI.
//!
//! Performs all historical updates in a **single** pass over the chain with
//! single-transaction batch atomicity:
//! - `blocks` (Sweep 16: exact multi-envelope Taproot inscriptions, BRC-20
//!   payload & envelope bytes, Counterparty RC4 + cleartext, Classic + SRC-20
//!   Bitcoin Stamps RC4, 4 coinbase OP_RETURN columns, vendored mempool.space
//!   `pools-v2.json` addresses + tags, weight-weighted fee rate percentiles,
//!   `protocol_overlap_fees`)
//! - `block_extended_stats` (1:1 satellite table: same-tx address reuse, output
//!   value by script type, uncompressed pubkeys, real-time PQ/script-type UTXO
//!   stock deltas matching `dumptxoutset`, timelocks, CSV, sighashes, Taproot
//!   annex, P2A spends, CoinJoin, dust, sub-1 sat/vB, zero-fee, unclaimed
//!   rewards, witness split)
//! - `notable_txs` (Lookout v2 canonical classification, `classifier_version = 2`,
//!   preserving existing mempool `first_seen` arrival timestamps)
//! - `daily_blocks` (full rollup rebuild with C3 `FILTER (WHERE tx_count > 1)`)
//!
//! ## Modes
//!
//! 1. **Parity check (read-only, zero DB writes):**
//!    `cargo run --release --bin backfill_unified --features ssr -- --verify-parity [--blocks-dir DIR]`
//! 2. **Dry-run on a DB copy:**
//!    `cargo run --release --bin backfill_unified --features ssr -- --dry-run --db /tmp/copy.db [--seed-prices] [--blocks-dir DIR] [--from 460000 --to 460050]`
//! 3. **Full unified sweep (strictly read-only on `blocks/`):**
//!    `cargo run --release --bin backfill_unified --features ssr -- --run --db /path/to/copy.db --blocks-dir /mnt/node/blocks [--seed-prices] [--from 0 --to TIP]`

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use rusqlite::{params, Connection};

use we_hodl_btc::stats::blk_reader::{
    self, display_hash_to_internal, list_blk_files, parse_native_block,
    read_blk_file_canonical, read_xor_key, BlockUndo,
};
use we_hodl_btc::stats::config::StatsConfig;
use we_hodl_btc::stats::daily_prices::{
    self, PriceTable, FIRST_MARKET_PRICE_DATE,
};
use we_hodl_btc::stats::db::{self, BlockExtendedStats, NotableTxInsert};
use we_hodl_btc::stats::notable::{PeelTracker, TxView, CLASSIFIER_VERSION};
use we_hodl_btc::stats::notable_ingest::{
    classify_block_views, effective_fee_baseline, parse_block_v3,
    BackfillReport, FEE_BASELINE_WINDOW_BLOCKS,
};
use we_hodl_btc::stats::rpc::{BitcoinRpc, Block};

/// Stratified multi-era mainnet heights covering every consensus/protocol milestone:
/// Genesis, early P2PK, BIP-30 duplicates, 2014-2017 Counterparty RC4, block 470k
/// nonstandard coinbase RSKBLOCK, SegWit activation, Taproot activation, Classic
/// Stamps #0 (779,652), SRC-20 peak (821,338), Runes launch (840,000), OCEAN `>`
/// height byte (922,430), modern P2A/TRUC/merge-mining (976,950+).
const PARITY_HEIGHTS: &[u64] = &[
    0, 1, 170, 57_043, 91_842, 91_880, 170_000, 270_035, 350_000, 400_000,
    460_000, 470_000, 481_824, 550_000, 630_000, 709_632, 709_635, 779_652,
    800_000, 821_338, 840_000, 880_000, 900_000, 922_430, 942_000, 976_950,
    977_000,
];

/// Hard ceiling on the out-of-order block buffer before we eagerly fetch
/// `next_height` over RPC so a missing undo or height gap can never OOM.
const MAX_REORDER_BUF_BLOCKS: usize = 512;

/// Height of the `dumptxoutset` UTXO snapshot in `utxo_snapshot_data.rs` for
/// automatic exact stock cross-check when running a full `0 -> tip` sweep.
const UTXO_SNAPSHOT_CROSSCHECK_HEIGHT: u64 = 975_464;

struct CliArgs {
    mode: Mode,
    db_path: Option<PathBuf>,
    blocks_dir: Option<PathBuf>,
    from_height: u64,
    to_height: Option<u64>,
    target_version: u64,
    batch_size: usize,
    allow_live: bool,
    seed_prices: bool,
    skip_daily_rebuild: bool,
    skip_notable: bool,
}

#[derive(PartialEq, Eq)]
enum Mode {
    VerifyParity,
    DryRun,
    Run,
}

fn parse_args() -> Result<CliArgs, String> {
    let mut args = std::env::args().skip(1);
    let mut mode: Option<Mode> = None;
    let mut db_path: Option<PathBuf> = None;
    let mut blocks_dir: Option<PathBuf> = None;
    let mut from_height = 0u64;
    let mut to_height: Option<u64> = None;
    let mut target_version = 16u64;
    let mut batch_size = 200usize;
    let mut allow_live = false;
    let mut seed_prices = false;
    let mut skip_daily_rebuild = false;
    let mut skip_notable = false;

    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--verify-parity" => mode = Some(Mode::VerifyParity),
            "--dry-run" => mode = Some(Mode::DryRun),
            "--run" => mode = Some(Mode::Run),
            "--db" => {
                let p = args.next().ok_or("--db requires a path")?;
                db_path = Some(PathBuf::from(p));
            }
            "--blocks-dir" => {
                let p = args.next().ok_or("--blocks-dir requires a path")?;
                blocks_dir = Some(PathBuf::from(p));
            }
            "--from" => {
                let v = args.next().ok_or("--from requires a height")?;
                from_height =
                    v.parse().map_err(|_| format!("bad --from: {v}"))?;
            }
            "--to" => {
                let v = args.next().ok_or("--to requires a height")?;
                to_height =
                    Some(v.parse().map_err(|_| format!("bad --to: {v}"))?);
            }
            "--target-version" => {
                let v =
                    args.next().ok_or("--target-version requires a number")?;
                target_version = v
                    .parse()
                    .map_err(|_| format!("bad --target-version: {v}"))?;
            }
            "--batch-size" => {
                let v = args.next().ok_or("--batch-size requires a number")?;
                batch_size =
                    v.parse().map_err(|_| format!("bad --batch-size: {v}"))?;
            }
            "--allow-live" => allow_live = true,
            "--seed-prices" => seed_prices = true,
            "--skip-daily-rebuild" => skip_daily_rebuild = true,
            "--skip-notable" => skip_notable = true,
            "-h" | "--help" => {
                return Err(usage());
            }
            other => {
                return Err(format!("unknown argument: {other}\n\n{}", usage()))
            }
        }
    }

    let mode = mode.ok_or_else(|| {
        format!(
            "specify one of --verify-parity, --dry-run, or --run\n\n{}",
            usage()
        )
    })?;

    Ok(CliArgs {
        mode,
        db_path,
        blocks_dir,
        from_height,
        to_height,
        target_version,
        batch_size: batch_size.max(1),
        allow_live,
        seed_prices,
        skip_daily_rebuild,
        skip_notable,
    })
}

fn usage() -> String {
    "Usage: backfill_unified [MODE] [OPTIONS]\n\
     Modes:\n\
       --verify-parity              Verify native blk/rev parser vs Core getblock(..., 3) + getblockstats\n\
       --dry-run --db COPY.db       Run sweep on a DB copy and print before/after diff\n\
       --run --db TARGET.db         Run unified Sweep 16 + Lookout v2 + ExtendedStats backfill\n\
     Options:\n\
       --blocks-dir DIR             Read Bitcoin Core blk*.dat + rev*.dat directly (read-only)\n\
       --from HEIGHT                Start height (default: 0)\n\
       --to HEIGHT                  End height inclusive (default: DB max height)\n\
       --target-version N           backfill_version stamp (default: 16)\n\
       --batch-size N               Blocks per atomic SQLite commit batch (default: 200)\n\
       --seed-prices                Seed/refresh daily_prices before verifying coverage\n\
       --skip-daily-rebuild         Do not run rebuild_daily_blocks_force at end\n\
       --skip-notable               Skip Lookout v2 notable_txs updates\n\
       --allow-live                 Allow writing to BITCOIN_STATS_DB_PATH directly"
        .to_string()
}

/// Rolling 144-block median fee rate window aligned identically with live
/// `db::query_rolling_median_fee_rate`: keeps all blocks with `tx_count > 1`
/// (including genuine 0.0-rate blocks) and returns the upper median `vals[len/2]`.
struct RollingFeeWindow {
    buf: VecDeque<Option<f64>>,
    cap: usize,
}

impl RollingFeeWindow {
    fn new(cap: usize) -> Self {
        Self {
            buf: VecDeque::with_capacity(cap + 1),
            cap,
        }
    }

    fn median(&self) -> f64 {
        let mut vals: Vec<f64> = self.buf.iter().flatten().copied().collect();
        if vals.is_empty() {
            return 0.0;
        }
        vals.sort_unstable_by(|a, b| {
            a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal)
        });
        vals[vals.len() / 2]
    }

    fn push(&mut self, tx_count: u64, block_median_fee_rate: f64) {
        if self.buf.len() == self.cap {
            self.buf.pop_front();
        }
        let entry = (tx_count > 1).then_some(block_median_fee_rate);
        self.buf.push_back(entry);
    }
}

/// Verify that a `getblock(..., 3)` JSON payload actually carries `vin.prevout`
/// on every non-coinbase input so missing prevouts can never silently zero out
/// fees or UTXO spend deltas.
fn ensure_v3_has_prevouts(
    height: u64,
    v3: &serde_json::Value,
) -> Result<(), String> {
    let Some(txs) = v3["tx"].as_array() else {
        return Err(format!("height {height}: getblock(v3) missing tx array"));
    };
    for (ti, tx) in txs.iter().skip(1).enumerate() {
        let Some(vins) = tx["vin"].as_array() else {
            return Err(format!("height {height} tx[{ti}]: missing vin array"));
        };
        for (vi, vin) in vins.iter().enumerate() {
            if vin["prevout"].is_null() {
                return Err(format!(
                    "height {height} tx[{ti}] vin[{vi}]: missing prevout (got verbosity 2 instead of 3?)"
                ));
            }
        }
    }
    Ok(())
}

/// Verify that `daily_prices` covers every market-era block timestamp in
/// `[from, to]` with zero internal calendar gaps so Lookout v2 never silently
/// classifies history at `$0`.
fn verify_price_coverage(
    conn: &Connection,
    prices: &PriceTable,
    from: u64,
    to: u64,
) -> Result<(), String> {
    let audit = daily_prices::audit_daily_prices(conn)
        .map_err(|e| format!("audit_daily_prices failed: {e}"))?;
    let first_market_day =
        daily_prices::date_str_to_day(FIRST_MARKET_PRICE_DATE)
            .unwrap_or(14_838);

    // Find the earliest and latest market-era block timestamps in [from, to].
    let (market_blocks, min_mkt_ts, max_mkt_ts): (
        u64,
        Option<u64>,
        Option<u64>,
    ) = conn
        .query_row(
            "SELECT COUNT(*), MIN(timestamp), MAX(timestamp)
             FROM blocks
             WHERE height >= ?1 AND height <= ?2 AND (timestamp / 86400) >= ?3",
            params![from as i64, to as i64, first_market_day],
            |r| {
                Ok((
                    r.get::<_, i64>(0)? as u64,
                    r.get::<_, Option<i64>>(1)?.map(|v| v as u64),
                    r.get::<_, Option<i64>>(2)?.map(|v| v as u64),
                ))
            },
        )
        .map_err(|e| format!("price coverage timestamp query failed: {e}"))?;

    if market_blocks == 0 {
        return Ok(());
    }

    if audit.row_count == 0 {
        return Err(
            "daily_prices table is empty; refusing to classify Lookout v2 at $0. \
             Re-run with `--seed-prices` or run `backfill_notable --seed-prices` first."
                .to_string(),
        );
    }
    if audit.internal_gap_days > 0 {
        return Err(format!(
            "daily_prices has {} internal gap days (rows={}, span={:?}..={:?}); \
             re-run with `--seed-prices` to fill gaps first.",
            audit.internal_gap_days, audit.row_count, audit.min_date, audit.max_date
        ));
    }

    let min_ts = min_mkt_ts.unwrap_or(0);
    let max_ts = max_mkt_ts.unwrap_or(0);
    if prices.price_at(min_ts) <= 0.0 || prices.price_at(max_ts) <= 0.0 {
        return Err(format!(
            "daily_prices (rows={}, span={:?}..={:?}) does not cover market-era blocks \
             {}..={} (price_at(min)={:.2}, price_at(max)={:.2}). \
             Re-run with `--seed-prices` first.",
            audit.row_count,
            audit.min_date,
            audit.max_date,
            daily_prices::unix_to_utc_date(min_ts),
            daily_prices::unix_to_utc_date(max_ts),
            prices.price_at(min_ts),
            prices.price_at(max_ts),
        ));
    }

    // Ensure max_date is not more than 7 days behind max_mkt_ts (catches stale 1-row/old tables).
    if let Some(ref max_date) = audit.max_date {
        if let Some(price_max_day) = daily_prices::date_str_to_day(max_date) {
            let block_max_day = (max_ts / 86_400) as i64;
            if block_max_day - price_max_day > 7 {
                return Err(format!(
                    "daily_prices ends at {} which is {} days behind max block date {}; \
                     re-run with `--seed-prices` first.",
                    max_date,
                    block_max_day - price_max_day,
                    daily_prices::unix_to_utc_date(max_ts)
                ));
            }
        }
    }

    println!(
        "Price coverage OK: {} rows ({:?}..={:?}, 0 gaps) covering {} market-era blocks",
        audit.row_count, audit.min_date, audit.max_date, market_blocks
    );
    Ok(())
}

/// Summary counters for before/after dry-run diffs.
#[derive(Debug, Default)]
struct RangeSnapshot {
    blocks: u64,
    counterparty: u64,
    stamps: u64,
    inscriptions: u64,
    inscription_bytes: u64,
    brc20_count: u64,
    brc20_envelope_bytes: u64,
    unknown_miners: u64,
    cb_op_returns: u64,
    cb_witness_commits: u64,
    weighted_nonzero: u64,
    overlap_fees: u64,
}

fn snapshot_range(conn: &Connection, from: u64, to: u64) -> RangeSnapshot {
    conn.query_row(
        "SELECT COUNT(*),
                COALESCE(SUM(counterparty_count), 0),
                COALESCE(SUM(stamps_count), 0),
                COALESCE(SUM(inscription_count), 0),
                COALESCE(SUM(inscription_bytes), 0),
                COALESCE(SUM(brc20_count), 0),
                COALESCE(SUM(brc20_envelope_bytes), 0),
                COALESCE(SUM(CASE WHEN miner = '' OR miner = 'Unknown' THEN 1 ELSE 0 END), 0),
                COALESCE(SUM(coinbase_op_return_count), 0),
                COALESCE(SUM(coinbase_has_witness_commitment), 0),
                COALESCE(SUM(CASE WHEN weighted_median_fee_rate > 0 THEN 1 ELSE 0 END), 0),
                COALESCE(SUM(protocol_overlap_fees), 0)
         FROM blocks WHERE height >= ?1 AND height <= ?2",
        params![from as i64, to as i64],
        |r| {
            Ok(RangeSnapshot {
                blocks: r.get::<_, i64>(0)? as u64,
                counterparty: r.get::<_, i64>(1)? as u64,
                stamps: r.get::<_, i64>(2)? as u64,
                inscriptions: r.get::<_, i64>(3)? as u64,
                inscription_bytes: r.get::<_, i64>(4)? as u64,
                brc20_count: r.get::<_, i64>(5)? as u64,
                brc20_envelope_bytes: r.get::<_, i64>(6)? as u64,
                unknown_miners: r.get::<_, i64>(7)? as u64,
                cb_op_returns: r.get::<_, i64>(8)? as u64,
                cb_witness_commits: r.get::<_, i64>(9)? as u64,
                weighted_nonzero: r.get::<_, i64>(10)? as u64,
                overlap_fees: r.get::<_, i64>(11)? as u64,
            })
        },
    )
    .unwrap_or_default()
}

fn compare_blocks(height: u64, a: &Block, b: &Block) -> Vec<String> {
    let va = serde_json::to_value(a).unwrap();
    let vb = serde_json::to_value(b).unwrap();
    let mut diffs = Vec::new();
    if let (Some(ma), Some(mb)) = (va.as_object(), vb.as_object()) {
        for (k, v1) in ma {
            let Some(v2) = mb.get(k) else {
                diffs.push(format!("h={height} missing field {k}"));
                continue;
            };
            if v1 == v2 {
                continue;
            }
            if let (Some(f1), Some(f2)) = (v1.as_f64(), v2.as_f64()) {
                let rel = (f1 - f2).abs() / f1.abs().max(1.0);
                if rel < 1e-12 {
                    continue;
                }
            }
            diffs
                .push(format!("h={height} Block.{k}: native={v1} vs rpc={v2}"));
        }
    }
    diffs
}

fn compare_extended(
    height: u64,
    a: &BlockExtendedStats,
    b: &BlockExtendedStats,
) -> Vec<String> {
    if a == b {
        return Vec::new();
    }
    let va = serde_json::to_value(a).unwrap();
    let vb = serde_json::to_value(b).unwrap();
    let mut diffs = Vec::new();
    if let (Some(ma), Some(mb)) = (va.as_object(), vb.as_object()) {
        for (k, v1) in ma {
            let v2 = &mb[k];
            if v1 != v2 {
                diffs.push(format!(
                    "h={height} Extended.{k}: native={v1} vs rpc={v2}"
                ));
            }
        }
    }
    diffs
}

/// Deep TxView comparison covering every field read by the Lookout v3 classifier
/// (including inputs, prevout heights/coinbase/script types, version/weight/stripped_size,
/// pq_match, nonstandard_reasons, and outputs).
fn compare_views(height: u64, a: &[TxView], b: &[TxView]) -> Vec<String> {
    let mut diffs = Vec::new();
    if a.len() != b.len() {
        diffs.push(format!(
            "h={height} TxView count: native={} vs rpc={}",
            a.len(),
            b.len()
        ));
        return diffs;
    }
    for (i, (x, y)) in a.iter().zip(b.iter()).enumerate() {
        let inputs_match = x.inputs.len() == y.inputs.len()
            && x.inputs.iter().zip(y.inputs.iter()).all(|(xi, yi)| {
                xi.prev_outpoint == yi.prev_outpoint
                    && xi.prevout_spk_hash == yi.prevout_spk_hash
                    && xi.prevout_value == yi.prevout_value
                    && xi.prevout_height == yi.prevout_height
                    && xi.prevout_coinbase == yi.prevout_coinbase
                    && xi.prevout_script_type == yi.prevout_script_type
                    && xi.is_p2pk_scriptsig == yi.is_p2pk_scriptsig
            });
        let outputs_match = x.outputs.len() == y.outputs.len()
            && x.outputs.iter().zip(y.outputs.iter()).all(|(xo, yo)| {
                xo.vout == yo.vout
                    && xo.value == yo.value
                    && xo.spk_hash == yo.spk_hash
                    && xo.is_op_return == yo.is_op_return
            });
        let mut x_ns = x.nonstandard_reasons.clone();
        x_ns.sort_unstable();
        let mut y_ns = y.nonstandard_reasons.clone();
        y_ns.sort_unstable();

        if x.txid != y.txid
            || x.txid_bytes != y.txid_bytes
            || x.fee != y.fee
            || x.vsize != y.vsize
            || x.value != y.value
            || x.max_output_value != y.max_output_value
            || x.value_output_count != y.value_output_count
            || x.non_dust_output_count != y.non_dust_output_count
            || x.witness_bytes != y.witness_bytes
            || x.max_inscription_bytes != y.max_inscription_bytes
            || x.inscription_mime != y.inscription_mime
            || x.op_return_text != y.op_return_text
            || x.version != y.version
            || x.weight != y.weight
            || x.stripped_size != y.stripped_size
            || x.is_confirmed != y.is_confirmed
            || x.pq_match != y.pq_match
            || x_ns != y_ns
            || !inputs_match
            || !outputs_match
        {
            diffs.push(format!(
                "h={height} TxView[{i}] ({}): mismatch inputs_ok={inputs_match} outputs_ok={outputs_match} native(fee={:?},vsize={},val={},inscr={},opret={:?},ver={:?},wt={},strip={},pq={:?},ns={:?}) vs rpc(fee={:?},vsize={},val={},inscr={},opret={:?},ver={:?},wt={},strip={},pq={:?},ns={:?})",
                x.txid,
                x.fee,
                x.vsize,
                x.value,
                x.max_inscription_bytes,
                x.op_return_text,
                x.version,
                x.weight,
                x.stripped_size,
                x.pq_match,
                x_ns,
                y.fee,
                y.vsize,
                y.value,
                y.max_inscription_bytes,
                y.op_return_text,
                y.version,
                y.weight,
                y.stripped_size,
                y.pq_match,
                y_ns,
            ));
            if diffs.len() >= 10 {
                break;
            }
        }
    }
    diffs
}

fn undo_from_v3_json(block_json: &serde_json::Value) -> BlockUndo {
    let txs = block_json["tx"].as_array().cloned().unwrap_or_default();
    let mut tx_undos = Vec::with_capacity(txs.len().saturating_sub(1));
    for tx in txs.iter().skip(1) {
        let vins = tx["vin"].as_array().cloned().unwrap_or_default();
        let mut coins = Vec::with_capacity(vins.len());
        for vin in vins {
            let prev = &vin["prevout"];
            let value_sats = prev["value"]
                .as_f64()
                .map(|v| (v * 100_000_000.0).round() as u64)
                .unwrap_or(0);
            let spk_hex = prev["scriptPubKey"]["hex"].as_str().unwrap_or("");
            let script_pubkey =
                we_hodl_btc::stats::script_parse::decode_hex(spk_hex)
                    .unwrap_or_default();
            let height = prev["height"].as_u64().unwrap_or(0);
            let is_coinbase = prev["generated"].as_bool().unwrap_or(false);
            coins.push(blk_reader::UndoCoin {
                value_sats,
                script_pubkey,
                height,
                is_coinbase,
            });
        }
        tx_undos.push(coins);
    }
    BlockUndo { tx_undos }
}

async fn run_verify_parity(
    rpc: &BitcoinRpc,
    blocks_dir: Option<&Path>,
    ro_db_path: &Path,
) -> Result<(), Box<dyn std::error::Error>> {
    let mut disk_blocks: BTreeMap<u64, (bitcoin::Block, Option<BlockUndo>)> =
        BTreeMap::new();
    let heights_to_check: Vec<u64> = if let Some(dir) = blocks_dir {
        let xor_key = read_xor_key(dir)?;
        let files = list_blk_files(dir)?;
        if files.is_empty() {
            return Err(format!(
                "no blk*.dat files found in {}",
                dir.display()
            )
            .into());
        }
        // Load canonical (hash -> height) strictly read-only from the DB so we
        // can sample 5 evenly-spaced real blk/rev file pairs across all eras
        // in ~20 seconds instead of scanning all ~850 GiB.
        let ro_conn = Connection::open_with_flags(
            ro_db_path,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )?;
        let mut canonical_hashes: HashMap<[u8; 32], u64> = HashMap::new();
        {
            let mut stmt =
                ro_conn.prepare("SELECT height, hash FROM blocks")?;
            let rows = stmt.query_map([], |r| {
                Ok((r.get::<_, i64>(0)? as u64, r.get::<_, String>(1)?))
            })?;
            for row in rows {
                let (h, hash_hex) = row?;
                if let Some(raw) = display_hash_to_internal(&hash_hex) {
                    canonical_hashes.insert(raw, h);
                }
            }
        }

        let n = files.len();
        let mut sample_indices =
            vec![0, n / 4, n / 2, (3 * n) / 4, n.saturating_sub(3)];
        sample_indices.sort_unstable();
        sample_indices.dedup();

        println!(
            "=== Real-Disk Parity check: sampling {} of {} blk/rev pairs in {} (xor={:02x?}) ===",
            sample_indices.len(),
            n,
            dir.display(),
            xor_key
        );

        let mut picked_heights = Vec::new();
        for idx in sample_indices {
            let (fnum, ref blk_path, ref rev_path) = files[idx];
            let mut found = read_blk_file_canonical(
                blk_path,
                Some(rev_path.as_path()),
                xor_key,
                &canonical_hashes,
            )?;
            found.sort_by_key(|(h, _, _)| *h);
            let total_in_file = found.len();
            // Pick up to 3 blocks from this file (first, middle, last) that
            // have real rev*.dat undo (or height 0).
            let mut usable: Vec<(u64, bitcoin::Block, Option<BlockUndo>)> =
                found
                    .into_iter()
                    .filter(|(h, _, u)| *h == 0 || u.is_some())
                    .collect();
            let u_len = usable.len();
            let take_idxs: Vec<usize> = match u_len {
                0 => vec![],
                1 => vec![0],
                2 => vec![0, 1],
                _ => vec![0, u_len / 2, u_len - 1],
            };
            println!(
                "  blk{fnum:05}.dat + rev{fnum:05}.dat: {total_in_file} canonical blocks ({u_len} with verified SHA256d undo), testing {}",
                take_idxs.len()
            );
            for &ti in take_idxs.iter().rev() {
                let (h, blk, undo) = usable.swap_remove(ti);
                picked_heights.push(h);
                disk_blocks.insert(h, (blk, undo));
            }
        }
        picked_heights.sort_unstable();
        picked_heights.dedup();
        picked_heights
    } else {
        println!(
            "=== Parity check: {} stratified mainnet blocks (native vs Core getblock v3 + getblockstats) ===",
            PARITY_HEIGHTS.len()
        );
        println!(
            "(Note: --blocks-dir not passed; exercising native parser with RPC v0 + v3 undo synthesis. \
             Pass --blocks-dir before running the full sweep to also verify rev*.dat decompression & pairing.)"
        );
        PARITY_HEIGHTS.to_vec()
    };

    let mut total_diffs = 0usize;
    for h in &heights_to_check {
        let h = *h;
        let hash = rpc.get_block_hash_fresh(h).await?;
        let v3 = rpc.get_block_v3(&hash).await?;
        ensure_v3_has_prevouts(h, &v3)?;
        let (rpc_block, rpc_ext) = BitcoinRpc::parse_block_and_extended(&v3);
        let (_, _, _, _, rpc_views) =
            parse_block_v3(&v3).expect("valid v3 block");

        let (native_blk_raw, native_undo, src_tag) =
            if let Some((b, u)) = disk_blocks.remove(&h) {
                (b, u, "disk")
            } else {
                let raw_hex = rpc.get_block_raw_hex(&hash).await?;
                let raw_bytes =
                    we_hodl_btc::stats::script_parse::decode_hex(&raw_hex)
                        .expect("valid block hex");
                let b: bitcoin::Block =
                    bitcoin::consensus::encode::deserialize(&raw_bytes)?;
                let u = (h > 0).then(|| undo_from_v3_json(&v3));
                (b, u, "rpc0")
            };

        let (nat_block, nat_ext, nat_views) =
            parse_native_block(&native_blk_raw, h, native_undo.as_ref());

        let mut diffs = compare_blocks(h, &nat_block, &rpc_block);
        diffs.extend(compare_extended(h, &nat_ext, &rpc_ext));
        diffs.extend(compare_views(h, &nat_views, &rpc_views));

        // Cross-check weighted median against Core `getblockstats` when available (h > 0).
        let core_med = if h > 0 && nat_block.n_tx > 1 {
            rpc.get_block_feerate_percentiles(h)
                .await
                .ok()
                .map(|p| p[2])
        } else {
            None
        };

        if diffs.is_empty() {
            println!(
                "  [OK/{src_tag}] h={h:7} txs={:4} miner={:19} xcp={:2} stamps={:3} inscr={:4} brc20={:4} cb_tags={:?} w_med={:.2} (core={:?})",
                nat_block.n_tx,
                nat_block.miner,
                nat_block.counterparty_count,
                nat_block.stamps_count,
                nat_block.inscription_count,
                nat_block.brc20_count,
                nat_block.coinbase_op_return_tags,
                nat_block.weighted_median_fee_rate,
                core_med,
            );
        } else {
            total_diffs += diffs.len();
            eprintln!("  [FAIL/{src_tag}] h={h}:");
            for d in diffs {
                eprintln!("    {d}");
            }
        }
    }

    if total_diffs == 0 {
        println!(
            "PARITY PASS: 0 mismatches across all {} blocks (Block, BlockExtendedStats, deep TxView)!",
            heights_to_check.len()
        );
        Ok(())
    } else {
        Err(format!("PARITY FAILED: {total_diffs} mismatches").into())
    }
}

struct ParsedUnit {
    block: Block,
    ext: BlockExtendedStats,
    views: Vec<TxView>,
}

struct FlushCtx<'a> {
    conn: &'a Connection,
    target_version: u64,
    skip_notable: bool,
    /// Only store `confirmed_hash` on blocks strictly above this height so
    /// historical sweeps do not bloat `idx_notable_txs_confirmed_hash`.
    hash_retention_cutoff: u64,
    prices: &'a PriceTable,
    rolling: &'a mut RollingFeeWindow,
    peel: &'a mut PeelTracker,
    report: &'a mut BackfillReport,
}

/// Commit `blocks`, `block_extended_stats`, and `notable_txs` for the entire
/// batch inside ONE atomic SQLite transaction so a crash can never leave rows
/// stamped `v16` without their extended stats or notables.
///
/// Crucially, `notable_txs` upserts newly flagged v2 rows BEFORE pruning
/// non-flagged rows at each height, so `MIN(first_seen, excluded.first_seen)`
/// inside `db::upsert_notable_tx` preserves all historical mempool arrival times!
fn flush_batch(
    ctx: &mut FlushCtx<'_>,
    batch: &mut Vec<ParsedUnit>,
) -> Result<(), Box<dyn std::error::Error>> {
    if batch.is_empty() {
        return Ok(());
    }

    let blocks: Vec<Block> = batch.iter().map(|u| u.block.clone()).collect();
    let exts: Vec<BlockExtendedStats> =
        batch.iter().map(|u| u.ext.clone()).collect();

    let tx = ctx.conn.unchecked_transaction()?;
    {
        let updated =
            db::update_block_extras_in_conn(&tx, &blocks, ctx.target_version)?;
        if updated != blocks.len() {
            return Err(format!(
                "update_block_extras_in_conn matched {updated}/{} rows (height/hash mismatch between h={} and h={}); aborting batch",
                blocks.len(),
                blocks.first().map(|b| b.height).unwrap_or(0),
                blocks.last().map(|b| b.height).unwrap_or(0),
            )
            .into());
        }

        db::upsert_block_extended_stats_in_conn(&tx, &exts)?;

        if !ctx.skip_notable {
            let mut sel_existing = tx.prepare_cached(
                "SELECT txid FROM notable_txs WHERE confirmed_height = ?1",
            )?;
            let mut del_one = tx.prepare_cached(
                "DELETE FROM notable_txs WHERE txid = ?1 AND confirmed_height = ?2",
            )?;

            for unit in batch.iter() {
                let h = unit.block.height;
                let ts = unit.block.time;
                let hash = &unit.block.hash;
                let rolling_med = ctx.rolling.median();
                let baseline = effective_fee_baseline(
                    rolling_med,
                    unit.block.median_fee_rate,
                    unit.views.len(),
                );
                let price_usd = ctx.prices.price_at(ts);

                let (flagged, dups) = classify_block_views(
                    &unit.views,
                    h,
                    price_usd,
                    baseline,
                    ctx.peel,
                );

                ctx.report.blocks_processed += 1;
                ctx.report.txs_scanned += unit.views.len() as u64;
                ctx.report.op_return_dups_suppressed += dups;

                // 1. Upsert newly flagged v2 rows FIRST so `MIN(first_seen, ...)`
                //    preserves any earlier mempool arrival timestamp.
                let mut kept_txids: HashSet<&str> =
                    HashSet::with_capacity(flagged.len());
                for (idx, cls) in &flagged {
                    let v = &unit.views[*idx];
                    kept_txids.insert(v.txid.as_str());
                    db::upsert_notable_tx(
                        &tx,
                        &NotableTxInsert {
                            txid: &v.txid,
                            notable_type: cls.primary_type.unwrap_or(""),
                            flags: cls.flags_bits,
                            fee: v.fee.unwrap_or(0),
                            vsize: v.vsize,
                            value: v.value,
                            max_output_value: v.max_output_value,
                            value_usd: cls.value_usd,
                            effective_value: cls.effective_value,
                            effective_value_usd: cls.effective_value_usd,
                            matched_output_value: cls.matched_output_value,
                            input_count: v.input_count,
                            output_count: v.output_count,
                            witness_bytes: v.witness_bytes,
                            inscription_bytes: v.max_inscription_bytes,
                            inscription_mime: v.inscription_mime.as_deref(),
                            op_return_text: v.op_return_text.as_deref(),
                            first_seen: ts,
                            confirmed_height: Some(h),
                            confirmed_at: Some(ts),
                            confirmed_hash: (h > ctx.hash_retention_cutoff)
                                .then_some(hash.as_str()),
                            classifier_version: CLASSIFIER_VERSION,
                            coin_age_blocks: cls.coin_age_blocks,
                            nonstandard_reason: cls
                                .nonstandard_reason
                                .as_deref(),
                            detail_meta: cls.detail_meta.as_deref(),
                        },
                    )?;
                    ctx.report.record_flags(cls.flags_bits);
                }

                // 2. Delete any previously stored row at this confirmed height
                //    (v0, v1, or stale v2) that no longer qualifies under v2.
                let existing_txids: Vec<String> = sel_existing
                    .query_map(params![h as i64], |r| r.get::<_, String>(0))?
                    .collect::<rusqlite::Result<Vec<_>>>()?;
                for old_txid in existing_txids {
                    if !kept_txids.contains(old_txid.as_str()) {
                        del_one.execute(params![&old_txid, h as i64])?;
                    }
                }

                ctx.rolling
                    .push(unit.block.n_tx, unit.block.median_fee_rate);
            }
        }
    }
    tx.commit()?;
    batch.clear();
    Ok(())
}

async fn fetch_unit_via_rpc(
    rpc: &BitcoinRpc,
    height: u64,
    expected_hash: Option<&str>,
) -> Result<ParsedUnit, Box<dyn std::error::Error>> {
    let hash = match expected_hash {
        Some(h) => h.to_string(),
        None => rpc.get_block_hash_fresh(height).await?,
    };
    let v3 = rpc.get_block_v3(&hash).await?;
    ensure_v3_has_prevouts(height, &v3)?;
    let (block, ext) = BitcoinRpc::parse_block_and_extended(&v3);
    let (_, _, _, _, views) =
        parse_block_v3(&v3).ok_or("malformed v3 block in RPC fetch")?;
    Ok(ParsedUnit { block, ext, views })
}

fn print_stock(label: &str, stock: &db::PqLiveStock) {
    println!(
        "\n=== {label} ({} rows, max_h={}) ===",
        stock.row_count, stock.max_height
    );
    let total_utxos = stock.p2pk_count
        + stock.p2tr_count
        + stock.multisig_count
        + stock.p2pkh_count
        + stock.p2sh_count
        + stock.p2wpkh_count
        + stock.p2wsh_count
        + stock.p2a_count
        + stock.other_count;
    let total_sats = stock.p2pk_value
        + stock.p2tr_value
        + stock.multisig_value
        + stock.p2pkh_value
        + stock.p2sh_value
        + stock.p2wpkh_value
        + stock.p2wsh_value
        + stock.p2a_value
        + stock.other_value;
    println!(
        "  TOTAL        : {:12} UTXOs | {:16.8} BTC",
        total_utxos,
        total_sats as f64 / 1e8
    );
    println!(
        "  P2PK         : {:12} UTXOs | {:16.8} BTC",
        stock.p2pk_count,
        stock.p2pk_value as f64 / 1e8
    );
    println!(
        "  P2TR         : {:12} UTXOs | {:16.8} BTC",
        stock.p2tr_count,
        stock.p2tr_value as f64 / 1e8
    );
    println!(
        "  BareMultisig : {:12} UTXOs | {:16.8} BTC",
        stock.multisig_count,
        stock.multisig_value as f64 / 1e8
    );
    println!(
        "  P2PKH        : {:12} UTXOs | {:16.8} BTC",
        stock.p2pkh_count,
        stock.p2pkh_value as f64 / 1e8
    );
    println!(
        "  P2SH         : {:12} UTXOs | {:16.8} BTC",
        stock.p2sh_count,
        stock.p2sh_value as f64 / 1e8
    );
    println!(
        "  P2WPKH       : {:12} UTXOs | {:16.8} BTC",
        stock.p2wpkh_count,
        stock.p2wpkh_value as f64 / 1e8
    );
    println!(
        "  P2WSH        : {:12} UTXOs | {:16.8} BTC",
        stock.p2wsh_count,
        stock.p2wsh_value as f64 / 1e8
    );
    println!(
        "  P2A          : {:12} UTXOs | {:16.8} BTC",
        stock.p2a_count,
        stock.p2a_value as f64 / 1e8
    );
    println!(
        "  Other        : {:12} UTXOs | {:16.8} BTC",
        stock.other_count,
        stock.other_value as f64 / 1e8
    );
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args = match parse_args() {
        Ok(a) => a,
        Err(msg) => {
            eprintln!("{msg}");
            std::process::exit(2);
        }
    };

    let cfg = StatsConfig::load().ok_or(
        "BITCOIN_STATS_RPC_URL/USER/PASSWORD must be set (source .env first)",
    )?;
    let rpc = BitcoinRpc::with_timeout(
        cfg.rpc_url.clone(),
        cfg.rpc_user.clone(),
        cfg.rpc_password.clone(),
        Duration::from_secs(180),
    );

    if args.mode == Mode::VerifyParity {
        let ro_db = args.db_path.as_deref().unwrap_or(Path::new(&cfg.db_path));
        return run_verify_parity(&rpc, args.blocks_dir.as_deref(), ro_db)
            .await;
    }

    let db_path = args.db_path.clone().ok_or(
        "--db PATH is required for --dry-run and --run (always run against a copy first!)",
    )?;
    if !args.allow_live
        && std::fs::canonicalize(&db_path).ok()
            == std::fs::canonicalize(&cfg.db_path).ok()
    {
        return Err(format!(
            "Refusing to mutate live DB {} directly. Copy it first or pass --allow-live explicitly.",
            db_path.display()
        )
        .into());
    }

    let conn = Connection::open(&db_path)?;
    conn.execute_batch(
        "PRAGMA journal_mode=WAL; PRAGMA synchronous=NORMAL; PRAGMA busy_timeout=10000; PRAGMA cache_size=-131072;",
    )?;
    db::init_schema(&conn)?;

    if args.seed_prices {
        println!("Seeding daily_prices from blockchain.info...");
        let audit = daily_prices::seed_daily_prices(&rpc, &conn).await?;
        println!(
            "Seeded daily_prices: {} rows ({:?}..={:?}, {} internal gaps)",
            audit.row_count,
            audit.min_date,
            audit.max_date,
            audit.internal_gap_days
        );
    }

    let db_max = db::max_height(&conn)?.ok_or("DB has no blocks")?;
    let from = args.from_height;
    let to = args.to_height.unwrap_or(db_max).min(db_max);
    if from > to {
        return Err(format!("invalid range: {from} > {to}").into());
    }

    let prices = PriceTable::load(&conn)?;
    if !args.skip_notable {
        verify_price_coverage(&conn, &prices, from, to)?;
    }

    let before = if args.mode == Mode::DryRun {
        Some(snapshot_range(&conn, from, to))
    } else {
        None
    };

    let mut rolling =
        RollingFeeWindow::new(FEE_BASELINE_WINDOW_BLOCKS as usize);
    if from > 0 {
        let seed_from = from.saturating_sub(FEE_BASELINE_WINDOW_BLOCKS);
        let mut stmt = conn.prepare(
            "SELECT tx_count, median_fee_rate FROM blocks WHERE height >= ?1 AND height < ?2 ORDER BY height ASC",
        )?;
        let rows = stmt
            .query_map(params![seed_from as i64, from as i64], |r| {
                Ok((r.get::<_, i64>(0)? as u64, r.get::<_, f64>(1)?))
            })?;
        for r in rows {
            let (tx_cnt, med) = r?;
            rolling.push(tx_cnt, med);
        }
    }

    let mut peel = PeelTracker::with_default_capacity();
    let mut report = BackfillReport::default();
    let started = Instant::now();
    let total_blocks = to - from + 1;

    println!(
        "=== Unified Backfill ({}) ===",
        if args.mode == Mode::DryRun {
            "DRY-RUN"
        } else {
            "RUN"
        }
    );
    println!(
        "DB: {} | range: {from}..={to} ({total_blocks} blocks) | batch_size={} | target_version={} | blocks_dir={}",
        db_path.display(),
        args.batch_size,
        args.target_version,
        args.blocks_dir
            .as_ref()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| "<RPC getblock v3>".into())
    );

    let mut flush_ctx = FlushCtx {
        conn: &conn,
        target_version: args.target_version,
        skip_notable: args.skip_notable,
        hash_retention_cutoff: db_max
            .max(to)
            .saturating_sub(db::NOTABLE_CONFIRMED_HASH_RETENTION_BLOCKS),
        prices: &prices,
        rolling: &mut rolling,
        peel: &mut peel,
        report: &mut report,
    };

    if let Some(ref dir) = args.blocks_dir {
        let mut canonical_hashes: HashMap<[u8; 32], u64> =
            HashMap::with_capacity(total_blocks as usize);
        let mut height_to_hash: HashMap<u64, String> =
            HashMap::with_capacity(total_blocks as usize);
        let mut height_to_internal: HashMap<u64, [u8; 32]> =
            HashMap::with_capacity(total_blocks as usize);
        {
            let mut stmt = flush_ctx.conn.prepare(
                "SELECT height, hash FROM blocks WHERE height >= ?1 AND height <= ?2",
            )?;
            let rows = stmt.query_map(
                params![from.saturating_sub(1) as i64, to as i64],
                |r| Ok((r.get::<_, i64>(0)? as u64, r.get::<_, String>(1)?)),
            )?;
            for row in rows {
                let (h, hash_hex) = row?;
                if let Some(raw) = display_hash_to_internal(&hash_hex) {
                    height_to_internal.insert(h, raw);
                    if h >= from {
                        canonical_hashes.insert(raw, h);
                    }
                }
                if h >= from {
                    height_to_hash.insert(h, hash_hex);
                }
            }
        }

        let xor_key = read_xor_key(dir)?;
        let files = list_blk_files(dir)?;
        println!(
            "Indexed {} canonical hashes. Streaming {} blk*.dat files (xor={:02x?})...",
            canonical_hashes.len(),
            files.len(),
            xor_key
        );

        let mut reorder_buf: BTreeMap<u64, ParsedUnit> = BTreeMap::new();
        let mut next_height = from;
        let mut batch: Vec<ParsedUnit> = Vec::with_capacity(args.batch_size);
        let mut flushed_total = 0u64;
        let mut rpc_fallbacks = 0u64;

        for (file_idx, (_num, blk_path, rev_path)) in files.iter().enumerate() {
            if next_height > to {
                break;
            }
            let found = read_blk_file_canonical(
                blk_path,
                Some(rev_path.as_path()),
                xor_key,
                &canonical_hashes,
            )?;
            for (h, raw_blk, undo) in found {
                if h < next_height || h > to {
                    continue;
                }
                // Verify chain linkage (`prev_blockhash == hash[h-1]`) against DB map.
                if h > 0 {
                    if let Some(expected_prev) =
                        height_to_internal.get(&(h - 1))
                    {
                        let got_prev: &[u8] =
                            raw_blk.header.prev_blockhash.as_ref();
                        if got_prev != expected_prev.as_slice() {
                            return Err(format!(
                                "Chain linkage broken at height {h}: blk prev_blockhash does not match DB hash at {}",
                                h - 1
                            )
                            .into());
                        }
                    }
                }
                if h > 0 && undo.is_none() {
                    // Fetch immediately via RPC so a missing undo never stalls `next_height`.
                    let unit = fetch_unit_via_rpc(
                        &rpc,
                        h,
                        height_to_hash.get(&h).map(String::as_str),
                    )
                    .await?;
                    reorder_buf.insert(h, unit);
                    rpc_fallbacks += 1;
                } else {
                    let (block, ext, views) =
                        parse_native_block(&raw_blk, h, undo.as_ref());
                    reorder_buf.insert(h, ParsedUnit { block, ext, views });
                }
            }

            // If `reorder_buf` exceeds our memory cap because `next_height` is
            // missing from the current blk window (e.g. gap or distant IBD file),
            // eagerly fetch `next_height` over RPC to keep draining smoothly.
            while reorder_buf.len() > MAX_REORDER_BUF_BLOCKS
                && !reorder_buf.contains_key(&next_height)
                && next_height <= to
            {
                let unit = fetch_unit_via_rpc(
                    &rpc,
                    next_height,
                    height_to_hash.get(&next_height).map(String::as_str),
                )
                .await?;
                reorder_buf.insert(next_height, unit);
                rpc_fallbacks += 1;
            }

            // Drain contiguous ascending heights ready at `next_height`.
            while let Some(unit) = reorder_buf.remove(&next_height) {
                batch.push(unit);
                next_height += 1;
                if batch.len() >= args.batch_size {
                    let n = batch.len() as u64;
                    flush_batch(&mut flush_ctx, &mut batch)?;
                    flushed_total += n;
                    let dt = started.elapsed().as_secs_f64().max(0.001);
                    let rate = flushed_total as f64 / dt;
                    let rem = total_blocks.saturating_sub(flushed_total) as f64
                        / rate.max(0.1);
                    println!(
                        "  progress: {flushed_total}/{total_blocks} (h={} | file {}/{}) | {:.1} blk/s | ETA {:.0}s | notable={} | buf={} | rpc_fb={}",
                        next_height - 1,
                        file_idx + 1,
                        files.len(),
                        rate,
                        rem,
                        flush_ctx.report.notable_total,
                        reorder_buf.len(),
                        rpc_fallbacks
                    );
                }
            }
        }

        // Fill any remaining heights at the tip via RPC `getblock(..., 3)`.
        while next_height <= to {
            if let Some(unit) = reorder_buf.remove(&next_height) {
                batch.push(unit);
            } else {
                let unit = fetch_unit_via_rpc(
                    &rpc,
                    next_height,
                    height_to_hash.get(&next_height).map(String::as_str),
                )
                .await?;
                batch.push(unit);
                rpc_fallbacks += 1;
            }
            next_height += 1;
            if batch.len() >= args.batch_size {
                let n = batch.len() as u64;
                flush_batch(&mut flush_ctx, &mut batch)?;
                flushed_total += n;
            }
        }
        if !batch.is_empty() {
            let n = batch.len() as u64;
            flush_batch(&mut flush_ctx, &mut batch)?;
            flushed_total += n;
        }
        println!(
            "Disk stream complete: {flushed_total} blocks ({rpc_fallbacks} via RPC fallback) in {:.1}s",
            started.elapsed().as_secs_f64()
        );
    } else {
        let mut batch: Vec<ParsedUnit> = Vec::with_capacity(args.batch_size);
        let mut done = 0u64;
        for h in from..=to {
            let unit = fetch_unit_via_rpc(&rpc, h, None).await?;
            batch.push(unit);
            if batch.len() >= args.batch_size || h == to {
                let n = batch.len() as u64;
                flush_batch(&mut flush_ctx, &mut batch)?;
                done += n;
                let dt = started.elapsed().as_secs_f64().max(0.001);
                println!(
                    "  rpc progress: {done}/{total_blocks} (h={h}) | {:.2} blk/s | notable={}",
                    done as f64 / dt,
                    flush_ctx.report.notable_total
                );
            }
        }
    }

    if !args.skip_daily_rebuild {
        let t0 = Instant::now();
        let days = db::rebuild_daily_blocks_force(&conn)?;
        println!(
            "Rebuilt {days} daily_blocks rows in {:.2}s",
            t0.elapsed().as_secs_f64()
        );
        let t1 = Instant::now();
        let ext_days = db::rebuild_daily_extended_stats(&conn)?;
        println!(
            "Rebuilt {ext_days} daily_extended_stats rows in {:.2}s",
            t1.elapsed().as_secs_f64()
        );
    }

    // Post-run integrity assertions
    let stale_ver: u64 = conn.query_row(
        "SELECT COUNT(*) FROM blocks WHERE height >= ?1 AND height <= ?2 AND backfill_version < ?3",
        params![from as i64, to as i64, args.target_version as i64],
        |r| r.get::<_, i64>(0).map(|v| v as u64),
    )?;
    let missing_ext = db::count_missing_extended_stats(&conn, from, to)?;
    println!(
        "\n=== Post-Run Integrity ({from}..={to}) ===\n  blocks < v{}: {}\n  missing block_extended_stats: {}",
        args.target_version, stale_ver, missing_ext
    );
    if stale_ver > 0 || missing_ext > 0 {
        return Err(format!(
            "Post-run integrity FAILED: stale_ver={stale_ver}, missing_ext={missing_ext}"
        )
        .into());
    }

    if let Some(b) = before {
        let a = snapshot_range(&conn, from, to);
        println!(
            "\n=== Dry-Run Diff ({from}..={to}, {} blocks) ===",
            a.blocks
        );
        println!(
            "  counterparty_count   : {:8} -> {:8} (delta {:+})",
            b.counterparty,
            a.counterparty,
            a.counterparty as i64 - b.counterparty as i64
        );
        println!(
            "  stamps_count         : {:8} -> {:8} (delta {:+})",
            b.stamps,
            a.stamps,
            a.stamps as i64 - b.stamps as i64
        );
        println!(
            "  inscription_count    : {:8} -> {:8} (delta {:+})",
            b.inscriptions,
            a.inscriptions,
            a.inscriptions as i64 - b.inscriptions as i64
        );
        println!(
            "  inscription_bytes    : {:8} -> {:8} (delta {:+})",
            b.inscription_bytes,
            a.inscription_bytes,
            a.inscription_bytes as i64 - b.inscription_bytes as i64
        );
        println!(
            "  brc20_count          : {:8} -> {:8} (delta {:+})",
            b.brc20_count,
            a.brc20_count,
            a.brc20_count as i64 - b.brc20_count as i64
        );
        println!(
            "  brc20_envelope_bytes : {:8} -> {:8}",
            b.brc20_envelope_bytes, a.brc20_envelope_bytes
        );
        println!(
            "  unknown_miners       : {:8} -> {:8} (delta {:+})",
            b.unknown_miners,
            a.unknown_miners,
            a.unknown_miners as i64 - b.unknown_miners as i64
        );
        println!(
            "  coinbase_op_returns  : {:8} -> {:8} (witness_commits={})",
            b.cb_op_returns, a.cb_op_returns, a.cb_witness_commits
        );
        println!(
            "  weighted_fee_blocks  : {:8} -> {:8}",
            b.weighted_nonzero, a.weighted_nonzero
        );
        println!(
            "  protocol_overlap_fees: {:8} -> {:8} sats",
            b.overlap_fees, a.overlap_fees
        );
        println!(
            "  Lookout v3 notable   : {} txs (whale={}, fee={}, consol={}, fan_out={}, inscr={}, op_ret={}, dormant={}, non_std={}, pq={}, dups_suppressed={})",
            report.notable_total,
            report.by_flag[0],
            report.by_flag[1],
            report.by_flag[2],
            report.by_flag[3],
            report.by_flag[4],
            report.by_flag[5],
            report.by_flag[6],
            report.by_flag[7],
            report.by_flag[8],
            report.op_return_dups_suppressed,
        );
    }

    if from == 0 && to >= UTXO_SNAPSHOT_CROSSCHECK_HEIGHT {
        let snap_stock = db::query_pq_live_stock(
            &conn,
            Some(UTXO_SNAPSHOT_CROSSCHECK_HEIGHT),
        )?;
        print_stock(
            &format!(
                "UTXO Stock Cross-Check at Snapshot Height {UTXO_SNAPSHOT_CROSSCHECK_HEIGHT}"
            ),
            &snap_stock,
        );
    }
    let tip_stock = db::query_pq_live_stock(&conn, None)?;
    print_stock(
        "block_extended_stats Live UTXO Stock (All Rows)",
        &tip_stock,
    );

    Ok(())
}
