//! Unified Sweep 16 + Lookout v2 + BlockExtendedStats historical backfill CLI.
//!
//! Performs all historical updates in a **single** pass over the chain:
//! - `blocks` (Sweep 16: exact multi-envelope Taproot inscriptions, BRC-20
//!   payload & envelope bytes, Counterparty RC4 + cleartext, Bitcoin Stamps RC4,
//!   4 coinbase OP_RETURN columns, vendored mempool.space `pools-v2.json` tags +
//!   payout addresses, weight-weighted fee rate percentiles, `protocol_overlap_fees`)
//! - `block_extended_stats` (1:1 satellite table: same-tx address reuse, output
//!   value by script type, uncompressed pubkeys, real-time PQ/script-type UTXO
//!   stock deltas, timelocks, CSV, sighashes, Taproot annex, P2A spends,
//!   CoinJoin, dust, sub-1 sat/vB, zero-fee, unclaimed rewards, witness split)
//! - `notable_txs` (Lookout v2 canonical classification, `classifier_version = 2`)
//! - `daily_blocks` (full rollup rebuild with C3 `FILTER (WHERE tx_count > 1)`)
//!
//! ## Modes
//!
//! 1. **Parity check (read-only, zero DB writes):**
//!    `cargo run --release --bin backfill_unified --features ssr -- --verify-parity [--blocks-dir DIR]`
//!    Verifies `blk_reader::parse_native_block` matches `getblock(..., 3)` JSON
//!    parsing (`BitcoinRpc::parse_block_and_extended` + `notable_ingest::parse_block_v3`)
//!    across multi-era mainnet blocks (0 to tip).
//!
//! 2. **Dry-run on a DB copy:**
//!    `cargo run --release --bin backfill_unified --features ssr -- --dry-run --db /tmp/copy.db [--blocks-dir DIR] [--from 460000 --to 460050]`
//!    Updates the copy DB and prints a before/after diff report. Refuses to touch
//!    `BITCOIN_STATS_DB_PATH` unless `--allow-live` is explicitly passed.
//!
//! 3. **Full unified sweep (strictly read-only on `blocks/`):**
//!    `cargo run --release --bin backfill_unified --features ssr -- --run --db /path/to/copy.db --blocks-dir /mnt/node/blocks [--from 0 --to TIP] [--target-version 16]`
//!    Streams `blk*.dat` + `rev*.dat` in ascending `0 -> tip` order using a
//!    bounded height-reorder buffer, falling back to RPC `getblock(..., 3)` for
//!    any tip blocks not yet flushed to `rev*.dat`, then rebuilds `daily_blocks`
//!    and prints the final `PqLiveStock` totals for cross-checking against
//!    `dumptxoutset`.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use rusqlite::{params, Connection};

use we_hodl_btc::stats::blk_reader::{
    self, display_hash_to_internal, list_blk_files, parse_native_block,
    read_blk_file_canonical, read_xor_key, BlockUndo,
};
use we_hodl_btc::stats::config::StatsConfig;
use we_hodl_btc::stats::daily_prices::PriceTable;
use we_hodl_btc::stats::db::{self, BlockExtendedStats, NotableTxInsert};
use we_hodl_btc::stats::notable::{PeelTracker, TxView, CLASSIFIER_VERSION};
use we_hodl_btc::stats::notable_ingest::{
    classify_block_views, effective_fee_baseline, parse_block_v3,
    BackfillReport, FEE_BASELINE_WINDOW_BLOCKS,
};
use we_hodl_btc::stats::rpc::{BitcoinRpc, Block};

/// Stratified multi-era mainnet heights covering every consensus/protocol milestone:
/// Genesis, early P2PK, BIP-30 duplicates, 2014-2017 Counterparty RC4, block 470k
/// nonstandard coinbase RSKBLOCK, SegWit activation, Taproot activation, Stamps
/// peak (821,338), Runes launch (840,000), modern P2A/TRUC/merge-mining (976,950+).
const PARITY_HEIGHTS: &[u64] = &[
    0, 1, 170, 57_043, 91_842, 91_880, 170_000, 270_035, 350_000, 400_000,
    460_000, 470_000, 481_824, 550_000, 630_000, 709_632, 709_635, 779_652,
    800_000, 821_338, 840_000, 880_000, 900_000, 942_000, 976_950, 977_000,
];

struct CliArgs {
    mode: Mode,
    db_path: Option<PathBuf>,
    blocks_dir: Option<PathBuf>,
    from_height: u64,
    to_height: Option<u64>,
    target_version: u64,
    batch_size: usize,
    allow_live: bool,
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
    let mut batch_size = 2_000usize;
    let mut allow_live = false;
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
        skip_daily_rebuild,
        skip_notable,
    })
}

fn usage() -> String {
    "Usage: backfill_unified [MODE] [OPTIONS]\n\
     Modes:\n\
       --verify-parity              Verify native blk/rev parser vs Core getblock(..., 3)\n\
       --dry-run --db COPY.db       Run sweep on a DB copy and print before/after diff\n\
       --run --db TARGET.db         Run unified Sweep 16 + Lookout v2 + ExtendedStats backfill\n\
     Options:\n\
       --blocks-dir DIR             Read Bitcoin Core blk*.dat + rev*.dat directly (read-only)\n\
       --from HEIGHT                Start height (default: 0)\n\
       --to HEIGHT                  End height inclusive (default: DB max height)\n\
       --target-version N           backfill_version stamp (default: 16)\n\
       --batch-size N               Blocks per SQLite commit batch (default: 2000)\n\
       --skip-daily-rebuild         Do not run rebuild_daily_blocks_force at end\n\
       --skip-notable               Skip Lookout v2 notable_txs updates\n\
       --allow-live                 Allow writing to BITCOIN_STATS_DB_PATH directly"
        .to_string()
}

/// Rolling 144-block median fee rate window for Lookout v2 `fee_outlier` baseline.
struct RollingFeeWindow {
    buf: VecDeque<f64>,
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
        let mut vals: Vec<f64> =
            self.buf.iter().copied().filter(|&v| v > 0.0).collect();
        if vals.is_empty() {
            return 0.0;
        }
        vals.sort_unstable_by(|a, b| {
            a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal)
        });
        vals[(vals.len() - 1) / 2]
    }

    fn push(&mut self, block_median_fee_rate: f64) {
        if self.buf.len() == self.cap {
            self.buf.pop_front();
        }
        self.buf.push_back(block_median_fee_rate);
    }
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
            // Float tolerance for difficulty / fee rates (serde_json f64 ULP).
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
        if x.txid != y.txid
            || x.fee != y.fee
            || x.vsize != y.vsize
            || x.value != y.value
            || x.max_output_value != y.max_output_value
            || x.witness_bytes != y.witness_bytes
            || x.max_inscription_bytes != y.max_inscription_bytes
            || x.inscription_mime != y.inscription_mime
            || x.op_return_text != y.op_return_text
        {
            diffs.push(format!(
                "h={height} TxView[{i}] ({}): mismatch native(fee={:?},vsize={},val={},inscr={},opret={:?}) vs rpc(fee={:?},vsize={},val={},inscr={},opret={:?})",
                x.txid,
                x.fee,
                x.vsize,
                x.value,
                x.max_inscription_bytes,
                x.op_return_text,
                y.fee,
                y.vsize,
                y.value,
                y.max_inscription_bytes,
                y.op_return_text,
            ));
            if diffs.len() >= 10 {
                break;
            }
        }
    }
    diffs
}

/// Extract a synthetic `BlockUndo` directly from `getblock(..., 3)` JSON so
/// `--verify-parity` can test `parse_native_block` even without `--blocks-dir`.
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
            coins.push(blk_reader::UndoCoin {
                value_sats,
                script_pubkey,
            });
        }
        tx_undos.push(coins);
    }
    BlockUndo { tx_undos }
}

async fn run_verify_parity(
    rpc: &BitcoinRpc,
    blocks_dir: Option<&Path>,
) -> Result<(), Box<dyn std::error::Error>> {
    println!(
        "=== Parity check: {} stratified mainnet blocks (native vs Core getblock v3) ===",
        PARITY_HEIGHTS.len()
    );

    // If `--blocks-dir` was provided, load those exact heights from `blk*.dat` + `rev*.dat`!
    let mut disk_blocks: HashMap<u64, (bitcoin::Block, Option<BlockUndo>)> =
        HashMap::new();
    if let Some(dir) = blocks_dir {
        let mut target_hashes: HashMap<[u8; 32], u64> = HashMap::new();
        for &h in PARITY_HEIGHTS {
            let hash = rpc.get_block_hash_fresh(h).await?;
            if let Some(raw) = display_hash_to_internal(&hash) {
                target_hashes.insert(raw, h);
            }
        }
        let xor_key = read_xor_key(dir)?;
        let files = list_blk_files(dir)?;
        println!(
            "Scanning {} blk*.dat files in {} for {} target heights (xor={:02x?})...",
            files.len(),
            dir.display(),
            target_hashes.len(),
            xor_key
        );
        for (_, blk_path, rev_path) in files {
            if disk_blocks.len() == target_hashes.len() {
                break;
            }
            let found = read_blk_file_canonical(
                &blk_path,
                Some(&rev_path),
                xor_key,
                &target_hashes,
            )?;
            for (h, blk, undo) in found {
                disk_blocks.insert(h, (blk, undo));
            }
        }
        println!(
            "Loaded {}/{} blocks directly from blk*.dat + rev*.dat",
            disk_blocks.len(),
            PARITY_HEIGHTS.len()
        );
    }

    let mut total_diffs = 0usize;
    for &h in PARITY_HEIGHTS {
        let hash = rpc.get_block_hash_fresh(h).await?;
        let v3 = rpc.get_block_v3(&hash).await?;
        let (rpc_block, rpc_ext) = BitcoinRpc::parse_block_and_extended(&v3);
        let (_, _, _, _, rpc_views) =
            parse_block_v3(&v3).expect("valid v3 block");

        let (native_blk_raw, native_undo) =
            if let Some((b, u)) = disk_blocks.remove(&h) {
                (b, u)
            } else {
                let raw_hex = rpc.get_block_raw_hex(&hash).await?;
                let raw_bytes =
                    we_hodl_btc::stats::script_parse::decode_hex(&raw_hex)
                        .expect("valid block hex");
                let b: bitcoin::Block =
                    bitcoin::consensus::encode::deserialize(&raw_bytes)?;
                let u = (h > 0).then(|| undo_from_v3_json(&v3));
                (b, u)
            };

        let (nat_block, nat_ext, nat_views) =
            parse_native_block(&native_blk_raw, h, native_undo.as_ref());

        let mut diffs = compare_blocks(h, &nat_block, &rpc_block);
        diffs.extend(compare_extended(h, &nat_ext, &rpc_ext));
        diffs.extend(compare_views(h, &nat_views, &rpc_views));

        if diffs.is_empty() {
            println!(
                "  [OK] h={h:7} txs={:4} miner={:18} xcp={:2} stamps={:3} inscr={:3} brc20={:3} cb_tags={:?} w_med={:.2}",
                nat_block.n_tx,
                nat_block.miner,
                nat_block.counterparty_count,
                nat_block.stamps_count,
                nat_block.inscription_count,
                nat_block.brc20_count,
                nat_block.coinbase_op_return_tags,
                nat_block.weighted_median_fee_rate,
            );
        } else {
            total_diffs += diffs.len();
            eprintln!("  [FAIL] h={h}:");
            for d in diffs {
                eprintln!("    {d}");
            }
        }
    }

    if total_diffs == 0 {
        println!(
            "PARITY PASS: 0 mismatches across all {} blocks (Block, BlockExtendedStats, TxView)!",
            PARITY_HEIGHTS.len()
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
    prices: &'a PriceTable,
    rolling: &'a mut RollingFeeWindow,
    peel: &'a mut PeelTracker,
    report: &'a mut BackfillReport,
}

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

    db::update_block_extras_bulk(ctx.conn, &blocks, ctx.target_version, false)?;
    db::upsert_block_extended_stats(ctx.conn, &exts)?;

    if !ctx.skip_notable {
        let tx = ctx.conn.unchecked_transaction()?;
        {
            let mut del_stale = tx.prepare_cached(
                "DELETE FROM notable_txs WHERE confirmed_height = ?1 AND classifier_version < ?2",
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
                del_stale
                    .execute(params![h as i64, CLASSIFIER_VERSION as i64])?;

                ctx.report.blocks_processed += 1;
                ctx.report.txs_scanned += unit.views.len() as u64;
                ctx.report.op_return_dups_suppressed += dups;

                for (idx, cls) in &flagged {
                    let v = &unit.views[*idx];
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
                            confirmed_hash: Some(hash),
                            classifier_version: CLASSIFIER_VERSION,
                        },
                    )?;
                    ctx.report.record_flags(cls.flags_bits);
                }

                ctx.rolling.push(unit.block.median_fee_rate);
            }
        }
        tx.commit()?;
    }

    batch.clear();
    Ok(())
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
        return run_verify_parity(&rpc, args.blocks_dir.as_deref()).await;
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

    let db_max = db::max_height(&conn)?.ok_or("DB has no blocks")?;
    let from = args.from_height;
    let to = args.to_height.unwrap_or(db_max).min(db_max);
    if from > to {
        return Err(format!("invalid range: {from} > {to}").into());
    }

    let before = if args.mode == Mode::DryRun {
        Some(snapshot_range(&conn, from, to))
    } else {
        None
    };

    let prices = PriceTable::load(&conn)?;
    let mut rolling =
        RollingFeeWindow::new(FEE_BASELINE_WINDOW_BLOCKS as usize);
    // Seed rolling window from the 144 blocks immediately preceding `from`.
    if from > 0 {
        let seed_from = from.saturating_sub(FEE_BASELINE_WINDOW_BLOCKS);
        let mut stmt = conn.prepare(
            "SELECT median_fee_rate FROM blocks WHERE height >= ?1 AND height < ?2 ORDER BY height ASC",
        )?;
        let rows = stmt
            .query_map(params![seed_from as i64, from as i64], |r| {
                r.get::<_, f64>(0)
            })?;
        for r in rows {
            rolling.push(r?);
        }
    }

    let mut peel = PeelTracker::default();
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
        "DB: {} | range: {from}..={to} ({total_blocks} blocks) | target_version={} | blocks_dir={}",
        db_path.display(),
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
        prices: &prices,
        rolling: &mut rolling,
        peel: &mut peel,
        report: &mut report,
    };

    if let Some(ref dir) = args.blocks_dir {
        // Load canonical (hash -> height) for the target range from SQLite.
        let mut canonical_hashes: HashMap<[u8; 32], u64> =
            HashMap::with_capacity(total_blocks as usize);
        let mut height_to_hash: HashMap<u64, String> =
            HashMap::with_capacity(total_blocks as usize);
        {
            let mut stmt = flush_ctx.conn.prepare(
                "SELECT height, hash FROM blocks WHERE height >= ?1 AND height <= ?2",
            )?;
            let rows = stmt
                .query_map(params![from as i64, to as i64], |r| {
                    Ok((r.get::<_, i64>(0)? as u64, r.get::<_, String>(1)?))
                })?;
            for row in rows {
                let (h, hash_hex) = row?;
                if let Some(raw) = display_hash_to_internal(&hash_hex) {
                    canonical_hashes.insert(raw, h);
                }
                height_to_hash.insert(h, hash_hex);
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
        let mut missing_undo_heights: Vec<u64> = Vec::new();
        let mut next_height = from;
        let mut batch: Vec<ParsedUnit> = Vec::with_capacity(args.batch_size);
        let mut flushed_total = 0u64;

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
                if h > 0 && undo.is_none() {
                    missing_undo_heights.push(h);
                    continue;
                }
                let (block, ext, views) =
                    parse_native_block(&raw_blk, h, undo.as_ref());
                reorder_buf.insert(h, ParsedUnit { block, ext, views });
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
                        "  progress: {flushed_total}/{total_blocks} (h={} | file {}/{}) | {:.1} blk/s | ETA {:.0}s | notable={} | buf={}",
                        next_height - 1,
                        file_idx + 1,
                        files.len(),
                        rate,
                        rem,
                        flush_ctx.report.notable_total,
                        reorder_buf.len()
                    );
                }
            }
        }

        // Fallback to RPC `getblock(..., 3)` for any remaining heights (e.g.
        // last few tip blocks whose `rev*.dat` wasn't flushed yet, or gaps).
        let mut rpc_fallbacks = 0u64;
        while next_height <= to {
            if let Some(unit) = reorder_buf.remove(&next_height) {
                batch.push(unit);
            } else {
                let hash = match height_to_hash.get(&next_height) {
                    Some(h) => h.clone(),
                    None => rpc.get_block_hash_fresh(next_height).await?,
                };
                let v3 = rpc.get_block_v3(&hash).await?;
                let (block, ext) = BitcoinRpc::parse_block_and_extended(&v3);
                let (_, _, _, _, views) = parse_block_v3(&v3)
                    .ok_or("malformed v3 block in RPC fallback")?;
                batch.push(ParsedUnit { block, ext, views });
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
            "Disk stream complete: {flushed_total} blocks ({rpc_fallbacks} via RPC fallback, {} missing-undo notices) in {:.1}s",
            missing_undo_heights.len(),
            started.elapsed().as_secs_f64()
        );
    } else {
        // Pure RPC `getblock(..., 3)` path (ascending `from..=to`, good for
        // small dry-runs without mounting `blocks/`).
        let mut batch: Vec<ParsedUnit> = Vec::with_capacity(args.batch_size);
        let mut done = 0u64;
        for h in from..=to {
            let hash = rpc.get_block_hash_fresh(h).await?;
            let v3 = rpc.get_block_v3(&hash).await?;
            let (block, ext) = BitcoinRpc::parse_block_and_extended(&v3);
            let (_, _, _, _, views) =
                parse_block_v3(&v3).ok_or("malformed v3 block")?;
            batch.push(ParsedUnit { block, ext, views });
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
            "  Lookout v2 notable   : {} txs (whale={}, fee={}, consol={}, fan_out={}, inscr={}, round={}, op_ret={}, dups_suppressed={})",
            report.notable_total,
            report.by_flag[0],
            report.by_flag[1],
            report.by_flag[2],
            report.by_flag[3],
            report.by_flag[4],
            report.by_flag[5],
            report.by_flag[6],
            report.op_return_dups_suppressed,
        );
    }

    let stock = db::query_pq_live_stock(&conn, None)?;
    println!(
        "\n=== block_extended_stats Live UTXO Stock ({} rows, max_h={}) ===",
        stock.row_count, stock.max_height
    );
    println!(
        "  P2PK         : {:10} UTXOs | {:14.8} BTC",
        stock.p2pk_count,
        stock.p2pk_value as f64 / 1e8
    );
    println!(
        "  P2TR         : {:10} UTXOs | {:14.8} BTC",
        stock.p2tr_count,
        stock.p2tr_value as f64 / 1e8
    );
    println!(
        "  BareMultisig : {:10} UTXOs | {:14.8} BTC",
        stock.multisig_count,
        stock.multisig_value as f64 / 1e8
    );
    println!(
        "  P2PKH        : {:10} UTXOs | {:14.8} BTC",
        stock.p2pkh_count,
        stock.p2pkh_value as f64 / 1e8
    );
    println!(
        "  P2SH         : {:10} UTXOs | {:14.8} BTC",
        stock.p2sh_count,
        stock.p2sh_value as f64 / 1e8
    );
    println!(
        "  P2WPKH       : {:10} UTXOs | {:14.8} BTC",
        stock.p2wpkh_count,
        stock.p2wpkh_value as f64 / 1e8
    );
    println!(
        "  P2WSH        : {:10} UTXOs | {:14.8} BTC",
        stock.p2wsh_count,
        stock.p2wsh_value as f64 / 1e8
    );
    println!(
        "  P2A          : {:10} UTXOs | {:14.8} BTC",
        stock.p2a_count,
        stock.p2a_value as f64 / 1e8
    );
    println!(
        "  Other        : {:10} UTXOs | {:14.8} BTC",
        stock.other_count,
        stock.other_value as f64 / 1e8
    );

    Ok(())
}
