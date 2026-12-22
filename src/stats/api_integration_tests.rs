//! Integration tests for the `/api/stats/*` REST endpoints.
//!
//! These tests drive the same Axum router used in production (via
//! [`super::startup::build_api_router`]) against a per-test tempfile SQLite
//! DB and a stub RPC client. No real HTTP server is bound; requests flow
//! directly into the router via `tower::ServiceExt::oneshot`.
//!
//! Design choices:
//! - **Inline module, not `tests/*.rs`**: a separate integration-test binary
//!   would require relinking the full dependency closure (leptos, axum,
//!   reqwest, bundled sqlite, zeromq, …), which peaks at several GB during
//!   linking and reliably OOMed on the development machine. Living inside
//!   the lib folds these into the existing unit-test binary.
//! - **In-process router via `oneshot`**: faster and more hermetic than a
//!   bound TCP listener; no port contention between tests.
//! - **Tempfile SQLite per test**: each `TestApp` gets an isolated on-disk
//!   DB in its own `TempDir`. WAL mode + schema run normally. Cleanup is
//!   automatic on `Drop`.
//! - **Stub `BitcoinRpc`** pointing at a closed loopback port: RPC-backed
//!   endpoints exercise the connection-refused path deterministically,
//!   DB-backed endpoints are unaffected.

use std::sync::atomic::AtomicUsize;
use std::sync::Arc;
use std::time::Duration;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use axum::Router;
use tempfile::TempDir;
use tokio::sync::broadcast;
use tower::ServiceExt;

use super::api::{StatsState, StatsStateBuilder, MAX_SSE_CONNECTIONS};
use super::cache::CacheTag;
use super::db::{self, DbPool};
use super::heartbeat_state::{HeartbeatStore, CHECKPOINT_RESET_DIFF_THRESHOLD};
use super::heartbeat_sync::{
    ApplyOutcome, CanonicalBlock, Coverage, HeartbeatDelta, HeartbeatMirror,
    HeartbeatSnapshot, NodeMempoolAggregate, ResyncRequired, TxFlags,
    TxLookupStatus, PROTOCOL_VERSION,
};
use super::rpc::BitcoinRpc;
use super::startup::build_api_router;

struct TestApp {
    router: Router,
    state: Arc<StatsState>,
    // Held to keep the tempdir alive for the life of the test.
    _tempdir: TempDir,
}

impl TestApp {
    fn new() -> Self {
        Self::with_heartbeat_store(Arc::new(HeartbeatStore::new()))
    }

    fn with_heartbeat_store(heartbeat_store: Arc<HeartbeatStore>) -> Self {
        // URL intentionally points at a closed port. Tests that invoke RPC
        // will get a connection-refused error and can assert on that path.
        Self::with_rpc_url("http://127.0.0.1:1/".to_string(), heartbeat_store)
    }

    fn with_rpc_url(
        rpc_url: String,
        heartbeat_store: Arc<HeartbeatStore>,
    ) -> Self {
        let tempdir = tempfile::tempdir().expect("create tempdir");
        let db_path = tempdir.path().join("test.db");

        let pool: DbPool =
            db::open_pool(&db_path, 4).expect("open test DB pool");

        let rpc =
            BitcoinRpc::new(rpc_url, "test".to_string(), "test".to_string());

        let (heartbeat_tx, _) = broadcast::channel(64);

        // Mirror the production cache layer constructed in startup.rs.
        // Same builder, same tags; if the production list grows or shifts,
        // mirror it here to keep tests honest.
        use super::types;
        let mut cb = StatsStateBuilder::new();
        let price_cache = cb.cache::<(), super::rpc::PriceInfo>(
            "price",
            Duration::from_secs(60),
            &[],
        );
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
        let block_ts_cache =
            cb.cache::<u64, u64>("block_timestamps", Duration::MAX, &[]);
        let time_histogram_cache = cb
            .cache::<(u64, u64), Vec<types::HistogramBucket>>(
                "time_histogram",
                Duration::from_secs(120),
                &[CacheTag::OnNewBlock],
            );
        let fullness_histogram_cache = cb
            .cache::<(u64, u64), Vec<types::HistogramBucket>>(
                "fullness_histogram",
                Duration::from_secs(120),
                &[CacheTag::OnNewBlock],
            );
        let signaling_blocks_cache = cb.cache::<String, (
            Vec<types::SignalingBlock>,
            types::PeriodStats,
        )>(
            "signaling_blocks",
            Duration::from_secs(60),
            &[],
        );
        let signaling_periods_cache = cb
            .cache::<String, Vec<super::db::SignalingPeriod>>(
                "signaling_periods",
                Duration::from_secs(60),
                &[],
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
        let cumulative_size_cache = cb.cache_with_capacity::<(bool, u64), u64>(
            "cumulative_size",
            Duration::from_secs(3600),
            &[CacheTag::OnNewBlock],
            Some(256),
        );
        let mining_price_cache = cb
            .cache::<(u64, u64), types::MiningPriceSummary>(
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
        let tx_detail_cache = cb
            .cache_with_capacity::<String, serde_json::Value>(
                "tx_detail",
                Duration::from_secs(300),
                &[CacheTag::OnNewBlock],
                Some(64),
            );
        let tx_not_found_cache = cb.cache_with_capacity::<String, ()>(
            "tx_not_found",
            Duration::from_secs(30),
            &[CacheTag::OnNewBlock],
            Some(256),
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
        let horizon_history_cache = cb
            .cache_with_capacity::<(), Vec<types::HorizonActivationCurve>>(
                "horizon_history",
                Duration::from_secs(3600),
                &[CacheTag::OnNewBlock],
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
                Duration::from_secs(300),
                &[CacheTag::OnNewBlock],
            );
        let empty_blocks_monthly_cache = cb
            .cache::<(u64, u64), Vec<types::HistogramBucket>>(
                "empty_blocks_monthly",
                Duration::from_secs(300),
                &[CacheTag::OnNewBlock],
            );
        let empty_blocks_by_pool_cache = cb
            .cache::<(u64, u64), Vec<types::HistogramBucket>>(
                "empty_blocks_by_pool",
                Duration::from_secs(300),
                &[CacheTag::OnNewBlock],
            );
        let quantum_safe_count_cache = cb.cache_with_capacity::<(), u64>(
            "quantum_safe_count",
            Duration::from_secs(300),
            &[CacheTag::OnNewBlock],
            Some(2),
        );
        let fee_baseline_cache = cb
            .cache_with_capacity::<(), (f64, Option<u64>)>(
                "fee_baseline",
                Duration::from_secs(300),
                &[CacheTag::OnNewBlock],
                Some(2),
            );
        let state = Arc::new(StatsState {
            db: pool,
            rpc,
            cache_registry: cb.into_registry(),
            price_cache,
            utxo_count,
            stats_summary_cache,
            daily_cache,
            time_histogram_cache,
            fullness_histogram_cache,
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
            heartbeat_tx,
            heartbeat_store,
            heartbeat_blocks: Default::default(),
            peel_tracker: Arc::new(std::sync::Mutex::new(
                super::notable::PeelTracker::with_default_capacity(),
            )),
            fee_outlier_rbf_guard: Arc::new(std::sync::Mutex::new(
                std::collections::HashMap::new(),
            )),
            rbf_tracker: Arc::new(std::sync::Mutex::new(
                crate::stats::notable::RbfTracker::default(),
            )),
            template_registry: Arc::new(std::sync::RwLock::new(
                crate::stats::script_templates::TemplateRegistry::default(),
            )),
            novel_script_notifier: Arc::new(
                crate::stats::script_templates::NovelScriptNotifier::from_env(),
            ),
            block_ingest_notify: Arc::new(tokio::sync::Notify::new()),
            sse_connections: AtomicUsize::new(0),
            sse_connections_peak: AtomicUsize::new(0),
            sse_connections_total: std::sync::atomic::AtomicU64::new(0),
            sse_rejections_total: std::sync::atomic::AtomicU64::new(0),
            db_path,
            started_at: std::time::Instant::now(),
            shutdown_tx: tokio::sync::watch::channel(false).0,
            logbook_all_warm_state: std::sync::atomic::AtomicU8::new(0),
        });

        let router = build_api_router(Arc::clone(&state));

        Self {
            router,
            state,
            _tempdir: tempdir,
        }
    }

    async fn send(&self, req: Request<Body>) -> axum::response::Response {
        self.router
            .clone()
            .oneshot(req)
            .await
            .expect("oneshot succeeded")
    }

    /// Fire a GET request against the router and parse the JSON response.
    /// Returns `(status, parsed body)`. Panics on non-JSON responses.
    async fn get(&self, uri: &str) -> (StatusCode, serde_json::Value) {
        let req = Request::builder()
            .uri(uri)
            .body(Body::empty())
            .expect("build request");
        let response = self
            .router
            .clone()
            .oneshot(req)
            .await
            .expect("oneshot succeeded");
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("read body bytes");
        let body: serde_json::Value = if bytes.is_empty() {
            serde_json::Value::Null
        } else {
            serde_json::from_slice(&bytes).expect("response was valid JSON")
        };
        (status, body)
    }
}

/// Insert a synthetic block row so DB-backed endpoints have something to
/// return. Fields default to zeroes; tests that care about specific values
/// should query and assert on what they set explicitly.
fn seed_block(app: &TestApp, height: u64, hash: &str, time: u64) {
    let conn = app.state.db.get().expect("DB connection");
    use super::rpc::Block;
    let block = Block {
        hash: hash.to_string(),
        height,
        time,
        n_tx: 1,
        size: 1000,
        weight: 4000,
        difficulty: 1.0,
        op_return_count: 0,
        op_return_bytes: 0,
        runes_count: 0,
        runes_bytes: 0,
        omni_count: 0,
        omni_bytes: 0,
        counterparty_count: 0,
        counterparty_bytes: 0,
        data_carrier_count: 0,
        data_carrier_bytes: 0,
        version: 0x20000000,
        total_fees: 0,
        median_fee: 0,
        median_fee_rate: 0.0,
        coinbase_locktime: 0,
        coinbase_sequence: 0xffffffff,
        miner: "TestMiner".to_string(),
        segwit_spend_count: 0,
        taproot_spend_count: 0,
        p2pk_count: 0,
        p2pkh_count: 0,
        p2sh_count: 0,
        p2wpkh_count: 0,
        p2wsh_count: 0,
        p2tr_count: 0,
        multisig_count: 0,
        unknown_script_count: 0,
        taproot_keypath_count: 0,
        taproot_scriptpath_count: 0,
        input_count: 0,
        output_count: 1,
        rbf_count: 0,
        witness_bytes: 0,
        inscription_count: 0,
        inscription_bytes: 0,
        inscription_envelope_bytes: 0,
        brc20_count: 0,
        total_output_value: 0,
        total_input_value: 0,
        fee_rate_p10: 0.0,
        fee_rate_p90: 0.0,
        stamps_count: 0,
        largest_tx_size: 0,
        max_tx_fee: 0,
        inscription_fees: 0,
        runes_fees: 0,
        legacy_tx_count: 0,
        segwit_tx_count: 1,
        taproot_tx_count: 0,
        coinbase_text: String::new(),
        fee_rate_p25: 0.0,
        fee_rate_p75: 0.0,
        // The fields under test are named above; the rest default to zero,
        // which is meaningful here because every one is a counter or a value.
        ..Default::default()
    };
    db::insert_blocks(&conn, &[block]).expect("insert block");
}

// ---------------------------------------------------------------------------
// /stats: database summary
// ---------------------------------------------------------------------------

#[tokio::test]
async fn stats_empty_db_returns_zeros() {
    let app = TestApp::new();
    let (status, body) = app.get("/stats").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["block_count"], 0);
    assert_eq!(body["min_height"], 0);
    assert_eq!(body["max_height"], 0);
}

#[tokio::test]
async fn stats_after_seeding_reflects_inserted_block() {
    let app = TestApp::new();
    seed_block(&app, 800_000, "deadbeef", 1_700_000_000);
    seed_block(&app, 800_001, "cafebabe", 1_700_000_600);

    let (status, body) = app.get("/stats").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["block_count"], 2);
    assert_eq!(body["min_height"], 800_000);
    assert_eq!(body["max_height"], 800_001);
    assert_eq!(body["latest_timestamp"], 1_700_000_600);
}

// ---------------------------------------------------------------------------
// /blocks: range query
// ---------------------------------------------------------------------------

#[tokio::test]
async fn blocks_range_query_returns_inclusive_range() {
    let app = TestApp::new();
    for h in 100..=105u64 {
        seed_block(&app, h, &format!("hash{h:08x}"), 1_700_000_000 + h);
    }

    let (status, body) = app.get("/blocks?from=101&to=103").await;
    assert_eq!(status, StatusCode::OK);
    let blocks = body["blocks"].as_array().expect("blocks is array");
    assert_eq!(blocks.len(), 3, "range 101..=103 inclusive = 3 blocks");
    assert_eq!(blocks[0]["height"], 101);
    assert_eq!(blocks[2]["height"], 103);
}

#[tokio::test]
async fn blocks_range_empty_when_no_matches() {
    let app = TestApp::new();
    seed_block(&app, 100, "hash", 1_700_000_000);

    let (status, body) = app.get("/blocks?from=500&to=600").await;
    assert_eq!(status, StatusCode::OK);
    let blocks = body["blocks"].as_array().expect("blocks is array");
    assert!(blocks.is_empty());
}

// ---------------------------------------------------------------------------
// /blocks/:height: single block detail
// ---------------------------------------------------------------------------

#[tokio::test]
async fn block_detail_returns_inserted_block() {
    let app = TestApp::new();
    seed_block(&app, 850_000, "a1b2c3d4", 1_710_000_000);

    let (status, body) = app.get("/blocks/850000").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["height"], 850_000);
    assert_eq!(body["hash"], "a1b2c3d4");
    assert!(body.get("landmarks").is_none());

    // Landmark block (First Halving #210,000) carries curated Archives context.
    seed_block(&app, 210_000, "000000000000048b", 1_354_116_278);
    let (status, body) = app.get("/blocks/210000").await;
    assert_eq!(status, StatusCode::OK);
    let landmarks = body["landmarks"].as_array().expect("landmarks array");
    assert_eq!(landmarks.len(), 1);
    assert_eq!(landmarks[0]["title"], "First Halving");
    assert_eq!(landmarks[0]["category"], "Milestones");
}

#[tokio::test]
async fn block_detail_missing_height_returns_404() {
    let app = TestApp::new();
    let (status, body) = app.get("/blocks/999999").await;
    // Was 200 carrying {"error": "Block not found"}, which is worse than
    // either a 200 or a 404: every caller had to inspect the body to learn the
    // request failed. The previous version of this test locked in that shape
    // and invited exactly this change.
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(body["error"], "Block not found");
}

// ---------------------------------------------------------------------------
// /cache-stats: RPC cache observability
// ---------------------------------------------------------------------------

#[tokio::test]
async fn cache_stats_cold_start_reports_zero_counters() {
    let app = TestApp::new();
    let (status, body) = app.get("/cache-stats").await;
    assert_eq!(status, StatusCode::OK);

    let slots = body["slots"].as_array().expect("slots is array");
    // The three unconditional TTL slots are always present; estimatesmartfee
    // is lazily created per-target on first call, so it may not appear yet.
    let methods: Vec<_> =
        slots.iter().filter_map(|s| s["method"].as_str()).collect();
    assert!(methods.contains(&"getmempoolinfo"));
    assert!(methods.contains(&"getblockchaininfo"));
    assert!(methods.contains(&"getnetworkhashps"));

    for slot in slots {
        assert_eq!(slot["hits"], 0);
        assert_eq!(slot["misses"], 0);
        assert_eq!(slot["errors"], 0);
        assert_eq!(slot["stale_served"], 0);
    }

    let blocks = body["blocks"].as_array().expect("blocks is array");
    let block_methods: Vec<_> =
        blocks.iter().filter_map(|s| s["method"].as_str()).collect();
    assert!(block_methods.contains(&"getblockhash"));
    assert!(block_methods.contains(&"getblock"));
    for slot in blocks {
        assert_eq!(slot["hits"], 0);
        assert_eq!(slot["misses"], 0);
        assert_eq!(slot["size"], 0);
        assert!(slot["capacity"].as_u64().unwrap() > 0);
    }

    // Application caches: every Cache<K, V> built through the builder
    // shows up by name with zeroed counters until something exercises
    // it. Keeping this list in sync with the production builder is the
    // contract that catches "added a cache, forgot to surface it" bugs.
    let application = body["application"]
        .as_array()
        .expect("application is array");
    let names: Vec<_> = application
        .iter()
        .filter_map(|c| c["name"].as_str())
        .collect();
    for expected in [
        "price",
        "utxo_count",
        "stats_summary",
        "daily_aggregates",
        "block_timestamps",
        "signaling_blocks",
        "signaling_periods",
        "price_history",
        "range_summary",
        "extremes",
    ] {
        assert!(
            names.contains(&expected),
            "missing application cache `{expected}` in /cache-stats"
        );
    }
    for c in application {
        assert_eq!(c["hits"], 0);
        assert_eq!(c["misses"], 0);
        assert_eq!(c["size"], 0);
    }
}

// ---------------------------------------------------------------------------
// /live: real-time stats (RPC path, should error against closed port)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn live_without_rpc_surfaces_error() {
    // BitcoinRpc URL is http://127.0.0.1:1/ which refuses connection.
    // get_live fires all 4 RPCs in parallel; the first to error bubbles up,
    // and with no cached value to fall back to on a fresh TestApp, the
    // response must be a server error.
    let app = TestApp::new();
    let (status, _body) = app.get("/live").await;
    assert!(
        status.is_server_error(),
        "expected server error when RPC unreachable, got {status}"
    );
}

// ---------------------------------------------------------------------------
// /signaling/periods: BIP signaling aggregates
// ---------------------------------------------------------------------------

#[tokio::test]
async fn signaling_periods_on_empty_db_returns_empty_shape() {
    let app = TestApp::new();
    let (status, body) = app.get("/signaling/periods?bit=4").await;
    assert_eq!(status, StatusCode::OK);
    // Exact shape varies by bit number; just lock that it returned valid
    // JSON and the handler didn't panic on an empty DB.
    assert!(body.is_object() || body.is_array());
}

/// An out-of-range version bit must be a 400, on both signaling endpoints.
///
/// This is the bug that made the whole probing exercise worth it.
/// `/signaling?bit=99` returned no response at all: the mask is built as
/// `1i64 << bit` from an unvalidated query parameter, and a shift past the word
/// width panics in a debug build, killing the connection. A release build is
/// arguably worse, masking the shift to `bit % 64` so `bit=99` answers as if it
/// were bit 35 and looks like data. Nothing here asserted status codes, so the
/// suite could not see either outcome.
#[tokio::test]
async fn out_of_range_version_bit_is_a_client_error() {
    let app = TestApp::new();
    for uri in [
        "/signaling?bit=99&from=0&to=100",
        "/signaling/periods?bit=99",
        "/signaling?bit=29&from=0&to=100",
        "/signaling/periods?bit=64",
    ] {
        let (status, _) = app.get(uri).await;
        assert_eq!(
            status,
            StatusCode::BAD_REQUEST,
            "{uri} should be rejected as a client error"
        );
    }
}

/// The highest signalable bit must still be accepted, so the guard rejects
/// only what BIP9 cannot express rather than trimming the valid range.
#[tokio::test]
async fn highest_valid_version_bit_is_accepted() {
    let app = TestApp::new();
    let (status, _) = app.get("/signaling/periods?bit=28").await;
    assert_eq!(status, StatusCode::OK);
}

// ---------------------------------------------------------------------------
// /aggregates/daily: timestamp range
// ---------------------------------------------------------------------------

#[tokio::test]
async fn over_wide_range_is_a_client_error_not_a_server_fault() {
    // A caller asking for too much has not broken the server. Returning 500
    // misattributes it, logs at error! where it buries real faults, and tells
    // the caller nothing about how to fix the request.
    let app = TestApp::new();
    let (status, body) = app.get("/op-returns?from=0&to=900000").await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "body: {body}");
    assert!(
        body["error"]
            .as_str()
            .unwrap_or_default()
            .contains("too large"),
        "the message must tell the caller what to change: {body}"
    );

    // A span inside the cap is served normally.
    let (status, _) = app.get("/op-returns?from=0&to=100").await;
    assert_eq!(status, StatusCode::OK);
}

#[tokio::test]
async fn daily_aggregates_empty_range_is_ok() {
    let app = TestApp::new();
    let (status, body) = app.get("/aggregates/daily?from=0&to=1").await;
    assert_eq!(status, StatusCode::OK);
    // Locks in that zero-block ranges don't error, historically a
    // regression site when new aggregation columns were added.
    assert!(body.is_object() || body.is_array());
}

// ---------------------------------------------------------------------------
// Cache registry integration: simulated block event invalidates the right
// caches without touching the trigger code (block poller / ZMQ handler).
// This is the contract that makes the registry safe to ship: adding a new
// tagged cache means it gets invalidated automatically; an untagged cache
// is left alone by tag-routed events.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn invalidate_on_new_block_clears_migrated_caches_via_registry() {
    use super::types::StatsSummary;

    let app = TestApp::new();

    // Seed the migrated stats_summary_cache directly. Goes through the
    // cache primitive's insert(); no DB query, no fetcher.
    app.state.stats_summary_cache.insert(
        (),
        StatsSummary {
            block_count: 1,
            min_height: 100,
            max_height: 100,
            latest_timestamp: 1_700_000_000,
        },
    );
    assert!(
        app.state.stats_summary_cache.get(&()).is_some(),
        "stats_summary_cache populated"
    );

    // Seed block_ts_cache (no tags) so we can verify it survives.
    app.state.block_ts_cache.insert(800_000, 1_700_000_000);
    assert_eq!(app.state.block_ts_cache.get(&800_000), Some(1_700_000_000));

    // Fire the same call the block poller makes. This is the entire
    // public surface for invalidation; the test does not import or
    // touch any trigger-side code.
    app.state.invalidate(CacheTag::OnNewBlock);

    // Tagged: cleared.
    assert!(
        app.state.stats_summary_cache.get(&()).is_none(),
        "stats_summary_cache should be cleared by OnNewBlock"
    );
    // Untagged: untouched.
    assert_eq!(
        app.state.block_ts_cache.get(&800_000),
        Some(1_700_000_000),
        "block_ts_cache has no tags and must not be cleared by OnNewBlock"
    );
}

#[tokio::test]
async fn invalidate_on_price_refresh_does_not_touch_stats_cache() {
    use super::types::StatsSummary;

    let app = TestApp::new();
    app.state.stats_summary_cache.insert(
        (),
        StatsSummary {
            block_count: 1,
            min_height: 100,
            max_height: 100,
            latest_timestamp: 1_700_000_000,
        },
    );

    // Different tag: stats_summary_cache subscribes only to OnNewBlock,
    // so OnPriceRefresh must not clear it.
    app.state.invalidate(CacheTag::OnPriceRefresh);

    assert!(
        app.state.stats_summary_cache.get(&()).is_some(),
        "stats_summary_cache must survive a tag it didn't subscribe to"
    );
}

// ---------------------------------------------------------------------------
// Heartbeat Phase 2: /heartbeat/snapshot, /heartbeat/v2, /heartbeat/tx/{txid}
// ---------------------------------------------------------------------------

#[derive(Debug)]
struct SseFrame {
    event: String,
    id: Option<String>,
    data: String,
}

struct SseReader {
    stream: axum::body::BodyDataStream,
    buf: String,
}

impl SseReader {
    fn from_response(response: axum::response::Response) -> Self {
        Self {
            stream: response.into_body().into_data_stream(),
            buf: String::new(),
        }
    }

    async fn next_event(&mut self) -> Option<SseFrame> {
        use futures::StreamExt;
        loop {
            if let Some(pos) = self.buf.find("\n\n") {
                let raw = self.buf[..pos].to_string();
                self.buf.drain(..pos + 2);
                if let Some(frame) = parse_sse_frame(&raw) {
                    return Some(frame);
                }
                continue;
            }
            let chunk = tokio::time::timeout(
                Duration::from_secs(2),
                self.stream.next(),
            )
            .await
            .expect("timed out waiting for SSE chunk")?;
            let bytes = chunk.expect("SSE body chunk ok");
            self.buf.push_str(
                std::str::from_utf8(&bytes).expect("SSE payload is UTF-8"),
            );
        }
    }
}

fn parse_sse_frame(raw: &str) -> Option<SseFrame> {
    let mut event = String::new();
    let mut id = None;
    let mut data_lines = Vec::new();
    for line in raw.lines() {
        let line = line.strip_suffix('\r').unwrap_or(line);
        if line.is_empty() || line.starts_with(':') {
            continue;
        }
        if let Some(rest) = line.strip_prefix("event:") {
            event = rest.trim_start().to_string();
        } else if let Some(rest) = line.strip_prefix("id:") {
            id = Some(rest.trim_start().to_string());
        } else if let Some(rest) = line.strip_prefix("data:") {
            data_lines.push(rest.trim_start().to_string());
        }
    }
    if event.is_empty() && data_lines.is_empty() {
        return None;
    }
    Some(SseFrame {
        event,
        id,
        data: data_lines.join("\n"),
    })
}

fn test_hex(seed: u64) -> String {
    format!("{seed:064x}")
}

async fn fetch_snapshot(app: &TestApp) -> HeartbeatSnapshot {
    let req = Request::builder()
        .uri("/heartbeat/snapshot")
        .body(Body::empty())
        .expect("build request");
    let resp = app.send(req).await;
    assert_eq!(resp.status(), StatusCode::OK);
    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .expect("read snapshot body");
    serde_json::from_slice(&bytes).expect("valid HeartbeatSnapshot JSON")
}

#[tokio::test]
async fn heartbeat_snapshot_returns_200_with_epoch_and_seq_headers() {
    let app = TestApp::new();
    let tx1 = test_hex(1);
    app.state
        .heartbeat_store
        .install_checkpoint(&[&tx1], true, 1_700_000_000);

    let req = Request::builder()
        .uri("/heartbeat/snapshot")
        .body(Body::empty())
        .expect("build request");
    let resp = app.send(req).await;
    assert_eq!(resp.status(), StatusCode::OK);

    let headers = resp.headers().clone();
    assert_eq!(
        headers
            .get(axum::http::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok()),
        Some("application/json")
    );
    assert_eq!(
        headers
            .get(axum::http::header::CACHE_CONTROL)
            .and_then(|v| v.to_str().ok()),
        Some("private, no-cache")
    );
    let epoch_hdr = headers
        .get("x-heartbeat-epoch")
        .and_then(|v| v.to_str().ok())
        .expect("X-Heartbeat-Epoch header present");
    let seq_hdr = headers
        .get("x-heartbeat-seq")
        .and_then(|v| v.to_str().ok())
        .expect("X-Heartbeat-Seq header present");

    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .expect("read body");
    let snap: HeartbeatSnapshot =
        serde_json::from_slice(&bytes).expect("valid HeartbeatSnapshot");
    assert_eq!(snap.protocol_version, PROTOCOL_VERSION);
    assert_eq!(snap.stream_epoch, epoch_hdr);
    assert_eq!(snap.seq.to_string(), seq_hdr);
    assert_eq!(snap.coverage, Coverage::Complete);
    assert_eq!(snap.transactions.len(), 1);
    assert_eq!(snap.transactions[0].txid, tx1);

    // Pre-compressed Brotli negotiation (`Accept-Encoding: gzip, deflate, br`)
    let br_req = Request::builder()
        .uri("/heartbeat/snapshot")
        .header(axum::http::header::ACCEPT_ENCODING, "gzip, deflate, br")
        .body(Body::empty())
        .expect("build br request");
    let br_resp = app.send(br_req).await;
    assert_eq!(br_resp.status(), StatusCode::OK);
    assert_eq!(
        br_resp
            .headers()
            .get(axum::http::header::CONTENT_ENCODING)
            .and_then(|v| v.to_str().ok()),
        Some("br"),
        "snapshot must serve pre-compressed brotli when br is accepted"
    );
    let br_bytes = axum::body::to_bytes(br_resp.into_body(), usize::MAX)
        .await
        .expect("read br body");
    let mut decompressed = Vec::new();
    std::io::copy(
        &mut brotli::Decompressor::new(br_bytes.as_ref(), 4096),
        &mut decompressed,
    )
    .expect("valid brotli payload");
    let br_snap: HeartbeatSnapshot =
        serde_json::from_slice(&decompressed).expect("valid snapshot from br");
    assert_eq!(br_snap.transactions.len(), 1);
    assert_eq!(br_snap.transactions[0].txid, tx1);

    // Gzip fallback when client only accepts gzip
    let gz_req = Request::builder()
        .uri("/heartbeat/snapshot")
        .header(axum::http::header::ACCEPT_ENCODING, "gzip")
        .body(Body::empty())
        .expect("build gz request");
    let gz_resp = app.send(gz_req).await;
    assert_eq!(gz_resp.status(), StatusCode::OK);
    assert_eq!(
        gz_resp
            .headers()
            .get(axum::http::header::CONTENT_ENCODING)
            .and_then(|v| v.to_str().ok()),
        Some("gzip")
    );
    assert_eq!(
        gz_resp
            .headers()
            .get(axum::http::header::CACHE_CONTROL)
            .and_then(|v| v.to_str().ok()),
        Some("private, no-cache"),
        "snapshot must use private, no-cache (not no-store) so browser ETag revalidation works"
    );
    let etag = gz_resp
        .headers()
        .get(axum::http::header::ETAG)
        .and_then(|v| v.to_str().ok())
        .expect("snapshot response includes ETag")
        .to_string();

    // Matching weak If-None-Match returns 304 Not Modified with empty body
    let inm_req = Request::builder()
        .uri("/heartbeat/snapshot")
        .header(axum::http::header::IF_NONE_MATCH, etag.as_str())
        .body(Body::empty())
        .expect("build conditional request");
    let inm_resp = app.send(inm_req).await;
    assert_eq!(inm_resp.status(), StatusCode::NOT_MODIFIED);
    assert_eq!(
        inm_resp
            .headers()
            .get(axum::http::header::ETAG)
            .and_then(|v| v.to_str().ok()),
        Some(etag.as_str())
    );
    assert_eq!(
        inm_resp
            .headers()
            .get(axum::http::header::CACHE_CONTROL)
            .and_then(|v| v.to_str().ok()),
        Some("private, no-cache")
    );

    // RFC 9110 weak comparison: strong-form equivalent tag matches weak ETag
    let strong_etag = etag.strip_prefix("W/").unwrap_or(etag.as_str());
    let strong_req = Request::builder()
        .uri("/heartbeat/snapshot")
        .header(axum::http::header::IF_NONE_MATCH, strong_etag)
        .body(Body::empty())
        .expect("build strong-tag conditional request");
    assert_eq!(
        app.send(strong_req).await.status(),
        StatusCode::NOT_MODIFIED
    );

    // Multiple If-None-Match headers & comma-separated list match
    let multi_req = Request::builder()
        .uri("/heartbeat/snapshot")
        .header(
            axum::http::header::IF_NONE_MATCH,
            "\"other-1\", \"other-2\"",
        )
        .header(
            axum::http::header::IF_NONE_MATCH,
            format!("W/\"old\", {strong_etag}"),
        )
        .body(Body::empty())
        .expect("build multi-header conditional request");
    assert_eq!(app.send(multi_req).await.status(), StatusCode::NOT_MODIFIED);

    // Wildcard '*' matches current representation
    let star_req = Request::builder()
        .uri("/heartbeat/snapshot")
        .header(axum::http::header::IF_NONE_MATCH, "*")
        .body(Body::empty())
        .expect("build wildcard conditional request");
    assert_eq!(app.send(star_req).await.status(), StatusCode::NOT_MODIFIED);

    // Quoted ETag containing commas and '*' must not match wildcard, and
    // RFC 9110 weak indicator 'W/' is strictly case-sensitive.
    let quoted_star_req = Request::builder()
        .uri("/heartbeat/snapshot")
        .header(axum::http::header::IF_NONE_MATCH, "\"foo,*,bar\"")
        .body(Body::empty())
        .expect("build quoted-star conditional request");
    assert_eq!(app.send(quoted_star_req).await.status(), StatusCode::OK);

    let lower_w_req = Request::builder()
        .uri("/heartbeat/snapshot")
        .header(
            axum::http::header::IF_NONE_MATCH,
            format!("w/{strong_etag}"),
        )
        .body(Body::empty())
        .expect("build lowercase-w conditional request");
    assert_eq!(app.send(lower_w_req).await.status(), StatusCode::OK);

    // Non-matching ETag returns 200 OK
    let miss_req = Request::builder()
        .uri("/heartbeat/snapshot")
        .header(axum::http::header::IF_NONE_MATCH, "W/\"stale:0\"")
        .body(Body::empty())
        .expect("build non-matching conditional request");
    assert_eq!(app.send(miss_req).await.status(), StatusCode::OK);
}

#[tokio::test]
async fn heartbeat_v2_rejects_missing_and_malformed_cursors_with_400() {
    let app = TestApp::new();

    for uri in [
        "/heartbeat/v2",
        "/heartbeat/v2?epoch=abc",
        "/heartbeat/v2?after=0",
        "/heartbeat/v2?epoch=&after=0",
        "/heartbeat/v2?epoch=abc&after=notanumber",
        "/heartbeat/v2?epoch=abc&after=-1",
    ] {
        let req = Request::builder()
            .uri(uri)
            .body(Body::empty())
            .expect("build request");
        let resp = app.send(req).await;
        assert_eq!(
            resp.status(),
            StatusCode::BAD_REQUEST,
            "{uri} must return 400 Bad Request"
        );
    }

    for bad_header in ["no-colon", ":10", "epoch:abc", "epoch:-5"] {
        let req = Request::builder()
            .uri("/heartbeat/v2")
            .header("Last-Event-ID", bad_header)
            .body(Body::empty())
            .expect("build request");
        let resp = app.send(req).await;
        assert_eq!(
            resp.status(),
            StatusCode::BAD_REQUEST,
            "Last-Event-ID={bad_header} must return 400 Bad Request"
        );
    }
}

#[tokio::test]
async fn heartbeat_v2_enforces_sse_limit_with_503_and_releases_guard_on_drop() {
    use std::sync::atomic::Ordering;

    let app = TestApp::new();
    let (epoch, seq) = app.state.heartbeat_store.current_revision();
    let uri = format!("/heartbeat/v2?epoch={epoch}&after={seq}");

    // Saturate the global SSE counter.
    app.state
        .sse_connections
        .store(MAX_SSE_CONNECTIONS, Ordering::Relaxed);
    let req = Request::builder()
        .uri(&uri)
        .body(Body::empty())
        .expect("build request");
    let resp = app.send(req).await;
    assert_eq!(resp.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(
        app.state.sse_connections.load(Ordering::Relaxed),
        MAX_SSE_CONNECTIONS,
        "rejected 503 must not leak SSE connection counter"
    );

    // Open a valid stream and verify headers + permit release on drop.
    app.state.sse_connections.store(0, Ordering::Relaxed);
    let req = Request::builder()
        .uri(&uri)
        .body(Body::empty())
        .expect("build request");
    let resp = app.send(req).await;
    assert_eq!(resp.status(), StatusCode::OK);
    let content_type = resp
        .headers()
        .get(axum::http::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default();
    assert!(
        content_type.contains("text/event-stream"),
        "expected text/event-stream, got {content_type}"
    );
    assert_eq!(
        resp.headers()
            .get("x-accel-buffering")
            .and_then(|v| v.to_str().ok()),
        Some("no")
    );
    assert_eq!(
        resp.headers()
            .get(axum::http::header::CACHE_CONTROL)
            .and_then(|v| v.to_str().ok()),
        Some("no-cache")
    );
    assert_eq!(app.state.sse_connections.load(Ordering::Relaxed), 1);

    drop(resp);
    assert_eq!(
        app.state.sse_connections.load(Ordering::Relaxed),
        0,
        "dropping the SSE stream must release the connection permit"
    );
}

#[tokio::test]
async fn heartbeat_tx_lookup_validates_txid_and_reports_all_statuses() {
    let app = TestApp::new();
    let tx_unconfirmed = test_hex(0x11);
    let tx_confirmed = test_hex(0x22);
    let tx_absent = test_hex(0x33);
    let block_hash = test_hex(0xbb);

    // Invalid txids return 400.
    for bad in ["short", &"z".repeat(64)] {
        let req = Request::builder()
            .uri(format!("/heartbeat/tx/{bad}"))
            .body(Body::empty())
            .expect("build request");
        let resp = app.send(req).await;
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
    }

    // Seed mempool and enrich tx_unconfirmed.
    app.state.heartbeat_store.install_checkpoint(
        &[&tx_unconfirmed, &tx_confirmed],
        true,
        1_700_000_000,
    );
    app.state.heartbeat_store.enrich_tx(
        tx_unconfirmed.clone(),
        1_500,
        141,
        50_000,
        TxFlags::OP_RETURN_MSG,
        Some("hodl".to_string()),
    );

    // Uppercase hex lookup still resolves to unconfirmed tx.
    let (status, body) = app
        .get(&format!(
            "/heartbeat/tx/{}",
            tx_unconfirmed.to_ascii_uppercase()
        ))
        .await;
    assert_eq!(status, StatusCode::OK);
    let parsed: TxLookupStatus =
        serde_json::from_value(body).expect("parse TxLookupStatus");
    match parsed {
        TxLookupStatus::Unconfirmed(tx) => {
            assert_eq!(tx.txid, tx_unconfirmed);
            assert_eq!(tx.fee, Some(1_500));
            assert_eq!(tx.vsize, Some(141));
            assert_eq!(tx.value, Some(50_000));
            assert_eq!(tx.flags, TxFlags::OP_RETURN_MSG);
            assert_eq!(tx.op_return_text.as_deref(), Some("hodl"));
        }
        other => panic!("expected Unconfirmed, got {other:?}"),
    }

    // Confirm tx_confirmed via BlockObserved + BlockInclusion.
    app.state
        .heartbeat_store
        .observe_block(block_hash.clone(), 1_700_000_010);
    app.state.heartbeat_store.apply_block_inclusion(
        block_hash.clone(),
        900_000,
        vec![tx_confirmed.clone()],
    );
    let (status, body) =
        app.get(&format!("/heartbeat/tx/{tx_confirmed}")).await;
    assert_eq!(status, StatusCode::OK);
    let parsed: TxLookupStatus =
        serde_json::from_value(body).expect("parse TxLookupStatus");
    assert_eq!(
        parsed,
        TxLookupStatus::Confirmed {
            txid: tx_confirmed.clone(),
            block_hash: block_hash.clone(),
            block_height: 900_000,
        }
    );

    // Absent tx reports current coverage.
    let (status, body) = app.get(&format!("/heartbeat/tx/{tx_absent}")).await;
    assert_eq!(status, StatusCode::OK);
    let parsed: TxLookupStatus =
        serde_json::from_value(body).expect("parse TxLookupStatus");
    assert_eq!(
        parsed,
        TxLookupStatus::Absent {
            coverage: Coverage::Complete
        }
    );

    // Disconnecting the block clears the confirmed status.
    app.state.heartbeat_store.disconnect_block(block_hash);
    let (status, body) =
        app.get(&format!("/heartbeat/tx/{tx_confirmed}")).await;
    assert_eq!(status, StatusCode::OK);
    let parsed: TxLookupStatus =
        serde_json::from_value(body).expect("parse TxLookupStatus");
    assert!(matches!(parsed, TxLookupStatus::Absent { .. }));
}

#[tokio::test]
async fn heartbeat_tx_lookup_and_tx_detail_surface_rbf_replacement_timeline() {
    let app = TestApp::new();
    let tx_old = test_hex(31);
    let tx_new = test_hex(32);
    let block_hash = test_hex(33);

    // Seed replacement edge old -> new in SQLite and admit `tx_new` to live mirror.
    {
        let conn = app.state.db.get().expect("db conn");
        crate::stats::db::insert_rbf_replacement(
            &conn,
            &crate::stats::db::RbfReplacementInsert {
                replaced_txid: &tx_old,
                replacing_txid: &tx_new,
                replaced_fee: Some(200),
                replaced_vsize: Some(200),
                replacing_fee: Some(504),
                replacing_vsize: Some(200),
                replaced_first_seen: 1_700_000_000,
                replaced_at: 1_700_000_045,
            },
        )
        .expect("insert rbf edge");
    }
    app.state.heartbeat_store.install_checkpoint(
        &[&tx_new],
        true,
        1_700_000_045,
    );

    // 1. /api/stats/heartbeat/tx/{tx_old} returns TxLookupStatus::Replaced with active final_status.
    let (status, body) = app.get(&format!("/heartbeat/tx/{tx_old}")).await;
    assert_eq!(status, StatusCode::OK);
    let parsed: TxLookupStatus =
        serde_json::from_value(body).expect("parse TxLookupStatus");
    match parsed {
        TxLookupStatus::Replaced { txid, rbf } => {
            assert_eq!(txid, tx_old);
            assert!(rbf.is_replaced);
            assert_eq!(rbf.replaced_by.as_deref(), Some(tx_new.as_str()));
            assert_eq!(rbf.final_txid, tx_new);
            assert_eq!(rbf.final_status, "unconfirmed");
            assert_eq!(rbf.timeline.len(), 2);
            assert_eq!(rbf.timeline[0].txid, tx_old);
            assert_eq!(rbf.timeline[1].txid, tx_new);
        }
        other => panic!("expected Replaced, got {other:?}"),
    }

    // 2. /api/stats/tx/{tx_old} falls back to 200 OK with `replaced: true` when Core lacks evicted tx.
    let (status, body) = app.get(&format!("/tx/{tx_old}")).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["replaced"].as_bool(), Some(true));
    assert_eq!(body["rbf"]["final_txid"].as_str(), Some(tx_new.as_str()));
    assert_eq!(body["rbf"]["final_status"].as_str(), Some("unconfirmed"));

    // 3. Once `tx_new` confirms in a block, /heartbeat/tx/{tx_old} reflects confirmed block height.
    app.state
        .heartbeat_store
        .observe_block(block_hash.clone(), 1_700_000_120);
    app.state.heartbeat_store.apply_block_inclusion(
        block_hash,
        978_500,
        vec![tx_new.clone()],
    );
    let (status, body) = app.get(&format!("/heartbeat/tx/{tx_old}")).await;
    assert_eq!(status, StatusCode::OK);
    let parsed: TxLookupStatus =
        serde_json::from_value(body).expect("parse TxLookupStatus");
    match parsed {
        TxLookupStatus::Replaced { rbf, .. } => {
            assert_eq!(rbf.final_status, "confirmed");
            assert_eq!(rbf.final_block_height, Some(978_500));
        }
        other => {
            panic!("expected Replaced with confirmed final, got {other:?}")
        }
    }
}

#[tokio::test]
async fn heartbeat_v2_atomic_replay_to_live_handoff_has_no_gaps_or_duplicates()
{
    let app = TestApp::new();
    let tx0 = test_hex(1);
    app.state
        .heartbeat_store
        .install_checkpoint(&[&tx0], true, 1_700_000_000);

    let snap = fetch_snapshot(&app).await;
    let mut mirror = HeartbeatMirror::default();
    mirror.install_snapshot(snap.clone()).expect("install snap");

    // Publish 3 deltas AFTER snapshot fetch and BEFORE /v2 connect.
    app.state
        .heartbeat_store
        .observe_add(test_hex(2), 1_700_000_001);
    app.state
        .heartbeat_store
        .observe_add(test_hex(3), 1_700_000_002);
    app.state.heartbeat_store.enrich_tx(
        test_hex(2),
        1_200,
        140,
        75_000,
        TxFlags::NONE,
        None,
    );

    // Connect using Last-Event-ID header at the snapshot's revision.
    let req = Request::builder()
        .uri("/heartbeat/v2")
        .header(
            "Last-Event-ID",
            format!("{}:{}", snap.stream_epoch, snap.seq),
        )
        .body(Body::empty())
        .expect("build request");
    let resp = app.send(req).await;
    assert_eq!(resp.status(), StatusCode::OK);
    let mut reader = SseReader::from_response(resp);

    // Publish 2 more live deltas after subscribing.
    app.state
        .heartbeat_store
        .observe_add(test_hex(4), 1_700_000_003);
    app.state.heartbeat_store.observe_remove(vec![test_hex(3)]);

    let mut seen_seqs = Vec::new();
    for expected_seq in (snap.seq + 1)..=(snap.seq + 5) {
        let frame = reader
            .next_event()
            .await
            .expect("expected delta frame on stream");
        assert_eq!(frame.event, "delta");
        assert_eq!(
            frame.id.as_deref(),
            Some(format!("{}:{expected_seq}", snap.stream_epoch).as_str())
        );
        let delta: HeartbeatDelta =
            serde_json::from_str(&frame.data).expect("parse delta");
        seen_seqs.push(delta.seq);
        assert_eq!(mirror.apply_delta(delta), ApplyOutcome::Applied);
    }

    let expected: Vec<u64> = ((snap.seq + 1)..=(snap.seq + 5)).collect();
    assert_eq!(seen_seqs, expected);
    assert!(mirror.has_tx(&test_hex(1)));
    assert!(mirror.has_tx(&test_hex(2)));
    assert!(!mirror.has_tx(&test_hex(3)));
    assert!(mirror.has_tx(&test_hex(4)));
}

#[tokio::test]
async fn heartbeat_v2_continuous_vs_rejoining_client_equivalence() {
    use std::sync::atomic::Ordering;

    // Small replay cap (4 events) so we can deterministically trigger
    // `cursor_expired` without allocating thousands of deltas.
    let store =
        Arc::new(HeartbeatStore::with_replay_limits(4, 16 * 1024 * 1024));
    let app = TestApp::with_heartbeat_store(store);

    let tx_a = test_hex(10);
    let tx_b = test_hex(11);
    let tx_c = test_hex(12);
    let tx_d = test_hex(13);
    let tx_e = test_hex(14);
    let tx_f = test_hex(15);
    let block_1 = test_hex(0xa1);
    let block_2 = test_hex(0xa2);

    // Seed initial checkpoint.
    app.state.heartbeat_store.install_checkpoint(
        &[&tx_a, &tx_b],
        true,
        1_700_000_000,
    );

    // Both clients start at snapshot S.
    let snap_s = fetch_snapshot(&app).await;
    let mut client_a = HeartbeatMirror::default();
    let mut client_b = HeartbeatMirror::default();
    client_a
        .install_snapshot(snap_s.clone())
        .expect("client A install S");
    client_b
        .install_snapshot(snap_s.clone())
        .expect("client B install S");

    // Client A stays continuously connected from S.
    let req_a = Request::builder()
        .uri(format!(
            "/heartbeat/v2?epoch={}&after={}",
            snap_s.stream_epoch, snap_s.seq
        ))
        .body(Body::empty())
        .expect("build request A");
    let resp_a = app.send(req_a).await;
    assert_eq!(resp_a.status(), StatusCode::OK);
    let mut reader_a = SseReader::from_response(resp_a);

    // Emit a rich mix of live deltas (well over the 4-event replay cap).
    app.state
        .heartbeat_store
        .observe_add(tx_c.clone(), 1_700_000_001);
    app.state.heartbeat_store.enrich_tx(
        tx_c.clone(),
        12_000,
        220,
        500_000_000,
        TxFlags::WHALE | TxFlags::OP_RETURN_MSG,
        Some("genesis".to_string()),
    );
    app.state.heartbeat_store.observe_remove(vec![tx_b.clone()]);
    app.state
        .heartbeat_store
        .update_node_mempool(Some(NodeMempoolAggregate {
            tx_count: 2,
            vbytes: 360,
            observed_at: 1_700_000_005,
            stale: false,
        }));
    app.state
        .heartbeat_store
        .observe_block(block_1.clone(), 1_700_000_010);
    app.state.heartbeat_store.apply_block_inclusion(
        block_1.clone(),
        900_001,
        vec![tx_a.clone()],
    );
    app.state
        .heartbeat_store
        .apply_block_details(CanonicalBlock {
            height: 900_001,
            hash: block_1.clone(),
            timestamp: 1_700_000_010,
            tx_count: 1,
            total_fees: 25_000,
            size: 1_000,
            weight: 4_000,
            observed_at: 1_700_000_010,
            miner: Some("TestMiner".to_string()),
        });
    app.state
        .heartbeat_store
        .observe_block(block_2.clone(), 1_700_000_020);
    app.state.heartbeat_store.disconnect_block(block_2);
    app.state
        .heartbeat_store
        .observe_add(tx_d.clone(), 1_700_000_025);
    app.state.heartbeat_store.set_coverage(Coverage::Partial {
        reason: "block_disconnected".to_string(),
    });

    let (_, mid_seq) = app.state.heartbeat_store.current_revision();
    assert!(mid_seq > snap_s.seq + 4, "must exceed replay window");

    // Client B tries to resume from expired cursor S -> receives resync_required & EOF.
    let req_b_stale = Request::builder()
        .uri(format!(
            "/heartbeat/v2?epoch={}&after={}",
            snap_s.stream_epoch, snap_s.seq
        ))
        .body(Body::empty())
        .expect("build stale request B");
    let resp_b_stale = app.send(req_b_stale).await;
    assert_eq!(resp_b_stale.status(), StatusCode::OK);
    let mut reader_b_stale = SseReader::from_response(resp_b_stale);
    let resync_frame = reader_b_stale
        .next_event()
        .await
        .expect("expected resync_required frame");
    assert_eq!(resync_frame.event, "resync_required");
    let resync: ResyncRequired =
        serde_json::from_str(&resync_frame.data).expect("parse resync");
    assert_eq!(resync.reason, "cursor_expired");
    assert_eq!(resync.stream_epoch, snap_s.stream_epoch);
    assert_eq!(resync.latest_seq, mid_seq);
    assert!(
        reader_b_stale.next_event().await.is_none(),
        "resync stream must terminate cleanly"
    );
    drop(reader_b_stale);

    // Client B fetches fresh snapshot at M and subscribes to trailing deltas.
    let snap_m = fetch_snapshot(&app).await;
    assert_eq!(snap_m.seq, mid_seq);
    client_b
        .install_snapshot(snap_m.clone())
        .expect("client B install M");

    let req_b = Request::builder()
        .uri(format!(
            "/heartbeat/v2?epoch={}&after={}",
            snap_m.stream_epoch, snap_m.seq
        ))
        .body(Body::empty())
        .expect("build request B");
    let resp_b = app.send(req_b).await;
    assert_eq!(resp_b.status(), StatusCode::OK);
    let mut reader_b = SseReader::from_response(resp_b);

    // Emit final live deltas to revision R.
    app.state
        .heartbeat_store
        .observe_add(tx_e.clone(), 1_700_000_030);
    app.state.heartbeat_store.enrich_tx(
        tx_e.clone(),
        500,
        110,
        10_000,
        TxFlags::NONE,
        None,
    );
    let (_, target_seq) = app.state.heartbeat_store.current_revision();

    // Drain Client A continuously from S to R.
    while client_a.revision().unwrap().1 < target_seq {
        let frame = reader_a.next_event().await.expect("client A delta");
        assert_eq!(frame.event, "delta");
        let delta: HeartbeatDelta =
            serde_json::from_str(&frame.data).expect("parse delta A");
        assert_eq!(client_a.apply_delta(delta), ApplyOutcome::Applied);
    }

    // Drain Client B from M to R.
    while client_b.revision().unwrap().1 < target_seq {
        let frame = reader_b.next_event().await.expect("client B delta");
        assert_eq!(frame.event, "delta");
        let delta: HeartbeatDelta =
            serde_json::from_str(&frame.data).expect("parse delta B");
        assert_eq!(client_b.apply_delta(delta), ApplyOutcome::Applied);
    }

    assert!(
        client_a.same_observable_state(&client_b),
        "continuous client A and rejoining client B must converge to identical observable state"
    );
    assert_eq!(
        client_a.confirmed_in(&tx_a),
        Some((block_1.as_str(), 900_001))
    );
    assert_eq!(
        client_b.confirmed_in(&tx_a),
        Some((block_1.as_str(), 900_001)),
        "rejoining client B must recover recent confirmations from snapshot without replaying BlockInclusion"
    );

    // Part 2: Large checkpoint discontinuity (> 2,000 diff) rotates stream_epoch
    // and sends `resync_required` to live subscribers.
    let large_members: Vec<String> =
        (1000..(1000 + CHECKPOINT_RESET_DIFF_THRESHOLD as u64 + 10))
            .map(test_hex)
            .collect();
    let large_refs: Vec<&String> = large_members.iter().collect();
    app.state.heartbeat_store.install_checkpoint(
        &large_refs,
        true,
        1_700_000_100,
    );

    let reset_frame_a = reader_a
        .next_event()
        .await
        .expect("client A receives resync_required on epoch reset");
    assert_eq!(reset_frame_a.event, "resync_required");
    let reset_a: ResyncRequired =
        serde_json::from_str(&reset_frame_a.data).expect("parse reset resync");
    assert_eq!(reset_a.reason, "checkpoint_reset");
    assert_ne!(reset_a.stream_epoch, snap_s.stream_epoch);
    assert_eq!(reset_a.latest_seq, 1);
    assert!(
        reader_a.next_event().await.is_none(),
        "epoch reset stream must close cleanly"
    );

    let reset_frame_b = reader_b
        .next_event()
        .await
        .expect("client B receives resync_required on epoch reset");
    assert_eq!(reset_frame_b.event, "resync_required");
    assert!(reader_b.next_event().await.is_none());

    drop(reader_a);
    drop(reader_b);
    assert_eq!(app.state.sse_connections.load(Ordering::Relaxed), 0);

    // Both clients rejoin on the new epoch and converge again.
    let snap_new = fetch_snapshot(&app).await;
    assert_eq!(snap_new.stream_epoch, reset_a.stream_epoch);
    assert_eq!(snap_new.seq, 1);
    assert_eq!(snap_new.transactions.len(), large_members.len());
    client_a
        .install_snapshot(snap_new.clone())
        .expect("client A new epoch");
    client_b
        .install_snapshot(snap_new.clone())
        .expect("client B new epoch");
    assert_eq!(
        client_a.confirmed_in(&tx_a),
        Some((block_1.as_str(), 900_001)),
        "checkpoint reset must retain recent confirmations"
    );
    assert_eq!(
        client_b.confirmed_in(&tx_a),
        Some((block_1.as_str(), 900_001))
    );

    app.state
        .heartbeat_store
        .observe_add(tx_f.clone(), 1_700_000_110);
    let snap_after = fetch_snapshot(&app).await;
    client_a
        .install_snapshot(snap_after.clone())
        .expect("client A post-add");
    client_b
        .install_snapshot(snap_after)
        .expect("client B post-add");
    assert!(client_a.same_observable_state(&client_b));
}

#[tokio::test]
async fn heartbeat_v2_prefers_last_event_id_over_query_params() {
    let app = TestApp::new();
    let tx0 = test_hex(1);
    app.state
        .heartbeat_store
        .install_checkpoint(&[&tx0], true, 1_700_000_000);
    let (epoch, seq_base) = app.state.heartbeat_store.current_revision();
    assert_eq!(seq_base, 1);

    // Emit seq 2, 3, 4, 5.
    for i in 2..=5u64 {
        app.state
            .heartbeat_store
            .observe_add(test_hex(i), 1_700_000_000 + i);
    }

    // EventSource auto-reconnects retain the original `?epoch=E&after=1` query
    // string while sending `Last-Event-ID: E:3`. The server must prefer
    // `Last-Event-ID` and resume after seq 3 (emitting seq 4, then seq 5).
    let req = Request::builder()
        .uri(format!("/heartbeat/v2?epoch={epoch}&after=1"))
        .header("Last-Event-ID", format!("{epoch}:3"))
        .body(Body::empty())
        .expect("build request");
    let resp = app.send(req).await;
    assert_eq!(resp.status(), StatusCode::OK);
    let mut reader = SseReader::from_response(resp);

    let first = reader.next_event().await.expect("expected seq 4 frame");
    assert_eq!(first.event, "delta");
    let d4: HeartbeatDelta =
        serde_json::from_str(&first.data).expect("parse delta 4");
    assert_eq!(d4.seq, 4);

    let second = reader.next_event().await.expect("expected seq 5 frame");
    assert_eq!(second.event, "delta");
    let d5: HeartbeatDelta =
        serde_json::from_str(&second.data).expect("parse delta 5");
    assert_eq!(d5.seq, 5);
}

// =========================================================================
// Heartbeat Phase 4: /heartbeat/block/{query} historical block spike windows
// =========================================================================

#[tokio::test]
async fn heartbeat_block_window_lookup_by_height_prefixes_and_hash() {
    let app = TestApp::new();
    // Seed blocks 40..=65 so block 50 has a full radius=5 window [45..=55]
    // plus parent 44 with a distinctive timestamp gap.
    for h in 40..=65u64 {
        let ts = if h == 44 {
            1_700_000_000 + 44 * 600 - 123
        } else {
            1_700_000_000 + h * 600
        };
        seed_block(&app, h, &test_hex(h), ts);
    }

    // 1. Lookup by integer height with explicit radius=5 -> 11 blocks [45..=55].
    //    max_returned=55 <= tip_height(65) - 6 = 59 -> deep history Cache-Control.
    let resp = app
        .send(
            Request::builder()
                .uri("/heartbeat/block/50?radius=5")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(
        resp.headers()
            .get(axum::http::header::CACHE_CONTROL)
            .and_then(|v| v.to_str().ok()),
        Some("public, max-age=3600")
    );
    let raw = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .unwrap();
    let body: serde_json::Value = serde_json::from_slice(&raw).unwrap();
    assert_eq!(body["target_height"], 50);
    assert_eq!(body["target_hash"], test_hex(50));
    assert_eq!(body["tip_height"], 65);
    let blocks = body["blocks"].as_array().expect("blocks array");
    assert_eq!(blocks.len(), 11);
    assert_eq!(blocks[0]["height"], 45);
    assert_eq!(blocks[10]["height"], 55);
    // Block 45 must use parent block 44's timestamp: (45*600) - (44*600 - 123) = 723.
    assert_eq!(blocks[0]["inter_block_seconds"], 723);
    assert_eq!(blocks[1]["inter_block_seconds"], 600);

    // Near-tip window (block 63, max_returned=65 > tip_height(65) - 6) -> Cache-Control: no-store.
    let near_tip_resp = app
        .send(
            Request::builder()
                .uri("/heartbeat/block/63?radius=5")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(near_tip_resp.status(), StatusCode::OK);
    assert_eq!(
        near_tip_resp
            .headers()
            .get(axum::http::header::CACHE_CONTROL)
            .and_then(|v| v.to_str().ok()),
        Some("no-store")
    );

    // 2. Lookup by `#50` (URL-encoded `%2350`), `block:50`, `BLOCK:50`, and comma-formatted height.
    for uri in [
        "/heartbeat/block/%2350?radius=5",
        "/heartbeat/block/block:50?radius=5",
        "/heartbeat/block/BLOCK:50?radius=5",
    ] {
        let (status, body) = app.get(uri).await;
        assert_eq!(status, StatusCode::OK, "expected 200 for {uri}");
        assert_eq!(body["target_height"], 50);
        assert_eq!(body["target_hash"], test_hex(50));
        assert_eq!(body["blocks"].as_array().unwrap().len(), 11);
    }

    // Comma-formatted decimal height (e.g. 1,000).
    seed_block(&app, 1_000, &test_hex(1_000), 1_700_600_000);
    let (status, body) = app.get("/heartbeat/block/1,000?radius=5").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["target_height"], 1_000);
    assert_eq!(body["target_hash"], test_hex(1_000));
    assert_eq!(body["tip_height"], 1_000);

    // 3. Lookup by mixed-case 64-hex hash.
    let hash_50_mixed = {
        let h = test_hex(50);
        format!("{}{}", h[..32].to_ascii_uppercase(), &h[32..])
    };
    let (status, body) = app
        .get(&format!("/heartbeat/block/{hash_50_mixed}?radius=5"))
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["target_height"], 50);
    assert_eq!(body["target_hash"], test_hex(50));
    assert_eq!(body["blocks"].as_array().unwrap().len(), 11);

    // Radius clamping: radius=1 clamps up to 5 (11 blocks centered on 50).
    let (status, body) = app.get("/heartbeat/block/50?radius=1").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["blocks"].as_array().unwrap().len(), 11);
}

#[tokio::test]
async fn heartbeat_block_window_genesis_zero_and_negative_mtp_deltas() {
    let app = TestApp::new();
    seed_block(&app, 0, &test_hex(0), 1_231_006_505);
    seed_block(&app, 1, &test_hex(1), 1_231_469_665);
    seed_block(&app, 2, &test_hex(2), 1_231_469_665); // 0-second delta
    seed_block(&app, 3, &test_hex(3), 1_231_469_650); // -15s MTP delta
    seed_block(&app, 4, &test_hex(4), 1_231_470_000); // +350s delta

    // Genesis block 0 -> inter_block_seconds is JSON null (never 600).
    let (status, body) = app.get("/heartbeat/block/0?radius=5").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["target_height"], 0);
    assert_eq!(body["target_hash"], test_hex(0));
    assert_eq!(body["tip_height"], 4);

    let blocks = body["blocks"].as_array().expect("blocks array");
    assert_eq!(blocks.len(), 5);
    assert!(
        blocks[0]["inter_block_seconds"].is_null(),
        "genesis inter_block_seconds must be null, got {:?}",
        blocks[0]["inter_block_seconds"]
    );
    assert_eq!(
        blocks[1]["inter_block_seconds"],
        1_231_469_665 - 1_231_006_505
    );
    assert_eq!(blocks[2]["inter_block_seconds"], 0);
    assert_eq!(blocks[3]["inter_block_seconds"], -15);
    assert_eq!(blocks[4]["inter_block_seconds"], 350);
}

#[tokio::test]
async fn heartbeat_block_window_not_found_and_malformed_queries() {
    let app = TestApp::new();
    seed_block(&app, 10, &test_hex(10), 1_700_000_000);

    // Missing height -> 404.
    let (status, body) = app.get("/heartbeat/block/999999").await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(body["error"], "Block not found");

    // Missing 64-hex hash -> 404.
    let missing_hash = test_hex(999_999);
    let (status, body) =
        app.get(&format!("/heartbeat/block/{missing_hash}")).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(body["error"], "Block not found");

    // Malformed queries (including multi-byte UTF-8 around byte offset 6 and
    // invalid comma grouping) -> 400, no panic.
    for bad in [
        "not-a-block",
        "ab%C3%A9cd",
        "a%C3%A9%C3%A9%C3%A9",
        "12345678901", // 11 digits (> 10 max)
        "8,4,0000",
        ",840,000",
        "840,000,",
        "0,000",
        "1234,567",
        "zzzz",
    ] {
        let (status, body) = app.get(&format!("/heartbeat/block/{bad}")).await;
        assert_eq!(
            status,
            StatusCode::BAD_REQUEST,
            "expected 400 for malformed query {bad:?}"
        );
        assert_eq!(
            body["error"],
            "Expected a block height or 64-character hex block hash"
        );
    }
}

#[tokio::test]
async fn heartbeat_block_range_returns_parent_derived_deltas_and_validates_bounds(
) {
    let app = TestApp::new();
    // Seed genesis + 1..=5 with 0s and negative MTP deltas, plus 39..=60 with
    // a distinctive timestamp offset on parent block 39.
    seed_block(&app, 0, &test_hex(0), 1_231_006_505);
    seed_block(&app, 1, &test_hex(1), 1_231_469_665);
    seed_block(&app, 2, &test_hex(2), 1_231_469_665); // 0s delta
    seed_block(&app, 3, &test_hex(3), 1_231_469_650); // -15s MTP delta
    seed_block(&app, 4, &test_hex(4), 1_231_470_000); // +350s delta
    seed_block(&app, 5, &test_hex(5), 1_231_470_600); // +600s delta

    for h in 39..=60u64 {
        let ts = if h == 39 {
            1_700_000_000 + 39 * 600 - 111
        } else {
            1_700_000_000 + h * 600
        };
        seed_block(&app, h, &test_hex(h), ts);
    }

    // 1. Near-tip range 40..=55 (max_returned=55 > tip_height(60) - 6 = 54) ->
    //    200, 16 blocks, exact parent-derived delta on block 40, tip_height
    //    populated, and Cache-Control: no-store.
    let resp = app
        .send(
            Request::builder()
                .uri("/heartbeat/blocks?from=40&to=55")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(
        resp.headers()
            .get(axum::http::header::CACHE_CONTROL)
            .and_then(|v| v.to_str().ok()),
        Some("no-store")
    );
    let raw = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .unwrap();
    let body: serde_json::Value = serde_json::from_slice(&raw).unwrap();
    assert_eq!(body["from_height"], 40);
    assert_eq!(body["to_height"], 55);
    assert_eq!(body["tip_height"], 60);
    let blocks = body["blocks"].as_array().expect("blocks array");
    assert_eq!(blocks.len(), 16);
    assert_eq!(blocks[0]["height"], 40);
    assert_eq!(blocks[15]["height"], 55);
    // Block 40 uses parent 39's timestamp: (40*600) - (39*600 - 111) = 711.
    assert_eq!(blocks[0]["inter_block_seconds"], 711);
    assert_eq!(blocks[1]["inter_block_seconds"], 600);

    // 1b. Deep-history range 40..=54 (max_returned=54 <= tip_height(60) - 6) ->
    //     Cache-Control: public, max-age=3600.
    let deep_resp = app
        .send(
            Request::builder()
                .uri("/heartbeat/blocks?from=40&to=54")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(deep_resp.status(), StatusCode::OK);
    assert_eq!(
        deep_resp
            .headers()
            .get(axum::http::header::CACHE_CONTROL)
            .and_then(|v| v.to_str().ok()),
        Some("public, max-age=3600")
    );

    // 2. Genesis range 0..=5 -> 200, genesis inter_block_seconds is null.
    let (status, body) = app.get("/heartbeat/blocks?from=0&to=5").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["from_height"], 0);
    assert_eq!(body["to_height"], 5);
    assert_eq!(body["tip_height"], 60);
    let blocks = body["blocks"].as_array().expect("blocks array");
    assert_eq!(blocks.len(), 6);
    assert_eq!(blocks[0]["height"], 0);
    assert!(
        blocks[0]["inter_block_seconds"].is_null(),
        "genesis inter_block_seconds must be null, got {:?}",
        blocks[0]["inter_block_seconds"]
    );
    assert_eq!(
        blocks[1]["inter_block_seconds"],
        1_231_469_665 - 1_231_006_505
    );
    assert_eq!(blocks[2]["inter_block_seconds"], 0);
    assert_eq!(blocks[3]["inter_block_seconds"], -15);

    // 3. Reversed range -> 400.
    let (status, body) = app.get("/heartbeat/blocks?from=60&to=50").await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(body["error"].is_string());

    // 4. Over-cap range (0..=500 is 501 blocks) -> 400; 0..=499 (500 blocks) -> 200.
    let (status, body) = app.get("/heartbeat/blocks?from=0&to=500").await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(body["error"].is_string());

    let (status, _body) = app.get("/heartbeat/blocks?from=0&to=499").await;
    assert_eq!(status, StatusCode::OK);

    // 5. Above tip, valid range -> 200, empty blocks array, Cache-Control: no-store.
    let empty_resp = app
        .send(
            Request::builder()
                .uri("/heartbeat/blocks?from=900000&to=900010")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(empty_resp.status(), StatusCode::OK);
    assert_eq!(
        empty_resp
            .headers()
            .get(axum::http::header::CACHE_CONTROL)
            .and_then(|v| v.to_str().ok()),
        Some("no-store")
    );
    let raw = axum::body::to_bytes(empty_resp.into_body(), usize::MAX)
        .await
        .unwrap();
    let body: serde_json::Value = serde_json::from_slice(&raw).unwrap();
    assert_eq!(body["from_height"], 900_000);
    assert_eq!(body["to_height"], 900_010);
    assert_eq!(body["tip_height"], 60);
    assert_eq!(body["blocks"].as_array().unwrap().len(), 0);
}

// ---------------------------------------------------------------------------
// Unconfirmed TX prevout resolution (#10)
// ---------------------------------------------------------------------------

#[test]
fn script_info_from_raw_script_covers_all_standard_and_exotic_types() {
    use super::api::script_info_from_raw_script;
    use bitcoin::hashes::Hash;
    use bitcoin::{
        PubkeyHash, ScriptBuf, ScriptHash, WPubkeyHash, WScriptHash,
    };

    // P2A (BIP-433 Pay-to-Anchor)
    let p2a = ScriptBuf::from_bytes(vec![0x51, 0x02, 0x4e, 0x73]);
    let (st, lbl, copy) = script_info_from_raw_script(p2a.as_script());
    assert_eq!(st, "P2A");
    assert_eq!(lbl, "bc1pfeessrawgf");
    assert_eq!(copy.as_deref(), Some("bc1pfeessrawgf"));

    // P2WPKH
    let p2wpkh =
        ScriptBuf::new_p2wpkh(&WPubkeyHash::from_byte_array([0x11; 20]));
    let (st, lbl, copy) = script_info_from_raw_script(p2wpkh.as_script());
    assert_eq!(st, "P2WPKH");
    assert!(lbl.starts_with("bc1q"));
    assert_eq!(copy.as_deref(), Some(lbl.as_str()));

    // P2WSH
    let p2wsh = ScriptBuf::new_p2wsh(&WScriptHash::from_byte_array([0x22; 32]));
    let (st, lbl, copy) = script_info_from_raw_script(p2wsh.as_script());
    assert_eq!(st, "P2WSH");
    assert!(lbl.starts_with("bc1q"));
    assert_eq!(copy.as_deref(), Some(lbl.as_str()));

    // P2TR (32-byte x-only output key)
    let mut p2tr_bytes = vec![0x51, 0x20];
    p2tr_bytes.extend_from_slice(&[0x33; 32]);
    let p2tr = ScriptBuf::from_bytes(p2tr_bytes);
    let (st, lbl, copy) = script_info_from_raw_script(p2tr.as_script());
    assert_eq!(st, "P2TR");
    assert!(lbl.starts_with("bc1p"));
    assert_eq!(copy.as_deref(), Some(lbl.as_str()));

    // P2SH
    let p2sh = ScriptBuf::new_p2sh(&ScriptHash::from_byte_array([0x44; 20]));
    let (st, lbl, copy) = script_info_from_raw_script(p2sh.as_script());
    assert_eq!(st, "P2SH");
    assert!(lbl.starts_with('3'));
    assert_eq!(copy.as_deref(), Some(lbl.as_str()));

    // P2PKH
    let p2pkh = ScriptBuf::new_p2pkh(&PubkeyHash::from_byte_array([0x55; 20]));
    let (st, lbl, copy) = script_info_from_raw_script(p2pkh.as_script());
    assert_eq!(st, "P2PKH");
    assert!(lbl.starts_with('1'));
    assert_eq!(copy.as_deref(), Some(lbl.as_str()));

    // P2PK (compressed 33-byte pubkey)
    let mut p2pk_c = vec![0x21, 0x02];
    p2pk_c.extend_from_slice(&[0xaa; 32]);
    p2pk_c.push(0xac);
    let p2pk_c = ScriptBuf::from_bytes(p2pk_c);
    let (st, lbl, copy) = script_info_from_raw_script(p2pk_c.as_script());
    assert_eq!(st, "P2PK");
    assert_eq!(lbl.len(), 66);
    assert!(lbl.starts_with("02aaaa"));
    assert_eq!(copy.as_deref(), Some(lbl.as_str()));

    // P2PK (uncompressed 65-byte pubkey)
    let mut p2pk_u = vec![0x41, 0x04];
    p2pk_u.extend_from_slice(&[0xbb; 64]);
    p2pk_u.push(0xac);
    let p2pk_u = ScriptBuf::from_bytes(p2pk_u);
    let (st, lbl, copy) = script_info_from_raw_script(p2pk_u.as_script());
    assert_eq!(st, "P2PK");
    assert_eq!(lbl.len(), 130);
    assert!(lbl.starts_with("04bbbb"));
    assert_eq!(copy.as_deref(), Some(lbl.as_str()));

    // OP_RETURN
    let op_ret =
        ScriptBuf::from_bytes(vec![0x6a, 0x04, b'h', b'o', b'd', b'l']);
    let (st, lbl, copy) = script_info_from_raw_script(op_ret.as_script());
    assert_eq!(st, "OP_RETURN");
    assert_eq!(lbl, "OP_RETURN");
    assert!(copy.is_none());

    // Bare Multisig (1-of-1 OP_1 <33B> OP_1 OP_CHECKMULTISIG)
    let mut ms = vec![0x51, 0x21, 0x02];
    ms.extend_from_slice(&[0xcc; 32]);
    ms.push(0x51);
    ms.push(0xae);
    let ms = ScriptBuf::from_bytes(ms);
    let (st, lbl, copy) = script_info_from_raw_script(ms.as_script());
    assert_eq!(st, "Multisig");
    assert_eq!(lbl, "Multisig");
    assert!(copy.is_none());

    // Future SegWit v2 (e.g. BIP-360 P2MR -> bc1z...)
    let mut segwit_v2 = vec![0x52, 0x20];
    segwit_v2.extend_from_slice(&[0x77; 32]);
    let segwit_v2 = ScriptBuf::from_bytes(segwit_v2);
    let (st, lbl, copy) = script_info_from_raw_script(segwit_v2.as_script());
    assert_eq!(st, "witness_unknown");
    assert!(lbl.starts_with("bc1z"));
    assert_eq!(copy.as_deref(), Some(lbl.as_str()));

    // Nonstandard
    let nonstd = ScriptBuf::from_bytes(vec![0x51]);
    let (st, lbl, copy) = script_info_from_raw_script(nonstd.as_script());
    assert_eq!(st, "Nonstandard");
    assert_eq!(lbl, "Nonstandard");
    assert!(copy.is_none());
}

async fn spawn_mock_rpc<F>(handler: F) -> (String, tokio::task::JoinHandle<()>)
where
    F: Fn(serde_json::Value) -> (StatusCode, serde_json::Value)
        + Send
        + Sync
        + 'static,
{
    let handler = Arc::new(handler);
    let app = Router::new().route(
        "/",
        axum::routing::post(
            move |axum::Json(req): axum::Json<serde_json::Value>| {
                let h = Arc::clone(&handler);
                async move {
                    let (code, body) = h(req);
                    (code, axum::Json(body))
                }
            },
        ),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind mock rpc");
    let addr = listener.local_addr().unwrap();
    let handle = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (format!("http://{addr}/"), handle)
}

fn hex_encode_bytes(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        use std::fmt::Write;
        let _ = write!(&mut s, "{b:02x}");
    }
    s
}

#[tokio::test]
async fn tx_detail_resolves_unconfirmed_prevouts_tier1_and_tier2_dedup() {
    use bitcoin::hashes::Hash;
    use bitcoin::{
        absolute::LockTime, transaction::Version, Amount, ScriptBuf,
        Transaction, TxOut, WPubkeyHash,
    };

    let target_txid = "a".repeat(64);
    let confirmed_parent = "1".repeat(64);
    let unconfirmed_parent = "2".repeat(64);

    // Build a real serialized unconfirmed parent tx with 2 outputs:
    // vout 0 = 0.00200000 BTC (P2WPKH), vout 1 = 0.00000240 BTC (P2A).
    let parent_p2wpkh =
        ScriptBuf::new_p2wpkh(&WPubkeyHash::from_byte_array([0x42; 20]));
    let expected_p2wpkh_addr = bitcoin::Address::from_script(
        parent_p2wpkh.as_script(),
        bitcoin::Network::Bitcoin,
    )
    .unwrap()
    .to_string();
    let parent_tx = Transaction {
        version: Version::TWO,
        lock_time: LockTime::ZERO,
        input: vec![],
        output: vec![
            TxOut {
                value: Amount::from_sat(200_000),
                script_pubkey: parent_p2wpkh,
            },
            TxOut {
                value: Amount::from_sat(240),
                script_pubkey: ScriptBuf::from_bytes(vec![
                    0x51, 0x02, 0x4e, 0x73,
                ]),
            },
        ],
    };
    let parent_raw_hex =
        hex_encode_bytes(&bitcoin::consensus::serialize(&parent_tx));

    let tier1_calls = Arc::new(AtomicUsize::new(0));
    let tier2_raw_fetches = Arc::new(AtomicUsize::new(0));
    let t1_c = Arc::clone(&tier1_calls);
    let t2_c = Arc::clone(&tier2_raw_fetches);
    let target_clone = target_txid.clone();
    let conf_clone = confirmed_parent.clone();
    let unconf_clone = unconfirmed_parent.clone();

    let (rpc_url, server) = spawn_mock_rpc(move |req| {
        if let Some(batch) = req.as_array() {
            let first_method = batch
                .first()
                .and_then(|r| r["method"].as_str())
                .unwrap_or("");
            if first_method == "gettxout" {
                let is_output_spent_check = batch
                    .first()
                    .and_then(|r| r["params"][0].as_str())
                    == Some(target_clone.as_str());
                if is_output_spent_check {
                    let replies: Vec<serde_json::Value> = batch
                        .iter()
                        .map(|item| {
                            assert_eq!(
                                item["params"][2].as_bool(),
                                Some(true),
                                "output spent check MUST pass include_mempool=true"
                            );
                            serde_json::json!({
                                "id": item["id"],
                                "result": { "value": 0.008, "confirmations": 0 },
                                "error": null
                            })
                        })
                        .collect();
                    return (StatusCode::OK, serde_json::Value::Array(replies));
                }
                t1_c.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                // Return replies in REVERSE order to verify `reply.id` correlation,
                // and assert every Tier-1 prevout request passes `include_mempool = false`.
                let mut replies: Vec<serde_json::Value> = batch
                    .iter()
                    .map(|item| {
                        let id = item["id"].as_u64().unwrap();
                        let txid = item["params"][0].as_str().unwrap();
                        let include_mempool = item["params"][2].as_bool().unwrap();
                        assert!(
                            !include_mempool,
                            "Tier-1 gettxout MUST pass include_mempool=false"
                        );
                        if txid == conf_clone {
                            serde_json::json!({
                                "id": id,
                                "result": {
                                    "value": 0.00500000,
                                    "scriptPubKey": {
                                        "type": "witness_v1_taproot",
                                        "address": "bc1p5cyxnuxmeuwuvkwfem96lqzszd02n6xdcjrs20cac6yqjjwudpxqkedrcr"
                                    }
                                },
                                "error": null
                            })
                        } else {
                            // Unconfirmed parent is not in chainstate -> null
                            serde_json::json!({
                                "id": id,
                                "result": null,
                                "error": null
                            })
                        }
                    })
                    .collect();
                replies.reverse();
                return (StatusCode::OK, serde_json::Value::Array(replies));
            }
            if first_method == "getrawtransaction" {
                t2_c.fetch_add(
                    batch.len(),
                    std::sync::atomic::Ordering::SeqCst,
                );
                let replies: Vec<serde_json::Value> = batch
                    .iter()
                    .map(|item| {
                        let id = item["id"].as_u64().unwrap();
                        let txid = item["params"][0].as_str().unwrap();
                        if txid == unconf_clone {
                            serde_json::json!({
                                "id": id,
                                "result": parent_raw_hex,
                                "error": null
                            })
                        } else {
                            serde_json::json!({
                                "id": id,
                                "result": null,
                                "error": {"code": -5, "message": "not found"}
                            })
                        }
                    })
                    .collect();
                return (StatusCode::OK, serde_json::Value::Array(replies));
            }
            return (StatusCode::OK, serde_json::json!([]));
        }

        // Single JSON-RPC call
        let method = req["method"].as_str().unwrap_or("");
        match method {
            "getrawtransaction" => {
                // Core verbosity 2 for an unconfirmed tx: NO `fee`, NO `vin[].prevout`.
                // Total inputs = 500,000 + 200,000 + 240 = 700,240 sats.
                // Total outputs = 700,000 sats -> exact fee = 240 sats (1.0 sat/vB on 240 vB).
                (
                    StatusCode::OK,
                    serde_json::json!({
                        "result": {
                            "txid": target_clone,
                            "version": 2,
                            "locktime": 0,
                            "size": 320,
                            "vsize": 240,
                            "weight": 960,
                            "vin": [
                                {"txid": conf_clone, "vout": 0, "sequence": 4294967293u64, "txinwitness": ["aa"]},
                                {"txid": unconf_clone, "vout": 0, "sequence": 4294967293u64, "txinwitness": ["bb"]},
                                {"txid": unconf_clone, "vout": 1, "sequence": 4294967293u64, "txinwitness": []}
                            ],
                            "vout": [
                                {
                                    "value": 0.00700000,
                                    "n": 0,
                                    "scriptPubKey": {
                                        "type": "witness_v0_keyhash",
                                        "address": "bc1qw508d6qejxtdg4y5r3zarvary0c5xw7kv8f3t4"
                                    }
                                }
                            ]
                        },
                        "error": null,
                        "id": "1"
                    }),
                )
            }
            _ => (
                StatusCode::OK,
                serde_json::json!({
                    "result": null,
                    "error": {"code": -5, "message": "not in mempool"},
                    "id": "1"
                }),
            ),
        }
    })
    .await;

    let app = TestApp::with_rpc_url(rpc_url, Arc::new(HeartbeatStore::new()));
    let (status, body) = app.get(&format!("/tx/{target_txid}")).await;
    server.abort();

    assert_eq!(status, StatusCode::OK);
    assert_eq!(tier1_calls.load(std::sync::atomic::Ordering::SeqCst), 1);
    // Two inputs shared the same unconfirmed parent -> deduplicated to 1 raw fetch!
    assert_eq!(
        tier2_raw_fetches.load(std::sync::atomic::Ordering::SeqCst),
        1
    );

    let items = body["input_items"].as_array().expect("input_items");
    assert_eq!(items.len(), 3);
    // Input 0: Tier-1 confirmed P2TR
    assert_eq!(items[0]["script_type"], "P2TR");
    assert_eq!(
        items[0]["label"],
        "bc1p5cyxnuxmeuwuvkwfem96lqzszd02n6xdcjrs20cac6yqjjwudpxqkedrcr"
    );
    assert_eq!(items[0]["value"], 500_000);
    // Input 1: Tier-2 unconfirmed parent vout 0 (P2WPKH)
    assert_eq!(items[1]["script_type"], "P2WPKH");
    assert_eq!(items[1]["label"], expected_p2wpkh_addr);
    assert_eq!(items[1]["value"], 200_000);
    // Input 2: Tier-2 unconfirmed parent vout 1 (P2A)
    assert_eq!(items[2]["script_type"], "P2A");
    assert_eq!(items[2]["label"], "bc1pfeessrawgf");
    assert_eq!(items[2]["value"], 240);

    // Exact derived fee & total_input, plus Taproot feature badge from input 0
    assert_eq!(body["total_input"], 700_240);
    assert_eq!(body["total_output"], 700_000);
    assert_eq!(body["fee"], 240);
    assert_eq!(body["fee_known"], true);
    assert_eq!(body["fee_rate"], 1.0);
    let feats: Vec<&str> = body["features"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|v| v.as_str())
        .collect();
    assert!(
        feats.contains(&"Taproot"),
        "resolved P2TR input must enable Taproot feature badge, got {feats:?}"
    );
}

#[tokio::test]
async fn tx_detail_over_25_inputs_uses_mirror_fee_never_partial_sum() {
    let target_txid = "b".repeat(64);
    let parent_txid = "3".repeat(64);
    let store = Arc::new(HeartbeatStore::new());
    store.observe_add(target_txid.clone(), 1_700_000_000);
    store.enrich_tx(
        target_txid.clone(),
        38_096,
        3_800,
        1_000_000,
        TxFlags::META_KNOWN,
        None,
    );

    let max_batch_len = Arc::new(AtomicUsize::new(0));
    let mbl = Arc::clone(&max_batch_len);
    let target_clone = target_txid.clone();
    let parent_clone = parent_txid.clone();

    let (rpc_url, server) = spawn_mock_rpc(move |req| {
        if let Some(batch) = req.as_array() {
            if batch.first().and_then(|r| r["method"].as_str())
                == Some("gettxout")
            {
                let is_tier1_prevout = batch
                    .first()
                    .and_then(|r| r["params"][2].as_bool())
                    == Some(false);
                if is_tier1_prevout {
                    mbl.fetch_max(
                        batch.len(),
                        std::sync::atomic::Ordering::SeqCst,
                    );
                }
                let replies: Vec<serde_json::Value> = batch
                    .iter()
                    .map(|item| {
                        serde_json::json!({
                            "id": item["id"],
                            "result": {
                                "value": 0.00050000,
                                "scriptPubKey": {
                                    "type": "witness_v0_keyhash",
                                    "address": "bc1qw508d6qejxtdg4y5r3zarvary0c5xw7kv8f3t4"
                                }
                            },
                            "error": null
                        })
                    })
                    .collect();
                return (StatusCode::OK, serde_json::Value::Array(replies));
            }
            return (StatusCode::OK, serde_json::json!([]));
        }
        if req["method"] == "getrawtransaction" {
            let vin: Vec<serde_json::Value> = (0..30u64)
                .map(|vout| {
                    serde_json::json!({
                        "txid": parent_clone,
                        "vout": vout,
                        "sequence": 4294967295u64
                    })
                })
                .collect();
            return (
                StatusCode::OK,
                serde_json::json!({
                    "result": {
                        "txid": target_clone,
                        "version": 1,
                        "locktime": 0,
                        "size": 4000,
                        "vsize": 3800,
                        "weight": 15200,
                        "vin": vin,
                        "vout": [{
                            "value": 0.01000000,
                            "n": 0,
                            "scriptPubKey": {
                                "type": "witness_v0_keyhash",
                                "address": "bc1qw508d6qejxtdg4y5r3zarvary0c5xw7kv8f3t4"
                            }
                        }]
                    },
                    "error": null,
                    "id": "1"
                }),
            );
        }
        (
            StatusCode::OK,
            serde_json::json!({"result": null, "error": {"code": -5, "message": "miss"}, "id": "1"}),
        )
    })
    .await;

    let app = TestApp::with_rpc_url(rpc_url, store);
    let (status, body) = app.get(&format!("/tx/{target_txid}")).await;
    server.abort();

    assert_eq!(status, StatusCode::OK);
    // Must cap Tier-1 resolution at MAX_IO_PREVIEW (25), not all 30 inputs.
    assert_eq!(max_batch_len.load(std::sync::atomic::Ordering::SeqCst), 25);
    assert_eq!(body["inputs"], 30);
    assert_eq!(body["input_items"].as_array().unwrap().len(), 25);
    assert_eq!(body["input_items"][0]["value"], 50_000);
    // Fee & total_input come from mirror `CompactTx.fee`, NOT the partial 25*50k sum!
    assert_eq!(body["fee"], 38_096);
    assert_eq!(body["fee_known"], true);
    assert_eq!(body["total_output"], 1_000_000);
    assert_eq!(body["total_input"], 1_038_096);
}

#[tokio::test]
async fn tx_detail_distinguishes_zero_fee_truc_from_unenriched_and_degrades_cleanly(
) {
    let zero_fee_txid = "c".repeat(64);
    let unenriched_txid = "d".repeat(64);
    let parent_txid = "4".repeat(64);

    let store = Arc::new(HeartbeatStore::new());
    store.observe_add(zero_fee_txid.clone(), 1_700_000_000);
    store.enrich_tx(
        zero_fee_txid.clone(),
        0,
        150,
        100_000,
        TxFlags::META_KNOWN | TxFlags::V3_TRUC,
        None,
    );
    store.observe_add(unenriched_txid.clone(), 1_700_000_000);

    let p_clone = parent_txid.clone();
    let (rpc_url, server) = spawn_mock_rpc(move |req| {
        if req.is_array() {
            // Simulate total failure of both Tier-1 and Tier-2 prevout batches
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                serde_json::json!({"error": "rpc busy"}),
            );
        }
        if req["method"] == "getrawtransaction" {
            let tid = req["params"][0].as_str().unwrap_or("");
            return (
                StatusCode::OK,
                serde_json::json!({
                    "result": {
                        "txid": tid,
                        "version": 3,
                        "locktime": 0,
                        "size": 200,
                        "vsize": 150,
                        "weight": 600,
                        "vin": [{"txid": p_clone, "vout": 7, "sequence": 4294967293u64}],
                        "vout": [{
                            "value": 0.00100000,
                            "n": 0,
                            "scriptPubKey": {
                                "type": "witness_v0_keyhash",
                                "address": "bc1qw508d6qejxtdg4y5r3zarvary0c5xw7kv8f3t4"
                            }
                        }]
                    },
                    "error": null,
                    "id": "1"
                }),
            );
        }
        (
            StatusCode::OK,
            serde_json::json!({"result": null, "error": {"code": -5, "message": "miss"}, "id": "1"}),
        )
    })
    .await;

    let app = TestApp::with_rpc_url(rpc_url, store);

    // 1. Genuine 0-sat fee TRUC tx -> fee_known=true, fee=0, total_input=100_000,
    //    and graceful `txid…:vout` fallback when prevout RPCs error.
    let (st1, b1) = app.get(&format!("/tx/{zero_fee_txid}")).await;
    assert_eq!(st1, StatusCode::OK);
    assert_eq!(b1["fee_known"], true);
    assert_eq!(b1["fee"], 0);
    assert_eq!(b1["total_input"], 100_000);
    assert_eq!(b1["input_items"][0]["label"], "44444444\u{2026}:7");
    assert!(b1["input_items"][0]["value"].is_null());

    // 2. Unenriched CompactTx::pending (fee=None) with failed prevouts ->
    //    fee_known=false, total_input=null (never fabricates 0-sat fee!).
    let (st2, b2) = app.get(&format!("/tx/{unenriched_txid}")).await;
    server.abort();
    assert_eq!(st2, StatusCode::OK);
    assert_eq!(b2["fee_known"], false);
    assert!(b2["total_input"].is_null());
    assert_eq!(b2["input_items"][0]["label"], "44444444\u{2026}:7");
    assert!(b2["input_items"][0]["value"].is_null());
}

#[tokio::test]
async fn health_endpoint_reports_ok_with_tip_metadata() {
    let app = TestApp::new();
    for i in 0..3u64 {
        seed_block(
            &app,
            840_000 + i,
            &test_hex(0x10 + i),
            1_713_571_767 + i * 600,
        );
    }

    let (status, body) = app.get("/health").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["db_ok"], true);
    assert_eq!(body["db_block_count"], 3);
    assert_eq!(body["db_tip_height"], 840_002);
    assert!(body["heartbeat"].is_object());
}

#[tokio::test]
async fn blocks_and_signaling_reject_reversed_and_overwide_ranges() {
    let app = TestApp::new();
    for i in 0..5u64 {
        seed_block(
            &app,
            840_000 + i,
            &test_hex(0x20 + i),
            1_713_571_767 + i * 600,
        );
    }

    let (st_rev, _) = app.get("/blocks?from=840004&to=840000").await;
    assert_eq!(st_rev, StatusCode::BAD_REQUEST);

    let (st_wide, _) = app.get("/blocks?from=0&to=999999").await;
    assert_eq!(st_wide, StatusCode::BAD_REQUEST);

    let (st_sig_rev, _) =
        app.get("/signaling?bit=2&from=840004&to=840000").await;
    assert_eq!(st_sig_rev, StatusCode::BAD_REQUEST);

    let (st_sig_wide, _) = app.get("/signaling?bit=2&from=0&to=999999").await;
    assert_eq!(st_sig_wide, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn cache_stats_rejects_proxied_non_loopback_requests() {
    let app = TestApp::new();

    // Direct request (no proxy header) succeeds for local probes/tests.
    let (st_local, _) = app.get("/cache-stats").await;
    assert_eq!(st_local, StatusCode::OK);

    // Proxied request with a public X-Forwarded-For is rejected with 403.
    let req = Request::builder()
        .uri("/cache-stats")
        .header("x-forwarded-for", "203.0.113.42")
        .body(Body::empty())
        .unwrap();
    let resp = app.router.clone().oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::FORBIDDEN);

    // Proxied request with loopback X-Real-IP is still permitted.
    let req_lo = Request::builder()
        .uri("/cache-stats")
        .header("x-real-ip", "127.0.0.1")
        .body(Body::empty())
        .unwrap();
    let resp_lo = app.router.clone().oneshot(req_lo).await.unwrap();
    assert_eq!(resp_lo.status(), StatusCode::OK);
}

#[tokio::test]
async fn tx_detail_parses_http500_minus_five_without_retry_and_negative_caches()
{
    let store = Arc::new(HeartbeatStore::new());
    let missing_txid = test_hex(0x99);
    let rpc_calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let calls_ref = Arc::clone(&rpc_calls);

    // Simulate real Bitcoin Core behavior: HTTP 500 carrying JSON-RPC code -5.
    let (rpc_url, server) = spawn_mock_rpc(move |_req| {
        calls_ref.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            serde_json::json!({
                "result": null,
                "error": {
                    "code": -5,
                    "message": "No such mempool or blockchain transaction."
                },
                "id": "bitcoin_stats"
            }),
        )
    })
    .await;

    let app = TestApp::with_rpc_url(rpc_url, store);

    // First lookup: Core returns HTTP 500 with code -5 -> mapped to 404 with
    // exactly 1 RPC (no verbosity=true fallback retry!).
    let r1 = app
        .send(
            Request::builder()
                .uri(format!("/tx/{missing_txid}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(r1.status(), StatusCode::NOT_FOUND);
    assert_eq!(
        rpc_calls.load(std::sync::atomic::Ordering::SeqCst),
        1,
        "HTTP-500 JSON-RPC -5 must not trigger a second verbosity=true fallback RPC"
    );

    // Second lookup within 30s hits the negative cache -> 404 with 0 extra RPCs.
    let r2 = app
        .send(
            Request::builder()
                .uri(format!("/tx/{missing_txid}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(r2.status(), StatusCode::NOT_FOUND);
    assert_eq!(
        rpc_calls.load(std::sync::atomic::Ordering::SeqCst),
        1,
        "negative cache must absorb repeated lookups for a -5 missing txid"
    );
    server.abort();
}

#[tokio::test]
async fn tx_detail_returns_503_with_retry_after_on_upstream_outage() {
    let store = Arc::new(HeartbeatStore::new());
    let txid = test_hex(0xaa);

    // Simulate Start9 gateway outage (HTTP 502 with non-JSON-RPC error body).
    let (rpc_url, server) = spawn_mock_rpc(|_req| {
        (
            StatusCode::BAD_GATEWAY,
            serde_json::json!({"bad_gateway": true}),
        )
    })
    .await;

    let app = TestApp::with_rpc_url(rpc_url, store);
    let req = Request::builder()
        .uri(format!("/tx/{txid}"))
        .body(Body::empty())
        .unwrap();
    let resp = app.router.clone().oneshot(req).await.unwrap();
    server.abort();

    assert_eq!(resp.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(
        resp.headers()
            .get(axum::http::header::RETRY_AFTER)
            .and_then(|v| v.to_str().ok()),
        Some("2")
    );
    // Outage errors must NOT poison the negative cache.
    assert!(app.state.tx_not_found_cache.get(&txid).is_none());
}

#[tokio::test]
async fn heartbeat_v2_sse_stream_closes_promptly_on_shutdown_signal() {
    use futures::StreamExt;

    let store = Arc::new(HeartbeatStore::new());
    store.install_checkpoint(&[], true, 1_700_000_000);
    let (epoch, seq) = store.current_revision();
    let app = TestApp::with_heartbeat_store(store);

    let resp = app
        .send(
            Request::builder()
                .uri(format!("/heartbeat/v2?epoch={epoch}&after={seq}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(resp.status(), StatusCode::OK);

    // Signal server shutdown while an SSE client is live in `V2Phase::Live`.
    let _ = app.state.shutdown_tx.send(true);
    let mut stream = resp.into_body().into_data_stream();
    let chunk = tokio::time::timeout(Duration::from_secs(2), stream.next())
        .await
        .expect("SSE stream must exit promptly on shutdown_tx without hanging");
    assert!(
        chunk.is_none(),
        "expected EOF on SSE stream after shutdown signal"
    );
}

#[tokio::test]
async fn cache_stats_rejects_duplicate_and_non_ascii_proxy_headers() {
    let app = TestApp::new();

    // Duplicate X-Forwarded-For where first is loopback and second is public -> 403.
    let resp_dup = app
        .send(
            Request::builder()
                .uri("/cache-stats")
                .header("x-forwarded-for", "127.0.0.1")
                .header("x-forwarded-for", "203.0.113.5")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(resp_dup.status(), StatusCode::FORBIDDEN);

    // Non-ASCII bytes in X-Forwarded-For must fail closed -> 403.
    let bad_val = axum::http::HeaderValue::from_bytes(&[0xff, 0xfe]).unwrap();
    let resp_bad = app
        .send(
            Request::builder()
                .uri("/cache-stats")
                .header("x-forwarded-for", bad_val)
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(resp_bad.status(), StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn tx_detail_endpoint_returns_verified_anatomy_and_raw_hex_map() {
    let store = Arc::new(HeartbeatStore::new());
    let txid = test_hex(0x42);

    // Construct a minimal valid BIP-144 P2TR key-path spend raw wire hex
    let mut raw = Vec::new();
    raw.extend_from_slice(&2i32.to_le_bytes()); // nVersion = 2
    raw.extend_from_slice(&[0x00, 0x01]); // SegWit marker + flag
    raw.push(0x01); // 1 input
    raw.extend_from_slice(&[0xaa; 32]); // prevout txid
    raw.extend_from_slice(&0u32.to_le_bytes()); // prevout vout 0
    raw.push(0x00); // empty scriptSig
    raw.extend_from_slice(&0xffff_fffdu32.to_le_bytes()); // RBF sequence
    raw.push(0x01); // 1 output
    raw.extend_from_slice(&99_000u64.to_le_bytes()); // 99,000 sats
    raw.push(22);
    raw.extend_from_slice(&[0x00, 0x14]);
    raw.extend_from_slice(&[0x11; 20]);
    raw.push(0x01); // 1 witness item
    raw.push(64);
    raw.extend_from_slice(&[0x55; 64]); // 64B Schnorr sig
    raw.extend_from_slice(&979_434u32.to_le_bytes()); // nLockTime

    let raw_hex: String = raw.iter().map(|b| format!("{b:02x}")).collect();
    let total = raw.len();
    let base = total - 68;
    let weight = (base * 4 + 68) as u64;
    let vsize = weight.div_ceil(4);
    let txid_clone = txid.clone();

    let (rpc_url, server) = spawn_mock_rpc(move |req| {
        let method = req["method"].as_str().unwrap_or("");
        match method {
            "getrawtransaction" => (
                StatusCode::OK,
                serde_json::json!({
                    "result": {
                        "txid": txid_clone,
                        "version": 2,
                        "locktime": 979434,
                        "size": total,
                        "weight": weight,
                        "vsize": vsize,
                        "hex": raw_hex,
                        "confirmations": 12,
                        "blockhash": "00".repeat(32),
                        "blockheight": 979435,
                        "blocktime": 1_760_000_000_u64,
                        "vin": [{
                            "txid": "aa".repeat(32),
                            "vout": 0,
                            "sequence": 0xffff_fffd_u64,
                            "scriptSig": { "hex": "" },
                            "txinwitness": ["55".repeat(64)],
                            "prevout": {
                                "value": 0.00100000,
                                "scriptPubKey": {
                                    "type": "witness_v1_taproot",
                                    "address": "bc1pintegrationtest",
                                    "hex": format!("5120{}", "33".repeat(32))
                                }
                            }
                        }],
                        "vout": [{
                            "value": 0.00099000,
                            "scriptPubKey": {
                                "type": "witness_v0_keyhash",
                                "address": "bc1qintegrationdest",
                                "hex": format!("0014{}", "11".repeat(20))
                            }
                        }]
                    },
                    "error": null,
                    "id": req["id"]
                }),
            ),
            "getblockheader" => (
                StatusCode::OK,
                serde_json::json!({
                    "result": { "height": 979435 },
                    "error": null,
                    "id": req["id"]
                }),
            ),
            _ => (
                StatusCode::OK,
                serde_json::json!({ "result": null, "error": null, "id": req["id"] }),
            ),
        }
    })
    .await;

    let app = TestApp::with_rpc_url(rpc_url, store);
    let resp = app
        .send(
            Request::builder()
                .uri(format!("/tx/{txid}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    server.abort();

    assert_eq!(resp.status(), StatusCode::OK);
    let body = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .unwrap();
    let v: serde_json::Value = serde_json::from_slice(&body).unwrap();

    let anatomy = &v["anatomy"];
    assert!(
        anatomy.is_object(),
        "expected anatomy object in /tx/{{txid}} response"
    );
    assert_eq!(anatomy["weight_breakdown"]["base_bytes"], base);
    assert_eq!(anatomy["weight_breakdown"]["witness_bytes"], 68);
    assert_eq!(anatomy["weight_breakdown"]["weight"], weight);
    assert_eq!(anatomy["weight_breakdown"]["vsize"], vsize);
    assert_eq!(anatomy["locktime_sub"], "Anti-fee-sniping (tip - 1)");
    assert_eq!(anatomy["inputs"][0]["badge"], "P2TR · Key-Path");
    assert_eq!(anatomy["outputs"][0]["badge"], "P2WPKH");
    assert_eq!(anatomy["wire_hex"]["total_bytes"], total);
    let slices = anatomy["wire_hex"]["slices"].as_array().unwrap();
    let sum_len: usize = slices
        .iter()
        .map(|s| s["byte_len"].as_u64().unwrap() as usize)
        .sum();
    assert_eq!(sum_len, total);
}

#[tokio::test]
async fn tx_script_and_io_paging_endpoints_return_bounded_pages() {
    let store = Arc::new(HeartbeatStore::new());
    let txid = "cd".repeat(32);
    let ws_hex = "61".repeat(200); // 200 OP_NOP witnessScript
    let mut vin = Vec::new();
    for i in 0..30u32 {
        vin.push(serde_json::json!({
            "txid": format!("{i:064x}"),
            "vout": 0,
            "sequence": 0xffff_fffd_u64,
            "scriptSig": { "hex": "" },
            "txinwitness": [ws_hex],
            "prevout": {
                "value": 0.001,
                "scriptPubKey": {
                    "type": "witness_v0_scripthash",
                    "address": format!("bc1qvault{i}"),
                    "hex": format!("0020{}", "44".repeat(32))
                }
            }
        }));
    }
    let mut vout = Vec::new();
    for i in 0..28u32 {
        vout.push(serde_json::json!({
            "value": 0.001,
            "scriptPubKey": {
                "type": "witness_v0_keyhash",
                "address": format!("bc1qout{i}"),
                "hex": format!("0014{:040x}", i + 1)
            }
        }));
    }
    let txid_clone = txid.clone();
    let vin_clone = vin.clone();
    let vout_clone = vout.clone();

    let (rpc_url, server) = spawn_mock_rpc(move |req| {
        let method = req["method"].as_str().unwrap_or("");
        match method {
            "getrawtransaction" => (
                StatusCode::OK,
                serde_json::json!({
                    "result": {
                        "txid": txid_clone,
                        "version": 2,
                        "locktime": 0,
                        "size": 1000,
                        "weight": 4000,
                        "vsize": 1000,
                        "confirmations": 5,
                        "vin": vin_clone,
                        "vout": vout_clone,
                    },
                    "error": null,
                    "id": req["id"]
                }),
            ),
            _ => (
                StatusCode::OK,
                serde_json::json!({ "result": null, "error": null, "id": req["id"] }),
            ),
        }
    })
    .await;

    let app = TestApp::with_rpc_url(rpc_url, store);

    // 1. Script paging: offset=128 returns remaining 72 opcodes
    let (status, body) = app
        .get(&format!(
            "/tx/{txid}/script?side=in&index=0&offset=128&limit=256"
        ))
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["total_ops"], 200);
    assert_eq!(body["returned"], 72);
    assert_eq!(body["remaining"], 0);
    assert_eq!(body["tokens"].as_array().unwrap().len(), 72);

    // 2. I/O paging (inputs): offset=25 returns 5 inputs (#25..#29)
    let (status, body) = app
        .get(&format!("/tx/{txid}/io?side=in&offset=25&limit=25"))
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["total"], 30);
    assert_eq!(body["remaining"], 0);
    let ins = body["inputs"].as_array().unwrap();
    assert_eq!(ins.len(), 5);
    assert_eq!(ins[0]["index"], 25);
    assert_eq!(ins[4]["index"], 29);

    // 3. I/O paging (outputs): offset=25 returns 3 outputs (#25..#27)
    let (status, body) = app
        .get(&format!("/tx/{txid}/io?side=out&offset=25&limit=25"))
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["total"], 28);
    assert_eq!(body["remaining"], 0);
    let outs = body["outputs"].as_array().unwrap();
    assert_eq!(outs.len(), 3);
    assert_eq!(outs[0]["index"], 25);

    // 4. Invalid side and malformed txid rejected cleanly with 400
    let bad_side = app
        .send(
            Request::builder()
                .uri(format!("/tx/{txid}/script?side=bogus&index=0"))
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(bad_side.status(), StatusCode::BAD_REQUEST);
    let bad_txid = app
        .send(
            Request::builder()
                .uri("/tx/not-a-txid/io?side=in")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(bad_txid.status(), StatusCode::BAD_REQUEST);

    server.abort();
}

#[tokio::test]
async fn tx_stack_paging_returns_true_indices_and_decodes_grind_pq_items() {
    let store = Arc::new(HeartbeatStore::new());
    let txid = "ef".repeat(32);

    // 50 witness arguments + 1 WitnessScript = 51 total witness items
    let mut wit: Vec<String> = Vec::with_capacity(51);
    // [0]: 71B standard ECDSA DER sig (SIGHASH_ALL)
    wit.push(
        "304402202e2a77834cd32eb091fda641abadce4b6016c70ab7b53d59d96dbcbc6cfeac8702200c3452ccd603451abcccf8e1926cd89f81fcc869aeb9b2815961991b23dd890801"
            .to_string(),
    );
    // [1]: 58B Grind-PQ G/2 short-R ECDSA sig
    wit.push(
        "303802153b78ce563f89a0ed9414f5aa28ad0d96d6795f9c63021f17a69576f22005bec299f5dbb5c98f9ceb0229c32c51b8bbf58e72e82ea59201"
            .to_string(),
    );
    // [2]: 33B compressed pubkey
    wit.push(
        "0243ebf460033d504dc0d7d2a149fe257f4ed49cb4fd67ce1f25758efecd8a0a0b"
            .to_string(),
    );
    // [3]: 1B script integer 0x20 (32)
    wit.push("20".to_string());
    // [4..49]: 32B hash preimages
    for k in 4..50u8 {
        wit.push(format!("{k:02x}").repeat(32));
    }
    // [50]: WitnessScript
    wit.push("61".repeat(60));

    let txid_clone = txid.clone();
    let wit_clone = wit.clone();
    let (rpc_url, server) = spawn_mock_rpc(move |req| {
        let method = req["method"].as_str().unwrap_or("");
        match method {
            "getrawtransaction" => (
                StatusCode::OK,
                serde_json::json!({
                    "result": {
                        "txid": txid_clone,
                        "version": 2,
                        "locktime": 0,
                        "size": 2000,
                        "weight": 4000,
                        "vsize": 1000,
                        "confirmations": 3,
                        "vin": [{
                            "txid": "11".repeat(32),
                            "vout": 0,
                            "sequence": 0xffff_fffd_u64,
                            "scriptSig": { "hex": "" },
                            "txinwitness": wit_clone,
                            "prevout": {
                                "value": 0.001,
                                "scriptPubKey": {
                                    "type": "witness_v0_scripthash",
                                    "address": "bc1qvault",
                                    "hex": format!("0020{}", "55".repeat(32))
                                }
                            }
                        }],
                        "vout": [{
                            "value": 0.0009,
                            "scriptPubKey": {
                                "type": "witness_v1_taproot",
                                "address": "bc1pdest",
                                "hex": format!("5120{}", "66".repeat(32))
                            }
                        }]
                    },
                    "error": null,
                    "id": req["id"]
                }),
            ),
            _ => (
                StatusCode::OK,
                serde_json::json!({ "result": null, "error": null, "id": req["id"] }),
            ),
        }
    })
    .await;

    let app = TestApp::with_rpc_url(rpc_url, store);

    // 1. Main /tx/{txid} reports stack_total=51, grouped [0..49] expandable_count=50, and WitnessScript at [50]
    let (status, detail) = app.get(&format!("/tx/{txid}")).await;
    assert_eq!(status, StatusCode::OK);
    let in0 = &detail["anatomy"]["inputs"][0];
    assert_eq!(in0["stack_total"], 51);
    assert_eq!(in0["stack"][0]["index"], 0);
    assert_eq!(in0["stack"][0]["index_end"], 49);
    assert_eq!(in0["stack"][0]["expandable_count"], 50);
    assert_eq!(in0["stack"][1]["index"], 50);
    assert!(in0["script_explain"].as_str().unwrap().contains("SHA-256"));

    // 2. /tx/{txid}/stack?index=0&offset=0&limit=64 decodes all 50 unlocking arguments accurately
    let (status, page) = app
        .get(&format!("/tx/{txid}/stack?index=0&offset=0&limit=64"))
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(page["total"], 50);
    assert_eq!(page["returned"], 50);
    assert_eq!(page["remaining"], 0);
    let items = page["items"].as_array().unwrap();
    assert!(items[0]["label"]
        .as_str()
        .unwrap()
        .contains("ECDSA Signature"));
    assert!(items[1]["label"].as_str().unwrap().contains("G/2 short-R"));
    assert!(items[2]["label"]
        .as_str()
        .unwrap()
        .contains("Compressed Public Key"));
    assert!(items[3]["label"]
        .as_str()
        .unwrap()
        .contains("Stack Integer (32)"));
    assert_eq!(items[4]["index"], 4);
    assert!(items[4]["display_hex"].as_str().is_some());
    assert!(items[4]["copy_hex"].as_str().is_some());

    server.abort();
}

#[tokio::test]
async fn tx_output_spent_status_reports_unspent_spent_skips_op_return_and_genesis(
) {
    let store = Arc::new(HeartbeatStore::new());
    let txid = "ab".repeat(32);
    let genesis_txid =
        "4a5e1e4baab89f3a32518a88c31bc87f618f76673e2cc77ab2127b7afdeda33b";
    let txid_clone = txid.clone();

    let (rpc_url, server) = spawn_mock_rpc(move |req| {
        if let Some(arr) = req.as_array() {
            // Batched gettxout(txid, vout, true):
            // vout 0 -> unspent (Some), vout 1 -> spent (null), vout 25 -> unspent, vout 26 -> spent
            let mut replies = Vec::with_capacity(arr.len());
            for item in arr {
                let id = item["id"].clone();
                let params = item["params"].as_array();
                let req_txid = params
                    .and_then(|p| p.first())
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                let vout = params
                    .and_then(|p| p.get(1))
                    .and_then(|v| v.as_u64())
                    .unwrap_or(999);
                let include_mempool = params
                    .and_then(|p| p.get(2))
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                assert!(
                    include_mempool,
                    "output spent check must pass include_mempool=true"
                );
                assert_ne!(
                    req_txid, genesis_txid,
                    "genesis coinbase must not query gettxout"
                );
                let result = if vout == 0 || vout == 25 {
                    serde_json::json!({ "value": 0.001, "confirmations": 10 })
                } else {
                    serde_json::Value::Null
                };
                replies.push(serde_json::json!({
                    "result": result,
                    "error": null,
                    "id": id
                }));
            }
            return (StatusCode::OK, serde_json::Value::Array(replies));
        }
        let method = req["method"].as_str().unwrap_or("");
        if method == "getrawtransaction" {
            let req_txid = req["params"]
                .as_array()
                .and_then(|p| p.first())
                .and_then(|v| v.as_str())
                .unwrap_or("");
            if req_txid == genesis_txid {
                return (
                    StatusCode::OK,
                    serde_json::json!({
                        "result": {
                            "txid": genesis_txid,
                            "version": 1,
                            "locktime": 0,
                            "size": 204,
                            "weight": 816,
                            "vsize": 204,
                            "confirmations": 900_000,
                            "vin": [{ "coinbase": "04ffff001d0104", "sequence": 0xffff_ffff_u64 }],
                            "vout": [{
                                "value": 50.0,
                                "scriptPubKey": {
                                    "type": "pubkey",
                                    "hex": format!("4104{}ac", "11".repeat(64))
                                }
                            }]
                        },
                        "error": null,
                        "id": req["id"]
                    }),
                );
            }
            // Build 27 outputs: #0 P2WPKH (unspent), #1 P2TR (spent), #2 OP_RETURN (skipped),
            // #3..#24 P2WPKH (spent), #25 P2WPKH (unspent), #26 P2WPKH (spent).
            let mut vout = Vec::new();
            vout.push(serde_json::json!({
                "value": 0.001,
                "scriptPubKey": { "type": "witness_v0_keyhash", "address": "bc1qunspent0", "hex": format!("0014{}", "11".repeat(20)) }
            }));
            vout.push(serde_json::json!({
                "value": 0.002,
                "scriptPubKey": { "type": "witness_v1_taproot", "address": "bc1pspent1", "hex": format!("5120{}", "22".repeat(32)) }
            }));
            vout.push(serde_json::json!({
                "value": 0.0,
                "scriptPubKey": { "type": "nulldata", "hex": "6a04686f646c" }
            }));
            for k in 3..27u32 {
                vout.push(serde_json::json!({
                    "value": 0.0005,
                    "scriptPubKey": { "type": "witness_v0_keyhash", "address": format!("bc1qout{k}"), "hex": format!("0014{:040x}", k + 10) }
                }));
            }
            return (
                StatusCode::OK,
                serde_json::json!({
                    "result": {
                        "txid": txid_clone,
                        "version": 2,
                        "locktime": 0,
                        "size": 1200,
                        "weight": 4800,
                        "vsize": 1200,
                        "confirmations": 10,
                        "vin": [{
                            "txid": "99".repeat(32),
                            "vout": 0,
                            "sequence": 0xffff_fffd_u64,
                            "scriptSig": { "hex": "" },
                            "txinwitness": ["55".repeat(64)],
                            "prevout": {
                                "value": 0.02,
                                "scriptPubKey": { "type": "witness_v1_taproot", "address": "bc1pin", "hex": format!("5120{}", "aa".repeat(32)) }
                            }
                        }],
                        "vout": vout
                    },
                    "error": null,
                    "id": req["id"]
                }),
            );
        }
        (
            StatusCode::OK,
            serde_json::json!({ "result": null, "error": null, "id": req["id"] }),
        )
    })
    .await;

    let app = TestApp::with_rpc_url(rpc_url, store);

    // 1. Main /tx/{txid}: #0 unspent (spent=false), #1 spent (spent=true), #2 OP_RETURN (omitted)
    let (status, detail) = app.get(&format!("/tx/{txid}")).await;
    assert_eq!(status, StatusCode::OK);
    let outs = detail["anatomy"]["outputs"].as_array().unwrap();
    assert_eq!(outs[0]["spent"], false);
    assert_eq!(outs[0]["pq_note"], "Key hashed until spent (HASH160).");
    assert_eq!(outs[1]["spent"], true);
    assert!(outs[2].get("spent").is_none());
    assert_eq!(outs[3]["spent"], true);
    assert_eq!(
        outs[3]["pq_note"],
        "Key was hashed (HASH160) while unspent; revealed when spent."
    );

    // 2. Paged /tx/{txid}/io?side=out&offset=25&limit=25: #25 unspent, #26 spent
    let (status, page) = app
        .get(&format!("/tx/{txid}/io?side=out&offset=25&limit=25"))
        .await;
    assert_eq!(status, StatusCode::OK);
    let paged_outs = page["outputs"].as_array().unwrap();
    assert_eq!(paged_outs.len(), 2);
    assert_eq!(paged_outs[0]["spent"], false);
    assert_eq!(paged_outs[1]["spent"], true);

    // 3. Genesis coinbase must never falsely report spent=true
    let (status, gen) = app.get(&format!("/tx/{genesis_txid}")).await;
    assert_eq!(status, StatusCode::OK);
    assert!(gen["anatomy"]["outputs"][0].get("spent").is_none());

    server.abort();
}

#[tokio::test]
async fn private_ops_router_enforces_auth_headers_metrics_and_no_path_leak() {
    use crate::stats::ops::build_ops_router;
    use axum::http::header;

    let app = TestApp::new();
    let db_path_str = app.state.db_path.to_string_lossy().to_string();

    // 1. Public stats API router must NOT expose /metrics or /ops
    let pub_metrics = app
        .send(
            Request::builder()
                .uri("/metrics")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(pub_metrics.status(), StatusCode::NOT_FOUND);
    let pub_ops = app
        .send(Request::builder().uri("/ops").body(Body::empty()).unwrap())
        .await;
    assert_eq!(pub_ops.status(), StatusCode::NOT_FOUND);

    // 2. Network-only ops router (no token): /metrics and /ops return 200 with
    //    hardening headers and zero filesystem path leakage.
    let open_ops = build_ops_router(Arc::clone(&app.state), None);
    let res = open_ops
        .clone()
        .oneshot(
            Request::builder()
                .uri("/metrics")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(
        res.headers().get(header::CACHE_CONTROL).unwrap(),
        "no-store"
    );
    assert_eq!(
        res.headers().get(header::X_CONTENT_TYPE_OPTIONS).unwrap(),
        "nosniff"
    );
    assert_eq!(
        res.headers().get("x-robots-tag").unwrap(),
        "noindex, nofollow"
    );
    assert!(res
        .headers()
        .get(header::CONTENT_TYPE)
        .unwrap()
        .to_str()
        .unwrap()
        .starts_with("text/plain; version=0.0.4"));
    let body = String::from_utf8(
        axum::body::to_bytes(res.into_body(), 1024 * 1024)
            .await
            .unwrap()
            .to_vec(),
    )
    .unwrap();
    assert!(body.contains("wehodlbtc_up 1\n"));
    assert!(body.contains("wehodlbtc_db_ok 1\n"));
    assert!(body.contains("wehodlbtc_db_file_bytes{file=\"main\"}"));
    assert!(body.contains("wehodlbtc_sse_connections_active 0\n"));
    assert!(body.contains("wehodlbtc_rpc_requests_total 0\n"));
    assert!(
        !body.contains(&db_path_str),
        "metrics must never leak filesystem db_path"
    );

    let res_json = open_ops
        .oneshot(Request::builder().uri("/ops").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(res_json.status(), StatusCode::OK);
    let json_bytes = axum::body::to_bytes(res_json.into_body(), 1024 * 1024)
        .await
        .unwrap();
    let json_text = String::from_utf8(json_bytes.to_vec()).unwrap();
    assert!(
        !json_text.contains(&db_path_str),
        "/ops JSON must never leak filesystem db_path"
    );
    let parsed: serde_json::Value = serde_json::from_str(&json_text).unwrap();
    assert_eq!(parsed["status"], "ok");
    assert_eq!(parsed["db_ok"], true);
    assert!(parsed["db_files"]["main_bytes"].as_u64().unwrap() > 0);
    assert_eq!(parsed["sse_connections_active"], 0);

    // 3. Bearer-token protected ops router: reject missing, wrong, and unknown paths
    let authed_ops =
        build_ops_router(Arc::clone(&app.state), Some("s3cr3t-ops-token"));

    for (uri, auth_hdr) in [
        ("/metrics", None),
        ("/ops", None),
        ("/unknown-route", None),
        ("/metrics", Some("Bearer wrong-token")),
        ("/metrics", Some("Bearer s3cr3t-ops-toke")),
        ("/metrics", Some("Basic s3cr3t-ops-token")),
    ] {
        let mut req = Request::builder().uri(uri);
        if let Some(h) = auth_hdr {
            req = req.header(header::AUTHORIZATION, h);
        }
        let r = authed_ops
            .clone()
            .oneshot(req.body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(
            r.status(),
            StatusCode::UNAUTHORIZED,
            "expected 401 for {uri} with {auth_hdr:?}"
        );
        assert!(r.headers().contains_key(header::WWW_AUTHENTICATE));
        assert_eq!(r.headers().get(header::CACHE_CONTROL).unwrap(), "no-store");
    }

    // Valid token unlocks /metrics and /ops, while unknown routes return 404
    let ok_metrics = authed_ops
        .clone()
        .oneshot(
            Request::builder()
                .uri("/metrics")
                .header(header::AUTHORIZATION, "Bearer s3cr3t-ops-token")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(ok_metrics.status(), StatusCode::OK);

    let ok_ops = authed_ops
        .clone()
        .oneshot(
            Request::builder()
                .uri("/ops")
                .header(header::AUTHORIZATION, "Bearer s3cr3t-ops-token")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(ok_ops.status(), StatusCode::OK);

    let not_found = authed_ops
        .oneshot(
            Request::builder()
                .uri("/unknown-route")
                .header(header::AUTHORIZATION, "Bearer s3cr3t-ops-token")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(not_found.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn og_social_proof_cards_serve_valid_png_svg_and_404_for_unknown() {
    use axum::body::to_bytes;
    use axum::http::header;

    let app = TestApp::new();
    // Seed a handful of blocks so chart, network, and block cards render real data.
    for i in 0..5u64 {
        seed_block(
            &app,
            840_000 + i,
            &format!("{:064x}", 0x840000 + i),
            1_713_571_767 + i * 600,
        );
    }

    // 1. Valid chart PNG -> 200, image/png, 1200x630 IHDR
    let resp = app
        .send(
            Request::builder()
                .uri("/og/chart/txcount.png?range=1m")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(
        resp.headers().get(header::CONTENT_TYPE).unwrap(),
        "image/png"
    );
    assert_eq!(
        resp.headers().get(header::X_CONTENT_TYPE_OPTIONS).unwrap(),
        "nosniff"
    );
    let png = to_bytes(resp.into_body(), 2 * 1024 * 1024).await.unwrap();
    assert_eq!(&png[0..8], b"\x89PNG\r\n\x1a\n");
    let w = u32::from_be_bytes([png[16], png[17], png[18], png[19]]);
    let h = u32::from_be_bytes([png[20], png[21], png[22], png[23]]);
    assert_eq!((w, h), (super::og::OG_WIDTH, super::og::OG_HEIGHT));

    // 2. Valid chart SVG -> 200, image/svg+xml, contains chart title and path
    let svg_resp = app
        .send(
            Request::builder()
                .uri("/og/chart/txcount.svg?range=1m")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(svg_resp.status(), StatusCode::OK);
    assert!(svg_resp
        .headers()
        .get(header::CONTENT_TYPE)
        .unwrap()
        .to_str()
        .unwrap()
        .starts_with("image/svg+xml"));
    let svg = String::from_utf8(
        to_bytes(svg_resp.into_body(), 512 * 1024)
            .await
            .unwrap()
            .to_vec(),
    )
    .unwrap();
    assert!(svg.contains("Transaction Count"));
    assert!(svg.contains("<path "));

    // 3. Unknown chart slug -> 404
    let miss = app
        .send(
            Request::builder()
                .uri("/og/chart/not-a-real-chart.png")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(miss.status(), StatusCode::NOT_FOUND);

    // 4. Network overview PNG -> 200, valid 1200x630 PNG
    let net_resp = app
        .send(
            Request::builder()
                .uri("/og/network.png")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(net_resp.status(), StatusCode::OK);
    let net_png = to_bytes(net_resp.into_body(), 2 * 1024 * 1024)
        .await
        .unwrap();
    assert_eq!(&net_png[0..8], b"\x89PNG\r\n\x1a\n");

    // 5. Block proof card PNG -> 200 for indexed block, 404 for missing block
    let blk_ok = app
        .send(
            Request::builder()
                .uri("/og/block/840000.png")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(blk_ok.status(), StatusCode::OK);
    let blk_png = to_bytes(blk_ok.into_body(), 2 * 1024 * 1024).await.unwrap();
    assert_eq!(&blk_png[0..8], b"\x89PNG\r\n\x1a\n");

    let blk_miss = app
        .send(
            Request::builder()
                .uri("/og/block/99999999.png")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(blk_miss.status(), StatusCode::NOT_FOUND);

    // 6. Almanac year proof card -> 200 PNG & SVG for seeded date, 404 for empty year, 400 for invalid date
    let alm_ok = app
        .send(
            Request::builder()
                .uri("/og/almanac/04-20-2024.png")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(alm_ok.status(), StatusCode::OK);
    let alm_png = to_bytes(alm_ok.into_body(), 2 * 1024 * 1024).await.unwrap();
    assert_eq!(&alm_png[0..8], b"\x89PNG\r\n\x1a\n");

    let alm_svg_resp = app
        .send(
            Request::builder()
                .uri("/og/almanac/04-20-2024.svg")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(alm_svg_resp.status(), StatusCode::OK);
    let alm_svg = String::from_utf8(
        to_bytes(alm_svg_resp.into_body(), 512 * 1024)
            .await
            .unwrap()
            .to_vec(),
    )
    .unwrap();
    assert!(alm_svg.contains("April 20, 2024"));
    assert!(alm_svg.contains("Fourth Halving"));

    let alm_miss = app
        .send(
            Request::builder()
                .uri("/og/almanac/04-20-2009.png")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(alm_miss.status(), StatusCode::NOT_FOUND);

    let alm_bad = app
        .send(
            Request::builder()
                .uri("/og/almanac/not-a-date.png")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(alm_bad.status(), StatusCode::BAD_REQUEST);

    // 7. Early-2010 Almanac card (Pizza Day, before Aug 2010 price table) uses historical fallback price
    {
        let conn = app.state.db.get().unwrap();
        let pizza_ts = chrono::NaiveDate::from_ymd_opt(2010, 5, 22)
            .unwrap()
            .and_hms_opt(12, 0, 0)
            .unwrap()
            .and_utc()
            .timestamp() as u64;
        conn.execute(
            "INSERT INTO blocks (height, hash, timestamp, size, weight, tx_count, total_fees, total_output_value, median_fee_rate, miner, difficulty)
             VALUES (57043, 'pizza57043', ?1, 2000, 8000, 12, 0, 1000000000000, 0.0, 'Unknown', 1.0)",
            rusqlite::params![pizza_ts],
        )
        .unwrap();
    }
    let pizza_svg_resp = app
        .send(
            Request::builder()
                .uri("/og/almanac/05-22-2010.svg")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(pizza_svg_resp.status(), StatusCode::OK);
    let pizza_svg = String::from_utf8(
        to_bytes(pizza_svg_resp.into_body(), 512 * 1024)
            .await
            .unwrap()
            .to_vec(),
    )
    .unwrap();
    assert!(pizza_svg.contains("May 22, 2010"));
    assert!(pizza_svg.contains("$0.0040"));
}
