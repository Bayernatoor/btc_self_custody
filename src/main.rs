#![recursion_limit = "512"]

/// SSR server - Axum serves pre-rendered HTML + static assets.
/// The WASM client hydrates on load for client-side interactivity.
/// When BITCOIN_STATS_RPC_URL is set, the stats module activates
/// and serves blockchain analytics at /api/stats/ and /observatory.
/// Content-Security-Policy for SSR HTML and API responses.
///
/// External origins audited from `src/app.rs`, `style/tailwind.css`, and `assets/js/`:
/// - ECharts 5.6.1 is self-hosted under `/js/vendor/echarts.min.js` (`'self'`)
/// - PoeticMetric analytics (`https://www.poeticmetric.com`, `https://poeticmetric.com`, `https://api.poeticmetric.com`)
/// - Google Fonts stylesheet + font files (`https://fonts.googleapis.com`, `https://fonts.gstatic.com`)
/// - Leptos hydration (`'unsafe-inline'`, `'wasm-unsafe-eval'`), inline SVG/PNG data URIs (`data:`), and chart/table exports (`blob:`)
///
/// Debug builds additionally permit the `cargo-leptos` live-reload WebSocket on port 3002.
#[cfg(all(feature = "ssr", not(debug_assertions)))]
const CONTENT_SECURITY_POLICY: &str = concat!(
    "default-src 'self'; ",
    "script-src 'self' 'unsafe-inline' 'wasm-unsafe-eval' https://www.poeticmetric.com https://poeticmetric.com; ",
    "style-src 'self' 'unsafe-inline' https://fonts.googleapis.com; ",
    "font-src 'self' https://fonts.gstatic.com data:; ",
    "img-src 'self' data: blob:; ",
    "connect-src 'self' https://www.poeticmetric.com https://poeticmetric.com https://api.poeticmetric.com; ",
    "worker-src 'self'; ",
    "manifest-src 'self'; ",
    "object-src 'none'; ",
    "base-uri 'self'; ",
    "frame-ancestors 'none'; ",
    "form-action 'self'"
);

#[cfg(all(feature = "ssr", debug_assertions))]
const CONTENT_SECURITY_POLICY: &str = concat!(
    "default-src 'self'; ",
    "script-src 'self' 'unsafe-inline' 'wasm-unsafe-eval' https://www.poeticmetric.com https://poeticmetric.com; ",
    "style-src 'self' 'unsafe-inline' https://fonts.googleapis.com; ",
    "font-src 'self' https://fonts.gstatic.com data:; ",
    "img-src 'self' data: blob:; ",
    "connect-src 'self' https://www.poeticmetric.com https://poeticmetric.com https://api.poeticmetric.com ws://127.0.0.1:3002 ws://localhost:3002; ",
    "worker-src 'self'; ",
    "manifest-src 'self'; ",
    "object-src 'none'; ",
    "base-uri 'self'; ",
    "frame-ancestors 'none'; ",
    "form-action 'self'"
);

#[cfg(feature = "ssr")]
async fn security_headers(
    req: axum::http::Request<axum::body::Body>,
    next: axum::middleware::Next,
) -> axum::response::Response {
    use axum::http::{header, HeaderName, HeaderValue};

    let mut res = next.run(req).await;
    let h = res.headers_mut();
    h.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
    h.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    h.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("strict-origin-when-cross-origin"),
    );
    h.insert(
        HeaderName::from_static("permissions-policy"),
        HeaderValue::from_static("camera=(), microphone=(), geolocation=()"),
    );
    h.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(CONTENT_SECURITY_POLICY),
    );
    res
}

#[cfg(feature = "ssr")]
async fn serve_llms_full_txt() -> impl axum::response::IntoResponse {
    use axum::http::{header, StatusCode};
    (
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, "text/plain; charset=utf-8"),
            (header::CACHE_CONTROL, "public, max-age=3600"),
        ],
        we_hodl_btc::extras::llms::llms_full_txt(),
    )
}

#[cfg(feature = "ssr")]
#[tokio::main]
async fn main() {
    use axum::{response::Redirect, routing::get, Router};
    use leptos::prelude::*;
    use leptos_axum::{generate_route_list, LeptosRoutes};
    use tokio::net::TcpListener;
    use we_hodl_btc::app::{shell, App};

    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "info".into()),
        )
        .init();

    let conf = get_configuration(None).unwrap();
    let addr = conf.leptos_options.site_addr;
    let leptos_options = conf.leptos_options;
    let routes = generate_route_list(App);

    // Try to initialize stats module (returns None if BITCOIN_STATS_RPC_URL not set)
    let stats = we_hodl_btc::stats::startup::init().await;

    let mut app = Router::new()
        // Auto-generated complete LLM reference built from compiled registries
        .route("/llms-full.txt", get(serve_llms_full_txt))
        // Legacy /stats redirect (301 for SEO)
        .route(
            "/stats",
            get(|| async { Redirect::permanent("/observatory") }),
        )
        .route(
            "/stats/learn/protocols",
            get(|| async {
                Redirect::permanent("/observatory/learn/protocols")
            }),
        )
        .route(
            "/stats/learn/post-quantum",
            get(|| async {
                Redirect::permanent("/observatory/learn/post-quantum")
            }),
        )
        // Trimmed/consolidated chart redirects (permanent 308 for SEO and bookmarks)
        .route(
            "/observatory/chart/tx-density",
            get(|| async {
                Redirect::permanent("/observatory/chart/avg-tx-size")
            }),
        )
        .route(
            "/observatory/chart/protocol-fee-competition",
            get(|| async {
                Redirect::permanent("/observatory/chart/protocol-fees")
            }),
        )
        .route(
            "/observatory/chart/witness-tx-pct",
            get(|| async {
                Redirect::permanent("/observatory/chart/address-types-pct")
            }),
        )
        .route(
            "/observatory/chart/propagation",
            get(|| async {
                Redirect::permanent("/observatory/chart/interval")
            }),
        )
        .route(
            "/observatory/chart/fee-spikes",
            get(|| async {
                Redirect::permanent("/observatory/chart/median-rate")
            }),
        )
        .route(
            "/observatory/chart/coinbase-msg-length",
            get(|| async {
                Redirect::permanent("/observatory/chart/merged-mining-tags")
            }),
        )
        .leptos_routes(&leptos_options, routes, {
            let leptos_options = leptos_options.clone();
            move || shell(leptos_options.clone())
        })
        .fallback(leptos_axum::file_and_error_handler(shell))
        .with_state(leptos_options);

    let mut shutdown_state: Option<we_hodl_btc::stats::api::SharedStatsState> =
        None;
    if let Some((stats_state, stats_router, zmq_tx, zmq_block, zmq_sequence)) =
        stats
    {
        use axum::Extension;
        tracing::info!("Stats module active — API at /api/stats/");
        shutdown_state = Some(stats_state.clone());
        app = app
            .nest("/api/stats", stats_router)
            .layer(Extension(stats_state.clone()));
        we_hodl_btc::stats::ops::spawn_ops_server_from_env(stats_state.clone())
            .await;
        we_hodl_btc::stats::startup::spawn_background_tasks(
            stats_state,
            zmq_tx,
            zmq_block,
            zmq_sequence,
        );
    } else {
        tracing::info!("Stats module dormant (BITCOIN_STATS_RPC_URL not set)");
    }

    // Security headers
    let app = app.layer(axum::middleware::from_fn(security_headers));

    // Compress dynamic responses (gzip/brotli) at quality 4 (~20-40x faster
    // than Brotli's default quality 11 on a 2-vCPU droplet while preserving
    // ~92% of the ratio). Static `/pkg` & `/js` assets ship precompressed
    // `.br` (q11) and `.gz` (-9) sidecars served directly by `ServeDir`.
    let app = app.layer(
        tower_http::compression::CompressionLayer::new()
            .quality(tower_http::CompressionLevel::Precise(4)),
    );

    let listener = TcpListener::bind(&addr).await.unwrap();
    tracing::info!("Server listening on http://{}", addr);

    // Coordinate graceful shutdown across axum, long-lived Heartbeat SSE
    // streams, and the ZMQ SQLite persist worker, with an 8s hard drain ceiling
    // so a wedged HTTP/1.1 client can never trigger systemd's 90s SIGKILL (S9).
    let (signal_done_tx, signal_done_rx) =
        tokio::sync::oneshot::channel::<()>();
    let shutdown_state_for_signal = shutdown_state.clone();
    let server_fut = std::future::IntoFuture::into_future(
        axum::serve(listener, app.into_make_service()).with_graceful_shutdown(
            async move {
                shutdown_signal().await;
                tracing::info!(
                    "Shutdown signal received — closing SSE streams and draining requests"
                );
                if let Some(st) = &shutdown_state_for_signal {
                    let _ = st.shutdown_tx.send(true);
                }
                let _ = signal_done_tx.send(());
            },
        ),
    );
    tokio::pin!(server_fut);
    let serve_result = tokio::select! {
        res = &mut server_fut => Some(res),
        _ = async {
            let _ = signal_done_rx.await;
            tokio::time::sleep(std::time::Duration::from_secs(8)).await;
        } => {
            tracing::warn!("Graceful shutdown drain timed out after 8s; proceeding to SQLite checkpoint");
            None
        }
    };
    if let Some(Err(e)) = serve_result {
        tracing::error!("Server exited with error: {e}");
    }

    // Flush SQLite optimizer stats and truncate WAL cleanly on SIGTERM/SIGINT (S9).
    if let Some(st) = shutdown_state {
        let _ = st.shutdown_tx.send(true);
        let pool = st.db.clone();
        tracing::info!(
            "Shutdown: running PRAGMA optimize + wal_checkpoint(TRUNCATE)"
        );
        let _ = tokio::task::spawn_blocking(move || {
            if let Ok(conn) = pool.get() {
                if let Err(e) = conn.execute_batch("PRAGMA optimize;") {
                    tracing::warn!("Shutdown PRAGMA optimize failed: {e}");
                }
                match conn.query_row(
                    "PRAGMA wal_checkpoint(TRUNCATE);",
                    [],
                    |r| {
                        Ok((
                            r.get::<_, i64>(0)?,
                            r.get::<_, i64>(1)?,
                            r.get::<_, i64>(2)?,
                        ))
                    },
                ) {
                    Ok((busy, log, checkpointed)) => {
                        tracing::info!(
                            busy,
                            log,
                            checkpointed,
                            "Shutdown WAL checkpoint completed"
                        );
                    }
                    Err(e) => {
                        tracing::warn!(
                            "Shutdown SQLite checkpoint failed: {e}"
                        );
                    }
                }
            }
        })
        .await;
    }
    tracing::info!("Server shut down cleanly");
}

#[cfg(feature = "ssr")]
async fn shutdown_signal() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };

    #[cfg(unix)]
    let terminate = async {
        if let Ok(mut sig) = tokio::signal::unix::signal(
            tokio::signal::unix::SignalKind::terminate(),
        ) {
            sig.recv().await;
        } else {
            std::future::pending::<()>().await;
        }
    };

    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        _ = ctrl_c => tracing::info!("Received SIGINT, draining..."),
        _ = terminate => tracing::info!("Received SIGTERM, draining..."),
    }
}

#[cfg(not(feature = "ssr"))]
fn main() {}

#[cfg(all(test, feature = "ssr"))]
mod tests {
    use super::*;
    use axum::{
        body::Body,
        http::{header, Request, StatusCode},
        routing::get,
        Router,
    };
    use tower::ServiceExt;

    #[tokio::test]
    async fn security_headers_middleware_sets_valid_csp_and_hardening_headers()
    {
        let app = Router::new()
            .route("/", get(|| async { StatusCode::OK }))
            .layer(axum::middleware::from_fn(security_headers));

        let res = app
            .oneshot(Request::builder().uri("/").body(Body::empty()).unwrap())
            .await
            .unwrap();

        assert_eq!(res.status(), StatusCode::OK);
        let h = res.headers();
        assert_eq!(h.get(header::X_FRAME_OPTIONS).unwrap(), "DENY");
        assert_eq!(h.get(header::X_CONTENT_TYPE_OPTIONS).unwrap(), "nosniff");
        assert_eq!(
            h.get(header::REFERRER_POLICY).unwrap(),
            "strict-origin-when-cross-origin"
        );
        assert_eq!(
            h.get("permissions-policy").unwrap(),
            "camera=(), microphone=(), geolocation=()"
        );

        let csp = h
            .get(header::CONTENT_SECURITY_POLICY)
            .expect("CSP header must be present")
            .to_str()
            .unwrap();
        assert!(csp.contains("default-src 'self'"));
        assert!(csp.contains("'wasm-unsafe-eval'"));
        assert!(csp.contains("object-src 'none'"));
        assert!(csp.contains("frame-ancestors 'none'"));
        assert!(csp.contains("base-uri 'self'"));
        assert!(!csp.contains("cdn.jsdelivr.net"));
    }

    #[tokio::test]
    async fn llms_full_txt_endpoint_serves_utf8_plain_text_reference() {
        let app =
            Router::new().route("/llms-full.txt", get(serve_llms_full_txt));

        let res = app
            .oneshot(
                Request::builder()
                    .uri("/llms-full.txt")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();

        assert_eq!(res.status(), StatusCode::OK);
        assert_eq!(
            res.headers().get(header::CONTENT_TYPE).unwrap(),
            "text/plain; charset=utf-8"
        );
        assert_eq!(
            res.headers().get(header::CACHE_CONTROL).unwrap(),
            "public, max-age=3600"
        );
        let body = axum::body::to_bytes(res.into_body(), 512 * 1024)
            .await
            .unwrap();
        let text = std::str::from_utf8(&body).unwrap();
        assert!(text.contains("## Complete Observatory Chart Catalog"));
        assert!(
            text.contains("https://www.wehodlbtc.com/observatory/chart/size")
        );
    }
}
