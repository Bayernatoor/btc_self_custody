//! Private operational telemetry listener (`/metrics` and `/ops`).
//!
//! Strictly opt-in via `BITCOIN_STATS_OPS_ADDR` (unset = disabled). Runs on a
//! dedicated Axum `Router` and `TcpListener` completely isolated from the
//! public site router so it can never be accidentally exposed by a reverse
//! proxy.
//!
//! ## Security & Privacy Invariants
//!
//! 1. **Private-interface bind guard:** refuses `0.0.0.0`, `::`, link-local,
//!    multicast, broadcast, and all globally routable public IPs. Only
//!    loopback (`127.0.0.0/8`, `::1`), RFC 1918 (`10/8`, `172.16/12`,
//!    `192.168/16`), RFC 6598 CGNAT (`100.64/10`), and IPv6 ULA (`fc00::/7`)
//!    are permitted.
//! 2. **Optional constant-time Bearer auth:** when `BITCOIN_STATS_OPS_TOKEN`
//!    is set, every request must provide `Authorization: Bearer <token>`.
//! 3. **Zero PII / zero secrets:** exposes only aggregate process, SQLite size,
//!    SSE, Heartbeat, cache, and RPC counters/gauges. Never includes visitor
//!    IPs, txids, filesystem paths, or RPC credentials.
//! 4. **Zero extra RPCs on scrape:** reads only atomics, in-memory state,
//!    `stat()` metadata, `/proc/self`, and the fast indexed SQLite tip summary.

use std::fmt::Write as _;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::path::Path;
use std::sync::atomic::Ordering;
use std::sync::Arc;

use axum::extract::State;
use axum::http::{header, HeaderName, HeaderValue, Request, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};

use super::api::SharedStatsState;
use super::db;

/// Prometheus text exposition content type (0.0.4).
const PROMETHEUS_CONTENT_TYPE: &str =
    "text/plain; version=0.0.4; charset=utf-8";

#[derive(Clone)]
struct OpsAuth {
    /// Expected full `Authorization` header value (`"Bearer <token>"`) when
    /// bearer auth is enabled; `None` when network-only isolation is used.
    expected_header: Option<Arc<Vec<u8>>>,
}

impl OpsAuth {
    fn from_token(token: Option<&str>) -> Self {
        let expected_header = token
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .map(|t| Arc::new(format!("Bearer {t}").into_bytes()));
        Self { expected_header }
    }
}

/// Returns `true` if `ip` is strictly a loopback or private/mesh address safe
/// for binding the private ops server (never wildcard `0.0.0.0`/`::` or public).
pub fn is_private_ops_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => is_private_ops_ipv4(v4),
        IpAddr::V6(v6) => is_private_ops_ipv6(v6),
    }
}

fn is_private_ops_ipv4(ip: Ipv4Addr) -> bool {
    if ip.is_unspecified()
        || ip.is_broadcast()
        || ip.is_multicast()
        || ip.is_link_local()
        || ip.is_documentation()
    {
        return false;
    }
    let [a, b, _, _] = ip.octets();
    let is_cgnat = a == 100 && (64..=127).contains(&b);
    ip.is_loopback() || ip.is_private() || is_cgnat
}

fn is_private_ops_ipv6(ip: Ipv6Addr) -> bool {
    if ip.is_unspecified() || ip.is_multicast() {
        return false;
    }
    if ip.is_loopback() {
        return true;
    }
    // RFC 4193 Unique Local Addresses: fc00::/7
    (ip.segments()[0] & 0xfe00) == 0xfc00
}

/// Parse and validate `BITCOIN_STATS_OPS_ADDR`, rejecting wildcard and public
/// addresses so a configuration typo can never bind the droplet's public NIC.
pub fn parse_private_ops_addr(raw: &str) -> Result<SocketAddr, String> {
    let trimmed = raw.trim();
    let addr: SocketAddr = trimmed.parse().map_err(|e| {
        format!(
            "Invalid BITCOIN_STATS_OPS_ADDR '{trimmed}' (expected IP:PORT): {e}"
        )
    })?;
    if !is_private_ops_ip(addr.ip()) {
        return Err(format!(
            "Refusing to bind BITCOIN_STATS_OPS_ADDR '{addr}': only loopback, RFC 1918, RFC 6598 (100.64.0.0/10), or IPv6 ULA (fc00::/7) addresses are permitted"
        ));
    }
    Ok(addr)
}

/// Constant-time byte slice equality (no early exit on first mismatch).
pub(crate) fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    let len_diff = a.len() ^ b.len();
    let max_len = a.len().max(b.len());
    let mut diff = len_diff;
    for i in 0..max_len {
        let x = a.get(i).copied().unwrap_or(0);
        let y = b.get(i).copied().unwrap_or(0);
        diff |= usize::from(x ^ y);
    }
    diff == 0
}

async fn ops_auth_and_headers(
    State(auth): State<OpsAuth>,
    req: Request<axum::body::Body>,
    next: Next,
) -> Response {
    if let Some(expected) = &auth.expected_header {
        let provided = req
            .headers()
            .get(header::AUTHORIZATION)
            .map(|v| v.as_bytes())
            .unwrap_or(&[]);
        if !constant_time_eq(provided, expected.as_slice()) {
            let mut res =
                (StatusCode::UNAUTHORIZED, "Unauthorized\n").into_response();
            let h = res.headers_mut();
            h.insert(
                header::WWW_AUTHENTICATE,
                HeaderValue::from_static("Bearer realm=\"wehodlbtc-ops\""),
            );
            apply_ops_headers(h);
            return res;
        }
    }

    let mut res = next.run(req).await;
    apply_ops_headers(res.headers_mut());
    res
}

fn apply_ops_headers(headers: &mut axum::http::HeaderMap) {
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(
        HeaderName::from_static("x-robots-tag"),
        HeaderValue::from_static("noindex, nofollow"),
    );
}

/// Build the isolated private ops router (`/metrics` and `/ops`).
pub fn build_ops_router(
    state: SharedStatsState,
    ops_token: Option<&str>,
) -> Router {
    let auth = OpsAuth::from_token(ops_token);
    Router::new()
        .route("/metrics", get(get_metrics))
        .route("/ops", get(get_ops_json))
        .with_state(state)
        .layer(middleware::from_fn_with_state(auth, ops_auth_and_headers))
}

/// Spawn the private ops HTTP listener on `ops_addr` if valid.
///
/// Logs an error and skips binding if `ops_addr` fails validation or bind,
/// keeping the public application unaffected. Shuts down gracefully when
/// `state.shutdown_tx` signals `true`.
pub async fn spawn_ops_server(
    state: SharedStatsState,
    ops_addr: &str,
    ops_token: Option<String>,
) {
    let addr = match parse_private_ops_addr(ops_addr) {
        Ok(addr) => addr,
        Err(msg) => {
            tracing::error!("{msg}");
            return;
        }
    };

    let listener = match tokio::net::TcpListener::bind(addr).await {
        Ok(l) => l,
        Err(e) => {
            tracing::error!(
                "Failed to bind private ops listener on {addr}: {e}"
            );
            return;
        }
    };

    let auth_mode =
        if ops_token.as_deref().is_some_and(|t| !t.trim().is_empty()) {
            "bearer-token"
        } else {
            "network-only"
        };
    tracing::info!(
        "Private ops listener active on http://{addr} (/metrics, /ops, auth={auth_mode})"
    );

    let router = build_ops_router(Arc::clone(&state), ops_token.as_deref());
    let mut shutdown_rx = state.shutdown_tx.subscribe();

    tokio::spawn(async move {
        let serve = axum::serve(listener, router.into_make_service())
            .with_graceful_shutdown(async move {
                while !*shutdown_rx.borrow() {
                    if shutdown_rx.changed().await.is_err() {
                        break;
                    }
                }
            });
        if let Err(e) = serve.await {
            tracing::warn!("Private ops listener exited with error: {e}");
        }
    });
}

/// Read `BITCOIN_STATS_OPS_ADDR` and `BITCOIN_STATS_OPS_TOKEN` from the
/// environment and spawn the private ops listener if configured.
///
/// Unset/empty `BITCOIN_STATS_OPS_ADDR` leaves the ops listener completely
/// disabled (default).
pub async fn spawn_ops_server_from_env(state: SharedStatsState) {
    let ops_addr = std::env::var("BITCOIN_STATS_OPS_ADDR")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let Some(addr) = ops_addr else {
        return;
    };
    let ops_token = std::env::var("BITCOIN_STATS_OPS_TOKEN")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    spawn_ops_server(state, &addr, ops_token).await;
}

#[derive(Debug, Clone, serde::Serialize)]
struct DbFileSizes {
    main_bytes: u64,
    wal_bytes: u64,
    shm_bytes: u64,
}

#[derive(Debug, Clone, serde::Serialize)]
struct OpsSnapshot {
    status: &'static str,
    uptime_secs: u64,
    process_rss_bytes: Option<u64>,
    process_open_fds: Option<u64>,
    db_ok: bool,
    db_block_count: u64,
    db_tip_height: Option<u64>,
    db_tip_age_secs: Option<u64>,
    db_files: DbFileSizes,
    db_pool_connections: u32,
    db_pool_idle_connections: u32,
    sse_connections_active: usize,
    sse_connections_peak: usize,
    sse_connections_total: u64,
    sse_rejections_total: u64,
    heartbeat_initialized: bool,
    heartbeat_coverage: &'static str,
    heartbeat_coverage_score: f64,
    heartbeat_members: usize,
    heartbeat_seq: u64,
    heartbeat_last_tx_age_secs: Option<u64>,
    heartbeat_projection: super::block_template::ProjectionOpsSummary,
    rbf_tracker_entries: usize,
    template_registry_entries: usize,
    peel_tracker_entries: usize,
    interactive_rpc_permits_available: usize,
    rpc_stale: bool,
    rpc_requests_total: u64,
    rpc_errors_total: u64,
    rpc_duration_ms_total: u64,
    rpc_cache_slots: Vec<RpcSlotEntry>,
    block_lru_caches: Vec<BlockLruEntry>,
    app_caches: Vec<AppCacheEntry>,
}

#[derive(Debug, Clone, serde::Serialize)]
struct RpcSlotEntry {
    slot: String,
    hits: u64,
    misses: u64,
    errors: u64,
    stale_served: u64,
    in_error: bool,
    age_seconds: Option<u64>,
}

#[derive(Debug, Clone, serde::Serialize)]
struct BlockLruEntry {
    cache: String,
    entries: usize,
    capacity: usize,
    hits: u64,
    misses: u64,
}

#[derive(Debug, Clone, serde::Serialize)]
struct AppCacheEntry {
    cache: &'static str,
    entries: usize,
    hits: u64,
    misses: u64,
    refreshes: u64,
}

async fn collect_ops_snapshot(state: &SharedStatsState) -> OpsSnapshot {
    let db_pool = state.db.clone();
    let db_path = state.db_path.clone();

    let (db_res, db_files) = tokio::task::spawn_blocking(move || {
        let stats_res = db_pool
            .get()
            .map_err(|e| format!("DB pool: {e}"))
            .and_then(|conn| {
                db::query_stats(&conn).map_err(|e| format!("DB query: {e}"))
            });
        let files = read_sqlite_file_sizes(&db_path);
        (stats_res, files)
    })
    .await
    .unwrap_or_else(|_| {
        (
            Err("spawn_blocking failed".to_string()),
            DbFileSizes {
                main_bytes: 0,
                wal_bytes: 0,
                shm_bytes: 0,
            },
        )
    });

    let (db_ok, db_tip_height, tip_ts, db_block_count) = match db_res {
        Ok(Some(s)) => (
            true,
            Some(s.max_height),
            Some(s.latest_timestamp),
            s.block_count,
        ),
        Ok(None) => (true, None, None, 0),
        Err(_) => (false, None, None, 0),
    };

    let now_unix = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let db_tip_age_secs = tip_ts.map(|ts| now_unix.saturating_sub(ts));

    let rpc_cache_raw = state.rpc.cache_stats();
    let rpc_stale = rpc_cache_raw
        .iter()
        .any(|(_, s)| s.in_error && s.age_seconds.is_none_or(|a| a > 300));
    let rpc_cache_slots = rpc_cache_raw
        .into_iter()
        .map(|(slot, s)| RpcSlotEntry {
            slot,
            hits: s.hits,
            misses: s.misses,
            errors: s.errors,
            stale_served: s.stale_served,
            in_error: s.in_error,
            age_seconds: s.age_seconds,
        })
        .collect();

    let block_lru_caches = state
        .rpc
        .block_cache_stats()
        .into_iter()
        .map(|(cache, s)| BlockLruEntry {
            cache: cache.to_string(),
            entries: s.size,
            capacity: s.capacity,
            hits: s.hits,
            misses: s.misses,
        })
        .collect();

    let app_caches = state
        .cache_registry
        .all_stats()
        .into_iter()
        .map(|s| AppCacheEntry {
            cache: s.name,
            entries: s.size,
            hits: s.hits,
            misses: s.misses,
            refreshes: s.refreshes,
        })
        .collect();

    let hb = state.heartbeat_store.health_summary();
    let heartbeat_projection = state.heartbeat_store.projection_ops_summary();
    let heartbeat_coverage_score = match hb.coverage {
        "complete" => 1.0,
        "partial" => 0.5,
        _ => 0.0,
    };

    let pool_state = state.db.state();
    let rpc_tel = state.rpc.telemetry_snapshot();

    let rbf_tracker_entries =
        state.rbf_tracker.lock().map(|g| g.len()).unwrap_or(0);
    let template_registry_entries =
        state.template_registry.read().map(|g| g.len()).unwrap_or(0);
    let peel_tracker_entries =
        state.peel_tracker.lock().map(|g| g.len()).unwrap_or(0);

    let tip_stale = db_tip_age_secs.is_some_and(|age| age > 7_200);
    let degraded = !db_ok || tip_stale || rpc_stale;
    let status = if !db_ok {
        "error"
    } else if degraded {
        "degraded"
    } else {
        "ok"
    };

    OpsSnapshot {
        status,
        uptime_secs: state.started_at.elapsed().as_secs(),
        process_rss_bytes: read_process_rss_bytes(),
        process_open_fds: read_process_open_fds(),
        db_ok,
        db_block_count,
        db_tip_height,
        db_tip_age_secs,
        db_files,
        db_pool_connections: pool_state.connections,
        db_pool_idle_connections: pool_state.idle_connections,
        sse_connections_active: state.sse_connections.load(Ordering::Relaxed),
        sse_connections_peak: state
            .sse_connections_peak
            .load(Ordering::Relaxed),
        sse_connections_total: state
            .sse_connections_total
            .load(Ordering::Relaxed),
        sse_rejections_total: state
            .sse_rejections_total
            .load(Ordering::Relaxed),
        heartbeat_initialized: hb.initialized,
        heartbeat_coverage: hb.coverage,
        heartbeat_coverage_score,
        heartbeat_members: hb.member_count,
        heartbeat_seq: hb.seq,
        heartbeat_last_tx_age_secs: hb.last_tx_age_secs,
        heartbeat_projection,
        rbf_tracker_entries,
        template_registry_entries,
        peel_tracker_entries,
        interactive_rpc_permits_available: state
            .interactive_rpc_sem
            .available_permits(),
        rpc_stale,
        rpc_requests_total: rpc_tel.requests_total,
        rpc_errors_total: rpc_tel.errors_total,
        rpc_duration_ms_total: rpc_tel.duration_ms_total,
        rpc_cache_slots,
        block_lru_caches,
        app_caches,
    }
}

async fn get_ops_json(
    State(state): State<SharedStatsState>,
) -> impl IntoResponse {
    let snap = collect_ops_snapshot(&state).await;
    (StatusCode::OK, Json(snap))
}

async fn get_metrics(
    State(state): State<SharedStatsState>,
) -> impl IntoResponse {
    let snap = collect_ops_snapshot(&state).await;
    let body = render_prometheus_metrics(&snap);
    (
        StatusCode::OK,
        [(header::CONTENT_TYPE, PROMETHEUS_CONTENT_TYPE)],
        body,
    )
}

fn escape_prom_label(val: &str) -> String {
    let mut out = String::with_capacity(val.len());
    for ch in val.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            other => out.push(other),
        }
    }
    out
}

fn render_prometheus_metrics(s: &OpsSnapshot) -> String {
    let mut out = String::with_capacity(4096);

    let _ = writeln!(
        out,
        "# HELP wehodlbtc_up Process is running and serving ops metrics."
    );
    let _ = writeln!(out, "# TYPE wehodlbtc_up gauge");
    let _ = writeln!(out, "wehodlbtc_up 1");

    let _ = writeln!(
        out,
        "# HELP wehodlbtc_process_uptime_seconds Process uptime in seconds."
    );
    let _ = writeln!(out, "# TYPE wehodlbtc_process_uptime_seconds gauge");
    let _ = writeln!(out, "wehodlbtc_process_uptime_seconds {}", s.uptime_secs);

    if let Some(rss) = s.process_rss_bytes {
        let _ = writeln!(
            out,
            "# HELP wehodlbtc_process_rss_bytes Resident set size in bytes."
        );
        let _ = writeln!(out, "# TYPE wehodlbtc_process_rss_bytes gauge");
        let _ = writeln!(out, "wehodlbtc_process_rss_bytes {rss}");
    }
    if let Some(fds) = s.process_open_fds {
        let _ = writeln!(
            out,
            "# HELP wehodlbtc_process_open_fds Open file descriptors."
        );
        let _ = writeln!(out, "# TYPE wehodlbtc_process_open_fds gauge");
        let _ = writeln!(out, "wehodlbtc_process_open_fds {fds}");
    }

    let _ = writeln!(
        out,
        "# HELP wehodlbtc_db_ok SQLite health check status (1=ok, 0=error)."
    );
    let _ = writeln!(out, "# TYPE wehodlbtc_db_ok gauge");
    let _ = writeln!(out, "wehodlbtc_db_ok {}", u8::from(s.db_ok));

    let _ = writeln!(
        out,
        "# HELP wehodlbtc_db_block_count Total blocks indexed in SQLite."
    );
    let _ = writeln!(out, "# TYPE wehodlbtc_db_block_count gauge");
    let _ = writeln!(out, "wehodlbtc_db_block_count {}", s.db_block_count);

    if let Some(h) = s.db_tip_height {
        let _ = writeln!(out, "# HELP wehodlbtc_db_tip_height Highest block height stored in SQLite.");
        let _ = writeln!(out, "# TYPE wehodlbtc_db_tip_height gauge");
        let _ = writeln!(out, "wehodlbtc_db_tip_height {h}");
    }
    if let Some(age) = s.db_tip_age_secs {
        let _ = writeln!(out, "# HELP wehodlbtc_db_tip_age_seconds Age of the latest indexed block in seconds.");
        let _ = writeln!(out, "# TYPE wehodlbtc_db_tip_age_seconds gauge");
        let _ = writeln!(out, "wehodlbtc_db_tip_age_seconds {age}");
    }

    let _ = writeln!(
        out,
        "# HELP wehodlbtc_db_file_bytes SQLite file sizes on disk in bytes."
    );
    let _ = writeln!(out, "# TYPE wehodlbtc_db_file_bytes gauge");
    let _ = writeln!(
        out,
        "wehodlbtc_db_file_bytes{{file=\"main\"}} {}",
        s.db_files.main_bytes
    );
    let _ = writeln!(
        out,
        "wehodlbtc_db_file_bytes{{file=\"wal\"}} {}",
        s.db_files.wal_bytes
    );
    let _ = writeln!(
        out,
        "wehodlbtc_db_file_bytes{{file=\"shm\"}} {}",
        s.db_files.shm_bytes
    );

    let _ = writeln!(out, "# HELP wehodlbtc_db_pool_connections Open r2d2 SQLite pool connections.");
    let _ = writeln!(out, "# TYPE wehodlbtc_db_pool_connections gauge");
    let _ = writeln!(
        out,
        "wehodlbtc_db_pool_connections {}",
        s.db_pool_connections
    );

    let _ = writeln!(out, "# HELP wehodlbtc_db_pool_idle_connections Idle r2d2 SQLite pool connections.");
    let _ = writeln!(out, "# TYPE wehodlbtc_db_pool_idle_connections gauge");
    let _ = writeln!(
        out,
        "wehodlbtc_db_pool_idle_connections {}",
        s.db_pool_idle_connections
    );

    let _ = writeln!(out, "# HELP wehodlbtc_sse_connections_active Current active Heartbeat SSE connections.");
    let _ = writeln!(out, "# TYPE wehodlbtc_sse_connections_active gauge");
    let _ = writeln!(
        out,
        "wehodlbtc_sse_connections_active {}",
        s.sse_connections_active
    );

    let _ = writeln!(out, "# HELP wehodlbtc_sse_connections_peak Peak concurrent Heartbeat SSE connections since startup.");
    let _ = writeln!(out, "# TYPE wehodlbtc_sse_connections_peak gauge");
    let _ = writeln!(
        out,
        "wehodlbtc_sse_connections_peak {}",
        s.sse_connections_peak
    );

    let _ = writeln!(out, "# HELP wehodlbtc_sse_connections_total Cumulative accepted Heartbeat SSE connections.");
    let _ = writeln!(out, "# TYPE wehodlbtc_sse_connections_total counter");
    let _ = writeln!(
        out,
        "wehodlbtc_sse_connections_total {}",
        s.sse_connections_total
    );

    let _ = writeln!(out, "# HELP wehodlbtc_sse_rejections_total Cumulative Heartbeat SSE connections rejected at capacity.");
    let _ = writeln!(out, "# TYPE wehodlbtc_sse_rejections_total counter");
    let _ = writeln!(
        out,
        "wehodlbtc_sse_rejections_total {}",
        s.sse_rejections_total
    );

    let _ = writeln!(out, "# HELP wehodlbtc_heartbeat_initialized Whether the Heartbeat mempool mirror completed initial seed (1=yes, 0=no).");
    let _ = writeln!(out, "# TYPE wehodlbtc_heartbeat_initialized gauge");
    let _ = writeln!(
        out,
        "wehodlbtc_heartbeat_initialized {}",
        u8::from(s.heartbeat_initialized)
    );

    let _ = writeln!(out, "# HELP wehodlbtc_heartbeat_coverage Heartbeat mempool mirror coverage score (1=complete, 0.5=partial, 0=unknown).");
    let _ = writeln!(out, "# TYPE wehodlbtc_heartbeat_coverage gauge");
    let _ = writeln!(
        out,
        "wehodlbtc_heartbeat_coverage {}",
        s.heartbeat_coverage_score
    );

    let _ = writeln!(out, "# HELP wehodlbtc_heartbeat_members Current transaction count tracked in the Heartbeat mempool mirror.");
    let _ = writeln!(out, "# TYPE wehodlbtc_heartbeat_members gauge");
    let _ =
        writeln!(out, "wehodlbtc_heartbeat_members {}", s.heartbeat_members);

    let _ = writeln!(out, "# HELP wehodlbtc_heartbeat_seq Monotonic Heartbeat stream sequence number.");
    let _ = writeln!(out, "# TYPE wehodlbtc_heartbeat_seq counter");
    let _ = writeln!(out, "wehodlbtc_heartbeat_seq {}", s.heartbeat_seq);

    if let Some(age) = s.heartbeat_last_tx_age_secs {
        let _ = writeln!(out, "# HELP wehodlbtc_heartbeat_last_tx_age_seconds Seconds since the last ZMQ mempool transaction arrival.");
        let _ = writeln!(
            out,
            "# TYPE wehodlbtc_heartbeat_last_tx_age_seconds gauge"
        );
        let _ = writeln!(out, "wehodlbtc_heartbeat_last_tx_age_seconds {age}");
    }

    let proj = &s.heartbeat_projection;
    let _ = writeln!(out, "# HELP wehodlbtc_heartbeat_projection_build_ms Wall-clock duration of the latest Block-1 template pack in milliseconds.");
    let _ =
        writeln!(out, "# TYPE wehodlbtc_heartbeat_projection_build_ms gauge");
    let _ = writeln!(
        out,
        "wehodlbtc_heartbeat_projection_build_ms {}",
        proj.last_build_ms
    );

    let _ = writeln!(out, "# HELP wehodlbtc_heartbeat_projection_dag_nodes Number of enriched transactions in the server-side mempool dependency DAG.");
    let _ =
        writeln!(out, "# TYPE wehodlbtc_heartbeat_projection_dag_nodes gauge");
    let _ = writeln!(
        out,
        "wehodlbtc_heartbeat_projection_dag_nodes {}",
        proj.dag_nodes
    );

    let _ = writeln!(out, "# HELP wehodlbtc_heartbeat_projection_exceptions Number of client-parity exceptions carried in the active Block-1 projection.");
    let _ = writeln!(
        out,
        "# TYPE wehodlbtc_heartbeat_projection_exceptions gauge"
    );
    let _ = writeln!(
        out,
        "wehodlbtc_heartbeat_projection_exceptions{{kind=\"included\"}} {}",
        proj.included_exceptions
    );
    let _ = writeln!(
        out,
        "wehodlbtc_heartbeat_projection_exceptions{{kind=\"excluded\"}} {}",
        proj.excluded_exceptions
    );

    if let Some(bps) = proj.rolling_match_bps {
        let _ = writeln!(out, "# HELP wehodlbtc_heartbeat_projection_match_bps Rolling 12-block empirical projection match accuracy in basis points (floor-inclusive).");
        let _ = writeln!(
            out,
            "# TYPE wehodlbtc_heartbeat_projection_match_bps gauge"
        );
        let _ = writeln!(out, "wehodlbtc_heartbeat_projection_match_bps {bps}");
    }
    if let Some(exact_bps) = proj.rolling_exact_match_bps {
        let _ = writeln!(out, "# HELP wehodlbtc_heartbeat_projection_exact_match_bps Rolling 12-block exact projection match accuracy in basis points.");
        let _ = writeln!(
            out,
            "# TYPE wehodlbtc_heartbeat_projection_exact_match_bps gauge"
        );
        let _ = writeln!(
            out,
            "wehodlbtc_heartbeat_projection_exact_match_bps {exact_bps}"
        );
    }

    let _ = writeln!(out, "# HELP wehodlbtc_rbf_tracker_entries Current outpoint entries held by the bounded RBF tracker.");
    let _ = writeln!(out, "# TYPE wehodlbtc_rbf_tracker_entries gauge");
    let _ = writeln!(
        out,
        "wehodlbtc_rbf_tracker_entries {}",
        s.rbf_tracker_entries
    );

    let _ = writeln!(out, "# HELP wehodlbtc_template_registry_entries Structural script templates loaded in memory.");
    let _ = writeln!(out, "# TYPE wehodlbtc_template_registry_entries gauge");
    let _ = writeln!(
        out,
        "wehodlbtc_template_registry_entries {}",
        s.template_registry_entries
    );

    let _ = writeln!(out, "# HELP wehodlbtc_peel_tracker_entries Active peel-chain entries in memory.");
    let _ = writeln!(out, "# TYPE wehodlbtc_peel_tracker_entries gauge");
    let _ = writeln!(
        out,
        "wehodlbtc_peel_tracker_entries {}",
        s.peel_tracker_entries
    );

    let _ = writeln!(out, "# HELP wehodlbtc_interactive_rpc_permits_available Available concurrency permits for interactive Core RPC lookups.");
    let _ = writeln!(
        out,
        "# TYPE wehodlbtc_interactive_rpc_permits_available gauge"
    );
    let _ = writeln!(
        out,
        "wehodlbtc_interactive_rpc_permits_available {}",
        s.interactive_rpc_permits_available
    );

    let _ = writeln!(out, "# HELP wehodlbtc_rpc_stale Whether any live Bitcoin Core RPC cache slot is stale in error state (1=stale, 0=ok).");
    let _ = writeln!(out, "# TYPE wehodlbtc_rpc_stale gauge");
    let _ = writeln!(out, "wehodlbtc_rpc_stale {}", u8::from(s.rpc_stale));

    let _ = writeln!(out, "# HELP wehodlbtc_rpc_requests_total Cumulative JSON-RPC requests sent to Bitcoin Core.");
    let _ = writeln!(out, "# TYPE wehodlbtc_rpc_requests_total counter");
    let _ =
        writeln!(out, "wehodlbtc_rpc_requests_total {}", s.rpc_requests_total);

    let _ = writeln!(out, "# HELP wehodlbtc_rpc_errors_total Cumulative failed JSON-RPC requests to Bitcoin Core.");
    let _ = writeln!(out, "# TYPE wehodlbtc_rpc_errors_total counter");
    let _ = writeln!(out, "wehodlbtc_rpc_errors_total {}", s.rpc_errors_total);

    let _ = writeln!(out, "# HELP wehodlbtc_rpc_duration_ms_total Cumulative JSON-RPC round-trip time in milliseconds.");
    let _ = writeln!(out, "# TYPE wehodlbtc_rpc_duration_ms_total counter");
    let _ = writeln!(
        out,
        "wehodlbtc_rpc_duration_ms_total {}",
        s.rpc_duration_ms_total
    );

    if !s.rpc_cache_slots.is_empty() {
        let _ = writeln!(
            out,
            "# HELP wehodlbtc_rpc_cache_hits_total RPC TTL cache hits by slot."
        );
        let _ = writeln!(out, "# TYPE wehodlbtc_rpc_cache_hits_total counter");
        for slot in &s.rpc_cache_slots {
            let lbl = escape_prom_label(&slot.slot);
            let _ = writeln!(
                out,
                "wehodlbtc_rpc_cache_hits_total{{slot=\"{lbl}\"}} {}",
                slot.hits
            );
        }

        let _ = writeln!(out, "# HELP wehodlbtc_rpc_cache_misses_total RPC TTL cache misses by slot.");
        let _ =
            writeln!(out, "# TYPE wehodlbtc_rpc_cache_misses_total counter");
        for slot in &s.rpc_cache_slots {
            let lbl = escape_prom_label(&slot.slot);
            let _ = writeln!(
                out,
                "wehodlbtc_rpc_cache_misses_total{{slot=\"{lbl}\"}} {}",
                slot.misses
            );
        }

        let _ = writeln!(out, "# HELP wehodlbtc_rpc_cache_errors_total RPC TTL cache upstream errors by slot.");
        let _ =
            writeln!(out, "# TYPE wehodlbtc_rpc_cache_errors_total counter");
        for slot in &s.rpc_cache_slots {
            let lbl = escape_prom_label(&slot.slot);
            let _ = writeln!(
                out,
                "wehodlbtc_rpc_cache_errors_total{{slot=\"{lbl}\"}} {}",
                slot.errors
            );
        }

        let _ = writeln!(out, "# HELP wehodlbtc_rpc_cache_stale_served_total RPC TTL stale-on-error fallbacks served by slot.");
        let _ = writeln!(
            out,
            "# TYPE wehodlbtc_rpc_cache_stale_served_total counter"
        );
        for slot in &s.rpc_cache_slots {
            let lbl = escape_prom_label(&slot.slot);
            let _ = writeln!(
                out,
                "wehodlbtc_rpc_cache_stale_served_total{{slot=\"{lbl}\"}} {}",
                slot.stale_served
            );
        }
    }

    if !s.block_lru_caches.is_empty() {
        let _ = writeln!(out, "# HELP wehodlbtc_block_lru_entries Current entries in immutable block LRU caches.");
        let _ = writeln!(out, "# TYPE wehodlbtc_block_lru_entries gauge");
        for b in &s.block_lru_caches {
            let lbl = escape_prom_label(&b.cache);
            let _ = writeln!(
                out,
                "wehodlbtc_block_lru_entries{{cache=\"{lbl}\"}} {}",
                b.entries
            );
        }

        let _ = writeln!(out, "# HELP wehodlbtc_block_lru_hits_total Immutable block LRU cache hits.");
        let _ = writeln!(out, "# TYPE wehodlbtc_block_lru_hits_total counter");
        for b in &s.block_lru_caches {
            let lbl = escape_prom_label(&b.cache);
            let _ = writeln!(
                out,
                "wehodlbtc_block_lru_hits_total{{cache=\"{lbl}\"}} {}",
                b.hits
            );
        }

        let _ = writeln!(out, "# HELP wehodlbtc_block_lru_misses_total Immutable block LRU cache misses.");
        let _ =
            writeln!(out, "# TYPE wehodlbtc_block_lru_misses_total counter");
        for b in &s.block_lru_caches {
            let lbl = escape_prom_label(&b.cache);
            let _ = writeln!(
                out,
                "wehodlbtc_block_lru_misses_total{{cache=\"{lbl}\"}} {}",
                b.misses
            );
        }
    }

    if !s.app_caches.is_empty() {
        let _ = writeln!(out, "# HELP wehodlbtc_app_cache_entries Current entries per application cache.");
        let _ = writeln!(out, "# TYPE wehodlbtc_app_cache_entries gauge");
        for c in &s.app_caches {
            let lbl = escape_prom_label(c.cache);
            let _ = writeln!(
                out,
                "wehodlbtc_app_cache_entries{{cache=\"{lbl}\"}} {}",
                c.entries
            );
        }

        let _ = writeln!(
            out,
            "# HELP wehodlbtc_app_cache_hits_total Application cache hits."
        );
        let _ = writeln!(out, "# TYPE wehodlbtc_app_cache_hits_total counter");
        for c in &s.app_caches {
            let lbl = escape_prom_label(c.cache);
            let _ = writeln!(
                out,
                "wehodlbtc_app_cache_hits_total{{cache=\"{lbl}\"}} {}",
                c.hits
            );
        }

        let _ = writeln!(
            out,
            "# HELP wehodlbtc_app_cache_misses_total Application cache misses."
        );
        let _ =
            writeln!(out, "# TYPE wehodlbtc_app_cache_misses_total counter");
        for c in &s.app_caches {
            let lbl = escape_prom_label(c.cache);
            let _ = writeln!(
                out,
                "wehodlbtc_app_cache_misses_total{{cache=\"{lbl}\"}} {}",
                c.misses
            );
        }

        let _ = writeln!(out, "# HELP wehodlbtc_app_cache_refreshes_total Application cache background refreshes.");
        let _ =
            writeln!(out, "# TYPE wehodlbtc_app_cache_refreshes_total counter");
        for c in &s.app_caches {
            let lbl = escape_prom_label(c.cache);
            let _ = writeln!(
                out,
                "wehodlbtc_app_cache_refreshes_total{{cache=\"{lbl}\"}} {}",
                c.refreshes
            );
        }
    }

    out
}

fn read_sqlite_file_sizes(db_path: &Path) -> DbFileSizes {
    let file_len =
        |p: &Path| std::fs::metadata(p).map(|m| m.len()).unwrap_or(0);
    let mut wal_os = db_path.as_os_str().to_os_string();
    wal_os.push("-wal");
    let mut shm_os = db_path.as_os_str().to_os_string();
    shm_os.push("-shm");
    DbFileSizes {
        main_bytes: file_len(db_path),
        wal_bytes: file_len(Path::new(&wal_os)),
        shm_bytes: file_len(Path::new(&shm_os)),
    }
}

/// Parse resident set size (second integer field, in pages) from `/proc/self/statm`.
fn parse_statm_rss_bytes(statm: &str, page_size: u64) -> Option<u64> {
    let rss_pages: u64 = statm.split_whitespace().nth(1)?.parse().ok()?;
    rss_pages.checked_mul(page_size)
}

#[cfg(target_os = "linux")]
fn read_process_rss_bytes() -> Option<u64> {
    let statm = std::fs::read_to_string("/proc/self/statm").ok()?;
    // 4096 B is the standard page size on x86_64 Linux droplets; fallback via
    // `/proc/self/smaps_rollup` or `sysconf` isn't needed without libc, and we
    // can read `VmRSS:` in KiB directly from `/proc/self/status` for arch-agnostic
    // accuracy (including 64 KiB ARM64 kernels).
    if let Ok(status) = std::fs::read_to_string("/proc/self/status") {
        if let Some(rss) = parse_proc_status_vm_rss_bytes(&status) {
            return Some(rss);
        }
    }
    parse_statm_rss_bytes(&statm, 4096)
}

#[cfg(not(target_os = "linux"))]
fn read_process_rss_bytes() -> Option<u64> {
    None
}

/// Parse `VmRSS: <N> kB` from Linux `/proc/self/status` (page-size independent).
fn parse_proc_status_vm_rss_bytes(status: &str) -> Option<u64> {
    for line in status.lines() {
        if let Some(rest) = line.strip_prefix("VmRSS:") {
            let kb: u64 = rest.split_whitespace().next()?.parse().ok()?;
            return kb.checked_mul(1024);
        }
    }
    None
}

#[cfg(target_os = "linux")]
fn read_process_open_fds() -> Option<u64> {
    let count = std::fs::read_dir("/proc/self/fd").ok()?.count();
    u64::try_from(count).ok()
}

#[cfg(not(target_os = "linux"))]
fn read_process_open_fds() -> Option<u64> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn private_ops_bind_guard_blocks_wildcard_and_public_ips() {
        // Allowed private / loopback / WireGuard / Tailscale / ULA addresses
        for ok in [
            "127.0.0.1:9100",
            "127.0.0.2:9100",
            "10.0.0.2:9100",
            "10.200.200.1:9100",
            "172.16.0.5:9100",
            "172.31.255.254:9100",
            "192.168.1.50:9100",
            "100.64.0.1:9100",
            "100.127.255.254:9100",
            "[::1]:9100",
            "[fd00::1]:9100",
            "[fc00::42]:9100",
        ] {
            assert!(
                parse_private_ops_addr(ok).is_ok(),
                "expected {ok} to be allowed"
            );
        }

        // Rejected: wildcard, public, link-local, multicast, broadcast, invalid
        for bad in [
            "0.0.0.0:9100",
            "[::]:9100",
            "1.1.1.1:9100",
            "8.8.8.8:9100",
            "100.63.255.255:9100",
            "100.128.0.1:9100",
            "169.254.1.1:9100",
            "224.0.0.1:9100",
            "255.255.255.255:9100",
            "[2606:4700:4700::1111]:9100",
            "[fe80::1]:9100",
            "not-an-addr",
        ] {
            assert!(
                parse_private_ops_addr(bad).is_err(),
                "expected {bad} to be rejected"
            );
        }
    }

    #[test]
    fn constant_time_eq_checks_exact_bytes_and_lengths() {
        assert!(constant_time_eq(b"Bearer secret-123", b"Bearer secret-123"));
        assert!(!constant_time_eq(
            b"Bearer secret-123",
            b"Bearer secret-124"
        ));
        assert!(!constant_time_eq(b"Bearer secret-12", b"Bearer secret-123"));
        assert!(!constant_time_eq(b"", b"Bearer secret-123"));
        assert!(constant_time_eq(b"", b""));
    }

    #[test]
    fn linux_rss_parsers_handle_status_and_statm() {
        let status =
            "Name:\twe_hodl_btc\nVmPeak:\t  512000 kB\nVmRSS:\t  321456 kB\n";
        assert_eq!(
            parse_proc_status_vm_rss_bytes(status),
            Some(321_456 * 1024)
        );
        assert_eq!(
            parse_statm_rss_bytes("250000 80000 12000 500 0 70000 0\n", 4096),
            Some(80_000 * 4096)
        );
    }

    #[test]
    fn prometheus_exposition_escapes_labels_and_formats_metrics() {
        assert_eq!(escape_prom_label("a\"b\\c\nd"), "a\\\"b\\\\c\\nd");
        let snap = OpsSnapshot {
            status: "ok",
            uptime_secs: 420,
            process_rss_bytes: Some(300_000_000),
            process_open_fds: Some(42),
            db_ok: true,
            db_block_count: 979_700,
            db_tip_height: Some(979_699),
            db_tip_age_secs: Some(120),
            db_files: DbFileSizes {
                main_bytes: 3_800_000_000,
                wal_bytes: 64_000_000,
                shm_bytes: 32_768,
            },
            db_pool_connections: 10,
            db_pool_idle_connections: 9,
            sse_connections_active: 3,
            sse_connections_peak: 11,
            sse_connections_total: 55,
            sse_rejections_total: 0,
            heartbeat_initialized: true,
            heartbeat_coverage: "complete",
            heartbeat_coverage_score: 1.0,
            heartbeat_members: 75_000,
            heartbeat_seq: 12_345,
            heartbeat_last_tx_age_secs: Some(1),
            heartbeat_projection: Default::default(),
            rbf_tracker_entries: 120_000,
            template_registry_entries: 94,
            peel_tracker_entries: 15,
            interactive_rpc_permits_available: 4,
            rpc_stale: false,
            rpc_requests_total: 1000,
            rpc_errors_total: 2,
            rpc_duration_ms_total: 45_000,
            rpc_cache_slots: vec![RpcSlotEntry {
                slot: "getmempoolinfo".to_string(),
                hits: 90,
                misses: 10,
                errors: 0,
                stale_served: 0,
                in_error: false,
                age_seconds: Some(4),
            }],
            block_lru_caches: vec![BlockLruEntry {
                cache: "block_hash".to_string(),
                entries: 50,
                capacity: 256,
                hits: 200,
                misses: 50,
            }],
            app_caches: vec![AppCacheEntry {
                cache: "tx_detail",
                entries: 40,
                hits: 150,
                misses: 40,
                refreshes: 0,
            }],
        };
        let body = render_prometheus_metrics(&snap);
        assert!(body.contains("wehodlbtc_up 1\n"));
        assert!(body.contains("wehodlbtc_process_rss_bytes 300000000\n"));
        assert!(
            body.contains("wehodlbtc_db_file_bytes{file=\"wal\"} 64000000\n")
        );
        assert!(body.contains("wehodlbtc_sse_connections_peak 11\n"));
        assert!(body.contains("wehodlbtc_heartbeat_coverage 1\n"));
        assert!(body.contains("wehodlbtc_rpc_duration_ms_total 45000\n"));
        assert!(body
            .contains("wehodlbtc_app_cache_entries{cache=\"tx_detail\"} 40\n"));
    }
}
