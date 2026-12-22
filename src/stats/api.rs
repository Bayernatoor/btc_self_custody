//! REST API endpoints for the stats module.
//!
//! These endpoints serve the Axum JSON API (used by external clients).
//! Leptos frontend components use server functions in `server_fns.rs` instead.
//! All routes are nested under `/api/stats` by `main.rs`.
//!
//! ## Endpoints
//!
//! - `GET /api/stats/blocks?from=&to=` - Block data by height range (default: last 144 blocks)
//! - `GET /api/stats/blocks/:height` - Single block detail
//! - `GET /api/stats/stats` - DB summary (block count, height range)
//! - `GET /api/stats/cache-stats` - Per-method RPC cache hit/miss/error counters
//! - `GET /api/stats/live` - Real-time node + mempool + network stats
//! - `GET /api/stats/op-returns?from=&to=` - OP_RETURN protocol breakdown (default: last 10k blocks)
//! - `GET /api/stats/aggregates/daily?from=&to=` - Daily aggregated metrics by timestamp
//! - `GET /api/stats/signaling?bit=N` or `?method=locktime` - Per-block signaling status
//! - `GET /api/stats/signaling/periods?bit=N` - Signaling % per 2016-block retarget period
//! - `GET /api/stats/heartbeat` - SSE stream for real-time mempool txs and block notifications
//!
//! ## Caching Strategy
//!
//! All handlers use HTTP Cache-Control headers (5-10s max-age) for the browser
//! / CDN layer. Bitcoin Core RPC calls are cached inside `BitcoinRpc` per method
//! (see `rpc_cache.rs`) with TTLs of 1-60s, singleflight dedup against
//! `cs_main`-stall request floods, and stale-on-error fallback. There is no
//! separate handler-level cache for `/live`: the RPC cache handles it.
//! External HTTP price data (mempool.space) retains its own 60s cache with an
//! atomic guard against concurrent refreshes.
//!
//! ## SSE Connection Limiting
//!
//! The heartbeat SSE endpoint is capped at 256 concurrent connections via an
//! `AtomicUsize` counter with an RAII guard that decrements on drop.

use std::collections::HashMap;
use std::convert::Infallible;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use tokio::sync::broadcast;

use axum::extract::{Path, Query, State};
use axum::http::header;
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::Json;
use futures::stream::Stream;
use serde::Deserialize;

/// Wrap a JSON value with a `Cache-Control: public, max-age=N` header.
fn cached_json(
    value: serde_json::Value,
    max_age: u32,
) -> ([(header::HeaderName, String); 1], Json<serde_json::Value>) {
    (
        [(header::CACHE_CONTROL, format!("public, max-age={max_age}"))],
        Json(value),
    )
}

type CachedResponse =
    ([(header::HeaderName, String); 1], Json<serde_json::Value>);

use super::cache::{Cache, CacheCell, CacheRegistry, CacheTag};
use super::db::{self, DbPool};
use super::error::StatsError;
use super::rpc::{BitcoinRpc, PriceInfo};
use super::types::PricePoint;

/// Canonical cache key for the full-chain `ALL` range across Logbook caches
/// (`range_summary_cache`, `extremes_cache`, `mining_price_cache`).
///
/// The frontend requests `(0, now.div_ceil(3600) * 3600)` while startup and
/// `OnNewBlock` pre-warmers know only the tip block's timestamp; normalizing
/// any `from_ts == 0 && to_ts >= tip_ts` request onto this single key guarantees
/// a 100% cache hit rate on `ALL`.
pub(crate) const ALL_RANGE_CACHE_KEY: (u64, u64) = (0, u64::MAX);

/// Shared application state for the stats module. Holds the DB pool,
/// RPC client, and all in-memory caches. Wrapped in `Arc` and passed
/// to all handlers.
///
/// All caches go through `Cache<K, V>` (see `super::cache`) and are
/// constructed via `StatsStateBuilder` (below). Trigger sites for
/// invalidation (block poller, ZMQ `hashblock` handler) call
/// `state.invalidate(tag)`; the registry fans out to every cache
/// subscribed to that tag. Adding a new cache is one line and the
/// invalidation wiring cannot be forgotten.
pub struct StatsState {
    pub db: DbPool,
    pub rpc: BitcoinRpc,
    /// Routes `state.invalidate(tag)` to subscribed caches. Constructed
    /// via `StatsStateBuilder::into_registry()` so every cache built
    /// through the builder is wired in automatically.
    pub cache_registry: CacheRegistry,
    /// Latest BTC/USD price. 60s TTL. Background task at startup.rs
    /// refreshes every 90s; no invalidation tag because the refresh
    /// task owns the freshness contract. Singleflight is handled by
    /// `Cache::get_or_compute` so concurrent readers on cold cache
    /// share one upstream HTTP request.
    pub price_cache: Arc<Cache<(), PriceInfo>>,
    /// UTXO set size. Background task at startup.rs overwrites every
    /// 10 minutes; readers do not refresh on miss (return 0 instead).
    /// `permanent` because TTL doesn't apply, the background task is
    /// the freshness mechanism.
    pub utxo_count: Arc<Cache<(), u64>>,
    /// Stats summary cache. Invalidated on new block via the registry.
    pub stats_summary_cache: Arc<Cache<(), super::types::StatsSummary>>,
    /// Daily aggregate cache, keyed by (from_ts, to_ts). 120s TTL.
    /// Invalidated on new block (today's bucket may shift).
    pub daily_cache: Arc<Cache<(u64, u64), Vec<super::types::DailyAggregate>>>,
    /// Block height -> timestamp cache. Immutable data so no TTL or
    /// invalidation; entries are written once and live for the process.
    pub block_ts_cache: Arc<Cache<u64, u64>>,
    /// Signaling per-block cache, keyed by `"bit:N:from:to"` or
    /// `"locktime:from:to"`. 60s TTL, no invalidation tag (preserves
    /// pre-existing TTL-only behavior; the cache key already changes
    /// when from/to advance).
    pub signaling_blocks_cache: Arc<
        Cache<
            String,
            (Vec<super::types::SignalingBlock>, super::types::PeriodStats),
        >,
    >,
    /// Signaling-periods cache, keyed by `"bit:N"` or `"locktime"`.
    /// 60s TTL, no invalidation tag (TTL-only, matches pre-existing).
    pub signaling_periods_cache:
        Arc<Cache<String, Vec<super::db::SignalingPeriod>>>,
    /// Full price-history dataset (singleton). 1h TTL, no invalidation
    /// tag. Pre-existing code keyed by `(0, u64::MAX)` and ignored
    /// the key on read; collapsed to `()` here.
    pub price_history_cache: Arc<Cache<(), Vec<PricePoint>>>,
    /// Range summary cache, keyed by `(from_ts, to_ts)` (`ALL_RANGE_CACHE_KEY` for ALL).
    /// 1h TTL + invalidated and background-rewarmed on new block.
    pub range_summary_cache: Arc<Cache<(u64, u64), super::types::RangeSummary>>,
    /// The two histogram endpoints, keyed by (from_ts, to_ts).
    ///
    /// These were the only range-keyed endpoints without a cache, and the
    /// time histogram is the most expensive query the site runs: a `LAG`
    /// window function over every block in the window, which cannot use an
    /// index for its ordering. Measured against the 968,041-row table it
    /// takes **1.53 s at the ALL range** and 0.42 s over five years, on a
    /// desktop; the droplet has 2 vCPU. The answer is identical for every
    /// visitor until the next block, so it was being recomputed per request
    /// for nothing.
    pub time_histogram_cache:
        Arc<Cache<(u64, u64), Vec<super::types::HistogramBucket>>>,
    pub fullness_histogram_cache:
        Arc<Cache<(u64, u64), Vec<super::types::HistogramBucket>>>,
    /// Extremes cache, keyed by `(from_ts, to_ts)` (`ALL_RANGE_CACHE_KEY` for ALL).
    /// 1h TTL + invalidated and background-rewarmed on new block.
    pub extremes_cache: Arc<Cache<(u64, u64), super::types::ExtremesData>>,
    /// Lookout aggregate stats cache, keyed by bucketed `since` (0 for ALL).
    /// 1h TTL + invalidated on new block, pre-warmed for ALL at startup so
    /// clicking ALL never triggers repeated multi-million-row scans.
    pub notable_stats_cache: Arc<Cache<u64, super::types::NotableStatsInfo>>,
    /// Logbook mining + price summary cache, keyed by `(from_ts, to_ts)`
    /// (`ALL_RANGE_CACHE_KEY` for ALL). 1h TTL + invalidated and background-rewarmed
    /// on new block so the ALL miner scan isn't recomputed per request.
    pub mining_price_cache:
        Arc<Cache<(u64, u64), super::types::MiningPriceSummary>>,
    /// In-memory `daily_prices` lookup table (singleton). 1h TTL + invalidated
    /// when a new daily close is upserted, avoiding 5,947-row SQLite loads per request.
    pub daily_price_table_cache:
        Arc<Cache<(), super::daily_prices::PriceTable>>,
    /// Bounded cache for `/api/stats/tx/{txid}` verbosity-2 responses (256 entries,
    /// 10m TTL, invalidated on new block, block inclusion, and RBF replacement).
    /// Singleflight coalesces concurrent clicks and hover prefetches on the same tx.
    pub tx_detail_cache: Arc<Cache<String, serde_json::Value>>,
    /// Bounded 30s negative cache (4,096 entries) for confirmed Core `-5`
    /// not-found txids so random-txid probing cannot amplify into Start9 disk
    /// `txindex` scans. Bypassed whenever `heartbeat_store` sees the tx live.
    pub tx_not_found_cache: Arc<Cache<String, ()>>,
    /// Concurrency cap (4 permits) for uncached interactive Core RPC lookups
    /// (`/api/stats/tx/{txid}`, RBF fallback) so traffic spikes never saturate
    /// Start9's `rpcthreads=16` pool.
    pub interactive_rpc_sem: Arc<tokio::sync::Semaphore>,
    /// Extended stats series cache (per-block or daily), keyed by `(from_ts, to_ts, is_daily)`.
    pub extended_series_cache:
        Arc<Cache<(u64, u64, bool), super::types::ExtendedSeriesData>>,
    /// Merged-mining commitment series cache, keyed by `(from_ts, to_ts, is_daily)`.
    pub merged_mining_cache:
        Arc<Cache<(u64, u64, bool), super::types::MergedMiningSeriesData>>,
    /// Horizon live BIP-9 version-bit scan (singleton, invalidated on new block).
    pub horizon_bit_scan_cache: Arc<Cache<(), super::types::HorizonBitScan>>,
    /// Horizon historical soft-fork activation curves (immutable historical windows).
    pub horizon_history_cache:
        Arc<Cache<(), Vec<super::types::HorizonActivationCurve>>>,
    /// Unified `/observatory` Readings snapshot (30s TTL + invalidated on new block).
    pub readings_snapshot_cache: Arc<Cache<(), super::types::ReadingsSnapshot>>,
    /// Almanac "On This Day" cache (366 date keys max, 30m TTL + OnNewBlock).
    pub on_this_day_cache: Arc<Cache<(u32, u32), super::types::OnThisDayData>>,
    /// Mining pool share cache keyed by `(is_daily, from, to)` (5m TTL + OnNewBlock).
    pub miner_dominance_cache:
        Arc<Cache<(bool, u64, u64), Vec<super::types::MinerShare>>>,
    /// Monthly empty-block histogram cache keyed by `(from_h, to_h)` (5m TTL + OnNewBlock).
    pub empty_blocks_monthly_cache:
        Arc<Cache<(u64, u64), Vec<super::types::HistogramBucket>>>,
    /// Empty-blocks-by-pool cache keyed by `(from_h, to_h)` (5m TTL + OnNewBlock).
    pub empty_blocks_by_pool_cache:
        Arc<Cache<(u64, u64), Vec<super::types::HistogramBucket>>>,
    /// Observed post-quantum spend count cache (5m TTL + OnNewBlock).
    pub quantum_safe_count_cache: Arc<Cache<(), u64>>,
    /// Cached `(rolling_median_fee_rate, tip_height)` for ZMQ fee-outlier and
    /// prevout classification (5m TTL + OnNewBlock). Prevents per-tx SQLite
    /// rolling-median queries during `>= 50 sat/vB` fee spikes.
    pub fee_baseline_cache: Arc<Cache<(), (f64, Option<u64>)>>,
    /// Cumulative chain size cache keyed by `(is_timestamp, cutoff)` (1h TTL +
    /// OnNewBlock, pre-warmed for whole-chain total & 1Y cutoff so every chart
    /// route avoids two uncached 980k-row scans on initial load).
    pub cumulative_size_cache: Arc<Cache<(bool, u64), u64>>,
    /// Broadcast channel for real-time heartbeat events (ZMQ → SSE).
    pub heartbeat_tx: broadcast::Sender<super::zmq_subscriber::HeartbeatEvent>,
    /// Authoritative in-memory state owner for Heartbeat Phase 2 sync.
    pub heartbeat_store: Arc<super::heartbeat_state::HeartbeatStore>,
    pub(crate) heartbeat_blocks: super::zmq_subscriber::BlockJobs,
    /// Shared peel-chain tracker updated on confirmed blocks (Lookout v2).
    pub peel_tracker: Arc<std::sync::Mutex<super::notable::PeelTracker>>,
    /// In-memory map of spent outpoints -> unconfirmed `fee_outlier` txid so
    /// RBF replacement wars supersede the prior unconfirmed row instead of
    /// piling up hundreds of dead ghosts.
    pub fee_outlier_rbf_guard: Arc<
        std::sync::Mutex<
            std::collections::HashMap<super::notable::Outpoint, String>,
        >,
    >,
    /// Bounded in-memory outpoint tracker for general mempool RBF replacement
    /// detection across all live ZMQ transactions.
    pub rbf_tracker: Arc<std::sync::Mutex<super::notable::RbfTracker>>,
    /// In-memory O(1) structural script template registry ("Mempool Goggles").
    pub template_registry:
        Arc<std::sync::RwLock<super::script_templates::TemplateRegistry>>,
    /// Optional rate-limited webhook dispatcher for first-ever script templates.
    pub novel_script_notifier:
        Arc<super::script_templates::NovelScriptNotifier>,
    /// Wake handle for the background SQLite block-ingest loop in `startup.rs`.
    /// Signaled immediately when ZMQ `hashblock` publishes or retires a block
    /// so `blocks` + `readings_snapshot_cache` catch up right away instead of
    /// sleeping up to 15 seconds behind `/api/stats/live`.
    pub block_ingest_notify: Arc<tokio::sync::Notify>,
    /// Active SSE connection count (guard against connection exhaustion).
    pub sse_connections: AtomicUsize,
    /// Peak concurrent SSE connections observed since startup.
    pub sse_connections_peak: AtomicUsize,
    /// Cumulative accepted SSE connections since startup.
    pub sse_connections_total: AtomicU64,
    /// Cumulative SSE connections rejected due to hitting `MAX_SSE_CONNECTIONS`.
    pub sse_rejections_total: AtomicU64,
    /// Path to the SQLite database file (used strictly internally by the private
    /// ops listener to `stat()` main/wal/shm byte sizes; never returned in API
    /// or metrics payloads).
    pub db_path: PathBuf,
    /// Process startup monotonic timestamp for uptime reporting.
    pub started_at: Instant,
    /// Process shutdown signal (`false` -> `true` on SIGTERM/SIGINT) so
    /// long-lived SSE streams and background writers exit cleanly before the
    /// final SQLite WAL checkpoint.
    pub shutdown_tx: tokio::sync::watch::Sender<bool>,
    /// 3-state coordinator (`0 = idle`, `1 = running`, `2 = rerun`) for the
    /// background Logbook `ALL` cache warmer, scoped per `StatsState` instance
    /// so back-to-back blocks coalesce with zero lost wakeups.
    pub logbook_all_warm_state: std::sync::atomic::AtomicU8,
}

impl StatsState {
    /// Fan an invalidation event out to every cache registered for `tag`.
    /// Trigger sites (block poller, ZMQ hashblock handler, etc.) call
    /// this once per event; the registry handles fan-out. Replaces the
    /// hand-rolled `.take()` chain that previously lived in `startup.rs`.
    pub fn invalidate(&self, tag: CacheTag) {
        self.cache_registry.invalidate(tag);
    }
}

/// Helper for constructing the cache layer of `StatsState`. Each
/// `cache(...)` call builds a `Cache<K, V>`, registers it with the
/// internal `CacheRegistry` under each provided tag, and returns an
/// `Arc<Cache<K, V>>` the caller stores on the `StatsState` field.
/// `into_registry()` consumes the builder and yields the populated
/// registry, which the caller assigns to `StatsState::cache_registry`.
///
/// Adding a new cache is one line; the registration step is not
/// optional, so a cache cannot ship without an invalidation contract.
#[derive(Default)]
pub struct StatsStateBuilder {
    registry: CacheRegistry,
}

impl StatsStateBuilder {
    pub fn new() -> Self {
        Self::default()
    }

    /// Construct a cache, register it under each tag in `tags` (and in
    /// the flat inventory used for stats), then return the `Arc` for
    /// the caller to store on `StatsState`. `name` is a stable string
    /// surfaced in `/api/stats/cache-stats`.
    pub fn cache<K, V>(
        &mut self,
        name: &'static str,
        ttl: Duration,
        tags: &[CacheTag],
    ) -> Arc<Cache<K, V>>
    where
        K: Eq + std::hash::Hash + Clone + Send + Sync + 'static,
        V: Clone + Send + Sync + 'static,
    {
        self.cache_with_capacity(name, ttl, tags, None)
    }

    /// As [`cache`](Self::cache), with an explicit entry cap. Needed for
    /// caches whose working set is legitimately large (`block_timestamps`
    /// holds one entry per height by design), since the default cap is sized
    /// for the range-keyed caches it exists to bound.
    pub fn cache_with_capacity<K, V>(
        &mut self,
        name: &'static str,
        ttl: Duration,
        tags: &[CacheTag],
        capacity: Option<usize>,
    ) -> Arc<Cache<K, V>>
    where
        K: Eq + std::hash::Hash + Clone + Send + Sync + 'static,
        V: Clone + Send + Sync + 'static,
    {
        let mut cache = Cache::new(name, ttl);
        if let Some(capacity) = capacity {
            cache = cache.with_capacity(capacity);
        }
        for &tag in tags {
            cache = cache.invalidated_by(tag);
        }
        let arc = Arc::new(cache);
        let cell: Arc<dyn CacheCell> = arc.clone();
        self.registry.register(cell.clone());
        for &tag in tags {
            self.registry.subscribe(tag, cell.clone());
        }
        arc
    }

    /// Consume the builder and return the populated registry.
    pub fn into_registry(self) -> CacheRegistry {
        self.registry
    }
}

/// Maximum concurrent SSE connections before rejecting new ones.
pub(crate) const MAX_SSE_CONNECTIONS: usize = 256;

/// Largest height span `/op-returns` will serve. Matches its own default
/// window, so it clamps only explicitly over-wide requests.
const MAX_OP_RETURN_SPAN: u64 = 10_000;

/// Arc-wrapped stats state, used as Axum extractor in all handlers.
pub type SharedStatsState = Arc<StatsState>;

/// RAII guard that decrements SSE connection count on drop.
struct SseConnectionGuard(Arc<StatsState>);

impl Drop for SseConnectionGuard {
    fn drop(&mut self) {
        self.0.sse_connections.fetch_sub(1, Ordering::Relaxed);
    }
}

const MAX_SUPPLY: f64 = 21_000_000.0;

/// Query parameters for block height range endpoints.
#[derive(Deserialize)]
pub struct BlocksQuery {
    /// Start block height (inclusive). Default: max_height - 144.
    pub from: Option<u64>,
    /// End block height (inclusive). Default: max_height.
    pub to: Option<u64>,
}

/// Query parameters for timestamp range endpoints.
#[derive(Deserialize)]
pub struct TimestampQuery {
    /// Start timestamp in unix seconds. Default: 0.
    pub from: Option<u64>,
    /// End timestamp in unix seconds. Default: u64::MAX.
    pub to: Option<u64>,
}

/// Query parameters for signaling endpoints.
#[derive(Deserialize)]
pub struct SignalingQuery {
    /// Version bit number (0-28) for BIP9 signaling. Default: 0.
    pub bit: Option<u32>,
    /// Signaling method: "bit" (default) or "locktime" (BIP-54).
    pub method: Option<String>,
    pub from: Option<u64>,
    pub to: Option<u64>,
}

/// Query parameters for signaling periods endpoint.
#[derive(Deserialize)]
pub struct SignalingPeriodsQuery {
    pub bit: Option<u32>,
    pub method: Option<String>,
}

/// GET /api/blocks - query blocks by height range.
/// Defaults to the last 144 blocks (~1 day) if no range is specified.
/// Caps spans to [`super::types::MAX_PER_BLOCK_RANGE`] to prevent full-chain OOMs.
pub async fn get_blocks(
    State(state): State<SharedStatsState>,
    Query(params): Query<BlocksQuery>,
) -> Result<Json<serde_json::Value>, StatsError> {
    if let (Some(f), Some(t)) = (params.from, params.to) {
        if f > t {
            return Err(StatsError::BadRequest(
                "from must not exceed to".into(),
            ));
        }
        if super::types::block_range_too_large(f, t) {
            return Err(StatsError::BadRequest(format!(
                "Block range too large (max {} blocks)",
                super::types::MAX_PER_BLOCK_RANGE
            )));
        }
    }

    let db = state.db.clone();
    let blocks = tokio::task::spawn_blocking(move || {
        let conn = db
            .get()
            .map_err(|e| StatsError::Rpc(format!("DB pool: {e}")))?;

        let (from, to) = match (params.from, params.to) {
            (Some(f), Some(t)) => (f, t),
            _ => {
                let stats = db::query_stats(&conn)?;
                match stats {
                    Some(s) => {
                        let to = params.to.unwrap_or(s.max_height);
                        let from =
                            params.from.unwrap_or(to.saturating_sub(144));
                        (from, to)
                    }
                    None => return Ok(Vec::new()),
                }
            }
        };

        if from > to {
            return Err(StatsError::BadRequest(
                "from must not exceed to".into(),
            ));
        }
        if super::types::block_range_too_large(from, to) {
            return Err(StatsError::BadRequest(format!(
                "Block range too large (max {} blocks)",
                super::types::MAX_PER_BLOCK_RANGE
            )));
        }

        db::query_blocks(&conn, from, to).map_err(StatsError::Db)
    })
    .await
    .map_err(|e| StatsError::Rpc(format!("blocks task failed: {e}")))??;

    Ok(Json(serde_json::json!({ "blocks": blocks })))
}

/// GET /api/blocks/:height - single block detail with coinbase metadata.
pub async fn get_block_detail(
    State(state): State<SharedStatsState>,
    Path(height): Path<u64>,
) -> Result<Json<serde_json::Value>, StatsError> {
    let db = state.db.clone();
    let block = tokio::task::spawn_blocking(move || {
        let conn = db
            .get()
            .map_err(|e| StatsError::Rpc(format!("DB pool: {e}")))?;
        db::query_block_by_height(&conn, height).map_err(StatsError::Db)
    })
    .await
    .map_err(|e| StatsError::Rpc(format!("block detail task failed: {e}")))??;
    match block {
        Some(b) => {
            let mut value = serde_json::to_value(b)
                .map_err(|e| StatsError::Rpc(e.to_string()))?;
            let landmarks: Vec<serde_json::Value> =
                super::hall_of_fame_data::HALL_OF_FAME
                    .iter()
                    .filter(|e| e.block == Some(height))
                    .map(|e| {
                        serde_json::json!({
                            "slug": e.slug,
                            "title": e.title,
                            "description": e.description,
                            "category": e.category.label(),
                            "color": e.category.color(),
                            "date": e.date,
                            "txid": e.txid,
                        })
                    })
                    .collect();
            if !landmarks.is_empty() {
                if let Some(obj) = value.as_object_mut() {
                    obj.insert(
                        "landmarks".to_string(),
                        serde_json::Value::Array(landmarks),
                    );
                }
            }
            Ok(Json(value))
        }
        // A 200 carrying {"error": ...} is worse than either a 200 or a 404:
        // every caller has to inspect the body to learn it failed.
        None => Err(StatsError::NotFound("Block not found".into())),
    }
}

/// Return `true` if a raw IP token represents a loopback address.
fn is_loopback_ip(raw: &str) -> bool {
    let trimmed = raw.trim().trim_matches('"');
    if let Ok(ip) = trimmed.parse::<std::net::IpAddr>() {
        return ip.is_loopback();
    }
    trimmed.eq_ignore_ascii_case("localhost")
}

/// Reject proxied public requests (`X-Forwarded-For` / `X-Real-IP` with a
/// non-loopback address) while allowing direct local requests and localhost
/// tests (`probe-endpoints.sh`, integration tests).
fn ensure_loopback_only(
    headers: &axum::http::HeaderMap,
) -> Result<(), StatsError> {
    for val in headers.get_all("x-forwarded-for") {
        let Ok(xff) = val.to_str() else {
            return Err(StatsError::Forbidden(
                "cache-stats is restricted to localhost".into(),
            ));
        };
        if xff
            .split(',')
            .any(|part| !part.trim().is_empty() && !is_loopback_ip(part))
        {
            return Err(StatsError::Forbidden(
                "cache-stats is restricted to localhost".into(),
            ));
        }
    }
    for val in headers.get_all("x-real-ip") {
        let Ok(real_ip) = val.to_str() else {
            return Err(StatsError::Forbidden(
                "cache-stats is restricted to localhost".into(),
            ));
        };
        if !real_ip.trim().is_empty() && !is_loopback_ip(real_ip) {
            return Err(StatsError::Forbidden(
                "cache-stats is restricted to localhost".into(),
            ));
        }
    }
    Ok(())
}

/// Query parameters for `GET /api/stats/health`.
#[derive(Deserialize)]
pub struct HealthQuery {
    /// When set to `true` (`?strict=true` or `?strict=1`), returns HTTP 503 if
    /// the database tip is critically stale (>2h) or upstream RPCs are serving
    /// stale data. Default `false` returns 200 whenever SQLite is responsive so
    /// a transient Start9 hiccup during deploy does not trigger a false rollback.
    #[serde(default)]
    pub strict: Option<String>,
}

/// GET /api/stats/health - lightweight machine-readable health endpoint for
/// deploy verification and external uptime monitors.
pub async fn get_health(
    State(state): State<SharedStatsState>,
    Query(params): Query<HealthQuery>,
) -> (axum::http::StatusCode, Json<serde_json::Value>) {
    let strict = matches!(
        params.strict.as_deref(),
        Some("1") | Some("true") | Some("yes")
    );
    let db = state.db.clone();
    let db_res = tokio::task::spawn_blocking(move || {
        let conn = db.get().map_err(|e| format!("DB pool: {e}"))?;
        let stats =
            db::query_stats(&conn).map_err(|e| format!("DB query: {e}"))?;
        Ok::<_, String>(stats)
    })
    .await;

    let (db_ok, tip_height, tip_ts, block_count) = match db_res {
        Ok(Ok(Some(s))) => (
            true,
            Some(s.max_height),
            Some(s.latest_timestamp),
            s.block_count,
        ),
        Ok(Ok(None)) => (true, None, None, 0),
        _ => (false, None, None, 0),
    };

    let now_unix = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let db_tip_age_secs = tip_ts.map(|ts| now_unix.saturating_sub(ts));
    let rpc_stale = state
        .rpc
        .cache_stats()
        .iter()
        .any(|(_, s)| s.in_error && s.age_seconds.is_none_or(|a| a > 300));
    let hb = state.heartbeat_store.health_summary();
    let sse_connections = state.sse_connections.load(Ordering::Relaxed);

    let tip_stale = db_tip_age_secs.is_some_and(|age| age > 7_200);
    let degraded = !db_ok || tip_stale || rpc_stale;
    let status_code = if !db_ok || (strict && degraded) {
        axum::http::StatusCode::SERVICE_UNAVAILABLE
    } else {
        axum::http::StatusCode::OK
    };

    (
        status_code,
        Json(serde_json::json!({
            "status": if !db_ok { "error" } else if degraded { "degraded" } else { "ok" },
            "db_ok": db_ok,
            "db_block_count": block_count,
            "db_tip_height": tip_height,
            "db_tip_age_secs": db_tip_age_secs,
            "rpc_stale": rpc_stale,
            "heartbeat": hb,
            "sse_connections": sse_connections,
        })),
    )
}

/// GET /api/stats/cache-stats - per-method RPC cache hit/miss/error counters.
/// Useful for tuning TTLs in production: if a slot shows low hit rate (<80%)
/// the TTL may be too short or traffic too bursty; if stale_served > 0 Core
/// was unreachable at some point and the stale-on-error fallback kicked in.
/// Restricted to loopback requests when behind a reverse proxy.
pub async fn get_cache_stats(
    State(state): State<SharedStatsState>,
    headers: axum::http::HeaderMap,
) -> Result<CachedResponse, StatsError> {
    ensure_loopback_only(&headers)?;
    // TTL-based slots (live-stats RPCs): report staleness, errors, age.
    let slots: Vec<serde_json::Value> = state
        .rpc
        .cache_stats()
        .into_iter()
        .map(|(method, stats)| {
            let total = stats.hits + stats.misses;
            let hit_rate = if total == 0 {
                0.0
            } else {
                stats.hits as f64 / total as f64
            };
            serde_json::json!({
                "method": method,
                "hits": stats.hits,
                "misses": stats.misses,
                "errors": stats.errors,
                "stale_served": stats.stale_served,
                "hit_rate": (hit_rate * 1000.0).round() / 1000.0,
                "age_seconds": stats.age_seconds,
            })
        })
        .collect();
    // LRU-based slots (immutable block data): report capacity utilization.
    let blocks: Vec<serde_json::Value> = state
        .rpc
        .block_cache_stats()
        .into_iter()
        .map(|(method, stats)| {
            let total = stats.hits + stats.misses;
            let hit_rate = if total == 0 {
                0.0
            } else {
                stats.hits as f64 / total as f64
            };
            serde_json::json!({
                "method": method,
                "hits": stats.hits,
                "misses": stats.misses,
                "size": stats.size,
                "capacity": stats.capacity,
                "hit_rate": (hit_rate * 1000.0).round() / 1000.0,
            })
        })
        .collect();
    // Application-level caches (Cache<K, V> in cache.rs). Reports the
    // entry count and hit/miss counters captured by the primitive.
    // Capacity is omitted because B has no bound; A will add a
    // capacity field once bounded LRU lands.
    let application: Vec<serde_json::Value> = state
        .cache_registry
        .all_stats()
        .into_iter()
        .map(|s| {
            serde_json::json!({
                "name": s.name,
                "size": s.size,
                "hits": s.hits,
                "misses": s.misses,
                "refreshes": s.refreshes,
                "hit_rate": (s.hit_rate() * 1000.0).round() / 1000.0,
            })
        })
        .collect();
    // 0s cache on this endpoint: operators need to see current state
    Ok(cached_json(
        serde_json::json!({
            "slots": slots,
            "blocks": blocks,
            "application": application,
        }),
        0,
    ))
}

/// GET /api/stats - database summary (block count, height range). Cache: 60s + OnNewBlock.
pub async fn get_stats(
    State(state): State<SharedStatsState>,
) -> Result<CachedResponse, StatsError> {
    let db = state.db.clone();
    let summary = state
        .stats_summary_cache
        .clone()
        .get_or_compute((), || async move {
            tokio::task::spawn_blocking(move || {
                let conn = db
                    .get()
                    .map_err(|e| StatsError::Rpc(format!("DB pool: {e}")))?;
                let stats = db::query_stats(&conn)?;
                Ok::<_, StatsError>(match stats {
                    Some(s) => super::types::StatsSummary {
                        block_count: s.block_count,
                        min_height: s.min_height,
                        max_height: s.max_height,
                        latest_timestamp: s.latest_timestamp,
                    },
                    None => super::types::StatsSummary {
                        block_count: 0,
                        min_height: 0,
                        max_height: 0,
                        latest_timestamp: 0,
                    },
                })
            })
            .await
            .map_err(|e| StatsError::Rpc(format!("stats task failed: {e}")))?
        })
        .await?;
    Ok(cached_json(
        serde_json::to_value(summary)
            .map_err(|e| StatsError::Rpc(e.to_string()))?,
        10,
    ))
}

/// GET /api/stats/live - real-time node, mempool, and network stats.
///
/// No dedicated handler-level cache. The underlying RPC calls are cached in
/// `BitcoinRpc` per method (see `rpc_cache.rs`); that layer handles singleflight
/// dedup, per-method TTLs, and stale-on-error fallback. If any RPC call fell
/// back to a stale value, the response JSON includes `"stale": true` so the
/// client can surface a "data may be outdated" indicator.
pub async fn get_live(
    State(state): State<SharedStatsState>,
) -> Result<CachedResponse, StatsError> {
    let t_total = Instant::now();

    // Parallelize all RPC calls for faster response.
    // Each branch is wrapped to capture per-call latency for slow-request diagnostics.
    let (br, mr, hr, fr, hfr) = tokio::join!(
        async {
            let s = Instant::now();
            let r = state.rpc.get_blockchain_info().await;
            (r, s.elapsed())
        },
        async {
            let s = Instant::now();
            let r = state.rpc.get_mempool_info().await;
            (r, s.elapsed())
        },
        async {
            let s = Instant::now();
            let r = state.rpc.get_network_hashps().await;
            (r, s.elapsed())
        },
        async {
            let s = Instant::now();
            let r = state.rpc.estimate_smart_fee(1).await;
            (r, s.elapsed())
        },
        async {
            let s = Instant::now();
            let r = state.rpc.estimate_smart_fee(6).await;
            (r, s.elapsed())
        },
    );
    let (blockchain_res, t_blockchain) = br;
    let (mempool_res, t_mempool) = mr;
    let (hashrate_res, t_hashrate) = hr;
    let (fee_res, t_fee) = fr;
    let (hour_fee_res, _t_hour_fee) = hfr;

    // Feed the latest aggregate mempool reading into Heartbeat v2 state before
    // bubbling up any RPC error so both fresh readings and outages propagate.
    let now_secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    match &mempool_res {
        Ok((info, m_stale)) => {
            let observed_at = now_secs.saturating_sub(
                state.rpc.mempool_cache_age_secs().unwrap_or(0),
            );
            state.heartbeat_store.update_node_mempool(Some(
                super::heartbeat_sync::NodeMempoolAggregate {
                    tx_count: info.size,
                    vbytes: info.bytes,
                    observed_at,
                    stale: *m_stale,
                },
            ));
        }
        Err(_) => {
            state.heartbeat_store.update_node_mempool(None);
        }
    }

    // Track staleness across the four RPCs. Any OR-combines to response-level.
    let mut stale = false;

    let (blockchain, b_stale) = blockchain_res?;
    stale |= b_stale;
    let (mempool, m_stale) = mempool_res?;
    stale |= m_stale;
    // A hard RPC failure means the value below is a zero placeholder, not a
    // reading, so it must mark the response stale. Returning `false` here
    // claimed the zeros were current, while the server-fn twin
    // (`fetch_live_stats`) sets `stale = true` on the same path. The client
    // renders a "data may be outdated" banner off this flag, so the two
    // entry points disagreed about whether to warn the user.
    let (hashrate, h_stale) = hashrate_res.unwrap_or_else(|e| {
        tracing::warn!("Failed to fetch hashrate: {e}");
        (0.0, true)
    });
    stale |= h_stale;
    let (next_block_fee, f_stale) = fee_res.unwrap_or_else(|e| {
        tracing::warn!("Failed to fetch fee estimate: {e}");
        (0.0, true)
    });
    stale |= f_stale;
    let (hour_fee, hf_stale) = hour_fee_res.unwrap_or_else(|e| {
        tracing::warn!("Failed to fetch 6-block fee estimate: {e}");
        (0.0, true)
    });
    stale |= hf_stale;

    // Price via CachedSlot SWR (60s TTL, 5s timeout, stale-on-error) so a
    // mempool.space outage never stalls /api/stats/live for 30s or drops price
    // to 0 while a previous reading exists.
    let t_price_start = Instant::now();
    let cache_was_warm = state.price_cache.get(&()).is_some();
    let price_usd = match state.rpc.fetch_price_cached_swr().await {
        Ok((price, _stale)) => {
            let usd = price.usd;
            state.price_cache.insert((), price);
            usd
        }
        Err(e) => {
            tracing::warn!("Failed to fetch price: {e}");
            state.price_cache.get(&()).map(|p| p.usd).unwrap_or(0.0)
        }
    };
    let price_did_fetch = !cache_was_warm;
    let t_price = if price_did_fetch {
        t_price_start.elapsed()
    } else {
        std::time::Duration::ZERO
    };

    let total_supply = super::types::calc_supply(blockchain.blocks);
    let percent_issued = (total_supply / MAX_SUPPLY) * 100.0;

    let sats_per_dollar = if price_usd > 0.0 {
        (100_000_000.0 / price_usd).round() as u64
    } else {
        0
    };
    let market_cap = price_usd * total_supply;
    let chain_size_gb = blockchain.size_on_disk as f64 / 1_000_000_000.0;

    let utxo_count = state.utxo_count.get(&()).unwrap_or(0);

    // Slow-request diagnostic: log per-call timings only when the handler
    // exceeds 1s total or any single upstream call exceeds 500ms. Helps
    // identify which RPC (or the mempool.space price fetch) is responsible
    // for the occasional 10+s "pending" hang seen in production.
    let total = t_total.elapsed();
    let slow_call = std::time::Duration::from_millis(500);
    if total > std::time::Duration::from_secs(1)
        || t_blockchain > slow_call
        || t_mempool > slow_call
        || t_hashrate > slow_call
        || t_fee > slow_call
        || t_price > slow_call
    {
        tracing::warn!(
            "live_stats slow: total={}ms blockchain={}ms mempool={}ms hashrate={}ms fee={}ms price={}ms (price_fetched={})",
            total.as_millis(),
            t_blockchain.as_millis(),
            t_mempool.as_millis(),
            t_hashrate.as_millis(),
            t_fee.as_millis(),
            t_price.as_millis(),
            price_did_fetch,
        );
    }

    Ok(cached_json(
        serde_json::json!({
            "blockchain": blockchain,
            "mempool": mempool,
            "next_block_fee": next_block_fee,
            "hour_fee": hour_fee,
            "network": {
                "price_usd": price_usd,
                "sats_per_dollar": sats_per_dollar,
                "market_cap_usd": market_cap,
                "total_supply": total_supply,
                "max_supply": MAX_SUPPLY,
                "percent_issued": (percent_issued * 100.0).round() / 100.0,
                "utxo_count": utxo_count,
                "chain_size_gb": (chain_size_gb * 10.0).round() / 10.0,
                "hashrate": hashrate
            },
            "stale": stale,
        }),
        10,
    ))
}

/// GET /api/op-returns - OP_RETURN protocol breakdown by height range.
/// Defaults to the last 10,000 blocks if no range specified.
pub async fn get_op_returns(
    State(state): State<SharedStatsState>,
    Query(params): Query<BlocksQuery>,
) -> Result<Json<serde_json::Value>, StatsError> {
    if let (Some(f), Some(t)) = (params.from, params.to) {
        if f > t {
            return Err(StatsError::BadRequest(
                "from must not exceed to".into(),
            ));
        }
        if t.saturating_sub(f) > MAX_OP_RETURN_SPAN {
            return Err(StatsError::BadRequest(format!(
                "Block range too large: max {MAX_OP_RETURN_SPAN} blocks"
            )));
        }
    }

    let db = state.db.clone();
    let req_from = params.from;
    let req_to = params.to;
    let blocks = tokio::task::spawn_blocking(move || {
        let conn = db
            .get()
            .map_err(|e| StatsError::Rpc(format!("DB pool: {e}")))?;
        let (from, to) = match (req_from, req_to) {
            (Some(f), Some(t)) => (f, t),
            _ => {
                let stats = db::query_stats(&conn)?;
                match stats {
                    Some(s) => {
                        let to = req_to.unwrap_or(s.max_height);
                        let from = req_from.unwrap_or(to.saturating_sub(10000));
                        (from, to)
                    }
                    None => return Ok(Vec::new()),
                }
            }
        };
        if from > to {
            return Err(StatsError::BadRequest(
                "from must not exceed to".into(),
            ));
        }
        // Caller-controlled range on a public endpoint: bound it. The default
        // window is 10k blocks, so this only clamps explicit over-wide requests.
        if to.saturating_sub(from) > MAX_OP_RETURN_SPAN {
            return Err(StatsError::BadRequest(format!(
                "Block range too large: max {MAX_OP_RETURN_SPAN} blocks"
            )));
        }
        Ok(db::query_op_returns(&conn, from, to)?)
    })
    .await
    .map_err(|e| StatsError::Rpc(format!("DB task join: {e}")))??;

    Ok(Json(serde_json::json!({ "blocks": blocks })))
}

/// GET /api/aggregates/daily - daily aggregated metrics by timestamp range.
pub async fn get_daily_aggregates(
    State(state): State<SharedStatsState>,
    Query(params): Query<TimestampQuery>,
) -> Result<CachedResponse, StatsError> {
    let from_ts = params.from.unwrap_or(0);
    let to_ts = params.to.unwrap_or(u64::MAX);
    if from_ts > to_ts {
        return Err(StatsError::BadRequest("Invalid timestamp range".into()));
    }

    // Read the pre-computed rollup and share the 120s cache with the server-fn
    // twin. This handler was left on `query_daily_aggregates`, the raw
    // GROUP BY, when the other side was migrated: with `to` defaulting to
    // u64::MAX it scanned all 965k rows on every uncached public request.
    let db = state.db.clone();
    let days = state
        .daily_cache
        .clone()
        .get_or_compute((from_ts, to_ts), || async move {
            tokio::task::spawn_blocking(move || {
                let conn = db
                    .get()
                    .map_err(|e| StatsError::Rpc(format!("DB pool: {e}")))?;
                let rows =
                    db::query_daily_aggregates_fast(&conn, from_ts, to_ts)?;
                Ok::<_, StatsError>(
                    rows.into_iter()
                        .map(super::types::DailyAggregate::from)
                        .collect(),
                )
            })
            .await
            .map_err(|e| StatsError::Rpc(format!("DB task join: {e}")))?
        })
        .await?;
    Ok(cached_json(serde_json::json!({ "days": days }), 60))
}

/// GET /api/signaling - per-block signaling status (version bits or BIP-54 locktime).
/// Also returns period stats for the current 2016-block retarget window.
/// Caps spans to [`super::types::MAX_SIGNALING_RANGE`] to prevent full-chain OOMs.
pub async fn get_signaling(
    State(state): State<SharedStatsState>,
    Query(params): Query<SignalingQuery>,
) -> Result<Json<serde_json::Value>, StatsError> {
    let bit = params.bit.unwrap_or(0);
    if super::types::version_bit_out_of_range(bit) {
        return Err(StatsError::BadRequest(format!(
            "bit must be 0..={}",
            super::types::MAX_VERSION_BIT
        )));
    }
    if let (Some(f), Some(t)) = (params.from, params.to) {
        if f > t {
            return Err(StatsError::BadRequest(
                "from must not exceed to".into(),
            ));
        }
        if super::types::signaling_range_too_large(f, t) {
            return Err(StatsError::BadRequest(format!(
                "Signaling range too large (max {} blocks)",
                super::types::MAX_SIGNALING_RANGE
            )));
        }
    }
    let use_locktime = params.method.as_deref() == Some("locktime");
    let db = state.db.clone();
    let payload = tokio::task::spawn_blocking(move || {
        let conn = db
            .get()
            .map_err(|e| StatsError::Rpc(format!("DB pool: {e}")))?;

        let stats = db::query_stats(&conn)?;
        let (from, to) = match stats {
            Some(s) => {
                let to = params.to.unwrap_or(s.max_height);
                let from = params.from.unwrap_or(to.saturating_sub(2016));
                (from, to)
            }
            None => {
                return Ok(serde_json::json!({
                    "blocks": [],
                    "period_stats": null
                }))
            }
        };

        if from > to {
            return Err(StatsError::BadRequest(
                "from must not exceed to".into(),
            ));
        }
        if super::types::signaling_range_too_large(from, to) {
            return Err(StatsError::BadRequest(format!(
                "Signaling range too large (max {} blocks)",
                super::types::MAX_SIGNALING_RANGE
            )));
        }

        let blocks = if use_locktime {
            db::query_signaling_locktime(&conn, from, to)?
        } else {
            db::query_signaling_bit(&conn, bit, from, to)?
        };

        // Period stats: retarget block (period_start) is the boundary between periods.
        // "Blocks since adjustment" starts at period_start (inclusive), matching mempool.space.
        let period_start = (to / 2016) * 2016;
        let period_end = period_start + 2015;
        let period_blocks = if use_locktime {
            db::query_signaling_locktime(&conn, period_start, period_end)?
        } else {
            db::query_signaling_bit(&conn, bit, period_start, period_end)?
        };
        let signaled_count =
            period_blocks.iter().filter(|b| b.signaled).count() as u64;
        let mined = period_blocks.len() as u64;
        let pct = if mined > 0 {
            signaled_count as f64 / mined as f64 * 100.0
        } else {
            0.0
        };

        Ok(serde_json::json!({
            "blocks": blocks,
            "period_stats": {
                "period_start": period_start,
                "period_end": period_end,
                "total_blocks": mined,
                "signaled_count": signaled_count,
                "signaled_pct": pct
            }
        }))
    })
    .await
    .map_err(|e| StatsError::Rpc(format!("signaling task failed: {e}")))??;

    Ok(Json(payload))
}

/// GET /api/signaling/periods - signaling percentage per retarget period (all time).
pub async fn get_signaling_periods(
    State(state): State<SharedStatsState>,
    Query(params): Query<SignalingPeriodsQuery>,
) -> Result<Json<serde_json::Value>, StatsError> {
    // Validate before taking a pooled connection, as get_signaling does.
    let bit = params.bit.unwrap_or(0);
    if super::types::version_bit_out_of_range(bit) {
        return Err(StatsError::BadRequest(format!(
            "bit must be 0..={}",
            super::types::MAX_VERSION_BIT
        )));
    }
    let use_locktime = params.method.as_deref() == Some("locktime");
    let cache_key = if use_locktime {
        "locktime".to_string()
    } else {
        format!("bit:{bit}")
    };
    let db = state.db.clone();
    let periods = state
        .signaling_periods_cache
        .clone()
        .get_or_compute(cache_key, || async move {
            tokio::task::spawn_blocking(move || {
                let conn = db
                    .get()
                    .map_err(|e| StatsError::Rpc(format!("DB pool: {e}")))?;
                if use_locktime {
                    db::query_signaling_periods_locktime(&conn)
                        .map_err(StatsError::Db)
                } else {
                    db::query_signaling_periods_bit(&conn, bit)
                        .map_err(StatsError::Db)
                }
            })
            .await
            .map_err(|e| {
                StatsError::Rpc(format!("signaling periods task failed: {e}"))
            })?
        })
        .await?;
    Ok(Json(serde_json::json!({
        "periods": periods
    })))
}

/// Walk unconfirmed parent (`depends`) and child (`spentby`) links around an
/// unconfirmed mempool transaction via level-batched BFS over `getmempoolentry`.
///
/// Budgets are split evenly between ancestors (12 lookups) and descendants (12
/// lookups) so a deep ancestor chain can never starve descendant discovery, and
/// each BFS frontier runs in a single JSON-RPC batch (2-4 HTTP round-trips total
/// instead of up to 24 sequential WireGuard RTTs).
///
/// Effective mining fee rate follows Bitcoin Core's ancestor-set / CPFP rules:
/// - `own_effective = min(base_rate, ancestor_rate)`: a low-fee parent drags a
///   high-fee child down, while a high-fee parent never boosts a low-fee child.
/// - `child_boost = max(descendant ancestor_rate)`: a high-fee child pulls a
///   low-fee parent up via CPFP.
/// - `effective_fee_rate = max(own_effective, child_boost)`.
async fn fetch_mempool_lineage(
    rpc: &super::rpc::BitcoinRpc,
    store: &super::heartbeat_state::HeartbeatStore,
    root_txid: &str,
) -> Option<serde_json::Value> {
    // Generous safety cap per side: covers 100% of Bitcoin Core's default
    // 25-ancestor / 25-descendant policy while bounding custom-policy nodes.
    const MAX_PER_SIDE: usize = 64;

    let root = rpc.get_mempool_entry_lineage(root_txid).await.ok()?;
    let has_family = !root.depends.is_empty()
        || !root.spentby.is_empty()
        || root.ancestorcount > 1
        || root.descendantcount > 1;
    if !has_family {
        return None;
    }

    let entry_to_raw = |entry: &super::rpc::MempoolEntry| {
        let vsize = (entry.vsize > 0).then_some(entry.vsize);
        let fee_sats =
            Some((entry.fees.base.max(0.0) * 100_000_000.0).round() as u64);
        let fee_rate = match (fee_sats, vsize) {
            (Some(f), Some(v)) if v > 0 => Some(f as f64 / v as f64),
            _ => None,
        };
        let ancestor_rate = if entry.ancestorsize > 0 {
            let anc_sats =
                (entry.fees.ancestor.max(0.0) * 100_000_000.0).round();
            Some(anc_sats / entry.ancestorsize as f64)
        } else {
            fee_rate
        };
        super::lineage::RawLineageNodeInfo {
            vsize,
            fee_sats,
            fee_rate,
            ancestor_rate,
            first_seen: (entry.time > 0).then_some(entry.time),
        }
    };

    let mut node_info: std::collections::HashMap<
        String,
        super::lineage::RawLineageNodeInfo,
    > = std::collections::HashMap::new();
    node_info.insert(root_txid.to_string(), entry_to_raw(&root));

    let parents: Vec<String> =
        root.depends.iter().take(MAX_PER_SIDE).cloned().collect();
    let children: Vec<String> =
        root.spentby.iter().take(MAX_PER_SIDE).cloned().collect();

    let mut raw_edges: Vec<(String, String)> = Vec::new();
    let mut edge_seen: std::collections::HashSet<(String, String)> =
        std::collections::HashSet::new();
    let mut push_edge = |p: String, c: String| {
        if edge_seen.insert((p.clone(), c.clone())) {
            raw_edges.push((p, c));
        }
    };

    // Single-parent shortcut: when `root` has at most one unconfirmed ancestor
    // (`ancestorcount <= 2`), derive the parent's exact fee/vsize directly from
    // `root.fees.ancestor - root.fees.base` and skip `getmempoolancestors`.
    let single_parent_shortcut =
        root.ancestorcount <= 2 && root.depends.len() <= 1;
    let need_anc = !root.depends.is_empty() && !single_parent_shortcut;
    let need_desc = !root.spentby.is_empty();

    let (anc_map, desc_map) = if need_anc || need_desc {
        rpc.get_mempool_family_verbose(root_txid, need_anc, need_desc)
            .await
            .unwrap_or_default()
    } else {
        (
            std::collections::HashMap::new(),
            std::collections::HashMap::new(),
        )
    };

    // Collect ancestors in BFS order from `root.depends` (closest hops first
    // if a custom-policy node ever exceeds MAX_PER_SIDE).
    let mut ancestors: Vec<String> = Vec::new();
    let mut anc_seen: std::collections::HashSet<String> =
        std::collections::HashSet::new();
    anc_seen.insert(root_txid.to_string());
    let mut anc_queue: std::collections::VecDeque<String> =
        std::collections::VecDeque::new();
    for p in &root.depends {
        if ancestors.len() < MAX_PER_SIDE && anc_seen.insert(p.clone()) {
            ancestors.push(p.clone());
            anc_queue.push_back(p.clone());
            push_edge(p.clone(), root_txid.to_string());
        }
    }
    if single_parent_shortcut {
        if let Some(only_parent) = root.depends.first() {
            let p_vsize = root.ancestorsize.saturating_sub(root.vsize);
            let root_base_sats =
                (root.fees.base.max(0.0) * 100_000_000.0).round() as u64;
            let root_anc_sats =
                (root.fees.ancestor.max(0.0) * 100_000_000.0).round() as u64;
            if p_vsize > 0 && root_anc_sats >= root_base_sats {
                let p_fee = root_anc_sats - root_base_sats;
                let p_rate = p_fee as f64 / p_vsize as f64;
                let p_seen =
                    match store.lookup_tx(only_parent) {
                        super::heartbeat_sync::TxLookupStatus::Unconfirmed(
                            m,
                        ) if m.first_seen > 0 => Some(m.first_seen),
                        _ => None,
                    };
                node_info.insert(
                    only_parent.clone(),
                    super::lineage::RawLineageNodeInfo {
                        vsize: Some(p_vsize),
                        fee_sats: Some(p_fee),
                        fee_rate: Some(p_rate),
                        ancestor_rate: Some(p_rate),
                        first_seen: p_seen,
                    },
                );
            }
        }
    } else {
        while let Some(cur) = anc_queue.pop_front() {
            if let Some(entry) = anc_map.get(&cur) {
                node_info.insert(cur.clone(), entry_to_raw(entry));
                for gp in &entry.depends {
                    if anc_seen.contains(gp) {
                        push_edge(gp.clone(), cur.clone());
                    } else if ancestors.len() < MAX_PER_SIDE {
                        anc_seen.insert(gp.clone());
                        ancestors.push(gp.clone());
                        anc_queue.push_back(gp.clone());
                        push_edge(gp.clone(), cur.clone());
                    }
                }
            }
        }
        // Ensure all diamond / cross edges between kept ancestors are present.
        for cur in &ancestors {
            if let Some(entry) = anc_map.get(cur) {
                for gp in &entry.depends {
                    if anc_seen.contains(gp) {
                        push_edge(gp.clone(), cur.clone());
                    }
                }
            }
        }
    }

    // Compute exact CPFP booster ceiling across ALL returned descendants.
    let mut max_desc_ancestor_rate = 0.0_f64;
    for entry in desc_map.values() {
        if entry.ancestorsize > 0 {
            let anc_sats =
                (entry.fees.ancestor.max(0.0) * 100_000_000.0).round();
            let rate = anc_sats / entry.ancestorsize as f64;
            if rate > max_desc_ancestor_rate {
                max_desc_ancestor_rate = rate;
            }
        }
    }

    // Collect descendants in BFS order from `root.spentby`.
    let mut descendants: Vec<String> = Vec::new();
    let mut desc_seen: std::collections::HashSet<String> =
        std::collections::HashSet::new();
    desc_seen.insert(root_txid.to_string());
    let mut desc_queue: std::collections::VecDeque<String> =
        std::collections::VecDeque::new();
    for ch in &root.spentby {
        if descendants.len() < MAX_PER_SIDE && desc_seen.insert(ch.clone()) {
            descendants.push(ch.clone());
            desc_queue.push_back(ch.clone());
            push_edge(root_txid.to_string(), ch.clone());
        }
    }
    while let Some(cur) = desc_queue.pop_front() {
        if let Some(entry) = desc_map.get(&cur) {
            node_info.insert(cur.clone(), entry_to_raw(entry));
            for gc in &entry.spentby {
                if desc_seen.contains(gc) {
                    push_edge(cur.clone(), gc.clone());
                } else if descendants.len() < MAX_PER_SIDE {
                    desc_seen.insert(gc.clone());
                    descendants.push(gc.clone());
                    desc_queue.push_back(gc.clone());
                    push_edge(cur.clone(), gc.clone());
                }
            }
        }
    }
    // Ensure all diamond / cross edges between kept descendants are present.
    for cur in &descendants {
        if let Some(entry) = desc_map.get(cur) {
            for gc in &entry.spentby {
                if desc_seen.contains(gc) {
                    push_edge(cur.clone(), gc.clone());
                }
            }
        }
    }

    // Backfill any missing metadata (e.g. if a relative confirmed mid-flight)
    // from our in-memory Heartbeat mirror at zero RPC cost.
    for id in ancestors.iter().chain(descendants.iter()) {
        if !node_info.contains_key(id) {
            if let super::heartbeat_sync::TxLookupStatus::Unconfirmed(m) =
                store.lookup_tx(id)
            {
                let vsize = m.vsize.map(u64::from);
                let fee_rate = match (m.fee, vsize) {
                    (Some(f), Some(v)) if v > 0 => Some(f as f64 / v as f64),
                    _ => None,
                };
                node_info.insert(
                    id.clone(),
                    super::lineage::RawLineageNodeInfo {
                        vsize,
                        fee_sats: m.fee,
                        fee_rate,
                        ancestor_rate: None,
                        first_seen: (m.first_seen > 0).then_some(m.first_seen),
                    },
                );
            }
        }
    }

    let base_fee_sats =
        (root.fees.base.max(0.0) * 100_000_000.0).round() as u64;
    let base_rate = if root.vsize > 0 {
        base_fee_sats as f64 / root.vsize as f64
    } else {
        0.0
    };
    let ancestor_fee_sats =
        (root.fees.ancestor.max(0.0) * 100_000_000.0).round() as u64;
    let descendant_fee_sats =
        (root.fees.descendant.max(0.0) * 100_000_000.0).round() as u64;
    let ancestor_rate = if root.ancestorsize > 0 {
        ancestor_fee_sats as f64 / root.ancestorsize as f64
    } else {
        base_rate
    };
    let descendant_rate_fallback = if root.descendantsize > 0 {
        descendant_fee_sats as f64 / root.descendantsize as f64
    } else {
        0.0
    };
    // Own effective rate is capped by ancestors (a high-fee parent never boosts
    // a low-fee child, whereas a low-fee parent drags a high-fee child down).
    let own_effective = if root.ancestorcount > 1 && base_rate > 0.0 {
        base_rate.min(ancestor_rate)
    } else {
        base_rate
    };
    // Descendant CPFP boost: a high-fee child pulls a low-fee parent up.
    // Only fall back to `descendant_rate_fallback` when no descendant entries
    // could be fetched AND `root` has no unconfirmed ancestors (because Core's
    // descendant aggregate excludes `root`'s own ancestors).
    let child_boost_rate = if root.descendantcount > 1 {
        if max_desc_ancestor_rate > 0.0 {
            max_desc_ancestor_rate
        } else if root.ancestorcount <= 1 {
            descendant_rate_fallback
        } else {
            0.0
        }
    } else {
        0.0
    };
    let effective_rate = own_effective.max(child_boost_rate);
    let cpfp_boosted =
        root.descendantcount > 1 && effective_rate > own_effective * 1.1;
    let paying_for_parent =
        root.ancestorcount > 1 && ancestor_rate < base_rate * 0.9;

    let analysis = super::lineage::analyze_lineage(
        root_txid,
        &ancestors,
        &descendants,
        &raw_edges,
        &node_info,
        root.ancestorcount,
        root.ancestorsize,
        root.descendantcount,
        root.descendantsize,
        own_effective,
        effective_rate,
        cpfp_boosted,
        paying_for_parent,
    );

    Some(serde_json::json!({
        "parents": parents,
        "children": children,
        "ancestors": ancestors,
        "descendants": descendants,
        "edges": raw_edges,
        "ancestor_count": root.ancestorcount,
        "ancestor_vsize": root.ancestorsize,
        "ancestor_fee_sats": ancestor_fee_sats,
        "ancestor_fee_rate": (ancestor_rate * 100.0).round() / 100.0,
        "effective_fee_rate": (effective_rate * 100.0).round() / 100.0,
        "cpfp_boosted": cpfp_boosted,
        "paying_for_parent": paying_for_parent,
        "descendant_count": root.descendantcount,
        "descendant_vsize": root.descendantsize,
        "descendant_fee_sats": descendant_fee_sats,
        "nodes": analysis.nodes,
        "shape": analysis.shape,
        "shape_label": analysis.shape_label,
        "shape_detail": analysis.shape_detail,
        "bottleneck_txid": analysis.bottleneck_txid,
        "bottleneck_fee_rate": analysis.bottleneck_fee_rate,
        "booster_txid": analysis.booster_txid,
        "booster_fee_rate": analysis.booster_fee_rate,
        "truncated": analysis.truncated,
    }))
}

/// Resolve any persisted RBF replacement chain containing `txid` and enrich
/// `final_status` / `final_block_height` from the live Heartbeat mirror (with
/// a bounded Core RPC fallback for older confirmed replacements).
///
/// When the caller has already fetched `txid` from Core (`already_fetched`:
/// `(confirmations, block_height)`), reuse that result if `txid` is itself the
/// chain's `final_txid` to avoid a duplicate RPC round-trip.
async fn resolve_rbf_timeline(
    state: &SharedStatsState,
    txid: &str,
    already_fetched: Option<(u64, Option<u64>)>,
) -> Option<super::heartbeat_sync::RbfTimelineInfo> {
    let db = state.db.clone();
    let needle = txid.to_ascii_lowercase();
    let mut rbf = tokio::task::spawn_blocking(move || {
        db.get()
            .ok()
            .and_then(|conn| db::query_rbf_chain(&conn, &needle).ok().flatten())
    })
    .await
    .ok()
    .flatten()?;

    if let Some((confs, bh)) = already_fetched {
        if rbf.final_txid.eq_ignore_ascii_case(txid) {
            if confs > 0 {
                rbf.final_status = "confirmed".to_string();
                rbf.final_block_height = bh;
            } else {
                rbf.final_status = "unconfirmed".to_string();
            }
            return Some(rbf);
        }
    }

    match state.heartbeat_store.lookup_tx(&rbf.final_txid) {
        super::heartbeat_sync::TxLookupStatus::Unconfirmed(_) => {
            rbf.final_status = "unconfirmed".to_string();
        }
        super::heartbeat_sync::TxLookupStatus::Confirmed {
            block_height,
            ..
        } => {
            rbf.final_status = "confirmed".to_string();
            if block_height > 0 {
                rbf.final_block_height = Some(block_height);
            }
        }
        super::heartbeat_sync::TxLookupStatus::Replaced { .. }
        | super::heartbeat_sync::TxLookupStatus::Absent { .. } => {
            // Skip optional Core lookup if the winning txid is negative-cached
            // or the interactive RPC semaphore is already saturated.
            if state.tx_not_found_cache.get(&rbf.final_txid).is_none() {
                if let Ok(_permit) = state.interactive_rpc_sem.try_acquire() {
                    if let Ok(rpc_res) = tokio::time::timeout(
                        std::time::Duration::from_secs(2),
                        state.rpc.get_raw_transaction(&rbf.final_txid),
                    )
                    .await
                    {
                        match rpc_res {
                            Ok(tx) => match tx["confirmations"].as_i64() {
                                Some(confs) if confs > 0 => {
                                    rbf.final_status = "confirmed".to_string();
                                    let block_hash = tx["blockhash"]
                                        .as_str()
                                        .unwrap_or("")
                                        .to_string();
                                    let bh = match tx["blockheight"].as_u64() {
                                        Some(h) => Some(h),
                                        None if !block_hash.is_empty() => {
                                            let db2 = state.db.clone();
                                            tokio::task::spawn_blocking(move || {
                                                db2.get().ok().and_then(|conn| {
                                                    db::query_block_height_by_hash(
                                                        &conn,
                                                        &block_hash,
                                                    )
                                                    .ok()
                                                    .flatten()
                                                })
                                            })
                                            .await
                                            .ok()
                                            .flatten()
                                        }
                                        None => None,
                                    };
                                    rbf.final_block_height = bh;
                                }
                                // Absent `confirmations` in Core's verbose response means unconfirmed in mempool;
                                // negative confirmations indicate a reorged/conflicted tx, so leave as "unknown".
                                None => {
                                    rbf.final_status =
                                        "unconfirmed".to_string();
                                }
                                Some(_) => {}
                            },
                            Err(ref e) if is_tx_not_found_error(e) => {
                                state
                                    .tx_not_found_cache
                                    .insert(rbf.final_txid.clone(), ());
                            }
                            Err(_) => {}
                        }
                    }
                }
            }
        }
    }

    Some(rbf)
}

/// Cap I/O preview lists to 25 entries each so 500-input consolidations or
/// 200-output fan-outs stay fast and lightweight on the droplet and UI.
const MAX_IO_PREVIEW: usize = 25;

/// Cap Tier-2 raw parent transaction fetches so a pathological multi-parent
/// transaction cannot stall Core's RPC queue or spike droplet memory.
const MAX_TIER2_PARENTS: usize = 16;

/// Chunk Tier-2 raw-hex batches to 4 parent txids per RPC call so even 4
/// max-standard (400 KB) parent transactions (~3.2 MiB hex) stay well below
/// the 8 MiB batch response ceiling.
const TIER2_CHUNK_SIZE: usize = 4;

/// Total time budget for resolving missing prevouts on `/api/stats/tx/{txid}`.
const PREVOUT_RESOLVE_TIMEOUT: std::time::Duration =
    std::time::Duration::from_secs(2);

/// Resolved input prevout metadata (value + script classification + display/copy label).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ResolvedPrevout {
    pub script_type: String,
    pub label: String,
    pub copy: Option<String>,
    pub script_hex: Option<String>,
    pub value_sats: u64,
}

/// Shared `scriptPubKey` classifier returning `(script_type, display_label, copy_value)`.
///
/// Used by Core verbosity-2 `vin[].prevout`/`vout[]` JSON and Tier-1
/// `gettxout(..., false)` batch entries so all sources format identically.
fn script_info_from_fields(
    raw_type: &str,
    address: Option<&str>,
    asm: Option<&str>,
) -> Option<(String, String, Option<String>)> {
    if raw_type.is_empty() {
        return None;
    }
    let st = match raw_type {
        "nulldata" => "OP_RETURN",
        "witness_v1_taproot" => "P2TR",
        "witness_v0_keyhash" => "P2WPKH",
        "witness_v0_scripthash" => "P2WSH",
        "scripthash" => "P2SH",
        "pubkeyhash" => "P2PKH",
        "pubkey" => "P2PK",
        "anchor" => "P2A",
        "multisig" => "Multisig",
        "nonstandard" => "Nonstandard",
        other => other,
    };
    if let Some(addr) = address {
        if !addr.is_empty() {
            return Some((
                st.to_string(),
                addr.to_string(),
                Some(addr.to_string()),
            ));
        }
    }
    if st == "P2PK" {
        if let Some(pk) = asm.and_then(|a| a.split_whitespace().next()) {
            if (pk.len() == 66 || pk.len() == 130)
                && pk.bytes().all(|b| b.is_ascii_hexdigit())
            {
                return Some((
                    st.to_string(),
                    pk.to_string(),
                    Some(pk.to_string()),
                ));
            }
        }
    }
    Some((st.to_string(), st.to_string(), None))
}

/// Classify a raw `scriptPubKey` from a deserialized `bitcoin::Transaction`
/// into the exact `(script_type, display_label, copy_value)` tuple produced by
/// `script_info_from_fields`.
pub(crate) fn script_info_from_raw_script(
    script: &bitcoin::Script,
) -> (String, String, Option<String>) {
    let bytes = script.as_bytes();
    // BIP-433 Pay-to-Anchor: exact 4-byte witness v1 2-byte program (`OP_1 0x02 0x4e73`).
    if bytes == [0x51, 0x02, 0x4e, 0x73] {
        let addr =
            bitcoin::Address::from_script(script, bitcoin::Network::Bitcoin)
                .map(|a| a.to_string())
                .unwrap_or_else(|_| "bc1pfeessrawgf".to_string());
        return ("P2A".to_string(), addr.clone(), Some(addr));
    }
    if script.is_op_return() {
        return ("OP_RETURN".to_string(), "OP_RETURN".to_string(), None);
    }
    if script.is_p2pk() {
        // P2PK is either `<33-byte pubkey> OP_CHECKSIG` (35 B) or `<65-byte pubkey> OP_CHECKSIG` (67 B).
        let pk_slice =
            if bytes.len() == 35 && bytes[0] == 33 && bytes[34] == 0xac {
                Some(&bytes[1..34])
            } else if bytes.len() == 67 && bytes[0] == 65 && bytes[66] == 0xac {
                Some(&bytes[1..66])
            } else {
                None
            };
        if let Some(pk) = pk_slice {
            let mut hex = String::with_capacity(pk.len() * 2);
            for b in pk {
                use std::fmt::Write;
                let _ = write!(&mut hex, "{b:02x}");
            }
            return ("P2PK".to_string(), hex.clone(), Some(hex));
        }
        return ("P2PK".to_string(), "P2PK".to_string(), None);
    }
    if script.is_multisig() {
        return ("Multisig".to_string(), "Multisig".to_string(), None);
    }

    let known_type = if script.is_p2tr() {
        Some("P2TR")
    } else if script.is_p2wpkh() {
        Some("P2WPKH")
    } else if script.is_p2wsh() {
        Some("P2WSH")
    } else if script.is_p2sh() {
        Some("P2SH")
    } else if script.is_p2pkh() {
        Some("P2PKH")
    } else if script.is_witness_program() {
        Some("witness_unknown")
    } else {
        None
    };

    if let Some(st) = known_type {
        if let Ok(addr) =
            bitcoin::Address::from_script(script, bitcoin::Network::Bitcoin)
        {
            let s = addr.to_string();
            return (st.to_string(), s.clone(), Some(s));
        }
        return (st.to_string(), st.to_string(), None);
    }

    ("Nonstandard".to_string(), "Nonstandard".to_string(), None)
}

/// Two-tier bounded prevout resolution for non-coinbase preview inputs missing
/// Core's `vin[].prevout` (which Core omits for unconfirmed mempool txs and
/// verbosity-1 fallbacks).
///
/// - Tier 1 (unconfirmed txs): single `gettxout(txid, vout, false)` batch
///   reading Core's in-memory chainstate (~0.1 ms/op, tiny payload).
/// - Tier 2 (remaining unresolved outpoints — unconfirmed parents, mid-flight
///   confirmation race, or verbosity-1 confirmed txs): deduplicated
///   `getrawtransaction(parent, false)` chunks of 4 parsed locally via
///   `bitcoin::Transaction`.
///
/// Uses a shared per-call deadline so partial results from Tier 1 or earlier
/// Tier 2 chunks are always preserved on timeout.
/// Genesis block coinbase txid — consensus quirk keeps its 50 BTC output out of
/// Bitcoin Core's UTXO set (`gettxout` returns `null`), so never mark it Spent.
const GENESIS_COINBASE_TXID: &str =
    "4a5e1e4baab89f3a32518a88c31bc87f618f76673e2cc77ab2127b7afdeda33b";

/// Query Bitcoin Core `gettxout(txid, n, true)` in one bounded batch for
/// spendable outputs in `vout_slice` (indices `start_idx..start_idx+len`).
/// Returns `vout -> is_unspent`; returns an empty map on Genesis coinbase or
/// RPC failure/timeout so callers never fabricate spent status.
async fn fetch_output_unspent_map(
    rpc: &super::rpc::BitcoinRpc,
    txid: &str,
    vout_slice: &[serde_json::Value],
    start_idx: usize,
) -> HashMap<u32, bool> {
    if txid.eq_ignore_ascii_case(GENESIS_COINBASE_TXID) || vout_slice.is_empty()
    {
        return HashMap::new();
    }
    let mut indices = Vec::with_capacity(vout_slice.len());
    for (offset, out) in vout_slice.iter().enumerate() {
        let spk = &out["scriptPubKey"];
        let spk_type = spk["type"].as_str().unwrap_or("");
        let spk_hex = spk["hex"].as_str().unwrap_or("");
        if spk_type == "nulldata"
            || spk_hex.starts_with("6a")
            || spk_hex.starts_with("6A")
        {
            continue;
        }
        if let Ok(vout_idx) = u32::try_from(start_idx + offset) {
            indices.push(vout_idx);
        }
    }
    if indices.is_empty() {
        return HashMap::new();
    }
    match tokio::time::timeout(
        Duration::from_secs(2),
        rpc.check_outputs_unspent_batch(txid, &indices),
    )
    .await
    {
        Ok(Ok(map)) => map,
        Ok(Err(e)) => {
            tracing::debug!(
                txid = %txid,
                error = %e,
                "output UTXO unspent batch check failed"
            );
            HashMap::new()
        }
        Err(_) => {
            tracing::debug!(
                txid = %txid,
                "output UTXO unspent batch check timed out"
            );
            HashMap::new()
        }
    }
}

async fn resolve_missing_prevouts(
    rpc: &super::rpc::BitcoinRpc,
    vin: &[serde_json::Value],
    is_unconfirmed: bool,
) -> HashMap<(String, u32), ResolvedPrevout> {
    let slice = &vin[..vin.len().min(MAX_IO_PREVIEW)];
    resolve_missing_prevouts_slice(rpc, slice, is_unconfirmed).await
}

async fn resolve_missing_prevouts_slice(
    rpc: &super::rpc::BitcoinRpc,
    vin_slice: &[serde_json::Value],
    is_unconfirmed: bool,
) -> HashMap<(String, u32), ResolvedPrevout> {
    let mut resolved: HashMap<(String, u32), ResolvedPrevout> = HashMap::new();
    let mut missing: Vec<(String, u32)> = Vec::new();
    let mut seen_outpoints: std::collections::HashSet<(String, u32)> =
        std::collections::HashSet::new();

    for inp in vin_slice {
        if !inp["coinbase"].is_null() {
            continue;
        }
        let has_value = inp["prevout"]["value"]
            .as_f64()
            .is_some_and(|v| v.is_finite() && v >= 0.0);
        let has_spk = inp["prevout"]["scriptPubKey"]["type"]
            .as_str()
            .is_some_and(|s| !s.is_empty());
        if has_value && has_spk {
            continue;
        }
        let Some(prev_txid) = inp["txid"].as_str() else {
            continue;
        };
        let Some(prev_vout_u64) = inp["vout"].as_u64() else {
            continue;
        };
        let Ok(prev_vout) = u32::try_from(prev_vout_u64) else {
            continue;
        };
        let key = (prev_txid.to_string(), prev_vout);
        if seen_outpoints.insert(key.clone()) {
            missing.push(key);
        }
    }

    if missing.is_empty() {
        return resolved;
    }

    let deadline = tokio::time::Instant::now() + PREVOUT_RESOLVE_TIMEOUT;

    // Tier 1: Confirmed parent UTXOs via single `gettxout(..., false)` batch.
    if is_unconfirmed {
        match tokio::time::timeout_at(deadline, rpc.get_tx_outs_batch(&missing))
            .await
        {
            Ok(Ok(entries)) => {
                for (key, entry_opt) in missing.iter().zip(entries) {
                    if let Some(entry) = entry_opt {
                        let (script_type, label, copy) =
                            script_info_from_fields(
                                &entry.script_pub_key.script_type,
                                entry.script_pub_key.address.as_deref(),
                                entry.script_pub_key.asm.as_deref(),
                            )
                            .unwrap_or_else(|| {
                                (
                                    "Nonstandard".to_string(),
                                    "Nonstandard".to_string(),
                                    None,
                                )
                            });
                        resolved.insert(
                            key.clone(),
                            ResolvedPrevout {
                                script_type,
                                label,
                                copy,
                                script_hex: entry.script_pub_key.hex,
                                value_sats: entry.value_sats,
                            },
                        );
                    }
                }
            }
            Ok(Err(e)) => {
                tracing::warn!(
                    error = %e,
                    count = missing.len(),
                    "tx detail Tier-1 gettxout batch failed"
                );
            }
            Err(_) => {
                tracing::warn!(
                    count = missing.len(),
                    "tx detail Tier-1 gettxout batch timed out"
                );
                return resolved;
            }
        }
    }

    // Tier 2: Deduplicated raw-hex parent fetch for any outpoints still missing
    // (unconfirmed parents, mid-block race, or confirmed verbosity-1 fallback).
    let mut still_missing_by_parent: HashMap<String, Vec<u32>> = HashMap::new();
    let mut unique_parents: Vec<String> = Vec::new();
    for (ptxid, pvout) in &missing {
        if resolved.contains_key(&(ptxid.clone(), *pvout)) {
            continue;
        }
        if !still_missing_by_parent.contains_key(ptxid) {
            if unique_parents.len() >= MAX_TIER2_PARENTS {
                continue;
            }
            unique_parents.push(ptxid.clone());
        }
        still_missing_by_parent
            .entry(ptxid.clone())
            .or_default()
            .push(*pvout);
    }

    for chunk in unique_parents.chunks(TIER2_CHUNK_SIZE) {
        if tokio::time::Instant::now() >= deadline {
            tracing::warn!(
                resolved = resolved.len(),
                total = missing.len(),
                "tx detail Tier-2 prevout batch reached deadline"
            );
            break;
        }
        match tokio::time::timeout_at(
            deadline,
            rpc.get_raw_transactions_hex_batch(chunk),
        )
        .await
        {
            Ok(Ok(raw_parents)) => {
                for (ptxid, bytes_opt) in raw_parents {
                    let Some(raw_bytes) = bytes_opt else {
                        continue;
                    };
                    let Ok(parent_tx) = bitcoin::consensus::deserialize::<
                        bitcoin::Transaction,
                    >(&raw_bytes) else {
                        continue;
                    };
                    if let Some(vouts) = still_missing_by_parent.get(&ptxid) {
                        for &pvout in vouts {
                            if let Some(txout) =
                                parent_tx.output.get(pvout as usize)
                            {
                                let (script_type, label, copy) =
                                    script_info_from_raw_script(
                                        txout.script_pubkey.as_script(),
                                    );
                                let mut spk_hex = String::with_capacity(
                                    txout.script_pubkey.len() * 2,
                                );
                                for b in txout.script_pubkey.as_bytes() {
                                    use std::fmt::Write;
                                    let _ = write!(&mut spk_hex, "{b:02x}");
                                }
                                resolved.insert(
                                    (ptxid.clone(), pvout),
                                    ResolvedPrevout {
                                        script_type,
                                        label,
                                        copy,
                                        script_hex: Some(spk_hex),
                                        value_sats: txout.value.to_sat(),
                                    },
                                );
                            }
                        }
                    }
                }
            }
            Ok(Err(e)) => {
                tracing::warn!(
                    error = %e,
                    chunk_len = chunk.len(),
                    "tx detail Tier-2 raw parent batch failed"
                );
            }
            Err(_) => {
                tracing::warn!(
                    resolved = resolved.len(),
                    total = missing.len(),
                    "tx detail Tier-2 raw parent batch timed out"
                );
                break;
            }
        }
    }

    resolved
}

/// Return `true` when a Bitcoin Core RPC error represents a genuine missing
/// transaction (`-5` / not in mempool or txindex / genesis coinbase) rather
/// than an upstream transport timeout or node outage.
fn is_tx_not_found_error(err: &StatsError) -> bool {
    match err {
        StatsError::Rpc(msg) => {
            msg.contains("No such mempool or blockchain transaction")
                || msg.contains("genesis block coinbase")
                || msg.contains("-5")
        }
        _ => false,
    }
}

/// Build an HTTP error response for `get_tx_detail`, attaching `Retry-After: 2`
/// on `503 Service Unavailable` so clients back off cleanly during node load.
fn tx_detail_err_response(
    status: axum::http::StatusCode,
    msg: &'static str,
) -> axum::response::Response {
    use axum::response::IntoResponse;
    if status == axum::http::StatusCode::SERVICE_UNAVAILABLE {
        (status, [(header::RETRY_AFTER, "2")], msg).into_response()
    } else {
        (status, msg).into_response()
    }
}

/// GET /api/stats/tx/{txid} - fetch full transaction details from our own node.
/// Uses getrawtransaction with verbose=true (requires txindex=1).
/// Replaces the mempool.space API dependency for the tx detail modal.
pub async fn get_tx_detail(
    State(state): State<SharedStatsState>,
    Path(txid): Path<String>,
) -> Result<Json<serde_json::Value>, axum::response::Response> {
    // Validate txid format (64 hex chars)
    if txid.len() != 64 || !txid.chars().all(|c| c.is_ascii_hexdigit()) {
        return Err(tx_detail_err_response(
            axum::http::StatusCode::BAD_REQUEST,
            "Invalid txid",
        ));
    }

    let cache_key = txid.to_ascii_lowercase();

    // Fast path: check live mempool mirror (~1us) before the 30s negative cache
    // so a freshly broadcast transaction that arrives via ZMQ immediately
    // bypasses any prior negative-cache entry.
    let mirror_status = state.heartbeat_store.lookup_tx(&cache_key);
    let mirror_unconfirmed_pre = matches!(
        mirror_status,
        super::heartbeat_sync::TxLookupStatus::Unconfirmed(_)
    );
    if !mirror_unconfirmed_pre
        && state.tx_detail_cache.get(&cache_key).is_none()
        && state.tx_not_found_cache.get(&cache_key).is_some()
    {
        return Err(tx_detail_err_response(
            axum::http::StatusCode::NOT_FOUND,
            "Transaction not found",
        ));
    }

    let state_for_fetch = Arc::clone(&state);
    let txid_for_fetch = cache_key.clone();
    let payload = state
        .tx_detail_cache
        .clone()
        .get_or_compute(cache_key, || async move {
            // Bound concurrent uncached interactive RPCs to protect Start9's
            // `rpcthreads=16` pool from random-txid bursts while giving clicks
            // behind hover-prefetches enough room to finish without 503 blips.
            let _rpc_permit = match tokio::time::timeout(
                Duration::from_millis(1_500),
                state_for_fetch.interactive_rpc_sem.acquire(),
            )
            .await
            {
                Ok(Ok(permit)) => permit,
                _ => {
                    return Err((
                        axum::http::StatusCode::SERVICE_UNAVAILABLE,
                        "Node busy, please retry shortly",
                    ));
                }
            };

            // Check our in-memory live mirror first (O(log n), ~1us). When the tx
            // is currently unconfirmed, fire getrawtransaction, mempool lineage BFS,
            // and RBF timeline lookup concurrently so WireGuard RTTs overlap.
            let (mirror_unconfirmed, first_seen, mirror_fee) =
                match state_for_fetch.heartbeat_store.lookup_tx(&txid_for_fetch)
                {
                    super::heartbeat_sync::TxLookupStatus::Unconfirmed(m) => (
                        true,
                        (m.first_seen > 0).then_some(m.first_seen),
                        m.fee,
                    ),
                    _ => (false, None, None),
                };

            // Run local SQLite lookups (`notable_txs` + `rbf_replacements`) in
            // one pooled connection concurrently with Core's `getrawtransaction`
            // so DB latency overlaps the RPC round-trip completely.
            let db_for_pre = state_for_fetch.db.clone();
            let txid_for_pre = txid_for_fetch.clone();
            let pre_db_fut = tokio::task::spawn_blocking(move || {
                let Ok(conn) = db_for_pre.get() else {
                    return (None, false);
                };
                let notable =
                    db::query_notable_tx_by_txid(&conn, &txid_for_pre)
                        .ok()
                        .flatten();
                let has_rbf = db::query_rbf_chain(&conn, &txid_for_pre)
                    .ok()
                    .flatten()
                    .is_some();
                (notable, has_rbf)
            });

            let (tx_res, speculative_lineage, speculative_rbf, pre_db) =
                if mirror_unconfirmed {
                    let (raw_res, lin_res, rbf_res, db_res) = tokio::join!(
                        state_for_fetch
                            .rpc
                            .get_raw_transaction(&txid_for_fetch),
                        tokio::time::timeout(
                            std::time::Duration::from_secs(3),
                            fetch_mempool_lineage(
                                &state_for_fetch.rpc,
                                &state_for_fetch.heartbeat_store,
                                &txid_for_fetch,
                            ),
                        ),
                        resolve_rbf_timeline(
                            &state_for_fetch,
                            &txid_for_fetch,
                            Some((0, None)),
                        ),
                        pre_db_fut,
                    );
                    (
                        raw_res,
                        lin_res.ok().flatten(),
                        rbf_res,
                        db_res.unwrap_or((None, false)),
                    )
                } else {
                    let (raw_res, db_res) = tokio::join!(
                        state_for_fetch
                            .rpc
                            .get_raw_transaction(&txid_for_fetch),
                        pre_db_fut,
                    );
                    (raw_res, None, None, db_res.unwrap_or((None, false)))
                };
            let (notable_row, has_rbf_record) = pre_db;

            let tx = match tx_res {
                Ok(tx) => tx,
                Err(err) => {
                    let rbf_opt = if mirror_unconfirmed {
                        speculative_rbf
                    } else if has_rbf_record {
                        resolve_rbf_timeline(
                            &state_for_fetch,
                            &txid_for_fetch,
                            None,
                        )
                        .await
                    } else {
                        None
                    };
                    if let Some(rbf) = rbf_opt {
                        if rbf.is_replaced {
                            let self_hop = rbf
                                .timeline
                                .iter()
                                .find(|h| h.txid == txid_for_fetch);
                            let fee_opt = self_hop.and_then(|h| h.fee);
                            let vsize =
                                self_hop.and_then(|h| h.vsize).unwrap_or(0);
                            let fee_rate = self_hop
                                .and_then(|h| h.fee_rate_sat_per_vb())
                                .unwrap_or(0.0);
                            let rbf_first_seen = self_hop
                                .map(|h| h.first_seen)
                                .filter(|&ts| ts > 0);
                            return Ok(serde_json::json!({
                                "txid": txid_for_fetch,
                                "replaced": true,
                                "confirmed": false,
                                "confirmations": 0,
                                "fee": fee_opt.unwrap_or(0),
                                "fee_known": fee_opt.is_some(),
                                "fee_rate": (fee_rate * 100.0).round() / 100.0,
                                "vsize": vsize,
                                "first_seen": rbf_first_seen,
                                "rbf": rbf,
                            }));
                        }
                    }
                    if is_tx_not_found_error(&err) {
                        state_for_fetch
                            .tx_not_found_cache
                            .insert(txid_for_fetch.clone(), ());
                        return Err((
                            axum::http::StatusCode::NOT_FOUND,
                            "Transaction not found",
                        ));
                    }
                    tracing::warn!(
                        txid = %txid_for_fetch,
                        "Upstream RPC failed during tx detail lookup: {err}"
                    );
                    return Err((
                        axum::http::StatusCode::SERVICE_UNAVAILABLE,
                        "Bitcoin node temporarily unavailable",
                    ));
                }
            };

            // Transform the Bitcoin Core JSON into a format the frontend expects.
            // Bitcoin Core returns vin[].prevout for spent outputs (verbosity 2),
            // vout[].value in BTC (float), etc.
            let vin = tx["vin"].as_array();
            let vout = tx["vout"].as_array();

            let input_count = vin.map(|v| v.len()).unwrap_or(0);
            let output_count = vout.map(|v| v.len()).unwrap_or(0);
            let size = tx["size"].as_u64().unwrap_or(0);
            let vsize = tx["vsize"].as_u64().unwrap_or(0);
            let weight = tx["weight"].as_u64().unwrap_or(0);

            // Total output value (BTC float -> sats)
            let total_output_sats: u64 = vout
                .map(|outputs| {
                    outputs
                        .iter()
                        .filter_map(|o| o["value"].as_f64())
                        .map(|v| (v.max(0.0) * 100_000_000.0).round() as u64)
                        .sum()
                })
                .unwrap_or(0);

            // Detect coinbase & confirmations early so prevout resolution and
            // fee accounting know whether the tx is unconfirmed.
            let is_coinbase = vin
                .map(|inputs| inputs.iter().any(|i| !i["coinbase"].is_null()))
                .unwrap_or(false);
            let confirmations = tx["confirmations"]
                .as_i64()
                .map(|c| c.max(0) as u64)
                .unwrap_or(0);

            // Resolve missing preview prevouts (Core omits `vin[].prevout` for
            // unconfirmed mempool txs and verbosity-1 fallbacks), cold-mirror
            // lineage BFS, and live UTXO unspent status for the preview outputs
            // concurrently so WireGuard RTTs overlap.
            let preview_vout_slice = vout
                .map(|outputs| &outputs[..outputs.len().min(MAX_IO_PREVIEW)])
                .unwrap_or(&[]);
            let ((resolved_prevouts, lineage), output_unspent_map) = tokio::join!(
                async {
                    match (vin, confirmations == 0, mirror_unconfirmed) {
                        (Some(inputs), true, false) if !is_coinbase => {
                            let (prevs, lin_res) = tokio::join!(
                                resolve_missing_prevouts(
                                    &state_for_fetch.rpc,
                                    inputs,
                                    true,
                                ),
                                tokio::time::timeout(
                                    std::time::Duration::from_secs(3),
                                    fetch_mempool_lineage(
                                        &state_for_fetch.rpc,
                                        &state_for_fetch.heartbeat_store,
                                        &txid_for_fetch,
                                    ),
                                ),
                            );
                            (prevs, lin_res.ok().flatten())
                        }
                        (Some(inputs), is_unconf, _) if !is_coinbase => {
                            let prevs = resolve_missing_prevouts(
                                &state_for_fetch.rpc,
                                inputs,
                                is_unconf,
                            )
                            .await;
                            let lin = if is_unconf {
                                speculative_lineage
                            } else {
                                None
                            };
                            (prevs, lin)
                        }
                        (_, true, true) => {
                            (HashMap::new(), speculative_lineage)
                        }
                        (_, true, false) => {
                            let lin = tokio::time::timeout(
                                std::time::Duration::from_secs(3),
                                fetch_mempool_lineage(
                                    &state_for_fetch.rpc,
                                    &state_for_fetch.heartbeat_store,
                                    &txid_for_fetch,
                                ),
                            )
                            .await
                            .ok()
                            .flatten();
                            (HashMap::new(), lin)
                        }
                        _ => (HashMap::new(), None),
                    }
                },
                fetch_output_unspent_map(
                    &state_for_fetch.rpc,
                    &txid_for_fetch,
                    preview_vout_slice,
                    0,
                ),
            );

            let lookup_resolved =
                |i: &serde_json::Value| -> Option<&ResolvedPrevout> {
                    let prev_tx = i["txid"].as_str()?;
                    let prev_vout = u32::try_from(i["vout"].as_u64()?).ok()?;
                    resolved_prevouts.get(&(prev_tx.to_string(), prev_vout))
                };

            // Fee & total input accounting:
            // - Core verbosity 2 returns exact `fee` (BTC) for confirmed txs.
            // - For unconfirmed txs, only sum `vin` prevouts when EVERY input
            //   carries a value (never fabricate from a partial 25-of-N subset).
            // - When >25 inputs or partial resolution, fall back to the live
            //   mirror's `CompactTx.fee` (`Option<u64>`, distinguishing `None`
            //   unenriched from `Some(0)` zero-fee TRUC parents) or lineage
            //   self-node `fee_sats`, and derive `total_input = total_output + fee`
            //   by consensus value conservation.
            let (prevouts_present, input_total_sats) = vin
                .map(|inputs| {
                    let mut present = 0usize;
                    let mut sum = 0u64;
                    for i in inputs {
                        if let Some(v) = i["prevout"]["value"].as_f64() {
                            if v.is_finite() && v >= 0.0 {
                                present += 1;
                                sum = sum.saturating_add(
                                    (v * 100_000_000.0).round() as u64,
                                );
                                continue;
                            }
                        }
                        if let Some(rp) = lookup_resolved(i) {
                            present += 1;
                            sum = sum.saturating_add(rp.value_sats);
                        }
                    }
                    (present, sum)
                })
                .unwrap_or((0, 0));
            let all_prevouts_present = !is_coinbase
                && input_count > 0
                && prevouts_present == input_count;
            let lineage_self_fee = lineage.as_ref().and_then(|l| {
                l["nodes"].as_array()?.iter().find_map(|n| {
                    (n["txid"].as_str() == Some(txid_for_fetch.as_str()))
                        .then(|| n["fee_sats"].as_u64())
                        .flatten()
                })
            });
            let fee_opt: Option<u64> = if is_coinbase {
                None
            } else if let Some(fee_btc) = tx["fee"].as_f64() {
                if fee_btc.is_finite() && fee_btc >= 0.0 {
                    Some((fee_btc * 100_000_000.0).round() as u64)
                } else {
                    None
                }
            } else if all_prevouts_present
                && input_total_sats >= total_output_sats
            {
                Some(input_total_sats.saturating_sub(total_output_sats))
            } else {
                mirror_fee.or(lineage_self_fee)
            };
            let fee_sats = fee_opt.unwrap_or(0);
            let fee_rate = if vsize > 0 && fee_opt.is_some() {
                fee_sats as f64 / vsize as f64
            } else {
                0.0
            };
            let total_input_opt: Option<u64> = if all_prevouts_present {
                Some(input_total_sats)
            } else if !is_coinbase {
                fee_opt.and_then(|f| total_output_sats.checked_add(f))
            } else {
                None
            };

            // Confirmation status & block height (Core verbosity 1/2 returns
            // `blockhash` rather than `blockheight`, so resolve from our
            // indexed `blocks.hash` table when absent).
            let block_hash = if confirmations > 0 {
                tx["blockhash"].as_str().unwrap_or("").to_string()
            } else {
                String::new()
            };
            let block_height = if confirmations > 0 {
                match tx["blockheight"].as_u64().or_else(|| {
                    notable_row.as_ref().and_then(|r| r.confirmed_height)
                }) {
                    Some(h) => Some(h),
                    None if !block_hash.is_empty() => {
                        let db = state_for_fetch.db.clone();
                        let bh = block_hash.clone();
                        tokio::task::spawn_blocking(move || {
                            db.get().ok().and_then(|conn| {
                                db::query_block_height_by_hash(&conn, &bh)
                                    .ok()
                                    .flatten()
                            })
                        })
                        .await
                        .ok()
                        .flatten()
                    }
                    None => None,
                }
            } else {
                None
            };
            let block_time =
                tx["blocktime"].as_u64().or_else(|| tx["time"].as_u64());
            let version = tx["version"].as_i64();
            let locktime = tx["locktime"].as_u64().unwrap_or(0);

            // Detect features from vin / vout (including resolved unconfirmed prevouts)
            let has_witness = vin
                .map(|inputs| {
                    inputs.iter().any(|i| {
                        i["txinwitness"]
                            .as_array()
                            .map(|w| !w.is_empty())
                            .unwrap_or(false)
                    })
                })
                .unwrap_or(false);
            let has_taproot = vin
                .map(|inputs| {
                    inputs.iter().any(|i| {
                        i["prevout"]["scriptPubKey"]["type"].as_str()
                            == Some("witness_v1_taproot")
                    })
                })
                .unwrap_or(false)
                || resolved_prevouts
                    .values()
                    .any(|rp| rp.script_type == "P2TR")
                || vout
                    .map(|outputs| {
                        outputs.iter().any(|o| {
                            o["scriptPubKey"]["type"].as_str()
                                == Some("witness_v1_taproot")
                        })
                    })
                    .unwrap_or(false);
            let is_truc = version == Some(3);
            let is_rbf = !is_coinbase
                && (is_truc
                    || vin
                        .map(|inputs| {
                            inputs.iter().any(|i| {
                                i["sequence"]
                                    .as_u64()
                                    .map(|s| s < 0xFFFFFFFE)
                                    .unwrap_or(false)
                            })
                        })
                        .unwrap_or(false));

            let mut features = Vec::new();
            if is_coinbase {
                features.push("Coinbase");
            }
            if has_witness {
                features.push("SegWit");
            }
            if has_taproot {
                features.push("Taproot");
            }
            if is_rbf {
                features.push("RBF");
            }
            if is_truc {
                features.push("v3 / TRUC");
            }

            // Archive landmarks matching this exact txid (if any)
            let landmarks: Vec<serde_json::Value> =
                super::hall_of_fame_data::HALL_OF_FAME
                    .iter()
                    .filter(|e| {
                        e.txid.is_some_and(|t| {
                            t.eq_ignore_ascii_case(&txid_for_fetch)
                        })
                    })
                    .map(|e| {
                        serde_json::json!({
                            "slug": e.slug,
                            "title": e.title,
                            "description": e.description,
                            "category": e.category.label(),
                            "color": e.category.color(),
                            "date": e.date,
                            "block": e.block,
                        })
                    })
                    .collect();

            let script_info = |spk: &serde_json::Value| -> Option<(
                String,
                String,
                Option<String>,
            )> {
                script_info_from_fields(
                    spk["type"].as_str()?,
                    spk["address"].as_str(),
                    spk["asm"].as_str(),
                )
            };
            let input_items: Vec<serde_json::Value> = vin
                .map(|inputs| {
                    inputs
                        .iter()
                        .take(MAX_IO_PREVIEW)
                        .map(|i| {
                            if !i["coinbase"].is_null() {
                                return serde_json::json!({
                                    "script_type": "Coinbase",
                                    "label": "Coinbase",
                                    "value": serde_json::Value::Null,
                                    "copy": serde_json::Value::Null,
                                });
                            }
                            let resolved = lookup_resolved(i);
                            let (script_type, label, copy) =
                                script_info(&i["prevout"]["scriptPubKey"])
                                    .map(|(st, l, c)| (Some(st), l, c))
                                    .or_else(|| {
                                        resolved.map(|rp| {
                                            (
                                                Some(rp.script_type.clone()),
                                                rp.label.clone(),
                                                rp.copy.clone(),
                                            )
                                        })
                                    })
                                    .or_else(|| {
                                        let prev_tx = i["txid"].as_str()?;
                                        let prev_vout = i["vout"].as_u64()?;
                                        let prefix =
                                            prev_tx.get(..8).unwrap_or(prev_tx);
                                        Some((
                                            None,
                                            format!(
                                                "{prefix}\u{2026}:{prev_vout}"
                                            ),
                                            Some(prev_tx.to_string()),
                                        ))
                                    })
                                    .unwrap_or_else(|| {
                                        (None, "Input".to_string(), None)
                                    });
                            let val_sats = i["prevout"]["value"]
                                .as_f64()
                                .filter(|v| v.is_finite() && *v >= 0.0)
                                .map(|v| (v * 100_000_000.0).round() as u64)
                                .or_else(|| resolved.map(|rp| rp.value_sats));
                            serde_json::json!({
                                "script_type": script_type,
                                "label": label,
                                "value": val_sats,
                                "copy": copy,
                            })
                        })
                        .collect()
                })
                .unwrap_or_default();
            let output_items: Vec<serde_json::Value> = vout
                .map(|outputs| {
                    outputs
                        .iter()
                        .take(MAX_IO_PREVIEW)
                        .map(|o| {
                            let (script_type, label, copy) =
                                script_info(&o["scriptPubKey"])
                                    .map(|(st, l, c)| (Some(st), l, c))
                                    .unwrap_or_else(|| {
                                        (None, "Output".to_string(), None)
                                    });
                            let val_sats = o["value"]
                                .as_f64()
                                .map(|v| (v * 100_000_000.0).round() as u64);
                            serde_json::json!({
                                "script_type": script_type,
                                "label": label,
                                "value": val_sats,
                                "copy": copy,
                            })
                        })
                        .collect()
                })
                .unwrap_or_default();

            // Attach any recorded RBF replacement timeline (e.g. when viewing
            // the winning unconfirmed or confirmed replacement transaction).
            // If this transaction actually confirmed on-chain despite a prior
            // mempool replacement observation (a miner mined v1 instead of v2),
            // suppress the contradicted replacement record.
            let rbf = if confirmations == 0 && mirror_unconfirmed {
                speculative_rbf
            } else if has_rbf_record {
                resolve_rbf_timeline(
                    &state_for_fetch,
                    &txid_for_fetch,
                    Some((confirmations, block_height)),
                )
                .await
            } else {
                None
            }
            .filter(|r| !(confirmations > 0 && r.is_replaced));

            // Decode full untruncated readable OP_RETURN text straight from Core's
            // verbose `vout[*].scriptPubKey.hex` (so even pre-backfill 200-char rows
            // or non-Lookout txs display the complete message in the TX modal).
            let decoded_op_return = vout.and_then(|outputs| {
                let h = block_height.unwrap_or(900_000);
                outputs.iter().find_map(|o| {
                    let hex = o["scriptPubKey"]["hex"].as_str()?;
                    let bytes = super::script_parse::decode_hex(hex)?;
                    super::notable::extract_readable_op_return(&bytes, h)
                })
            });

            // Reuse the `notable_txs` row already fetched concurrently above.
            let lookout_meta: Option<serde_json::Value> =
                notable_row.map(|row| {
                    serde_json::json!({
                        "notable_type": row.notable_type,
                        "flags": row.flags,
                        "coin_age_blocks": row.coin_age_blocks,
                        "nonstandard_reason": row.nonstandard_reason,
                        "detail_meta": row.detail_meta,
                        "op_return_text": row.op_return_text,
                    })
                });

            // Synthesize pure-Rust Transaction Anatomy (Base vs Witness exact
            // weight accounting, per-I/O witness/script dissection, Raw Hex
            // byte-range map, and self-custody audit checks) in <1 ms with 0
            // extra RPCs.
            let prevout_refs: HashMap<
                (String, u32),
                super::tx_anatomy::PrevoutRef,
            > = resolved_prevouts
                .iter()
                .map(|(k, rp)| {
                    (
                        k.clone(),
                        super::tx_anatomy::PrevoutRef {
                            script_type: rp.script_type.clone(),
                            address: rp.copy.clone(),
                            script_hex: rp.script_hex.clone(),
                            value_sats: Some(rp.value_sats),
                        },
                    )
                })
                .collect();
            let mut anatomy = super::tx_anatomy::build_tx_anatomy(
                &tx,
                &prevout_refs,
                fee_opt,
                block_height,
                all_prevouts_present,
            );
            super::tx_anatomy::apply_output_spent_status(
                &mut anatomy.outputs,
                &output_unspent_map,
            );

            let script_template = resolve_tx_script_template_json(
                &state_for_fetch,
                &tx,
                &txid_for_fetch,
                block_height,
            );

            Ok::<_, (axum::http::StatusCode, &'static str)>(serde_json::json!({
                "txid": txid_for_fetch,
                "replaced": false,
                "version": version,
                "locktime": locktime,
                "is_coinbase": is_coinbase,
                "inputs": input_count,
                "outputs": output_count,
                "input_items": input_items,
                "output_items": output_items,
                "size": size,
                "vsize": vsize,
                "weight": weight,
                "fee": fee_sats,
                "fee_known": fee_opt.is_some(),
                "fee_rate": (fee_rate * 100.0).round() / 100.0,
                "total_input": total_input_opt,
                "total_output": total_output_sats,
                "confirmed": confirmations > 0,
                "confirmations": confirmations,
                "block_hash": block_hash,
                "block_height": block_height,
                "block_time": block_time,
                "first_seen": first_seen,
                "features": features,
                "landmarks": landmarks,
                "lineage": lineage,
                "rbf": rbf,
                "op_return_text": decoded_op_return,
                "lookout": lookout_meta,
                "script_template": script_template,
                "anatomy": anatomy,
            }))
        })
        .await
        .map_err(|(status, msg)| tx_detail_err_response(status, msg))?;

    Ok(Json(payload))
}

/// Extract the headline structural script template from an already-fetched
/// verbose `getrawtransaction` JSON object and enrich it with live sighting
/// counts from `state.template_registry` (0 extra RPCs).
fn resolve_tx_script_template_json(
    state: &StatsState,
    tx: &serde_json::Value,
    txid: &str,
    block_height: Option<u64>,
) -> Option<serde_json::Value> {
    use super::script_parse::{
        classify_and_fingerprint_pq_script, decode_hex, extract_tapscript,
        push_unique_fingerprint, ScriptContext, ScriptFingerprint,
    };

    let mut fps: Vec<ScriptFingerprint> = Vec::new();

    if let Some(vouts) = tx["vout"].as_array() {
        for vout in vouts {
            if let Some(hex) = vout["scriptPubKey"]["hex"].as_str() {
                if hex.len() >= 600 {
                    if let Some(spk) = decode_hex(hex) {
                        if spk.first() != Some(&0x6a) && spk.len() >= 300 {
                            if let Some(fp) = classify_and_fingerprint_pq_script(
                                &spk,
                                ScriptContext::Bare,
                            ) {
                                push_unique_fingerprint(&mut fps, fp);
                            }
                        }
                    }
                }
            }
        }
    }

    if let Some(vins) = tx["vin"].as_array() {
        for vin in vins {
            if let Some(wit) =
                vin["txinwitness"].as_array().filter(|w| !w.is_empty())
            {
                let decoded: Vec<Vec<u8>> = wit
                    .iter()
                    .filter_map(|w| w.as_str().and_then(decode_hex))
                    .collect();
                let refs: Vec<&[u8]> =
                    decoded.iter().map(Vec::as_slice).collect();
                if refs.len() >= 2 {
                    if let Some(leaf) = extract_tapscript(&refs) {
                        if leaf.len() >= 300 {
                            if let Some(fp) = classify_and_fingerprint_pq_script(
                                leaf,
                                ScriptContext::Tapscript,
                            ) {
                                push_unique_fingerprint(&mut fps, fp);
                            }
                        }
                        continue;
                    }
                }
                if let Some(last) = refs.last() {
                    if last.len() >= 300 {
                        if let Some(fp) = classify_and_fingerprint_pq_script(
                            last,
                            ScriptContext::P2wsh,
                        ) {
                            push_unique_fingerprint(&mut fps, fp);
                        }
                    }
                }
            } else if let Some(sig_hex) = vin["scriptSig"]["hex"].as_str() {
                if sig_hex.len() >= 600 {
                    if let Some(sig_bytes) = decode_hex(sig_hex) {
                        if let Some(redeem) =
                            super::script_templates::last_push_slice(&sig_bytes)
                        {
                            if redeem.len() >= 300 {
                                if let Some(fp) =
                                    classify_and_fingerprint_pq_script(
                                        redeem,
                                        ScriptContext::P2sh,
                                    )
                                {
                                    push_unique_fingerprint(&mut fps, fp);
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    if fps.is_empty() {
        return None;
    }

    let reg = state.template_registry.read().ok();
    let headline = reg
        .as_deref()
        .and_then(|r| r.select_headline(&fps))
        .unwrap_or(&fps[0]);
    let stored = reg.as_deref().and_then(|r| r.get(&headline.template_hash));

    let seen_count = stored.as_ref().map_or(1, |t| t.seen_count.max(1));
    let confirmed_count = stored
        .as_ref()
        .map_or(u64::from(block_height.is_some()), |t| t.confirmed_count);
    let first_seen_txid = stored
        .as_ref()
        .map(|t| t.first_seen_txid.clone())
        .unwrap_or_else(|| txid.to_string());
    let first_seen_height = stored
        .as_ref()
        .and_then(|t| t.first_seen_height)
        .or(block_height);
    let is_origin = first_seen_txid == txid;

    Some(serde_json::json!({
        "template_hash": headline.template_hash,
        "context": headline.context.slug(),
        "context_label": headline.context.label(),
        "family": headline.pq_match.family.slug(),
        "family_label": headline.pq_match.family.label(),
        "script_bytes": headline.pq_match.script_bytes,
        "op_count": headline.pq_match.opcodes,
        "hash_ops": headline.pq_match.hash_ops,
        "commitments": headline.pq_match.commitments,
        "seen_count": seen_count,
        "confirmed_count": confirmed_count,
        "first_seen_txid": first_seen_txid,
        "first_seen_height": first_seen_height,
        "is_origin": is_origin,
        "skeleton_summary": headline.skeleton_summary,
    }))
}

/// Shared validation, negative-cache check, semaphore-bounded Core RPC fetch,
/// and `-5` negative-cache population for on-demand `/tx/{txid}/{script,io,stack}`
/// paging endpoints so random-txid probing cannot bypass `tx_not_found_cache`.
/// Returns the semaphore permit alongside the raw tx JSON so downstream prevout
/// resolution remains bounded by `interactive_rpc_sem`.
async fn fetch_tx_for_anatomy_page(
    state: &SharedStatsState,
    txid: &str,
) -> Result<
    (serde_json::Value, tokio::sync::OwnedSemaphorePermit),
    axum::response::Response,
> {
    if txid.len() != 64 || !txid.chars().all(|c| c.is_ascii_hexdigit()) {
        return Err(tx_detail_err_response(
            axum::http::StatusCode::BAD_REQUEST,
            "Invalid txid",
        ));
    }

    let cache_key = txid.to_ascii_lowercase();
    let mirror_unconfirmed_pre = matches!(
        state.heartbeat_store.lookup_tx(&cache_key),
        super::heartbeat_sync::TxLookupStatus::Unconfirmed(_)
    );
    if !mirror_unconfirmed_pre
        && state.tx_detail_cache.get(&cache_key).is_none()
        && state.tx_not_found_cache.get(&cache_key).is_some()
    {
        return Err(tx_detail_err_response(
            axum::http::StatusCode::NOT_FOUND,
            "Transaction not found",
        ));
    }

    let rpc_permit = match tokio::time::timeout(
        Duration::from_millis(250),
        Arc::clone(&state.interactive_rpc_sem).acquire_owned(),
    )
    .await
    {
        Ok(Ok(permit)) => permit,
        _ => {
            return Err(tx_detail_err_response(
                axum::http::StatusCode::SERVICE_UNAVAILABLE,
                "Node busy, please retry shortly",
            ));
        }
    };

    match state.rpc.get_raw_transaction(&cache_key).await {
        Ok(v) => Ok((v, rpc_permit)),
        Err(err) => {
            if is_tx_not_found_error(&err) {
                state.tx_not_found_cache.insert(cache_key, ());
                return Err(tx_detail_err_response(
                    axum::http::StatusCode::NOT_FOUND,
                    "Transaction not found",
                ));
            }
            Err(tx_detail_err_response(
                axum::http::StatusCode::SERVICE_UNAVAILABLE,
                "Bitcoin node temporarily unavailable",
            ))
        }
    }
}

/// Query parameters for `GET /api/stats/tx/{txid}/script`.
#[derive(Deserialize)]
pub struct TxScriptPageQuery {
    pub side: String,
    pub index: usize,
    pub offset: Option<usize>,
    pub limit: Option<usize>,
}

/// GET /api/stats/tx/{txid}/script - on-demand bounded opcode disassembly page
/// for a single input or output script, allowing users to reveal every opcode
/// in large WitnessScripts / Tapscripts / scriptPubKeys without bloating the
/// initial `/api/stats/tx/{txid}` response.
pub async fn get_tx_script_page(
    State(state): State<SharedStatsState>,
    Path(txid): Path<String>,
    Query(params): Query<TxScriptPageQuery>,
) -> Result<Json<super::tx_anatomy::ScriptPage>, axum::response::Response> {
    if params.side != "in" && params.side != "out" {
        return Err(tx_detail_err_response(
            axum::http::StatusCode::BAD_REQUEST,
            "Invalid side; expected 'in' or 'out'",
        ));
    }
    let (tx, _rpc_permit) = fetch_tx_for_anatomy_page(&state, &txid).await?;

    // For unconfirmed inputs whose prevout isn't embedded by Core, resolve just
    // this single input's prevout so script type detection (P2SH vs P2WSH vs P2TR)
    // is authoritative.
    let mut prevout_refs: HashMap<
        (String, u32),
        super::tx_anatomy::PrevoutRef,
    > = HashMap::new();
    if params.side == "in" {
        let confirmations = tx["confirmations"]
            .as_i64()
            .map(|c| c.max(0) as u64)
            .unwrap_or(0);
        if let Some(inp) =
            tx["vin"].as_array().and_then(|v| v.get(params.index))
        {
            if inp["coinbase"].is_null() && inp["prevout"].is_null() {
                let resolved = resolve_missing_prevouts_slice(
                    &state.rpc,
                    std::slice::from_ref(inp),
                    confirmations == 0,
                )
                .await;
                for (k, rp) in resolved {
                    prevout_refs.insert(
                        k,
                        super::tx_anatomy::PrevoutRef {
                            script_type: rp.script_type,
                            address: rp.copy,
                            script_hex: rp.script_hex,
                            value_sats: Some(rp.value_sats),
                        },
                    );
                }
            }
        }
    }

    let offset = params.offset.unwrap_or(0);
    let limit = params.limit.unwrap_or(256).clamp(1, 512);
    let page = super::tx_anatomy::dissect_script_page(
        &tx,
        &prevout_refs,
        &params.side,
        params.index,
        offset,
        limit,
    )
    .ok_or_else(|| {
        tx_detail_err_response(
            axum::http::StatusCode::NOT_FOUND,
            "Input or output index out of range",
        )
    })?;

    Ok(Json(page))
}

/// Query parameters for `GET /api/stats/tx/{txid}/io`.
#[derive(Deserialize)]
pub struct TxIoPageQuery {
    pub side: String,
    pub offset: Option<usize>,
    pub limit: Option<usize>,
}

/// GET /api/stats/tx/{txid}/io - on-demand bounded page of dissected inputs or
/// outputs for large transactions (e.g. consolidations or batched fan-outs).
pub async fn get_tx_io_page(
    State(state): State<SharedStatsState>,
    Path(txid): Path<String>,
    Query(params): Query<TxIoPageQuery>,
) -> Result<Json<super::tx_anatomy::IoPage>, axum::response::Response> {
    if params.side != "in" && params.side != "out" {
        return Err(tx_detail_err_response(
            axum::http::StatusCode::BAD_REQUEST,
            "Invalid side; expected 'in' or 'out'",
        ));
    }
    let (tx, _rpc_permit) = fetch_tx_for_anatomy_page(&state, &txid).await?;

    let offset = params.offset.unwrap_or(0);
    let limit = params.limit.unwrap_or(25).clamp(1, 50);
    let confirmations = tx["confirmations"]
        .as_i64()
        .map(|c| c.max(0) as u64)
        .unwrap_or(0);

    // Resolve prevouts for the requested input page when Core omitted them
    // (unconfirmed mempool transactions).
    let mut prevout_refs: HashMap<
        (String, u32),
        super::tx_anatomy::PrevoutRef,
    > = HashMap::new();
    if params.side == "in" {
        if let Some(vin) = tx["vin"].as_array() {
            let start = offset.min(vin.len());
            let end = start.saturating_add(limit).min(vin.len());
            if start < end {
                let resolved = resolve_missing_prevouts_slice(
                    &state.rpc,
                    &vin[start..end],
                    confirmations == 0,
                )
                .await;
                for (k, rp) in resolved {
                    prevout_refs.insert(
                        k,
                        super::tx_anatomy::PrevoutRef {
                            script_type: rp.script_type,
                            address: rp.copy,
                            script_hex: rp.script_hex,
                            value_sats: Some(rp.value_sats),
                        },
                    );
                }
            }
        }
    }

    let block_hash = tx["blockhash"].as_str().map(str::to_string);
    let block_height = if let Some(ref bh) = block_hash {
        let db = state.db.clone();
        let bh_clone = bh.clone();
        tokio::task::spawn_blocking(move || {
            let conn = db.get().ok()?;
            conn.query_row(
                "SELECT height FROM blocks WHERE hash = ?1",
                rusqlite::params![bh_clone],
                |r| r.get::<_, u64>(0),
            )
            .ok()
        })
        .await
        .ok()
        .flatten()
    } else {
        None
    };

    let mut page = super::tx_anatomy::dissect_io_page(
        &tx,
        &prevout_refs,
        block_height,
        &params.side,
        offset,
        limit,
    )
    .ok_or_else(|| {
        tx_detail_err_response(
            axum::http::StatusCode::BAD_REQUEST,
            "Invalid side",
        )
    })?;

    if params.side == "out" {
        if let Some(vout) = tx["vout"].as_array() {
            let start = offset.min(vout.len());
            let end = start.saturating_add(limit).min(vout.len());
            if start < end {
                let unspent_map = fetch_output_unspent_map(
                    &state.rpc,
                    &txid.to_ascii_lowercase(),
                    &vout[start..end],
                    start,
                )
                .await;
                super::tx_anatomy::apply_output_spent_status(
                    &mut page.outputs,
                    &unspent_map,
                );
            }
        }
    }

    Ok(Json(page))
}

/// Query parameters for `GET /api/stats/tx/{txid}/stack`.
#[derive(Deserialize)]
pub struct TxStackPageQuery {
    pub index: usize,
    pub offset: Option<usize>,
    pub limit: Option<usize>,
}

/// GET /api/stats/tx/{txid}/stack - on-demand bounded page of individual
/// decoded witness / scriptSig unlocking stack items for one input.
pub async fn get_tx_stack_page(
    State(state): State<SharedStatsState>,
    Path(txid): Path<String>,
    Query(params): Query<TxStackPageQuery>,
) -> Result<Json<super::tx_anatomy::StackPage>, axum::response::Response> {
    let (tx, _rpc_permit) = fetch_tx_for_anatomy_page(&state, &txid).await?;

    let mut prevout_refs: HashMap<
        (String, u32),
        super::tx_anatomy::PrevoutRef,
    > = HashMap::new();
    let confirmations = tx["confirmations"]
        .as_i64()
        .map(|c| c.max(0) as u64)
        .unwrap_or(0);
    if let Some(inp) = tx["vin"].as_array().and_then(|v| v.get(params.index)) {
        if inp["coinbase"].is_null() && inp["prevout"].is_null() {
            let resolved = resolve_missing_prevouts_slice(
                &state.rpc,
                std::slice::from_ref(inp),
                confirmations == 0,
            )
            .await;
            for (k, rp) in resolved {
                prevout_refs.insert(
                    k,
                    super::tx_anatomy::PrevoutRef {
                        script_type: rp.script_type,
                        address: rp.copy,
                        script_hex: rp.script_hex,
                        value_sats: Some(rp.value_sats),
                    },
                );
            }
        }
    }

    let offset = params.offset.unwrap_or(0);
    let limit = params.limit.unwrap_or(64).clamp(1, 128);
    let page = super::tx_anatomy::dissect_stack_page(
        &tx,
        &prevout_refs,
        params.index,
        offset,
        limit,
    )
    .ok_or_else(|| {
        tx_detail_err_response(
            axum::http::StatusCode::NOT_FOUND,
            "Input index out of range",
        )
    })?;

    Ok(Json(page))
}

/// Query parameters for `GET /api/stats/heartbeat/v2`.
#[derive(Deserialize)]
pub struct HeartbeatV2Query {
    pub epoch: Option<String>,
    pub after: Option<String>,
}

/// Resolve `(epoch, after)` preferring the `Last-Event-ID: <e>:<seq>` header
/// when present and non-empty (so EventSource auto-reconnects advance past the
/// initial URL cursor), falling back to `?epoch=<e>&after=<seq>` query params.
fn parse_heartbeat_v2_cursor(
    params: &HeartbeatV2Query,
    headers: &axum::http::HeaderMap,
) -> Result<(String, u64), (axum::http::StatusCode, &'static str)> {
    if let Some(raw_header) = headers.get("last-event-id") {
        let header_val = raw_header.to_str().map_err(|_| {
            (
                axum::http::StatusCode::BAD_REQUEST,
                "invalid Last-Event-ID header",
            )
        })?;
        if !header_val.is_empty() {
            let (epoch, seq_str) = header_val.rsplit_once(':').ok_or((
                axum::http::StatusCode::BAD_REQUEST,
                "invalid Last-Event-ID format; expected <epoch>:<seq>",
            ))?;
            if epoch.is_empty() {
                return Err((
                    axum::http::StatusCode::BAD_REQUEST,
                    "invalid Last-Event-ID: empty epoch",
                ));
            }
            let after = seq_str.parse::<u64>().map_err(|_| {
                (
                    axum::http::StatusCode::BAD_REQUEST,
                    "invalid Last-Event-ID: seq must be u64",
                )
            })?;
            return Ok((epoch.to_string(), after));
        }
    }

    match (&params.epoch, &params.after) {
        (Some(epoch), Some(after_str)) => {
            if epoch.is_empty() {
                return Err((
                    axum::http::StatusCode::BAD_REQUEST,
                    "epoch must not be empty",
                ));
            }
            let after = after_str.parse::<u64>().map_err(|_| {
                (
                    axum::http::StatusCode::BAD_REQUEST,
                    "after must be an unsigned 64-bit integer",
                )
            })?;
            Ok((epoch.clone(), after))
        }
        (Some(_), None) | (None, Some(_)) => Err((
            axum::http::StatusCode::BAD_REQUEST,
            "both epoch and after query parameters are required",
        )),
        (None, None) => Err((
            axum::http::StatusCode::BAD_REQUEST,
            "missing epoch/after query parameters or Last-Event-ID header",
        )),
    }
}

fn accepts_encoding(headers: &axum::http::HeaderMap, target: &str) -> bool {
    for val in headers.get_all(header::ACCEPT_ENCODING) {
        let Ok(raw) = val.to_str() else {
            continue;
        };
        for item in raw.split(',') {
            let mut parts = item.split(';');
            let coding = parts.next().unwrap_or("").trim();
            let matches = if target.eq_ignore_ascii_case("gzip") {
                coding.eq_ignore_ascii_case("gzip")
                    || coding.eq_ignore_ascii_case("x-gzip")
            } else {
                coding.eq_ignore_ascii_case(target)
            };
            if !matches {
                continue;
            }
            let mut allowed = true;
            for param in parts {
                let p = param.trim();
                if let Some(q_raw) =
                    p.strip_prefix("q=").or_else(|| p.strip_prefix("Q="))
                {
                    if let Ok(q) = q_raw.trim().parse::<f32>() {
                        allowed = q > 0.0;
                    }
                }
            }
            if allowed {
                return true;
            }
        }
    }
    false
}

/// RFC 9110 §13.1.2 / §8.8.3.2 weak ETag matching for `If-None-Match`.
/// Splits comma-separated entity-tags while respecting quoted strings (so a
/// comma or `*` inside a quoted opaque-tag is never misinterpreted), and strips
/// only the case-sensitive `W/` weak indicator.
fn if_none_match_matches(header_val: &str, strong_etag: &str) -> bool {
    let trimmed = header_val.trim();
    if trimmed == "*" {
        return true;
    }
    let bytes = trimmed.as_bytes();
    let mut in_quotes = false;
    let mut start = 0usize;
    let check_token = |token: &str| {
        let t = token.trim();
        let stripped = t.strip_prefix("W/").unwrap_or(t);
        stripped == strong_etag
    };
    for (i, &b) in bytes.iter().enumerate() {
        match b {
            b'"' => in_quotes = !in_quotes,
            b',' if !in_quotes => {
                if check_token(&trimmed[start..i]) {
                    return true;
                }
                start = i + 1;
            }
            _ => {}
        }
    }
    check_token(&trimmed[start..])
}

/// GET /api/stats/heartbeat/snapshot - shared immutable JSON snapshot of the
/// Heartbeat v2 state mirror. Serves pre-compressed `br` (preferred) or `gzip`
/// bytes directly when accepted by the client so Tower's compression layer does
/// zero per-request compression work.
pub async fn get_heartbeat_snapshot(
    State(state): State<SharedStatsState>,
    headers: axum::http::HeaderMap,
) -> axum::response::Response {
    use axum::response::IntoResponse as _;

    let snap = state.heartbeat_store.snapshot_async_swr().await;
    let strong_etag = format!("\"{}:{}\"", snap.stream_epoch, snap.seq);
    let etag = format!("W/{strong_etag}");
    // RFC 9110 §13.1.2 weak comparison across all `If-None-Match` header lines
    // (matches both weak `W/"..."` and strong `"..."` tags, plus `*`, without
    // splitting inside quoted entity-tags).
    let not_modified =
        headers.get_all(header::IF_NONE_MATCH).iter().any(|val| {
            val.to_str()
                .is_ok_and(|inm| if_none_match_matches(inm, &strong_etag))
        });
    if not_modified {
        return (
            axum::http::StatusCode::NOT_MODIFIED,
            [
                (header::ETAG, etag),
                (header::CACHE_CONTROL, "private, no-cache".to_string()),
                (header::VARY, "Accept-Encoding".to_string()),
                (
                    header::HeaderName::from_static("x-heartbeat-epoch"),
                    snap.stream_epoch.clone(),
                ),
                (
                    header::HeaderName::from_static("x-heartbeat-seq"),
                    snap.seq.to_string(),
                ),
            ],
        )
            .into_response();
    }
    let (body, content_encoding) =
        if accepts_encoding(&headers, "br") && !snap.brotli.is_empty() {
            (snap.brotli.clone(), Some("br"))
        } else if accepts_encoding(&headers, "gzip") && !snap.gzip.is_empty() {
            (snap.gzip.clone(), Some("gzip"))
        } else {
            (snap.json.clone(), None)
        };
    let mut resp = (
        [
            (header::CONTENT_TYPE, "application/json".to_string()),
            (header::CACHE_CONTROL, "private, no-cache".to_string()),
            (header::VARY, "Accept-Encoding".to_string()),
            (header::ETAG, etag),
            (
                header::HeaderName::from_static("x-heartbeat-epoch"),
                snap.stream_epoch.clone(),
            ),
            (
                header::HeaderName::from_static("x-heartbeat-seq"),
                snap.seq.to_string(),
            ),
        ],
        body,
    )
        .into_response();
    if let Some(enc) = content_encoding {
        resp.headers_mut().insert(
            header::CONTENT_ENCODING,
            header::HeaderValue::from_static(enc),
        );
    }
    resp
}

/// GET /api/stats/heartbeat/v2 - sequenced Heartbeat v2 SSE delta stream with
/// atomic replay-to-live handoff and explicit `resync_required` signalling.
///
/// Browser client contract on `resync_required`: immediately call `es.close()`,
/// fetch `/api/stats/heartbeat/snapshot`, install the snapshot, and open a new
/// `EventSource` at the snapshot's `(stream_epoch, seq)`. Never allow
/// `EventSource` auto-reconnect to reuse a stale `Last-Event-ID` after the
/// server terminates the stream with `resync_required`.
pub async fn get_heartbeat_v2_sse(
    State(state): State<SharedStatsState>,
    Query(params): Query<HeartbeatV2Query>,
    headers: axum::http::HeaderMap,
) -> Result<
    (
        [(header::HeaderName, String); 2],
        Sse<impl Stream<Item = Result<Event, Infallible>>>,
    ),
    (axum::http::StatusCode, &'static str),
> {
    let (epoch, after) = parse_heartbeat_v2_cursor(&params, &headers)?;

    // Share the global SSE connection budget with the legacy stream.
    let prev = state.sse_connections.fetch_add(1, Ordering::Relaxed);
    if prev >= MAX_SSE_CONNECTIONS {
        state.sse_connections.fetch_sub(1, Ordering::Relaxed);
        state.sse_rejections_total.fetch_add(1, Ordering::Relaxed);
        return Err((
            axum::http::StatusCode::SERVICE_UNAVAILABLE,
            "Too many connections",
        ));
    }
    let active_now = prev + 1;
    state
        .sse_connections_peak
        .fetch_max(active_now, Ordering::Relaxed);
    state.sse_connections_total.fetch_add(1, Ordering::Relaxed);
    let guard = SseConnectionGuard(Arc::clone(&state));

    let sub = state
        .heartbeat_store
        .subscribe_from(Some(&epoch), Some(after));

    const REPLAY_DRAIN_DEADLINE: Duration = Duration::from_secs(15);

    enum V2Phase {
        Replay {
            replay: std::vec::IntoIter<
                Arc<super::heartbeat_state::SerializedDelta>,
            >,
            live_rx:
                broadcast::Receiver<Arc<super::heartbeat_state::StoreEvent>>,
            last_replayed: u64,
            started_at: Instant,
        },
        Live {
            live_rx:
                broadcast::Receiver<Arc<super::heartbeat_state::StoreEvent>>,
            last_replayed: u64,
        },
        Resync(Option<super::heartbeat_sync::ResyncRequired>),
        Done,
    }

    let initial_phase = match sub {
        super::heartbeat_state::SubscribeResult::Stream {
            replay,
            live_rx,
            last_replayed,
        } => {
            if replay.is_empty() {
                V2Phase::Live {
                    live_rx,
                    last_replayed,
                }
            } else {
                V2Phase::Replay {
                    replay: replay.into_iter(),
                    live_rx,
                    last_replayed,
                    started_at: Instant::now(),
                }
            }
        }
        super::heartbeat_state::SubscribeResult::Resync(resync) => {
            V2Phase::Resync(Some(resync))
        }
    };

    let shutdown_rx = state.shutdown_tx.subscribe();
    let stream = futures::stream::unfold(
        (initial_phase, guard, Arc::clone(&state), epoch, shutdown_rx),
        |(mut phase, guard, state, expected_epoch, mut shutdown_rx)| async move {
            loop {
                if *shutdown_rx.borrow() {
                    drop(guard);
                    return None;
                }
                match phase {
                    V2Phase::Resync(Some(resync)) => {
                        let data = serde_json::to_string(&resync)
                            .unwrap_or_else(|_| "{}".to_string());
                        return Some((
                            Ok(Event::default()
                                .event("resync_required")
                                .data(data)),
                            (
                                V2Phase::Done,
                                guard,
                                state,
                                expected_epoch,
                                shutdown_rx,
                            ),
                        ));
                    }
                    V2Phase::Resync(None) | V2Phase::Done => {
                        drop(guard);
                        return None;
                    }
                    V2Phase::Replay {
                        mut replay,
                        live_rx,
                        last_replayed,
                        started_at,
                    } => {
                        if started_at.elapsed() > REPLAY_DRAIN_DEADLINE {
                            drop(replay);
                            let (stream_epoch, latest_seq) =
                                state.heartbeat_store.current_revision();
                            let resync =
                                super::heartbeat_sync::ResyncRequired {
                                    protocol_version:
                                        super::heartbeat_sync::PROTOCOL_VERSION,
                                    stream_epoch,
                                    reason: "replay_timeout".to_string(),
                                    latest_seq,
                                };
                            phase = V2Phase::Resync(Some(resync));
                            continue;
                        }
                        if let Some(delta) = replay.next() {
                            return Some((
                                Ok(Event::default()
                                    .event("delta")
                                    .id(delta.sse_id.as_ref())
                                    .data(delta.json.as_ref())),
                                (
                                    V2Phase::Replay {
                                        replay,
                                        live_rx,
                                        last_replayed,
                                        started_at,
                                    },
                                    guard,
                                    state,
                                    expected_epoch,
                                    shutdown_rx,
                                ),
                            ));
                        }
                        phase = V2Phase::Live {
                            live_rx,
                            last_replayed,
                        };
                    }
                    V2Phase::Live {
                        mut live_rx,
                        mut last_replayed,
                    } => {
                        let recv = tokio::select! {
                            biased;
                            _ = shutdown_rx.changed() => {
                                drop(guard);
                                return None;
                            }
                            r = live_rx.recv() => r,
                        };
                        match recv {
                            Ok(event) => match event.as_ref() {
                                super::heartbeat_state::StoreEvent::Delta(
                                    delta,
                                ) => {
                                    if delta.stream_epoch() != expected_epoch {
                                        let (stream_epoch, latest_seq) = state
                                            .heartbeat_store
                                            .current_revision();
                                        let resync =
                                            super::heartbeat_sync::ResyncRequired {
                                                protocol_version:
                                                    super::heartbeat_sync::PROTOCOL_VERSION,
                                                stream_epoch,
                                                reason: "epoch_mismatch"
                                                    .to_string(),
                                                latest_seq,
                                            };
                                        let data =
                                            serde_json::to_string(&resync)
                                                .unwrap_or_else(|_| {
                                                    "{}".to_string()
                                                });
                                        return Some((
                                            Ok(Event::default()
                                                .event("resync_required")
                                                .data(data)),
                                            (
                                                V2Phase::Done,
                                                guard,
                                                state,
                                                expected_epoch,
                                                shutdown_rx,
                                            ),
                                        ));
                                    }
                                    if delta.seq <= last_replayed {
                                        phase = V2Phase::Live {
                                            live_rx,
                                            last_replayed,
                                        };
                                        continue;
                                    }
                                    last_replayed = delta.seq;
                                    return Some((
                                        Ok(Event::default()
                                            .event("delta")
                                            .id(delta.sse_id.as_ref())
                                            .data(delta.json.as_ref())),
                                        (
                                            V2Phase::Live {
                                                live_rx,
                                                last_replayed,
                                            },
                                            guard,
                                            state,
                                            expected_epoch,
                                            shutdown_rx,
                                        ),
                                    ));
                                }
                                super::heartbeat_state::StoreEvent::Resync(
                                    resync,
                                ) => {
                                    return Some((
                                        Ok(Event::default()
                                            .event("resync_required")
                                            .data(resync.json.as_ref())),
                                        (
                                            V2Phase::Done,
                                            guard,
                                            state,
                                            expected_epoch,
                                            shutdown_rx,
                                        ),
                                    ));
                                }
                            },
                            Err(broadcast::error::RecvError::Lagged(_)) => {
                                let (stream_epoch, latest_seq) =
                                    state.heartbeat_store.current_revision();
                                let resync =
                                    super::heartbeat_sync::ResyncRequired {
                                        protocol_version:
                                            super::heartbeat_sync::PROTOCOL_VERSION,
                                        stream_epoch,
                                        reason: "stream_lagged".to_string(),
                                        latest_seq,
                                    };
                                let data = serde_json::to_string(&resync)
                                    .unwrap_or_else(|_| "{}".to_string());
                                return Some((
                                    Ok(Event::default()
                                        .event("resync_required")
                                        .data(data)),
                                    (
                                        V2Phase::Done,
                                        guard,
                                        state,
                                        expected_epoch,
                                        shutdown_rx,
                                    ),
                                ));
                            }
                            Err(broadcast::error::RecvError::Closed) => {
                                drop(guard);
                                return None;
                            }
                        }
                    }
                }
            }
        },
    );

    Ok((
        [
            (
                header::HeaderName::from_static("x-accel-buffering"),
                "no".to_string(),
            ),
            (header::CACHE_CONTROL, "no-cache".to_string()),
        ],
        Sse::new(stream)
            .keep_alive(KeepAlive::new().interval(Duration::from_secs(15))),
    ))
}

/// GET /api/stats/heartbeat/tx/{txid} - lightweight server-assisted lookup
/// against the live Heartbeat mirror and retained confirmation cache.
pub async fn get_heartbeat_tx_lookup(
    State(state): State<SharedStatsState>,
    Path(txid): Path<String>,
) -> Result<
    (
        [(header::HeaderName, &'static str); 1],
        Json<super::heartbeat_sync::TxLookupStatus>,
    ),
    (axum::http::StatusCode, &'static str),
> {
    if txid.len() != 64 || !txid.chars().all(|c| c.is_ascii_hexdigit()) {
        return Err((axum::http::StatusCode::BAD_REQUEST, "Invalid txid"));
    }
    let normalized = txid.to_ascii_lowercase();
    let mut status = state.heartbeat_store.lookup_tx(&normalized);
    if matches!(status, super::heartbeat_sync::TxLookupStatus::Absent { .. }) {
        if let Some(rbf) = resolve_rbf_timeline(&state, &normalized, None).await
        {
            if rbf.is_replaced {
                status = super::heartbeat_sync::TxLookupStatus::Replaced {
                    txid: normalized,
                    rbf,
                };
            }
        }
    }
    Ok(([(header::CACHE_CONTROL, "no-store")], Json(status)))
}

#[derive(Debug, Deserialize)]
pub struct HeartbeatBlockWindowParams {
    pub radius: Option<u64>,
}

#[derive(Debug, serde::Serialize)]
pub struct HeartbeatBlockWindowResponse {
    pub target_height: u64,
    pub target_hash: String,
    pub tip_height: u64,
    pub blocks: Vec<db::HeartbeatBlockWindowRow>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum HeartbeatBlockQuery {
    Height(u64),
    Hash(String),
}

/// Parse a decimal block height (1..=10 ASCII digits), accepting either plain
/// digits or standard thousands-grouped digits (e.g. `840,000`) and rejecting
/// malformed comma placement (e.g. `8,4,0000`, `,840`, `0,000`).
fn parse_formatted_block_height(raw: &str) -> Option<u64> {
    if raw.is_empty() {
        return None;
    }
    let digits = if raw.contains(',') {
        let mut parts = raw.split(',');
        let first = parts.next()?;
        if !(1..=3).contains(&first.len())
            || !first.bytes().all(|b| b.is_ascii_digit())
            || first.starts_with('0')
        {
            return None;
        }
        let mut out = String::with_capacity(raw.len());
        out.push_str(first);
        for group in parts {
            if group.len() != 3 || !group.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            out.push_str(group);
        }
        out
    } else {
        if !raw.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        raw.to_string()
    };
    if !(1..=10).contains(&digits.len()) {
        return None;
    }
    digits.parse::<u64>().ok()
}

/// Deep historical block windows/ranges (>= 6 confirmations below tip) are
/// effectively immutable and safe to cache for an hour; near-tip or empty
/// responses must remain `no-store`.
fn heartbeat_history_cache_control(
    blocks: &[db::HeartbeatBlockWindowRow],
    tip_height: u64,
) -> &'static str {
    let max_returned = blocks.last().map(|b| b.height).unwrap_or(0);
    if !blocks.is_empty() && tip_height >= 6 && max_returned <= tip_height - 6 {
        "public, max-age=3600"
    } else {
        "no-store"
    }
}

/// Parse a block lookup path parameter: trims whitespace, strips an optional
/// leading `#` or case-insensitive `block:` prefix (UTF-8 safe), validates
/// optional thousands separators, and classifies either a 1..=10-digit height
/// or a 64-character hex block hash.
fn parse_heartbeat_block_query(raw: &str) -> Option<HeartbeatBlockQuery> {
    let mut q = raw.trim();
    if let Some(rest) = q.strip_prefix('#') {
        q = rest.trim();
    } else if q
        .get(..6)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("block:"))
    {
        q = q.get(6..)?.trim();
        if let Some(rest) = q.strip_prefix('#') {
            q = rest.trim();
        }
    }

    if let Some(h) = parse_formatted_block_height(q) {
        return Some(HeartbeatBlockQuery::Height(h));
    }

    if q.len() == 64 && q.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Some(HeartbeatBlockQuery::Hash(q.to_ascii_lowercase()));
    }

    None
}

/// GET /api/stats/heartbeat/block/{query} - centered historical block window
/// for on-demand Heartbeat spike rendering, resolved by height or block hash.
pub async fn get_heartbeat_block_window(
    State(state): State<SharedStatsState>,
    Path(raw_query): Path<String>,
    Query(params): Query<HeartbeatBlockWindowParams>,
) -> impl axum::response::IntoResponse {
    use axum::http::StatusCode;
    use axum::response::IntoResponse;

    let log_q: String = raw_query.chars().take(72).collect();

    let Some(parsed) = parse_heartbeat_block_query(&raw_query) else {
        tracing::warn!(
            query = ?log_q,
            "Rejected malformed heartbeat block window query"
        );
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({
                "error": "Expected a block height or 64-character hex block hash"
            })),
        )
            .into_response();
    };

    let radius = params.radius.unwrap_or(20).clamp(5, 50);
    let pool = state.db.clone();

    let result = tokio::task::spawn_blocking(
        move || -> Result<Option<HeartbeatBlockWindowResponse>, StatsError> {
            let conn = pool
                .get()
                .map_err(|e| StatsError::Rpc(format!("DB pool: {e}")))?;

            let target_height = match parsed {
                HeartbeatBlockQuery::Height(h) => h,
                HeartbeatBlockQuery::Hash(ref hash) => {
                    match db::query_block_height_by_hash(&conn, hash)? {
                        Some(h) => h,
                        None => return Ok(None),
                    }
                }
            };

            let blocks =
                db::query_heartbeat_block_window(&conn, target_height, radius)?;
            let Some(target_row) =
                blocks.iter().find(|b| b.height == target_height)
            else {
                return Ok(None);
            };
            let target_hash = target_row.hash.clone();
            let tip_height = db::max_height(&conn)?.unwrap_or(target_height);

            Ok(Some(HeartbeatBlockWindowResponse {
                target_height,
                target_hash,
                tip_height,
                blocks,
            }))
        },
    )
    .await;

    match result {
        Ok(Ok(Some(response))) => {
            let cache_control = heartbeat_history_cache_control(
                &response.blocks,
                response.tip_height,
            );
            (
                StatusCode::OK,
                [(header::CACHE_CONTROL, cache_control)],
                Json(response),
            )
                .into_response()
        }
        Ok(Ok(None)) => {
            tracing::warn!(
                query = ?log_q,
                "Heartbeat block window target not found"
            );
            (
                StatusCode::NOT_FOUND,
                Json(serde_json::json!({ "error": "Block not found" })),
            )
                .into_response()
        }
        Ok(Err(err)) => {
            tracing::error!(
                query = ?log_q,
                "Heartbeat block window lookup failed: {err}"
            );
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(serde_json::json!({ "error": "Internal server error" })),
            )
                .into_response()
        }
        Err(err) => {
            tracing::error!(
                query = ?log_q,
                "Heartbeat block window task failed: {err}"
            );
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(serde_json::json!({ "error": "Internal server error" })),
            )
                .into_response()
        }
    }
}

/// Maximum number of blocks returned per page by `GET /api/stats/heartbeat/blocks`.
const MAX_HEARTBEAT_BLOCK_RANGE: u64 = 500;

#[derive(Debug, Deserialize)]
pub struct HeartbeatBlockRangeParams {
    pub from: u64,
    pub to: u64,
}

#[derive(Debug, serde::Serialize)]
pub struct HeartbeatBlockRangeResponse {
    pub from_height: u64,
    pub to_height: u64,
    pub tip_height: u64,
    pub blocks: Vec<db::HeartbeatBlockWindowRow>,
}

/// GET /api/stats/heartbeat/blocks?from=H1&to=H2 - lightweight historical block
/// range page for infinite lazy-loading of Heartbeat EKG blocks.
pub async fn get_heartbeat_block_range(
    State(state): State<SharedStatsState>,
    Query(params): Query<HeartbeatBlockRangeParams>,
) -> impl axum::response::IntoResponse {
    use axum::http::StatusCode;
    use axum::response::IntoResponse;

    if params.from > params.to {
        tracing::warn!(
            from = params.from,
            to = params.to,
            "Rejected reversed heartbeat block range query"
        );
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({
                "error": "from height must be less than or equal to to height"
            })),
        )
            .into_response();
    }

    if (params.to - params.from) >= MAX_HEARTBEAT_BLOCK_RANGE {
        tracing::warn!(
            from = params.from,
            to = params.to,
            max = MAX_HEARTBEAT_BLOCK_RANGE,
            "Rejected over-wide heartbeat block range query"
        );
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({
                "error": format!(
                    "Requested range exceeds maximum of {MAX_HEARTBEAT_BLOCK_RANGE} blocks per page"
                )
            })),
        )
            .into_response();
    }

    let pool = state.db.clone();
    let from = params.from;
    let to = params.to;

    let result = tokio::task::spawn_blocking(
        move || -> Result<HeartbeatBlockRangeResponse, StatsError> {
            let conn = pool
                .get()
                .map_err(|e| StatsError::Rpc(format!("DB pool: {e}")))?;

            let blocks = db::query_heartbeat_block_range(&conn, from, to)?;
            let tip_height = db::max_height(&conn)?.unwrap_or(0);

            Ok(HeartbeatBlockRangeResponse {
                from_height: from,
                to_height: to,
                tip_height,
                blocks,
            })
        },
    )
    .await;

    match result {
        Ok(Ok(response)) => {
            let cache_control = heartbeat_history_cache_control(
                &response.blocks,
                response.tip_height,
            );
            (
                StatusCode::OK,
                [(header::CACHE_CONTROL, cache_control)],
                Json(response),
            )
                .into_response()
        }
        Ok(Err(err)) => {
            tracing::error!(
                from = params.from,
                to = params.to,
                "Heartbeat block range query failed: {err}"
            );
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(serde_json::json!({ "error": "Internal server error" })),
            )
                .into_response()
        }
        Err(err) => {
            tracing::error!(
                from = params.from,
                to = params.to,
                "Heartbeat block range task failed: {err}"
            );
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(serde_json::json!({ "error": "Internal server error" })),
            )
                .into_response()
        }
    }
}

#[cfg(test)]
mod gzip_negotiation_tests {
    use super::accepts_encoding;
    use axum::http::{header, HeaderMap, HeaderValue};

    #[test]
    fn accepts_encoding_respects_q_values_and_tokens() {
        let mut h = HeaderMap::new();
        assert!(!accepts_encoding(&h, "gzip"));
        assert!(!accepts_encoding(&h, "br"));

        h.insert(
            header::ACCEPT_ENCODING,
            HeaderValue::from_static("br, gzip, deflate"),
        );
        assert!(accepts_encoding(&h, "br"));
        assert!(accepts_encoding(&h, "gzip"));

        h.insert(
            header::ACCEPT_ENCODING,
            HeaderValue::from_static("br, gzip;q=0"),
        );
        assert!(accepts_encoding(&h, "br"));
        assert!(!accepts_encoding(&h, "gzip"));

        h.insert(
            header::ACCEPT_ENCODING,
            HeaderValue::from_static("x-gzip;q=0.5"),
        );
        assert!(accepts_encoding(&h, "gzip"));
        assert!(!accepts_encoding(&h, "br"));

        h.insert(
            header::ACCEPT_ENCODING,
            HeaderValue::from_static("identity"),
        );
        assert!(!accepts_encoding(&h, "gzip"));
        assert!(!accepts_encoding(&h, "br"));
    }
}
