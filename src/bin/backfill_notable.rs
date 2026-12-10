//! Lookout v2 maintenance CLI:
//!
//! 1. `--seed-prices` — seed & gap-audit `daily_prices` from blockchain.info
//! 2. `--calibrate`   — read-only 50-block stratified calibration across 2009-2026
//!    (zero DB writes; prints every flagged tx summary & per-category breakdown)
//! 3. `--backfill`    — Stage 5 descending 10,000-block chronological-chunk
//!    historical backfill (`getblock(..., 3)` with 144-block PeelTracker warmup)
//!    (resumable via `notable_backfill_state`; pass `--dry-run` to preview)
//!
//! 4. `--backfill-templates` — targeted historical structural script
//!    fingerprinting across all `quantum_safe` + `tapscript_vm` rows (~5k txs,
//!    ~3-5s; pass `--dry-run` to preview distinct template count without writes)
//!
//! Usage:
//!   cargo run --bin backfill_notable --features ssr -- --calibrate
//!   cargo run --bin backfill_notable --features ssr -- --seed-prices
//!   cargo run --bin backfill_notable --features ssr -- --backfill [--dry-run] [--concurrency 6]
//!   cargo run --bin backfill_notable --features ssr -- --backfill-templates [--dry-run]

use we_hodl_btc::stats::config::StatsConfig;
use we_hodl_btc::stats::daily_prices::{self, PriceTable};
use we_hodl_btc::stats::db;
use we_hodl_btc::stats::notable::PeelTracker;
use we_hodl_btc::stats::notable_ingest::{
    self, classify_block_views, effective_fee_baseline, parse_block_v3,
    BackfillReport, BACKFILL_CHUNK_SIZE, FEE_BASELINE_WINDOW_BLOCKS,
};
use we_hodl_btc::stats::rpc::BitcoinRpc;
use we_hodl_btc::stats::script_templates;

/// Stratified 48-block calibration heights spanning every Bitcoin era
/// (2009 genesis/early, 2010 Pizza, 2011-2013 Mt. Gox / 0.01 BTC fees,
/// 2015 stress test, Dec 2017 peak fees, 2019 VeriBlock peak, 2021 Taproot,
/// 2023-2024 Ordinals/Runes/blunders, 2025-2026 modern mainnet).
const CALIBRATION_HEIGHTS: &[u64] = &[
    // 2009-2010 pre-market & Pizza
    170, 57_043, 70_000, 91_842,
    // 2011-2013 early fixed-fee / Mt. Gox / SatoshiDice
    120_000, 140_000, 175_000, 195_000, 230_000, 260_000,
    // 2014-2016 early OP_RETURN & 2015 stress test
    300_000, 350_000, 364_800, 365_000, 400_000, 420_000,
    // 2017-2018 peak fee bull market
    460_000, 481_824, 500_000, 501_000, 530_000,
    // 2019-2020 VeriBlock peak & recovery
    570_000, 575_000, 580_000, 620_000, 650_000,
    // 2021-2022 Taproot activation & cycle
    680_000, 709_632, 720_000, 750_000, 767_430,
    // 2023-2024 Ordinals, BRC-20, Runes halving, fee blunders
    774_628, 790_000, 807_057, 818_087, 840_000, 840_001, 850_000,
    // 2025-2026 modern mainnet (including #978,456 Grind-PQ P2WSH tx aa73b481...)
    880_000, 900_000, 920_000, 940_000, 950_000, 960_000, 970_000, 975_000,
    978_456,
];

#[tokio::main]
async fn main() {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "info".into()),
        )
        .init();

    let args: Vec<String> = std::env::args().collect();
    let do_seed_prices = args.iter().any(|a| a == "--seed-prices");
    let do_calibrate = args.iter().any(|a| a == "--calibrate");
    let do_backfill = args.iter().any(|a| a == "--backfill");
    let do_backfill_templates =
        args.iter().any(|a| a == "--backfill-templates");
    let dry_run = args.iter().any(|a| a == "--dry-run");
    let concurrency = args
        .windows(2)
        .find(|w| w[0] == "--concurrency")
        .and_then(|w| w[1].parse::<usize>().ok())
        .unwrap_or(6);

    if !do_seed_prices
        && !do_calibrate
        && !do_backfill
        && !do_backfill_templates
    {
        eprintln!(
            "Usage: backfill_notable [--seed-prices] [--calibrate] [--backfill [--dry-run] [--concurrency N]] [--backfill-templates [--dry-run]]"
        );
        std::process::exit(1);
    }

    let config = StatsConfig::load().unwrap_or_else(|| {
        eprintln!("BITCOIN_STATS_RPC_URL is not set.");
        std::process::exit(1);
    });
    let rpc =
        BitcoinRpc::new(config.rpc_url, config.rpc_user, config.rpc_password);
    let conn = db::open(&config.db_path).expect("failed to open database");

    if do_seed_prices {
        let audit = daily_prices::seed_daily_prices(&rpc, &conn)
            .await
            .expect("failed to seed daily_prices");
        println!(
            "daily_prices seeded: rows={} range={:?}..={:?} internal_gaps={}",
            audit.row_count,
            audit.min_date,
            audit.max_date,
            audit.internal_gap_days
        );
    }

    if do_calibrate {
        let prices =
            PriceTable::load(&conn).expect("failed to load daily_prices");
        if prices.is_empty() {
            eprintln!("Warning: daily_prices is empty — run with --seed-prices first for accurate USD calibration.");
        }
        let mut report = BackfillReport::default();
        let mut tracker = PeelTracker::with_default_capacity();
        println!(
            "Running read-only Lookout v3 calibration across {} stratified blocks...",
            CALIBRATION_HEIGHTS.len()
        );
        for &h in CALIBRATION_HEIGHTS {
            let hash = match rpc.get_block_hash(h).await {
                Ok(bh) => bh,
                Err(e) => {
                    eprintln!("  skip h={h}: getblockhash error: {e}");
                    continue;
                }
            };
            let json = match rpc.get_block_v3(&hash).await {
                Ok(v) => v,
                Err(e) => {
                    eprintln!("  skip h={h}: getblock(v3) error: {e}");
                    continue;
                }
            };
            let Some((bh, _hash, ts, block_med, views)) = parse_block_v3(&json)
            else {
                continue;
            };
            let rolling_med = db::query_rolling_median_fee_rate(
                &conn,
                bh,
                FEE_BASELINE_WINDOW_BLOCKS,
            )
            .unwrap_or(0.0);
            let eff_base =
                effective_fee_baseline(rolling_med, block_med, views.len());
            let price = prices.price_at(ts);
            let (flagged, dups) =
                classify_block_views(&views, bh, price, eff_base, &mut tracker);
            report.blocks_processed += 1;
            report.txs_scanned += views.len() as u64;
            report.op_return_dups_suppressed += dups;
            for (idx, cls) in &flagged {
                report.record_flags(cls.flags_bits);
                let v = &views[*idx];
                println!(
                    "  h={bh:7} [{:<17} flags=0x{:06x}] {} eff={:.2}BTC(${:.0}) raw={:.2}BTC fee={}s({:.0}s/vB base={:.1}) {}in/{}out age={}b ns={:?} inscr={}B msg={:?} meta={:?}",
                    cls.primary_type.unwrap_or(""),
                    cls.flags_bits,
                    &v.txid[..12],
                    cls.effective_value as f64 / 1e8,
                    cls.effective_value_usd,
                    v.value as f64 / 1e8,
                    v.fee.unwrap_or(0),
                    if v.vsize > 0 { v.fee.unwrap_or(0) as f64 / v.vsize as f64 } else { 0.0 },
                    eff_base,
                    v.input_count,
                    v.output_count,
                    cls.coin_age_blocks,
                    cls.nonstandard_reason.as_deref(),
                    v.max_inscription_bytes,
                    v.op_return_text
                        .as_deref()
                        .map(|s| s.chars().take(60).collect::<String>()),
                    cls.detail_meta.as_deref(),
                );
            }
        }
        println!(
            "\nCALIBRATION SUMMARY: blocks={} txs={} notable={} dup_op_ret_suppressed={}",
            report.blocks_processed,
            report.txs_scanned,
            report.notable_total,
            report.op_return_dups_suppressed
        );
        println!(
            "  whale={} fee_outlier={} consolidation={} fan_out={} large_inscription={} op_return_msg={} dormant_coin={} non_standard={} quantum_safe={} tapscript_vm={}",
            report.by_flag[0],
            report.by_flag[1],
            report.by_flag[2],
            report.by_flag[3],
            report.by_flag[4],
            report.by_flag[5],
            report.by_flag[6],
            report.by_flag[7],
            report.by_flag[8],
            report.by_flag[9],
        );
    }

    if do_backfill {
        let prices =
            PriceTable::load(&conn).expect("failed to load daily_prices");
        if prices.is_empty() {
            eprintln!("Refusing to backfill with empty daily_prices. Run --seed-prices first.");
            std::process::exit(1);
        }
        let info = rpc
            .get_blockchain_info_fresh()
            .await
            .expect("failed to query tip");
        let report = notable_ingest::run_chunked_backfill(
            &rpc,
            &conn,
            &prices,
            info.blocks,
            BACKFILL_CHUNK_SIZE,
            concurrency,
            dry_run,
        )
        .await
        .expect("chunked backfill failed");
        println!(
            "BACKFILL COMPLETE (dry_run={dry_run}): blocks={} txs={} notable={} dup_op_ret_suppressed={}",
            report.blocks_processed,
            report.txs_scanned,
            report.notable_total,
            report.op_return_dups_suppressed
        );
    }

    if do_backfill_templates {
        let pool =
            db::open_pool(&config.db_path, 4).expect("failed to open DB pool");
        let report =
            script_templates::run_template_backfill(&rpc, &pool, None, dry_run)
                .await
                .expect("template backfill failed");
        println!(
            "TEMPLATE BACKFILL COMPLETE (dry_run={dry_run}): candidates={} fetched={} fingerprinted={} distinct_templates={} rpc_errors={} elapsed={}ms",
            report.candidates_found,
            report.fetched_ok,
            report.fingerprinted_txs,
            report.distinct_templates,
            report.rpc_errors,
            report.elapsed_ms,
        );
        if !dry_run {
            let conn = pool.get().expect("DB pool");
            let templates =
                db::load_all_script_templates(&conn).unwrap_or_default();
            for t in templates.iter().take(40) {
                let skel_preview: String =
                    t.skeleton_summary.chars().take(72).collect();
                println!(
                    "  #{} {:<21} {:<9} {:>6}B {:>5}ops seen={:<5} conf={:<5} first=#{} {}",
                    &t.template_hash[..t.template_hash.len().min(8)],
                    t.family,
                    t.context,
                    t.script_bytes,
                    t.op_count,
                    t.seen_count,
                    t.confirmed_count,
                    t.first_seen_height
                        .map(|h| h.to_string())
                        .unwrap_or_else(|| "mempool".into()),
                    skel_preview,
                );
            }
        }
    }
}
