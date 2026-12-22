//! Stats module initialization and background task spawning.
//!
//! ## Initialization Flow
//!
//! 1. Load config from environment variables (returns None if dormant)
//! 2. Create RPC client and open SQLite connection pool (16 connections, WAL mode)
//! 3. Run forward ingestion to catch up from max_height+1 to chain tip
//! 4. Build shared state with all caches initialized to None
//! 5. Build Axum router with all API endpoints
//!
//! ## Background Tasks (spawned after server starts listening)
//!
//! - **UTXO refresh**: calls `gettxoutsetinfo` every 10 minutes (slow RPC, 60-300s)
//! - **Block poller**: checks for new blocks every 15 seconds via `getblockchaininfo`
//! - **Extras backfill**: re-fetches blocks with outdated backfill_version
//! - **Backward backfill**: fills historical blocks from min_height down to genesis
//! - **Mempool seed**: loads current mempool via `getrawmempool` on startup
//! - **Mempool reconcile**: every 60s, syncs mempool_txs to the node in both
//!   directions, so the heartbeat brick count tracks the real mempool rather
//!   than drifting above or below it. Prunes rows for txs no longer in the
//!   mempool from the cheap txid list; backfills txs the ZMQ `rawtx` feed
//!   missed via a verbose fetch, gated on the table having drifted below the
//!   node
//! - **ZMQ subscriber**: real-time tx and block notifications (if configured)
//! - **Mempool pruner**: deletes old mempool_txs entries daily

use axum::routing::get;
use axum::Router;
use std::sync::Arc;
use tokio::sync::broadcast;

use super::api::{self, StatsState};
use super::config::StatsConfig;
use super::db;
use super::heartbeat_sync::TxMetadataHydration;
use super::ingest;
use super::rpc::{BitcoinRpc, VerboseMempoolEntry};
use super::zmq_subscriber;

/// How long a fetched BTC/USD price stays usable.
///
/// Paired with [`PRICE_REFRESH_INTERVAL`], and the pairing is the point:
/// `PRICE_REFRESH_INTERVAL` must be strictly less than this, or the cache is
/// empty for the difference on every cycle. Named constants rather than two
/// literals sixty lines apart, because that is how they drifted: a 90s refresh
/// against a 60s TTL left a guaranteed 30s hole per cycle in which whale
/// detection read no price and silently flagged nothing. Asserted in the tests
/// below.
const PRICE_CACHE_TTL: std::time::Duration = std::time::Duration::from_secs(60);

/// How often the background task re-fetches the price. Must stay under
/// [`PRICE_CACHE_TTL`]; the gap between them is the slack for a failed fetch.
const PRICE_REFRESH_INTERVAL: std::time::Duration =
    std::time::Duration::from_secs(45);

/// Initialize the stats module. Returns `None` if `BITCOIN_STATS_RPC_URL` is not set
/// (dormant mode). Otherwise returns
/// (shared_state, router, zmq_tx_url, zmq_block_url, zmq_sequence_url).
/// How long the backfill sweep waits before starting, so a cold start's
/// mempool seed and ZMQ backlog finish first. See the spawn site for why.
const SWEEP_START_DELAY: std::time::Duration =
    std::time::Duration::from_secs(180);

pub async fn init() -> Option<(
    Arc<StatsState>,
    Router,
    Option<String>,
    Option<String>,
    Option<String>,
)> {
    let config = StatsConfig::load()?;

    tracing::info!("Stats module: connecting to {}", config.rpc_url);

    let rpc =
        BitcoinRpc::new(config.rpc_url, config.rpc_user, config.rpc_password);

    // Open connection pool (16 connections: API readers + background ingestion tasks)
    // 10 connections on a 2-vCPU droplet (10 x 16 MiB SQLite page cache = 160 MiB
    // ceiling instead of 256 MiB at 16 connections) keeps headroom for Heartbeat.
    let pool = db::open_pool(&config.db_path, 10)
        .expect("Failed to open stats database pool");

    // Forward ingestion (catch up to tip) using a pooled connection
    {
        let conn = pool
            .get()
            .expect("Failed to get DB connection for ingestion");
        if let Err(e) =
            ingest::run(&rpc, &conn, config.initial_ingest_count).await
        {
            tracing::error!("Stats forward ingestion failed: {e}");
        }
        // Build pre-computed daily aggregates table if empty (first run)
        if let Err(e) = db::rebuild_all_daily_blocks(&conn) {
            tracing::warn!("Failed to build daily_blocks: {e}");
        }
        // Health probe. A non-zero result means the rollup has fallen behind
        // and every range above 5,000 blocks is rendering incomplete data.
        // Repair with `cargo run --bin rebuild_daily_blocks --features ssr`.
        match db::daily_blocks_missing_days(&conn) {
            Ok(0) => {}
            Ok(n) => tracing::warn!(
                "daily_blocks is missing {n} day(s) present in blocks; daily-mode charts are incomplete. Run the rebuild_daily_blocks bin to repair."
            ),
            Err(e) => tracing::warn!("daily_blocks probe failed: {e}"),
        }
    }

    // Broadcast channel for heartbeat events (ZMQ → SSE). 4096 buffer handles bursts.
    let (heartbeat_tx, _) = broadcast::channel(16);

    // Every cache built through StatsStateBuilder is auto-registered
    // with the invalidation registry under each provided tag. Adding
    // a new cache is one line; the wiring cannot be forgotten.
    use super::cache::CacheTag;
    use super::types;
    use std::time::Duration;
    let mut cb = super::api::StatsStateBuilder::new();
    let price_cache =
        cb.cache::<(), super::rpc::PriceInfo>("price", PRICE_CACHE_TTL, &[]);
    let utxo_count = cb.cache::<(), u64>("utxo_count", Duration::MAX, &[]);
    let stats_summary_cache = cb.cache::<(), types::StatsSummary>(
        "stats_summary",
        Duration::from_secs(60),
        &[CacheTag::OnNewBlock],
    );
    let daily_cache = cb.cache::<(u64, u64), Vec<types::DailyAggregate>>(
        "daily_aggregates",
        Duration::from_secs(120),
        &[CacheTag::OnNewBlock],
    );
    // One entry per height by design (immutable data, no TTL). Worst case at
    // full chain is ~1M entries of two u64s, about 24MB, which the existing
    // doc comment already accounts for. Explicitly capped so it cannot exceed
    // that even if something starts probing arbitrary heights.
    let block_ts_cache = cb.cache_with_capacity::<u64, u64>(
        "block_timestamps",
        Duration::MAX,
        &[],
        Some(1_100_000),
    );
    let signaling_blocks_cache =
        cb.cache::<String, (Vec<types::SignalingBlock>, types::PeriodStats)>(
            "signaling_blocks",
            Duration::from_secs(60),
            &[],
        );
    let signaling_periods_cache = cb
        .cache::<String, Vec<super::db::SignalingPeriod>>(
            "signaling_periods",
            Duration::from_secs(1800),
            &[CacheTag::OnNewBlock],
        );
    let price_history_cache = cb.cache::<(), Vec<types::PricePoint>>(
        "price_history",
        Duration::from_secs(3600),
        &[],
    );
    let range_summary_cache = cb.cache::<(u64, u64), types::RangeSummary>(
        "range_summary",
        Duration::from_secs(3600),
        &[CacheTag::OnNewBlock],
    );
    // Same shape as the other range-keyed caches. `OnNewBlock` because a new
    // block adds an interval to the newest bucket.
    let time_histogram_cache = cb
        .cache::<(u64, u64), Vec<types::HistogramBucket>>(
            "time_histogram",
            Duration::from_secs(1800),
            &[CacheTag::OnNewBlock],
        );
    let fullness_histogram_cache = cb
        .cache::<(u64, u64), Vec<types::HistogramBucket>>(
            "fullness_histogram",
            Duration::from_secs(1800),
            &[CacheTag::OnNewBlock],
        );
    let extremes_cache = cb.cache::<(u64, u64), types::ExtremesData>(
        "extremes",
        Duration::from_secs(3600),
        &[CacheTag::OnNewBlock],
    );
    let notable_stats_cache = cb.cache::<u64, types::NotableStatsInfo>(
        "notable_stats",
        Duration::from_secs(3600),
        &[CacheTag::OnNewBlock],
    );
    let mining_price_cache = cb.cache::<(u64, u64), types::MiningPriceSummary>(
        "mining_price",
        Duration::from_secs(3600),
        &[CacheTag::OnNewBlock, CacheTag::OnPriceRefresh],
    );
    let daily_price_table_cache = cb
        .cache_with_capacity::<(), super::daily_prices::PriceTable>(
            "daily_price_table",
            Duration::from_secs(3600),
            &[CacheTag::OnPriceRefresh],
            Some(2),
        );
    let tx_detail_cache = cb.cache_with_capacity::<String, serde_json::Value>(
        "tx_detail",
        Duration::from_secs(600),
        &[CacheTag::OnNewBlock],
        Some(256),
    );
    let tx_not_found_cache = cb.cache_with_capacity::<String, ()>(
        "tx_not_found",
        Duration::from_secs(30),
        &[CacheTag::OnNewBlock],
        Some(4_096),
    );
    let extended_series_cache = cb
        .cache::<(u64, u64, bool), types::ExtendedSeriesData>(
            "extended_series",
            Duration::from_secs(600),
            &[CacheTag::OnNewBlock],
        );
    let merged_mining_cache = cb
        .cache::<(u64, u64, bool), types::MergedMiningSeriesData>(
            "merged_mining",
            Duration::from_secs(600),
            &[CacheTag::OnNewBlock],
        );
    let horizon_bit_scan_cache = cb
        .cache_with_capacity::<(), types::HorizonBitScan>(
            "horizon_bit_scan",
            Duration::from_secs(300),
            &[CacheTag::OnNewBlock],
            Some(2),
        );
    // All 8 historical soft-fork activation curves cover finalized heights
    // <= #965,663 (immutable history), so do not evict on every new block.
    let horizon_history_cache = cb
        .cache_with_capacity::<(), Vec<types::HorizonActivationCurve>>(
            "horizon_history",
            Duration::from_secs(86_400),
            &[],
            Some(2),
        );
    let readings_snapshot_cache = cb
        .cache_with_capacity::<(), types::ReadingsSnapshot>(
            "readings_snapshot",
            Duration::from_secs(30),
            &[CacheTag::OnNewBlock],
            Some(2),
        );
    let on_this_day_cache = cb
        .cache_with_capacity::<(u32, u32), types::OnThisDayData>(
            "on_this_day",
            Duration::from_secs(1800),
            &[CacheTag::OnNewBlock],
            Some(366),
        );
    let miner_dominance_cache = cb
        .cache::<(bool, u64, u64), Vec<types::MinerShare>>(
            "miner_dominance",
            Duration::from_secs(1800),
            &[CacheTag::OnNewBlock],
        );
    let empty_blocks_monthly_cache = cb
        .cache::<(u64, u64), Vec<types::HistogramBucket>>(
            "empty_blocks_monthly",
            Duration::from_secs(1800),
            &[CacheTag::OnNewBlock],
        );
    let empty_blocks_by_pool_cache = cb
        .cache::<(u64, u64), Vec<types::HistogramBucket>>(
            "empty_blocks_by_pool",
            Duration::from_secs(1800),
            &[CacheTag::OnNewBlock],
        );
    let fee_baseline_cache = cb.cache_with_capacity::<(), (f64, Option<u64>)>(
        "fee_baseline",
        Duration::from_secs(300),
        &[CacheTag::OnNewBlock],
        Some(2),
    );
    let quantum_safe_count_cache = cb.cache_with_capacity::<(), u64>(
        "quantum_safe_count",
        Duration::from_secs(300),
        &[CacheTag::OnNewBlock],
        Some(2),
    );
    let cumulative_size_cache = cb.cache_with_capacity::<(bool, u64), u64>(
        "cumulative_size",
        Duration::from_secs(3600),
        &[CacheTag::OnNewBlock],
        Some(256),
    );

    let template_registry = Arc::new(std::sync::RwLock::new(
        pool.get()
            .map(|conn| {
                super::script_templates::TemplateRegistry::load_from_conn(&conn)
            })
            .unwrap_or_default(),
    ));
    let novel_script_notifier =
        Arc::new(super::script_templates::NovelScriptNotifier::from_env());

    let state = Arc::new(StatsState {
        db: pool,
        rpc,
        cache_registry: cb.into_registry(),
        price_cache,
        utxo_count,
        stats_summary_cache,
        daily_cache,
        block_ts_cache,
        signaling_blocks_cache,
        signaling_periods_cache,
        price_history_cache,
        range_summary_cache,
        extremes_cache,
        notable_stats_cache,
        mining_price_cache,
        daily_price_table_cache,
        tx_detail_cache,
        tx_not_found_cache,
        interactive_rpc_sem: Arc::new(tokio::sync::Semaphore::new(4)),
        extended_series_cache,
        merged_mining_cache,
        horizon_bit_scan_cache,
        horizon_history_cache,
        readings_snapshot_cache,
        on_this_day_cache,
        miner_dominance_cache,
        empty_blocks_monthly_cache,
        empty_blocks_by_pool_cache,
        quantum_safe_count_cache,
        fee_baseline_cache,
        cumulative_size_cache,
        time_histogram_cache,
        fullness_histogram_cache,
        heartbeat_tx,
        heartbeat_store: Arc::new(super::heartbeat_state::HeartbeatStore::new()),
        heartbeat_blocks: Default::default(),
        peel_tracker: Arc::new(std::sync::Mutex::new(
            super::notable::PeelTracker::with_default_capacity(),
        )),
        fee_outlier_rbf_guard: Arc::new(std::sync::Mutex::new(
            std::collections::HashMap::new(),
        )),
        rbf_tracker: Arc::new(std::sync::Mutex::new(
            super::notable::RbfTracker::default(),
        )),
        template_registry,
        novel_script_notifier,
        block_ingest_notify: Arc::new(tokio::sync::Notify::new()),
        sse_connections: std::sync::atomic::AtomicUsize::new(0),
        sse_connections_peak: std::sync::atomic::AtomicUsize::new(0),
        sse_connections_total: std::sync::atomic::AtomicU64::new(0),
        sse_rejections_total: std::sync::atomic::AtomicU64::new(0),
        db_path: config.db_path.clone(),
        started_at: std::time::Instant::now(),
        shutdown_tx: tokio::sync::watch::channel(false).0,
        logbook_all_warm_state: std::sync::atomic::AtomicU8::new(0),
    });

    let router = build_api_router(Arc::clone(&state));
    Some((
        state,
        router,
        config.zmq_tx_url,
        config.zmq_block_url,
        config.zmq_sequence_url,
    ))
}

/// Assemble the stats API router. Extracted from [`init`] so integration
/// tests can build an identical router (same routes, same handlers) around
/// a test-owned `StatsState` with a tempfile DB and stub RPC. Keeping the
/// route list in exactly one place prevents the "tests passed, prod broke"
/// regression class where a new route is wired in prod but forgotten in
/// test setup.
pub(crate) fn build_api_router(state: Arc<StatsState>) -> Router {
    Router::new()
        .route("/health", get(api::get_health))
        .route("/blocks", get(api::get_blocks))
        .route("/blocks/{height}", get(api::get_block_detail))
        .route("/stats", get(api::get_stats))
        .route("/cache-stats", get(api::get_cache_stats))
        .route("/live", get(api::get_live))
        .route("/op-returns", get(api::get_op_returns))
        .route("/aggregates/daily", get(api::get_daily_aggregates))
        .route("/signaling", get(api::get_signaling))
        .route("/signaling/periods", get(api::get_signaling_periods))
        .route("/heartbeat/snapshot", get(api::get_heartbeat_snapshot))
        .route("/heartbeat/v2", get(api::get_heartbeat_v2_sse))
        .route("/heartbeat/tx/{txid}", get(api::get_heartbeat_tx_lookup))
        .route(
            "/heartbeat/block/{query}",
            get(api::get_heartbeat_block_window),
        )
        .route("/heartbeat/blocks", get(api::get_heartbeat_block_range))
        .route("/tx/{txid}", get(api::get_tx_detail))
        .route("/tx/{txid}/script", get(api::get_tx_script_page))
        .route("/tx/{txid}/io", get(api::get_tx_io_page))
        .route("/tx/{txid}/stack", get(api::get_tx_stack_page))
        .route("/og/chart/{file}", get(super::og::get_og_chart_card))
        .route("/og/block/{file}", get(super::og::get_og_block_card))
        .route("/og/almanac/{file}", get(super::og::get_og_almanac_card))
        .route("/og/page/{file}", get(super::og::get_og_page_card))
        .route("/og/{file}", get(super::og::get_og_network_card))
        .layer(axum::extract::DefaultBodyLimit::max(64 * 1024))
        .with_state(state)
}

/// Coalesced background warmer for the three Logbook `ALL` caches
/// (`extremes_cache`, `range_summary_cache`, `mining_price_cache`) under
/// [`super::api::ALL_RANGE_CACHE_KEY`].
///
/// Uses a per-`StatsState` 3-state `AtomicU8` (`IDLE=0`, `RUNNING=1`,
/// `RERUN=2`) so back-to-back blocks coalesce with zero lost wakeups and no
/// process-global state leaks across test instances. Each cache write is
/// generation-checked via `insert_if_generation`, preventing a pre-invalidation
/// snapshot from overwriting a freshly invalidated cache.
fn spawn_all_logbook_cache_warm(state: Arc<StatsState>) {
    use std::sync::atomic::Ordering;

    const IDLE: u8 = 0;
    const RUNNING: u8 = 1;
    const RERUN: u8 = 2;

    loop {
        match state.logbook_all_warm_state.load(Ordering::Acquire) {
            IDLE => {
                if state
                    .logbook_all_warm_state
                    .compare_exchange(
                        IDLE,
                        RUNNING,
                        Ordering::AcqRel,
                        Ordering::Acquire,
                    )
                    .is_ok()
                {
                    break;
                }
            }
            RUNNING => {
                if state
                    .logbook_all_warm_state
                    .compare_exchange(
                        RUNNING,
                        RERUN,
                        Ordering::AcqRel,
                        Ordering::Acquire,
                    )
                    .is_ok()
                {
                    return;
                }
            }
            _ => return,
        }
    }

    // Panic-safe fallback: only resets to IDLE on abnormal unwind. Normal exit
    // transitions RUNNING -> IDLE atomically before disarming this guard.
    struct PanicResetGuard {
        state: Arc<StatsState>,
        armed: bool,
    }
    impl Drop for PanicResetGuard {
        fn drop(&mut self) {
            if self.armed {
                self.state
                    .logbook_all_warm_state
                    .store(IDLE, Ordering::Release);
            }
        }
    }

    tokio::spawn(async move {
        let mut guard = PanicResetGuard {
            state: Arc::clone(&state),
            armed: true,
        };
        loop {
            // Snapshot every cache generation BEFORE the blocking DB scans so
            // any concurrent `OnNewBlock` or `OnPriceRefresh` invalidation
            // prevents installing a superseded snapshot.
            let ext_gen = state.extremes_cache.generation();
            let sum_gen = state.range_summary_cache.generation();
            let mp_gen = state.mining_price_cache.generation();
            let md_gen = state.miner_dominance_cache.generation();
            let cs_gen = state.cumulative_size_cache.generation();
            let sp_gen = state.signaling_periods_cache.generation();
            let th_gen = state.time_histogram_cache.generation();
            let fh_gen = state.fullness_histogram_cache.generation();
            let hh_gen = state.horizon_history_cache.generation();
            let notable_gen = state.notable_stats_cache.generation();
            let price_gen = state.daily_price_table_cache.generation();
            let cached_prices = state.daily_price_table_cache.get(&());
            let loaded_fresh_prices = cached_prices.is_none();
            let need_horizon_history =
                state.horizon_history_cache.get(&()).is_none();

            // Stage 1: Fast Observatory caches (Charts cumulative size, Horizon,
            // Logbook ALL, Mining ALL, Histograms ALL) — installed immediately
            // before starting the longer Lookout ALL scan.
            let db = state.db.clone();
            let stage1 = tokio::task::spawn_blocking(move || {
                let conn = db.get().ok()?;
                let tip_ts =
                    db::latest_block_timestamp(&conn).ok().flatten()?;
                if tip_ts == 0 {
                    return None;
                }
                let (k_from, k_to) = super::api::ALL_RANGE_CACHE_KEY;
                // Default 1Y chart offset (52,560 blocks = 1Y, snapped to UTC midnight).
                let one_yr_day_ts = (tip_ts
                    .saturating_sub(52_560u64.saturating_mul(600))
                    / 86_400)
                    * 86_400;
                let cum_total =
                    db::query_cumulative_size_before_ts(&conn, 4_000_000_000)
                        .ok();
                let cum_1y = if one_yr_day_ts > 0 {
                    db::query_cumulative_size_before_ts(&conn, one_yr_day_ts)
                        .ok()
                        .map(|bytes| (one_yr_day_ts, bytes))
                } else {
                    None
                };
                let horizon_hist = if need_horizon_history {
                    db::query_horizon_activation_curves(&conn).ok()
                } else {
                    None
                };
                let locktime_periods =
                    db::query_signaling_periods_locktime(&conn).ok();
                let extremes =
                    db::query_extremes_with_heights(&conn, k_from, k_to).ok();
                let summary = db::query_range_summary(&conn, k_from, k_to).ok();
                let miners =
                    db::query_miner_dominance_daily(&conn, k_from, k_to).ok();
                let daily_vols =
                    db::query_daily_output_volumes(&conn, k_from, k_to).ok();
                let time_hist =
                    db::query_block_time_histogram(&conn, k_from, k_to).ok();
                let full_hist =
                    db::query_fullness_histogram(&conn, k_from, k_to).ok();
                let prices = cached_prices.or_else(|| {
                    super::daily_prices::PriceTable::load(&conn).ok()
                });
                let now_ts = chrono::Utc::now().timestamp().max(0) as u64;
                // Only cache `mining_price` when local `daily_prices` is
                // populated so an empty table never poisons `ALL` with `$0`
                // for an hour (leaving `fetch_mining_price_summary` free to
                // fall back to `fetch_price_history`).
                let mining_price = match (
                    miners.as_deref(),
                    daily_vols.as_deref(),
                    prices.as_ref(),
                ) {
                    (Some(m), Some(vols), Some(pt)) if !pt.is_empty() => {
                        Some(super::server_fns::assemble_mining_price_summary(
                            m,
                            vols,
                            pt,
                            &[],
                            0,
                            tip_ts.max(now_ts),
                        ))
                    }
                    _ => None,
                };
                let miner_shares = miners.map(|rows| {
                    let total: u64 = rows.iter().map(|r| r.count).sum();
                    rows.into_iter()
                        .map(|r| super::types::MinerShare {
                            miner: r.miner,
                            count: r.count,
                            percentage: if total > 0 {
                                (r.count as f64 / total as f64 * 100.0 * 100.0)
                                    .round()
                                    / 100.0
                            } else {
                                0.0
                            },
                        })
                        .collect::<Vec<_>>()
                });
                Some((
                    cum_total,
                    cum_1y,
                    horizon_hist,
                    locktime_periods,
                    extremes,
                    summary,
                    mining_price,
                    miner_shares,
                    time_hist,
                    full_hist,
                    prices,
                ))
            })
            .await
            .ok()
            .flatten();

            if let Some((
                cum_total,
                cum_1y,
                horizon_hist,
                locktime_periods,
                extremes,
                summary,
                mining_price,
                miner_shares,
                time_hist,
                full_hist,
                prices,
            )) = stage1
            {
                let key = super::api::ALL_RANGE_CACHE_KEY;
                if let Some(total_bytes) = cum_total {
                    state.cumulative_size_cache.insert_if_generation(
                        (true, 4_000_000_000),
                        total_bytes,
                        cs_gen,
                    );
                }
                if let Some((day_ts, bytes)) = cum_1y {
                    state.cumulative_size_cache.insert_if_generation(
                        (true, day_ts),
                        bytes,
                        cs_gen,
                    );
                }
                if let Some(curves) = horizon_hist {
                    state.horizon_history_cache.insert_if_generation(
                        (),
                        curves,
                        hh_gen,
                    );
                }
                if let Some(periods) = locktime_periods {
                    state.signaling_periods_cache.insert_if_generation(
                        "locktime".to_string(),
                        periods,
                        sp_gen,
                    );
                }
                if let Some(ext) = extremes {
                    state
                        .extremes_cache
                        .insert_if_generation(key, ext, ext_gen);
                }
                if let Some(sum) = summary {
                    state
                        .range_summary_cache
                        .insert_if_generation(key, sum, sum_gen);
                }
                if let Some(mp) = mining_price {
                    state
                        .mining_price_cache
                        .insert_if_generation(key, mp, mp_gen);
                }
                if let Some(shares) = miner_shares {
                    state.miner_dominance_cache.insert_if_generation(
                        (true, key.0, key.1),
                        shares,
                        md_gen,
                    );
                }
                if let Some(buckets) = time_hist {
                    state.time_histogram_cache.insert_if_generation(
                        key,
                        buckets
                            .into_iter()
                            .map(|(label, count)| {
                                super::types::HistogramBucket { label, count }
                            })
                            .collect(),
                        th_gen,
                    );
                }
                if let Some(buckets) = full_hist {
                    state.fullness_histogram_cache.insert_if_generation(
                        key,
                        buckets
                            .into_iter()
                            .map(|(label, count)| {
                                super::types::HistogramBucket { label, count }
                            })
                            .collect(),
                        fh_gen,
                    );
                }
                if loaded_fresh_prices {
                    if let Some(pt) = prices {
                        if !pt.is_empty() {
                            state.daily_price_table_cache.insert_if_generation(
                                (),
                                pt,
                                price_gen,
                            );
                        }
                    }
                }
                tracing::debug!(
                    "Observatory Stage 1 caches warmed (Charts/Logbook/Horizon/Mining)"
                );
            }

            // Stage 2: Lookout ALL aggregate scan (~4.5M rows), run after Stage 1
            // is already live in RAM so Charts/Logbook/Horizon never wait on it.
            let db2 = state.db.clone();
            let notable = tokio::task::spawn_blocking(move || {
                let conn = db2.get().ok()?;
                db::query_notable_stats(&conn, 0).ok()
            })
            .await
            .ok()
            .flatten();
            if let Some(nstats) = notable {
                state.notable_stats_cache.insert_if_generation(
                    0,
                    super::types::NotableStatsInfo {
                        total_count: nstats.total_count,
                        total_value_usd: nstats.total_value_usd,
                        by_type: nstats.by_type,
                        top_value_usd: nstats.top_value_usd,
                        top_txid: nstats.top_txid,
                    },
                    notable_gen,
                );
                tracing::debug!("Observatory Stage 2 Lookout ALL cache warmed");
            }

            // Atomically exit only if no rerun was requested while we worked.
            match state.logbook_all_warm_state.compare_exchange(
                RUNNING,
                IDLE,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => {
                    guard.armed = false;
                    break;
                }
                Err(_) => {
                    state
                        .logbook_all_warm_state
                        .store(RUNNING, Ordering::Release);
                }
            }
        }
    });
}

/// Spawn all background tasks. Must be called after the server starts listening
/// so that RPC connections and ZMQ subscriptions do not block startup.
pub fn spawn_background_tasks(
    state: Arc<StatsState>,
    zmq_tx_url: Option<String>,
    zmq_block_url: Option<String>,
    zmq_sequence_url: Option<String>,
) {
    // Pre-warm caches for ALL range (the slowest queries) on a blocking thread
    // so the 2-vCPU Tokio async runtime stays responsive to HTTP / SSE traffic.
    {
        let state = Arc::clone(&state);
        tokio::spawn(async move {
            let db = state.db.clone();
            let prewarm = tokio::task::spawn_blocking(move || {
                let conn = db.get().ok()?;
                let to_ts = db::query_stats(&conn)
                    .ok()
                    .flatten()
                    .map(|s| s.latest_timestamp)
                    .unwrap_or(0);
                if to_ts == 0 {
                    return None;
                }
                tracing::info!("Pre-warming caches for ALL range...");
                match db::reattribute_unknown_miners(&conn, 800_000) {
                    Ok(n) if n > 0 => {
                        tracing::info!(
                            "Re-attributed {n} previously Unknown block(s) from pools_v2.json"
                        );
                    }
                    Ok(_) => {}
                    Err(e) => {
                        tracing::warn!(
                            "Unknown-miner re-attribution failed: {e}"
                        );
                    }
                }
                match db::ensure_daily_extended_stats_populated(&conn) {
                    Ok(true) => {
                        tracing::info!("Rebuilt daily_extended_stats rollup");
                    }
                    Ok(false) => {}
                    Err(e) => {
                        tracing::warn!(
                            "daily_extended_stats rollup error: {e}"
                        );
                    }
                }
                let prices = super::daily_prices::PriceTable::load(&conn).ok();
                Some(prices)
            })
            .await
            .ok()
            .flatten();

            if let Some(prices) = prewarm {
                if let Some(pt) = prices {
                    if !pt.is_empty() {
                        state.daily_price_table_cache.insert((), pt);
                    }
                }
                // Delegate the Logbook & Lookout ALL caches to the single
                // coalesced coordinator so startup and `OnNewBlock` never run
                // concurrent full scans or overwrite a newer block.
                spawn_all_logbook_cache_warm(Arc::clone(&state));
                tracing::info!("Cache pre-warm complete");
            }
        });
    }

    // UTXO refresh every 6 hours (gettxoutsetinfo scans ~170M UTXOs on Start9).
    // Delay the initial scan 90s after boot so startup cache-warming and ZMQ
    // seeding don't collide with a heavy cs_main UTXO scan. Retry every 10
    // minutes only if no reading has succeeded yet.
    {
        let state = Arc::clone(&state);
        tokio::spawn(async move {
            const UTXO_BOOT_DELAY: std::time::Duration =
                std::time::Duration::from_secs(90);
            const UTXO_REFRESH_INTERVAL: std::time::Duration =
                std::time::Duration::from_secs(21_600);
            const UTXO_RETRY_INTERVAL: std::time::Duration =
                std::time::Duration::from_secs(600);
            tokio::time::sleep(UTXO_BOOT_DELAY).await;
            loop {
                let wait = match state.rpc.get_txout_set_info().await {
                    Ok(info) => {
                        state.utxo_count.insert((), info.txouts);
                        UTXO_REFRESH_INTERVAL
                    }
                    Err(e) => {
                        tracing::warn!("UTXO refresh failed: {e}");
                        if state.utxo_count.get(&()).is_some() {
                            UTXO_REFRESH_INTERVAL
                        } else {
                            UTXO_RETRY_INTERVAL
                        }
                    }
                };
                tokio::time::sleep(wait).await;
            }
        });
    }

    // Background price refresh, deliberately faster than the price cache's TTL.
    //
    // Critical for whale detection: the ZMQ subscriber reads price_cache per
    // tx, and if nobody loads the dashboard the cache stays empty and no
    // whales get flagged. This keeps a price there regardless of user
    // activity.
    //
    // The interval must stay BELOW `PRICE_CACHE_TTL`. Above it, the entry is
    // guaranteed expired for part of every cycle; the ZMQ path then reads
    // `None`, falls back to `unwrap_or(0.0)` and computes `value_usd` as 0, so
    // nothing clears the $1M whale threshold and those arrivals go unflagged.
    // At 90s against a 60s TTL that was 114,557 misses in production, on a
    // cache with one key and a live refresher.
    //
    // Pre-warm the 5 live dashboard RPC slots (blockchain, mempool, hashrate,
    // 1-block & 6-block fee estimates) once at boot so the first visitor after
    // a restart hits SWR immediately instead of waiting on a cold upstream fetch.
    {
        let state = Arc::clone(&state);
        tokio::spawn(async move {
            state.rpc.warm_live_caches().await;
        });
    }

    // Refreshing inside the TTL also leaves slack for a failed fetch: at 45s
    // against 60s, one failure still leaves a valid entry.
    {
        let state = Arc::clone(&state);
        tokio::spawn(async move {
            // Initial fetch immediately so whale detection works from startup.
            // Track `(utc_day, last_upsert_instant)` so today's `daily_prices`
            // row refreshes hourly toward the UTC close rather than freezing at
            // 00:00 UTC open, and only advance after a confirmed SQLite write.
            const DAILY_PRICE_UPSERT_INTERVAL: std::time::Duration =
                std::time::Duration::from_secs(3600);
            let mut last_price_upsert: Option<(String, std::time::Instant)> =
                None;
            match state.rpc.fetch_price().await {
                Ok(price) => {
                    tracing::info!(
                        "Price cache initialized: ${:.2}",
                        price.usd
                    );
                    let usd = price.usd;
                    state.price_cache.insert((), price);
                    let today = super::daily_prices::unix_to_utc_date(
                        std::time::SystemTime::now()
                            .duration_since(std::time::UNIX_EPOCH)
                            .unwrap_or_default()
                            .as_secs(),
                    );
                    let db = state.db.clone();
                    let today_c = today.clone();
                    let ok = tokio::task::spawn_blocking(move || {
                        db.get()
                            .ok()
                            .and_then(|conn| {
                                super::daily_prices::upsert_daily_price(
                                    &conn,
                                    &today_c,
                                    usd,
                                    "mempool.space",
                                )
                                .ok()
                            })
                            .is_some()
                    })
                    .await
                    .unwrap_or(false);
                    if ok {
                        last_price_upsert =
                            Some((today, std::time::Instant::now()));
                        state
                            .invalidate(super::cache::CacheTag::OnPriceRefresh);
                    }
                }
                Err(e) => tracing::warn!("Initial price fetch failed: {e}"),
            }
            loop {
                tokio::time::sleep(PRICE_REFRESH_INTERVAL).await;
                match state.rpc.fetch_price().await {
                    Ok(price) => {
                        let usd = price.usd;
                        state.price_cache.insert((), price);
                        let today = super::daily_prices::unix_to_utc_date(
                            std::time::SystemTime::now()
                                .duration_since(std::time::UNIX_EPOCH)
                                .unwrap_or_default()
                                .as_secs(),
                        );
                        let needs_upsert = match &last_price_upsert {
                            None => true,
                            Some((d, at)) => {
                                d != &today
                                    || at.elapsed()
                                        >= DAILY_PRICE_UPSERT_INTERVAL
                            }
                        };
                        if needs_upsert {
                            let db = state.db.clone();
                            let today_c = today.clone();
                            let ok = tokio::task::spawn_blocking(move || {
                                db.get()
                                    .ok()
                                    .and_then(|conn| {
                                        super::daily_prices::upsert_daily_price(
                                            &conn,
                                            &today_c,
                                            usd,
                                            "mempool.space",
                                        )
                                        .ok()
                                    })
                                    .is_some()
                            })
                            .await
                            .unwrap_or(false);
                            if ok {
                                last_price_upsert =
                                    Some((today, std::time::Instant::now()));
                                state.invalidate(
                                    super::cache::CacheTag::OnPriceRefresh,
                                );
                            }
                        }
                    }
                    Err(e) => tracing::debug!("Price refresh failed: {e}"),
                }
            }
        });
    }

    // Warm up Lookout v2's live PeelTracker over the last 144 blocks on startup
    // so active peel chains survive daemon restarts.
    {
        let state = Arc::clone(&state);
        tokio::spawn(async move {
            super::notable_ingest::warmup_live_peel_tracker(
                &state.rpc,
                &state.db,
                &state.peel_tracker,
                super::notable_ingest::BACKFILL_WARMUP_BLOCKS,
            )
            .await;
        });
    }

    // Poll for new blocks every 15 seconds, invalidate caches on new data
    {
        let state = Arc::clone(&state);
        tokio::spawn(async move {
            let mut last_height = {
                let pool = state.db.clone();
                tokio::task::spawn_blocking(move || {
                    pool.get()
                        .ok()
                        .and_then(|c| db::max_height(&c).ok().flatten())
                        .unwrap_or(0)
                })
                .await
                .unwrap_or(0)
            };
            let mut poll_chain = ingest::PollChain::default();
            loop {
                tokio::select! {
                    _ = tokio::time::sleep(std::time::Duration::from_secs(15)) => {}
                    _ = state.block_ingest_notify.notified() => {}
                }
                ingest::poll_new_blocks(&state, &mut poll_chain).await;

                // Verify the last blocks against the canonical chain (detect reorgs).
                // Depth must match super::rpc::REORG_DETECTION_DEPTH so the
                // ZMQ hashblock handler invalidates the same window of
                // block_hash_cache entries: otherwise a reorg at a depth
                // verified but not invalidated would be silently missed.
                let verification = ingest::verify_recent_blocks(
                    &state.rpc,
                    &state.db,
                    super::rpc::REORG_DETECTION_DEPTH,
                )
                .await;
                // Evict EVERY deleted/reorged height from `block_ts_cache` even
                // if immediate canonical re-fetch failed transiently (D3).
                for height in &verification.invalidated_heights {
                    state.block_ts_cache.invalidate_key(height);
                }
                let had_reorg = !verification.invalidated_heights.is_empty();
                if !verification.replaced.is_empty() {
                    let live_price = state
                        .price_cache
                        .get(&())
                        .map(|p| p.usd)
                        .unwrap_or(0.0);
                    for (height, hash) in verification.replaced {
                        super::notable_ingest::reconcile_live_block(
                            &state.rpc,
                            &state.db,
                            height,
                            &hash,
                            live_price,
                            &state.peel_tracker,
                            Some(&state.template_registry),
                        )
                        .await;
                    }
                }

                // Check if tip height moved (up or down) OR a same-height reorg
                // invalidated/replaced canonical blocks; if so, clear stale caches (D3).
                let new_height = {
                    let pool = state.db.clone();
                    tokio::task::spawn_blocking(move || {
                        pool.get()
                            .ok()
                            .and_then(|c| db::max_height(&c).ok().flatten())
                            .unwrap_or(0)
                    })
                    .await
                    .unwrap_or(last_height)
                };
                if new_height != last_height || had_reorg {
                    last_height = new_height;
                    // All caches that depend on chain tip subscribe to
                    // OnNewBlock at construction (see startup builder
                    // above); the registry fans this out.
                    state.invalidate(super::cache::CacheTag::OnNewBlock);
                    // Re-warm the heavy ALL-range Logbook caches in the
                    // background so the next visitor clicking ALL hits RAM
                    // immediately instead of triggering 980k-row scans.
                    spawn_all_logbook_cache_warm(Arc::clone(&state));
                    // The daily rollup is refreshed by `db::insert_blocks`,
                    // keyed on each block's OWN timestamp. It used to be done
                    // here against the system clock's "today", which silently
                    // skipped the previous day whenever a block mined at 23:59
                    // was ingested after midnight.
                }
            }
        });
    }

    // Backfill extras + backward ingestion
    {
        let state = Arc::clone(&state);
        tokio::spawn(async move {
            // Let startup settle before competing for the node's RPC.
            //
            // A cold start seeds the whole mempool, enriches the ZMQ backlog
            // one `getmempoolentry` at a time, and pre-warms caches, all at
            // once. Adding a sweep on top of that overflowed Core's
            // `rpcworkqueue`, which defaults to 16: on 2026-10-11 the ZMQ
            // path logged `rpc_fail=1885` against 1,000 transactions
            // processed, and the sweep itself lost 8 of its first 100 blocks
            // to connection errors.
            //
            // The sweep is the one task here with no deadline. Three minutes
            // against a twelve-hour job is free, and it is the difference
            // between the site being responsive during the sweep and not.
            //
            // Placed at the spawn rather than inside `backfill_extras`, so
            // the function stays directly callable from tests without them
            // sleeping.
            tokio::time::sleep(SWEEP_START_DELAY).await;
            ingest::backfill_extras(&state.rpc, &state.db).await;
            ingest::backfill_backwards(&state.rpc, &state.db).await;
        });
    }

    // Periodic gap-detection + recent `block_extended_stats` self-healing:
    // re-fills missing heights below tip immediately, then sleeps 5m before
    // running `heal_recent_missing_extended_stats` so startup `warmup_live_peel_tracker`
    // heals recent catch-up blocks first with zero duplicate WireGuard RPCs (D6).
    {
        let state = Arc::clone(&state);
        tokio::spawn(async move {
            let mut first_tick = true;
            loop {
                ingest::backfill_gaps(&state).await;
                if !first_tick {
                    let live_price = state
                        .price_cache
                        .get(&())
                        .map(|p| p.usd)
                        .unwrap_or(0.0);
                    super::notable_ingest::heal_recent_missing_extended_stats(
                        &state.rpc,
                        &state.db,
                        &state.peel_tracker,
                        Some(&state.template_registry),
                        live_price,
                        super::notable_ingest::BACKFILL_WARMUP_BLOCKS,
                    )
                    .await;
                }
                first_tick = false;
                tokio::time::sleep(std::time::Duration::from_secs(300)).await;
            }
        });
    }

    // One-shot structural script template backfill over historical PQ & Tapscript VM
    // rows (~5k rows, ~3-5s). Gated by `schema_migrations` so restart #2 is a no-op;
    // live novelty badges and webhooks remain muted until this completes.
    {
        let state = Arc::clone(&state);
        tokio::spawn(async move {
            let already_ready = state
                .template_registry
                .read()
                .map(|r| r.is_ready())
                .unwrap_or(false);
            if already_ready {
                let count = state
                    .template_registry
                    .read()
                    .map(|r| r.len())
                    .unwrap_or(0);
                tracing::info!(
                    templates = count,
                    webhook_enabled = state.novel_script_notifier.is_enabled(),
                    "Script template registry ready"
                );
                return;
            }
            // Brief settle delay + bounded retry backoff so a transient boot RPC
            // outage doesn't leave novelty badges and webhooks muted until restart.
            const RETRY_DELAYS_SECS: &[u64] = &[10, 30, 60, 120, 300];
            for (attempt, &delay) in RETRY_DELAYS_SECS.iter().enumerate() {
                tokio::time::sleep(std::time::Duration::from_secs(delay)).await;
                match super::script_templates::run_template_backfill(
                    &state.rpc,
                    &state.db,
                    Some(&state.template_registry),
                    false,
                )
                .await
                {
                    Ok(rep) if rep.confirmed_rpc_errors == 0 => {
                        tracing::info!(
                            candidates = rep.candidates_found,
                            fingerprinted = rep.fingerprinted_txs,
                            distinct_templates = rep.distinct_templates,
                            rpc_errors = rep.rpc_errors,
                            elapsed_ms = rep.elapsed_ms,
                            "Script template historical backfill finished"
                        );
                        break;
                    }
                    Ok(rep) => {
                        tracing::warn!(
                            attempt = attempt + 1,
                            confirmed_rpc_errors = rep.confirmed_rpc_errors,
                            distinct_templates = rep.distinct_templates,
                            "Script template historical backfill had confirmed RPC errors; retrying"
                        );
                    }
                    Err(e) => {
                        tracing::warn!(
                            attempt = attempt + 1,
                            error = %e,
                            "Script template historical backfill failed; retrying"
                        );
                    }
                }
            }
        });
    }

    // Periodic SQLite maintenance: hourly PASSIVE WAL checkpoint and daily
    // `PRAGMA optimize` + `PRAGMA quick_check(1)` integrity watchdog (Batch 2 / D5).
    {
        let pool = state.db.clone();
        let tpl_reg = Arc::clone(&state.template_registry);
        tokio::spawn(async move {
            let mut hour_tick: u64 = 0;
            loop {
                tokio::time::sleep(std::time::Duration::from_secs(3600)).await;
                hour_tick = hour_tick.wrapping_add(1);
                let run_daily = hour_tick.is_multiple_of(24);
                let pool = pool.clone();
                let tpl_reg = Arc::clone(&tpl_reg);
                let _ = tokio::task::spawn_blocking(move || {
                    let Ok(mut conn) = pool.get() else {
                        return;
                    };
                    if let Err(e) =
                        conn.execute_batch("PRAGMA wal_checkpoint(PASSIVE);")
                    {
                        tracing::warn!("SQLite hourly WAL checkpoint failed: {e}");
                    }
                    if run_daily {
                        if let Ok(Some(tip)) = db::max_height(&conn) {
                            let mut daily_trimmed = 0u64;
                            for _ in 0..5 {
                                match db::prune_old_notable_confirmed_hashes_chunk(
                                    &conn, tip, 5_000,
                                ) {
                                    Ok(0) => break,
                                    Ok(n) => daily_trimmed += n,
                                    Err(e) => {
                                        tracing::warn!(
                                            "SQLite daily confirmed_hash trim failed: {e}"
                                        );
                                        break;
                                    }
                                }
                            }
                            if daily_trimmed > 0 {
                                tracing::info!(
                                    "SQLite daily confirmed_hash trim: cleared {daily_trimmed} historical hashes (cutoff <= {})",
                                    tip.saturating_sub(
                                        db::NOTABLE_CONFIRMED_HASH_RETENTION_BLOCKS
                                    )
                                );
                            }
                        }
                        let cutoff_3d = chrono::Utc::now()
                            .timestamp()
                            .max(0)
                            .saturating_sub(3 * 86_400)
                            as u64;
                        match db::prune_stale_unconfirmed_script_templates(
                            &mut conn, cutoff_3d,
                        ) {
                            Ok(pruned) if pruned > 0 => {
                                tracing::info!(
                                    pruned,
                                    "Pruned stale unconfirmed script template sightings (>3d / cap)"
                                );
                                let (ready, rows) = super::script_templates::TemplateRegistry::load_snapshot_from_conn(&conn);
                                if let Ok(mut guard) = tpl_reg.write() {
                                    guard.apply_snapshot(ready, rows);
                                }
                            }
                            Ok(_) => {}
                            Err(e) => {
                                tracing::warn!(
                                    "Script template daily prune failed: {e}"
                                );
                            }
                        }
                        if let Err(e) = conn.execute_batch("PRAGMA optimize;") {
                            tracing::warn!("SQLite daily PRAGMA optimize failed: {e}");
                        }
                        match conn.query_row("PRAGMA quick_check(1)", [], |r| {
                            r.get::<_, String>(0)
                        }) {
                            Ok(status) if status.eq_ignore_ascii_case("ok") => {}
                            Ok(status) => tracing::error!(
                                "SQLite integrity watchdog reported non-ok quick_check: {status}"
                            ),
                            Err(e) => tracing::warn!(
                                "SQLite integrity watchdog quick_check failed: {e}"
                            ),
                        }
                    }
                })
                .await;
            }
        });
    }

    // Seed mempool_txs table with current mempool (getrawmempool verbose).
    // ZMQ only sends NEW txs, so without this, the table is empty after
    // restart and the SSE history has no bricks to show.
    {
        let state = Arc::clone(&state);
        tokio::spawn(async move {
            // Retry until the seed succeeds: if the node is down at boot, a
            // one-shot seed would leave the tx history empty (SSE history: 0)
            // until ZMQ slowly refills. Retrying every 45s means a restart
            // during a node outage self-heals once the node returns. Stops after
            // the first success (ZMQ keeps the table current from there).
            loop {
                match state.rpc.get_raw_mempool_verbose().await {
                    Ok(entries) => {
                        let count = entries.len();
                        let entries = Arc::new(entries);
                        // Fallback timestamp when a verbose entry reports time == 0.
                        let now = std::time::SystemTime::now()
                            .duration_since(std::time::UNIX_EPOCH)
                            .unwrap_or_default()
                            .as_secs();
                        let db = state.db.clone();
                        let entries_db = Arc::clone(&entries);
                        let inserted = tokio::task::spawn_blocking(move || {
                            let Ok(mut conn) = db.get() else {
                                return 0u64;
                            };
                            let Ok(tx) = conn.transaction() else {
                                return 0u64;
                            };
                            let mut n = 0u64;
                            for entry in entries_db.iter() {
                                let first_seen = if entry.time > 0 {
                                    entry.time
                                } else {
                                    now
                                };
                                if db::insert_mempool_tx(
                                    &tx,
                                    &db::MempoolTxInsert {
                                        txid: &entry.txid,
                                        fee: entry.fee,
                                        vsize: entry.vsize,
                                        first_seen,
                                        tx_flags: super::heartbeat_sync::TxFlags::from_mempool_entry(
                                            entry.is_rbf,
                                            entry.is_segwit,
                                            entry.is_package,
                                            entry.is_1p1c,
                                            entry.is_cpfp,
                                            entry.is_chain,
                                        ),
                                        ..Default::default()
                                    },
                                )
                                .is_ok()
                                {
                                    n += 1;
                                }
                            }
                            if tx.commit().is_ok() {
                                n
                            } else {
                                0
                            }
                        })
                        .await
                        .unwrap_or(0);
                        tracing::info!(
                            "Mempool seed: {inserted}/{count} txs inserted from getrawmempool"
                        );
                        // Build hydration vector after SQLite commit finishes so
                        // peak RSS does not hold DB transaction buffers and the
                        // hydration Vec simultaneously.
                        let store = Arc::clone(&state.heartbeat_store);
                        let entries_dag = Arc::clone(&entries);
                        let (hydrated, dag_seeded) =
                            tokio::task::spawn_blocking(move || {
                                let hydration =
                                    verbose_entries_to_hydration(&entries_dag);
                                store.hydrate_details_and_dag(
                                    &hydration,
                                    &entries_dag,
                                    true,
                                )
                            })
                            .await
                            .unwrap_or((0, 0));
                        if hydrated > 0 || dag_seeded > 0 {
                            tracing::info!(
                                hydrated,
                                dag_seeded,
                                total = count,
                                "Mempool seed: hydrated HeartbeatStore details and package DAG from getrawmempool"
                            );
                        }
                        if state.heartbeat_store.is_initialized() {
                            state.heartbeat_store.warm_snapshot_async();
                        }
                        break;
                    }
                    Err(e) => {
                        tracing::warn!(
                            "Mempool seed failed: {e}; retrying in 45s"
                        );
                        tokio::time::sleep(std::time::Duration::from_secs(45))
                            .await;
                    }
                }
            }
        });
    }

    // Reconcile mempool_txs against the node's live mempool every 60s, in BOTH
    // directions:
    //   - PRUNE departed txs: txs that left the mempool another way than a block
    //     (RBF-replaced, fee-evicted, or confirmed in a block our ZMQ missed) keep
    //     confirmed_height NULL and would pile up as "ghost" rows.
    //   - INSERT missing txs: ZMQ `rawtx` does NOT capture every tx, the send
    //     high-water mark drops messages under burst, a subscriber reconnect loses
    //     whatever arrived during the gap, and a failed getmempoolentry drops the
    //     tx outright. Nothing else re-adds those, so the table drifts BELOW the
    //     node's real mempool (observed ~24k rows vs a ~43k node mempool) and the
    //     heartbeat brick count under-reports.
    // The prune runs every cycle off the cheap `getrawmempool` txid list. The
    // backfill needs fee/vsize, which only `getrawmempool verbose` carries, and
    // the node serializes that under cs_main at tens of MB to parse. So it is
    // DRIFT-GATED: verbose is fetched only once the table has fallen at least
    // BACKFILL_DRIFT_THRESHOLD below the node, which never fires while ZMQ
    // keeps up. After pruning, every unconfirmed DB row is present in the node
    // set, so `node_count - db_count` is exactly what ZMQ missed. Both
    // directions are capped per cycle so a large first-time backlog cannot
    // hold a long write lock or exhaust the pool.
    {
        let pending_state = Arc::clone(&state);
        let xray_state = Arc::clone(&state);
        let state = Arc::clone(&state);
        tokio::spawn(async move {
            // Below this drift we don't bother with the verbose fetch: it absorbs
            // normal in-flight churn (a few hundred txs the node has that we're
            // still processing) so verbose only fires on a real ZMQ shortfall.
            const BACKFILL_DRIFT_THRESHOLD: u64 = 1000;
            // Wait one full cycle before the first reconcile pass so we do not
            // collide with the boot-time `Mempool seed` `getrawmempool(true)`
            // call and serialize two ~50 MB Core RPC dumps back to back.
            tokio::time::sleep(std::time::Duration::from_secs(60)).await;
            loop {
                match state.rpc.get_raw_mempool().await {
                    // Skip an empty result: the node is restarting / mempool not
                    // loaded, and pruning against {} would wipe the whole table.
                    Ok(txids) if !txids.is_empty() => {
                        let node_count = txids.len() as u64;
                        let current: std::collections::HashSet<String> =
                            txids.into_iter().collect();
                        let db = state.db.clone();
                        let max_delete = 5000usize;
                        let now = std::time::SystemTime::now()
                            .duration_since(std::time::UNIX_EPOCH)
                            .unwrap_or_default()
                            .as_secs();
                        // Confirmed rows have left the mempool and aren't shown;
                        // prune them ~1h after confirmation so they don't pile up
                        // to millions (the DB-bloat cause).
                        let confirmed_before = now.saturating_sub(3600);
                        // Prune both directions off the DB thread, then report the
                        // post-prune unconfirmed count so we can measure drift.
                        let db_count = tokio::task::spawn_blocking(move || {
                            let conn = match db.get() {
                                Ok(c) => c,
                                Err(e) => {
                                    tracing::warn!(
                                        "Mempool reconcile: DB pool error: {e}"
                                    );
                                    return None;
                                }
                            };
                            match db::prune_departed_mempool_txs(
                                &conn, &current, max_delete,
                            ) {
                                Ok(n) if n > 0 => tracing::info!(
                                    "Mempool reconcile: pruned {n} departed txs (node mempool now {node_count})"
                                ),
                                Ok(_) => {}
                                Err(e) => tracing::warn!(
                                    "Mempool reconcile: prune failed: {e}"
                                ),
                            }
                            match db::prune_confirmed_mempool_txs(
                                &conn, confirmed_before, max_delete,
                            ) {
                                Ok(n) if n > 0 => tracing::info!(
                                    "Mempool reconcile: pruned {n} old confirmed txs"
                                ),
                                Ok(_) => {}
                                Err(e) => tracing::warn!(
                                    "Mempool reconcile: confirmed prune failed: {e}"
                                ),
                            }
                            // Fast unconfirmed ghost pruning for notable_txs:
                            // remove unconfirmed rows older than 2 hours that
                            // are no longer in Core's live mempool (RBF/evicted).
                            let evicted_before = now.saturating_sub(7200);
                            match db::prune_evicted_unconfirmed_notable_txs(
                                &conn,
                                &current,
                                evicted_before,
                                1000,
                            ) {
                                Ok(n) if n > 0 => tracing::info!(
                                    "Mempool reconcile: pruned {n} evicted unconfirmed notable txs"
                                ),
                                Ok(_) => {}
                                Err(e) => tracing::warn!(
                                    "Mempool reconcile: notable ghost prune failed: {e}"
                                ),
                            }
                            db::count_unconfirmed_mempool_txs(&conn).ok()
                        })
                        .await
                        .ok()
                        .flatten();

                        // Backfill ZMQ-missed txs when drift exceeds threshold,
                        // or run a one-shot verbose DAG refresh after a chain
                        // reorg to restore stripped parent edges on re-admitted txs.
                        let drift =
                            db_count.map_or(0, |c| node_count.saturating_sub(c));
                        let reorg_refresh = state
                            .heartbeat_store
                            .take_reorg_dag_refresh_pending();
                        if drift >= BACKFILL_DRIFT_THRESHOLD || reorg_refresh {
                            match state.rpc.get_raw_mempool_verbose().await {
                                Ok(entries) if !entries.is_empty() => {
                                    let entries = Arc::new(entries);
                                    let store =
                                        Arc::clone(&state.heartbeat_store);
                                    let entries_dag = Arc::clone(&entries);
                                    let (hydrated, dag_refreshed) =
                                        tokio::task::spawn_blocking(move || {
                                            let hydration =
                                                verbose_entries_to_hydration(
                                                    &entries_dag,
                                                );
                                            store.hydrate_details_and_dag(
                                                &hydration,
                                                &entries_dag,
                                                true,
                                            )
                                        })
                                        .await
                                        .unwrap_or((0, 0));
                                    if hydrated > 0 || reorg_refresh {
                                        tracing::info!(
                                            hydrated,
                                            dag_refreshed,
                                            reorg_refresh,
                                            "Mempool reconcile: hydrated HeartbeatStore details and DAG from getrawmempool"
                                        );
                                        if hydrated > 256 {
                                            state
                                                .heartbeat_store
                                                .warm_snapshot_async();
                                        }
                                    }
                                    let db = state.db.clone();
                                    let max_insert = 5000usize;
                                    let _ = tokio::task::spawn_blocking(
                                        move || match db.get() {
                                            Ok(conn) => match db::insert_missing_mempool_txs(
                                                &conn, &entries, now, max_insert,
                                            ) {
                                                Ok(n) if n > 0 => tracing::info!(
                                                    "Mempool reconcile: backfilled {n} missing txs (drift was {drift})"
                                                ),
                                                Ok(_) => {}
                                                Err(e) => tracing::warn!(
                                                    "Mempool reconcile: backfill failed: {e}"
                                                ),
                                            },
                                            Err(e) => tracing::warn!(
                                                "Mempool reconcile: backfill DB pool error: {e}"
                                            ),
                                        },
                                    )
                                    .await;
                                }
                                Ok(_) => {}
                                Err(e) => tracing::debug!(
                                    "Mempool reconcile: getrawmempool verbose failed: {e}"
                                ),
                            }
                        }
                    }
                    Ok(_) => tracing::debug!(
                        "Mempool reconcile: getrawmempool empty, skipping reconcile"
                    ),
                    Err(e) => tracing::debug!(
                        "Mempool reconcile: getrawmempool failed: {e}"
                    ),
                }
                tokio::time::sleep(std::time::Duration::from_secs(60)).await;
            }
        });

        // Lightweight pending-detail repair loop: if ZMQ `rawtx` beat
        // `sequence A` or hit a transient `getmempoolentry` burst cap, a small
        // handful of members can stay `fee = None` while DB drift is below the
        // 1,000-tx verbose backfill threshold. Poll `getmempoolentry` for up to
        // 32 stranded members (>5s old) every 10s so "pending" bricks (including
        // 0-sat TRUC/package txs) resolve to their real fee band in place.
        tokio::spawn(async move {
            let mut retry_after: std::collections::HashMap<String, u64> =
                std::collections::HashMap::new();
            tokio::time::sleep(std::time::Duration::from_secs(12)).await;
            loop {
                let now = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_secs())
                    .unwrap_or(0);
                retry_after.retain(|_, until| *until > now);

                let store = Arc::clone(&pending_state.heartbeat_store);
                let excluded: std::collections::HashSet<String> =
                    retry_after.keys().cloned().collect();
                let to_fetch = tokio::task::spawn_blocking(move || {
                    store.unenriched_txids(32, 5, now, &excluded)
                })
                .await
                .unwrap_or_default();

                if !to_fetch.is_empty() {
                    let mut entries = Vec::with_capacity(to_fetch.len());
                    let mut dag_entries: Vec<(
                        String,
                        u64,
                        u32,
                        u32,
                        Vec<String>,
                    )> = Vec::with_capacity(to_fetch.len());
                    let mut parent_updates: Vec<(String, u32)> = Vec::new();
                    match pending_state
                        .rpc
                        .get_mempool_entries_batch(&to_fetch)
                        .await
                    {
                        Ok(results) => {
                            for (txid, opt_entry) in results {
                                match opt_entry {
                                    Some(entry) if entry.vsize > 0 => {
                                        if !entry.depends.is_empty() {
                                            let mut pflags = super::heartbeat_sync::TxFlags::PACKAGE;
                                            if entry.is_1p1c {
                                                pflags |= super::heartbeat_sync::TxFlags::PACKAGE_1P1C;
                                            }
                                            if entry.is_cpfp {
                                                pflags |= super::heartbeat_sync::TxFlags::PACKAGE_CPFP;
                                            }
                                            if entry.is_chain {
                                                pflags |= super::heartbeat_sync::TxFlags::PACKAGE_CHAIN;
                                            }
                                            for p in &entry.depends {
                                                parent_updates
                                                    .push((p.clone(), pflags));
                                            }
                                        }
                                        dag_entries.push((
                                            txid.clone(),
                                            entry.fee,
                                            entry.vsize,
                                            entry.weight,
                                            entry.depends,
                                        ));
                                        entries.push(TxMetadataHydration {
                                            txid,
                                            fee: Some(entry.fee),
                                            vsize: Some(entry.vsize),
                                            value: None,
                                            flags: super::heartbeat_sync::TxFlags::from_mempool_entry(
                                                entry.is_rbf,
                                                entry.is_segwit,
                                                entry.is_package,
                                                entry.is_1p1c,
                                                entry.is_cpfp,
                                                entry.is_chain,
                                            ),
                                            op_return_text: None,
                                            first_seen: None,
                                        });
                                    }
                                    _ => {
                                        retry_after.insert(txid, now + 120);
                                    }
                                }
                            }
                        }
                        Err(_) => {
                            for txid in to_fetch {
                                retry_after.insert(txid, now + 120);
                            }
                        }
                    }
                    if !entries.is_empty() {
                        let store = Arc::clone(&pending_state.heartbeat_store);
                        let hydrated = tokio::task::spawn_blocking(move || {
                            let n = store.hydrate_details(&entries);
                            if !dag_entries.is_empty() {
                                store.upsert_dag_entries(&dag_entries);
                            }
                            if !parent_updates.is_empty() {
                                store.propagate_tx_flags(&parent_updates);
                            }
                            n
                        })
                        .await
                        .unwrap_or(0);
                        if hydrated > 0 {
                            tracing::debug!(
                                hydrated,
                                "Pending-detail repair: resolved stranded mempool fee metadata"
                            );
                        }
                    }
                }
                tokio::time::sleep(std::time::Duration::from_secs(10)).await;
            }
        });

        // Polite background X-Ray script backfill for pre-deploy / missed-rawtx
        // mempool transactions: fetches 10 raw hex txs in ONE JSON-RPC batch
        // every 2 seconds (0.5 HTTP req/s, ~3 KB/s over WireGuard), parses
        // script/protocol flags via `parse_raw_tx`, hydrates HeartbeatStore
        // incrementally (<= 10 <= 256, zero stream_epoch rotation), and persists
        // to `mempool_txs.tx_flags` in one SQLite txn. Idles at 0 RPCs/sec once
        // the backlog reaches 100% script-inspected.
        tokio::spawn(async move {
            let mut retry_after: std::collections::HashMap<String, u64> =
                std::collections::HashMap::new();
            tokio::time::sleep(std::time::Duration::from_secs(20)).await;
            loop {
                let now = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_secs())
                    .unwrap_or(0);
                retry_after.retain(|_, until| *until > now);

                let store = Arc::clone(&xray_state.heartbeat_store);
                let excluded: std::collections::HashSet<String> =
                    retry_after.keys().cloned().collect();
                let to_fetch = tokio::task::spawn_blocking(move || {
                    store.unparsed_script_txids(10, &excluded)
                })
                .await
                .unwrap_or_default();

                if to_fetch.is_empty() {
                    tokio::time::sleep(std::time::Duration::from_secs(15))
                        .await;
                    continue;
                }

                match xray_state
                    .rpc
                    .get_raw_transactions_hex_batch(&to_fetch)
                    .await
                {
                    Ok(results) => {
                        let mut entries = Vec::with_capacity(results.len());
                        let mut db_updates = Vec::with_capacity(results.len());
                        for (txid, raw_opt) in results {
                            let Some(raw) = raw_opt else {
                                retry_after.insert(txid, now + 300);
                                continue;
                            };
                            let Some(parsed) =
                                zmq_subscriber::parse_raw_tx(&raw)
                            else {
                                retry_after.insert(txid, now + 300);
                                continue;
                            };
                            if parsed.txid != txid {
                                retry_after.insert(txid, now + 300);
                                continue;
                            }
                            let mut flags = parsed.protocol_flags;
                            if parsed.op_return_text.is_some() {
                                flags |= super::heartbeat_sync::TxFlags::OP_RETURN_MSG;
                            }
                            if let Some(m) = parsed.pq_match {
                                if m.family.is_quantum_safe() {
                                    flags |= super::heartbeat_sync::TxFlags::QUANTUM_SAFE;
                                } else if m.family.is_tapscript_vm() {
                                    flags |= super::heartbeat_sync::TxFlags::TAPSCRIPT_VM;
                                }
                            }
                            if !parsed.script_fingerprints.is_empty() {
                                if let Ok(reg) =
                                    xray_state.template_registry.read()
                                {
                                    if reg.is_ready() {
                                        if let Some(hl) = reg.select_headline(
                                            &parsed.script_fingerprints,
                                        ) {
                                            let seen = reg
                                                .get(&hl.template_hash)
                                                .map_or(0, |t| t.seen_count);
                                            if seen
                                                < super::script_templates::NOVEL_SCRIPT_SEEN_THRESHOLD
                                            {
                                                flags |= super::heartbeat_sync::TxFlags::NOVEL_SCRIPT;
                                            }
                                        }
                                    }
                                }
                            }
                            let hb_op_return =
                                super::notable::truncate_heartbeat_op_return(
                                    parsed.op_return_text.as_deref(),
                                );
                            db_updates.push((
                                txid.clone(),
                                parsed.value,
                                flags,
                                hb_op_return.clone(),
                            ));
                            entries.push(TxMetadataHydration {
                                txid,
                                fee: None,
                                vsize: None,
                                value: Some(parsed.value),
                                flags,
                                op_return_text: hb_op_return,
                                first_seen: None,
                            });
                        }
                        if !entries.is_empty() {
                            let store = Arc::clone(&xray_state.heartbeat_store);
                            let db_pool = xray_state.db.clone();
                            let _ = tokio::task::spawn_blocking(move || {
                                store.hydrate_details(&entries);
                                if let Ok(mut conn) = db_pool.get() {
                                    let _ = db::update_mempool_tx_flags_batch(
                                        &mut conn,
                                        &db_updates,
                                    );
                                }
                            })
                            .await;
                        }
                        tokio::time::sleep(std::time::Duration::from_secs(2))
                            .await;
                    }
                    Err(e) => {
                        tracing::debug!(
                            "X-Ray script backfill batch RPC unavailable: {e}"
                        );
                        tokio::time::sleep(std::time::Duration::from_secs(10))
                            .await;
                    }
                }
            }
        });
    }

    // Dedicated Heartbeat Next-Block Projection worker: runs the native
    // ancestor-feerate Block-1 template packer off-lock on `spawn_blocking`
    // every 5s (or immediately on block confirmation / reorg / checkpoint /
    // verbose DAG seed) and broadcasts compact `NextBlockUpdated` deltas only
    // when the template shifts materially.
    {
        let proj_store = Arc::clone(&state.heartbeat_store);
        let notify = proj_store.projection_notify();
        let mut shutdown_rx = state.shutdown_tx.subscribe();
        tokio::spawn(async move {
            let mut interval =
                tokio::time::interval(std::time::Duration::from_millis(5_000));
            interval.set_missed_tick_behavior(
                tokio::time::MissedTickBehavior::Skip,
            );
            loop {
                let forced = tokio::select! {
                    biased;
                    changed = shutdown_rx.changed() => {
                        if changed.is_err() || *shutdown_rx.borrow() {
                            break;
                        }
                        continue;
                    }
                    _ = notify.notified() => {
                        // Reset the periodic 5s timer so an immediate forced
                        // recompute is not followed milliseconds later by a
                        // redundant interval tick.
                        interval.reset();
                        true
                    }
                    _ = interval.tick() => false,
                };
                let store = Arc::clone(&proj_store);
                let _ = tokio::task::spawn_blocking(move || {
                    store.recompute_next_block_projection(forced)
                })
                .await;
            }
        });
    }

    // Sequence membership does not depend on either optional enrichment feed.
    if let Some(url) = zmq_sequence_url {
        zmq_subscriber::spawn_sequence(Arc::clone(&state), url);
    }
    if let (Some(tx_url), Some(block_url)) = (zmq_tx_url, zmq_block_url) {
        zmq_subscriber::spawn(
            Arc::clone(&state),
            state.heartbeat_tx.clone(),
            tx_url,
            block_url,
        );

        // Prune old mempool txs immediately then daily
        let prune_state = Arc::clone(&state);
        tokio::spawn(async move {
            loop {
                zmq_subscriber::prune_old_txs(&prune_state).await;
                tokio::time::sleep(std::time::Duration::from_secs(86400)).await;
            }
        });
    } else {
        tracing::info!("ZMQ subscriber disabled (BITCOIN_STATS_ZMQ_TX / BITCOIN_STATS_ZMQ_BLOCK not set)");
    }

    // One-time polite background purge of retired `round_number` rows (`flags & 32`).
    // Uses the existing `idx_notable_flag_round` partial index in bounded 5,000-row
    // chunks so live readers never stall, then drops `idx_notable_flag_round` when done.
    // On subsequent restarts (or fresh DBs) the index-existence check exits in <0.1ms.
    let round_purge_db = state.db.clone();
    tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_secs(5)).await;
        let has_idx = match tokio::task::spawn_blocking({
            let pool = round_purge_db.clone();
            move || -> Result<bool, String> {
                let conn = pool.get().map_err(|e| e.to_string())?;
                db::has_retired_round_number_index(&conn)
                    .map_err(|e| e.to_string())
            }
        })
        .await
        {
            Ok(Ok(v)) => v,
            Ok(Err(e)) => {
                tracing::warn!("Retired round_number index check failed: {e}");
                return;
            }
            Err(e) => {
                tracing::warn!("Retired round_number check task failed: {e}");
                return;
            }
        };
        if !has_idx {
            return;
        }
        tracing::info!(
            "Purging retired round_number rows from notable_txs in background..."
        );
        let mut total_deleted = 0u64;
        let mut total_updated = 0u64;
        loop {
            let res = tokio::task::spawn_blocking({
                let pool = round_purge_db.clone();
                move || -> Result<(u64, u64), String> {
                    let conn = pool.get().map_err(|e| e.to_string())?;
                    db::purge_retired_round_number_chunk(&conn, 5_000)
                        .map_err(|e| e.to_string())
                }
            })
            .await;
            match res {
                Ok(Ok((0, 0))) => break,
                Ok(Ok((d, u))) => {
                    total_deleted += d;
                    total_updated += u;
                    tokio::time::sleep(std::time::Duration::from_millis(50))
                        .await;
                }
                Ok(Err(e)) => {
                    tracing::warn!(
                        "Retired round_number purge chunk failed (deleted={total_deleted}, updated={total_updated}): {e}"
                    );
                    return;
                }
                Err(e) => {
                    tracing::warn!(
                        "Retired round_number purge task failed: {e}"
                    );
                    return;
                }
            }
        }
        let drop_res = tokio::task::spawn_blocking({
            let pool = round_purge_db.clone();
            move || -> Result<(), String> {
                let conn = pool.get().map_err(|e| e.to_string())?;
                db::drop_retired_round_number_index(&conn)
                    .map_err(|e| e.to_string())
            }
        })
        .await;
        match drop_res {
            Ok(Ok(())) => tracing::info!(
                "Retired round_number purge complete: deleted={total_deleted}, multi-tag updated={total_updated}; dropped idx_notable_flag_round"
            ),
            Ok(Err(e)) => tracing::warn!(
                "Failed to drop idx_notable_flag_round after purge: {e}"
            ),
            Err(e) => tracing::warn!("Drop index task failed: {e}"),
        }
    });

    // Polite background trim of historical `notable_txs.confirmed_hash` values
    // older than `NOTABLE_CONFIRMED_HASH_RETENTION_BLOCKS` (1,000 blocks).
    // Shrinks `idx_notable_txs_confirmed_hash` from ~447 MB to ~1.4 MB while
    // keeping recent tip-reorg revocation intact; steady-state restarts exit
    // after one ~2ms check over the ~14k recent entries.
    let hash_trim_db = state.db.clone();
    tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_secs(12)).await;
        let tip = match tokio::task::spawn_blocking({
            let pool = hash_trim_db.clone();
            move || -> Result<Option<u64>, String> {
                let conn = pool.get().map_err(|e| e.to_string())?;
                db::max_height(&conn).map_err(|e| e.to_string())
            }
        })
        .await
        {
            Ok(Ok(Some(t)))
                if t > db::NOTABLE_CONFIRMED_HASH_RETENTION_BLOCKS =>
            {
                t
            }
            _ => return,
        };
        let mut total_trimmed = 0u64;
        let mut consecutive_errors = 0u32;
        loop {
            let res = tokio::task::spawn_blocking({
                let pool = hash_trim_db.clone();
                move || -> Result<u64, String> {
                    let conn = pool.get().map_err(|e| e.to_string())?;
                    db::prune_old_notable_confirmed_hashes_chunk(
                        &conn, tip, 5_000,
                    )
                    .map_err(|e| e.to_string())
                }
            })
            .await;
            match res {
                Ok(Ok(0)) => break,
                Ok(Ok(n)) => {
                    consecutive_errors = 0;
                    total_trimmed += n;
                    tokio::time::sleep(std::time::Duration::from_millis(50))
                        .await;
                }
                Ok(Err(e)) => {
                    consecutive_errors += 1;
                    if consecutive_errors >= 5 {
                        tracing::warn!(
                            "confirmed_hash trim aborted after {consecutive_errors} errors (trimmed={total_trimmed}): {e}"
                        );
                        return;
                    }
                    tracing::warn!(
                        "confirmed_hash trim chunk retry {consecutive_errors}/5 (trimmed={total_trimmed}): {e}"
                    );
                    tokio::time::sleep(std::time::Duration::from_millis(
                        500 * u64::from(consecutive_errors),
                    ))
                    .await;
                }
                Err(e) => {
                    tracing::warn!("confirmed_hash trim task failed: {e}");
                    return;
                }
            }
        }
        // Only run REINDEX after a bulk historical migration (>= 50k trimmed
        // rows). Steady-state restarts trim at most a day's worth of rows and
        // never pay the full-table WAL write-lock scan of REINDEX.
        const BULK_REINDEX_THRESHOLD: u64 = 50_000;
        if total_trimmed >= BULK_REINDEX_THRESHOLD {
            let reindex_res = tokio::task::spawn_blocking({
                let pool = hash_trim_db.clone();
                move || -> Result<(), String> {
                    let conn = pool.get().map_err(|e| e.to_string())?;
                    db::reindex_notable_confirmed_hash(&conn)
                        .map_err(|e| e.to_string())
                }
            })
            .await;
            match reindex_res {
                Ok(Ok(())) => tracing::info!(
                    "Trimmed {total_trimmed} historical notable confirmed_hash values and compacted idx_notable_txs_confirmed_hash"
                ),
                Ok(Err(e)) => tracing::warn!(
                    "Trimmed {total_trimmed} confirmed_hash values, but REINDEX failed: {e}"
                ),
                Err(e) => tracing::warn!("REINDEX task failed: {e}"),
            }
        } else if total_trimmed > 0 {
            tracing::info!(
                "Trimmed {total_trimmed} aged notable confirmed_hash values on startup"
            );
        }
    });

    tracing::info!("Connection pool: 10 connections (WAL mode enabled)");
}

fn verbose_entries_to_hydration(
    entries: &[VerboseMempoolEntry],
) -> Vec<TxMetadataHydration> {
    entries
        .iter()
        .map(|e| TxMetadataHydration {
            txid: e.txid.clone(),
            first_seen: (e.time > 0).then_some(e.time),
            fee: Some(e.fee),
            vsize: Some(e.vsize),
            value: None,
            flags: super::heartbeat_sync::TxFlags::from_mempool_entry(
                e.is_rbf,
                e.is_segwit,
                e.is_package,
                e.is_1p1c,
                e.is_cpfp,
                e.is_chain,
            ),
            op_return_text: None,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The price refresher must run faster than the price cache expires.
    ///
    /// These two were literals sixty lines apart and drifted: a 90s refresh
    /// against a 60s TTL meant the entry was expired for 30s of every 90s
    /// cycle. The ZMQ whale path reads this cache with `get`, which respects
    /// the TTL and does not repopulate, so in those windows it fell back to a
    /// price of 0.0, `value_usd` computed to 0, nothing could clear the $1M
    /// whale threshold, and arrivals were silently not flagged. Production
    /// showed 114,557 misses against 681,164 hits on a single-key cache with a
    /// live refresher, which is the signature.
    #[test]
    fn price_refresh_beats_the_price_ttl() {
        assert!(
            PRICE_REFRESH_INTERVAL < PRICE_CACHE_TTL,
            "refresh every {:?} against a {:?} TTL leaves the cache empty for \
             {:?} of every cycle, and whale detection reads 0 in that window",
            PRICE_REFRESH_INTERVAL,
            PRICE_CACHE_TTL,
            PRICE_REFRESH_INTERVAL.saturating_sub(PRICE_CACHE_TTL),
        );
        // And with enough slack that one failed fetch does not open a hole.
        assert!(
            PRICE_REFRESH_INTERVAL * 2 > PRICE_CACHE_TTL,
            "one missed refresh should still leave a valid entry"
        );
    }
}
