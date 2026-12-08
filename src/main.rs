#![recursion_limit = "512"]

/// SSR server - Axum serves pre-rendered HTML + static assets.
/// The WASM client hydrates on load for client-side interactivity.
/// When BITCOIN_STATS_RPC_URL is set, the stats module activates
/// and serves blockchain analytics at /api/stats/ and /observatory.
/// Content-Security-Policy for SSR HTML and API responses.
///
/// External origins audited from `src/app.rs`, `style/tailwind.css`, and `assets/js/`:
/// - ECharts 5.6.0 is self-hosted under `/js/vendor/echarts.min.js` (`'self'`)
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
        .leptos_routes(&leptos_options, routes, {
            let leptos_options = leptos_options.clone();
            move || shell(leptos_options.clone())
        })
        .fallback(leptos_axum::file_and_error_handler(shell))
        .with_state(leptos_options);

    if let Some((stats_state, stats_router, zmq_tx, zmq_block, zmq_sequence)) =
        stats
    {
        use axum::Extension;
        tracing::info!("Stats module active — API at /api/stats/");
        app = app
            .nest("/api/stats", stats_router)
            .layer(Extension(stats_state.clone()));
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

    // Compress all responses (gzip/brotli). ~70% size reduction on API JSON
    // and HTML. Negotiated via Accept-Encoding header automatically.
    let app = app.layer(tower_http::compression::CompressionLayer::new());

    let listener = TcpListener::bind(&addr).await.unwrap();
    tracing::info!("Server listening on http://{}", addr);
    axum::serve(listener, app.into_make_service())
        .await
        .unwrap();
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
}
