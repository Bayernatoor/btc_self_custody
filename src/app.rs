//! App shell and router.
//!
//! `shell()` renders the outer HTML document (head, meta, scripts, Open Graph tags,
//! favicon links, ECharts CDN, service worker, and analytics).
//! `App` sets up the Leptos router with all page routes.
//!
//! The observatory uses a `ParentRoute` so all observatory child pages share a
//! common layout (hero, nav, overlay panel, block detail modal) without remounting.
//!
//! Route structure:
//!   /                                        -> HomePage
//!   /guides                                  -> GuideSelector
//!   /guides/:level                           -> GuideLevelSelector
//!   /guides/:level/:segment                  -> GuideTwoSegment
//!   /guides/:level/:platform/:wallet         -> GuideWalletPage
//!   /observatory                             -> Readings (live stats, difficulty, halving)
//!   /observatory/charts/network              -> Network charts (blocks, adoption, tx metrics)
//!   /observatory/charts/fees                 -> Fee charts (total fees, subsidy breakdown)
//!   /observatory/charts/mining               -> Mining charts (difficulty, pool distribution)
//!   /observatory/charts/embedded             -> Embedded data charts (OP_RETURN, inscriptions)
//!   /observatory/charts/post-quantum         -> Post-quantum exposure
//!   /observatory/signaling                   -> Signaling (BIP version-bit tracker)
//!   /observatory/logbook                     -> The Logbook (network observations by range)
//!   /observatory/almanac                     -> Almanac (what happened on any calendar date)
//!   /observatory/archives                    -> The Archives (curated notable blocks/transactions)
//!   /observatory/heartbeat                   -> Block Heartbeat (live EKG animation)
//!   /observatory/tx/:txid                    -> Direct Transaction Anatomy link (redirects to Heartbeat ?tx=...&anatomy=1)
//!   /observatory/lookout                     -> The Lookout (notable tx browser)
//!   /observatory/learn/protocols             -> Protocol guide
//!   /observatory/learn/post-quantum          -> Post-quantum & SHRINCS guide
//!   /blog, /faq, /about                      -> Static pages
//!
//! The following paths are kept alive as 301 permanent redirects to their
//! renamed counterparts above so existing bookmarks, social shares, and
//! search-engine-indexed URLs don't break: /stats, /on-this-day,
//! /hall-of-fame, /whale-watch.

use crate::extras::advisory::AdvisoryBanner;
use crate::extras::footer::Footer;
use crate::extras::navbar::NavBar;
use crate::routes::about::AboutPage;
use crate::routes::blog::BlogPage;
use crate::routes::coldcard::ColdcardAdvisoryPage;
use crate::routes::faq::FaqPage;
use crate::routes::guide::{GuideTwoSegment, GuideWalletPage};
use crate::routes::guideselector::{GuideLevelSelector, GuideSelector};
use crate::routes::homepage::HomePage;
use crate::routes::observatory::learn::index::LearnIndexPage;
use crate::routes::observatory::learn::methodology::MethodologyPage;
use crate::routes::observatory::learn::post_quantum::PostQuantumLearnPage;
use crate::routes::observatory::learn::protocols::ProtocolGuidePage;
use crate::routes::observatory::{
    EmbeddedChartsPage, FeeChartsPage, HallOfFamePage, HeartbeatPage,
    MiningChartsPage, NetworkChartsPage, ObservatoryOverview, ObservatoryPage,
    OnThisDayPage, PostQuantumChartsPage, SignalingPage, SingleChartPage,
    StatsSummaryPage, WhaleWatchPage,
};
use leptos::prelude::*;
use leptos_meta::*;
use leptos_router::{
    components::{ParentRoute, Route, Router, Routes},
    path,
};

/// Outer HTML shell: rendered once on the server, wraps the hydrated App.
pub fn shell(options: LeptosOptions) -> impl IntoView {
    view! {
        <!DOCTYPE html>
        <html lang="en">
            <head>
                <meta charset="utf-8"/>

                // Preload fonts to eliminate flash of unstyled text
                <link rel="preconnect" href="https://fonts.googleapis.com"/>
                <link rel="preconnect" href="https://fonts.gstatic.com" crossorigin="anonymous"/>
                <meta name="viewport" content="width=device-width, initial-scale=1"/>

                // description, keywords, and per-route og:type/title/description/url/image +
                // twitter:title/description/url/image are set via leptos_meta per page
                // (SocialMeta) so every route unfurls cleanly without duplicate tags.
                // Site-constant Open Graph & Twitter Card metadata:
                <meta property="og:site_name" content="We Hodl BTC"/>
                <meta property="og:locale" content="en_US"/>
                <meta name="twitter:card" content="summary_large_image"/>
                <meta name="twitter:site" content="@bayernatoor"/>
                <meta name="twitter:creator" content="@bayernatoor"/>

                // Favicons
                <link rel="apple-touch-icon" sizes="180x180" href="/apple-touch-icon.png"/>
                <link rel="icon" type="image/svg+xml" href="/favicon.svg"/>
                <link rel="icon" type="image/png" sizes="96x96" href="/favicon-96x96.png"/>
                <link rel="icon" type="image/x-icon" href="/favicon.ico"/>
                <link rel="manifest" href="/site.webmanifest"/>
                <link rel="mask-icon" href="/safari-pinned-tab.svg" color="#f7931a"/>
                <meta name="msapplication-TileColor" content="#123c64"/>
                <meta name="theme-color" content="#123c64"/>
                // PWA standalone launch. The standard `mobile-web-app-capable`
                // is the modern replacement; the apple-prefixed variant stays
                // for older iOS versions that don't yet honor the standard one.
                <meta name="mobile-web-app-capable" content="yes"/>
                <meta name="apple-mobile-web-app-capable" content="yes"/>
                <meta name="apple-mobile-web-app-status-bar-style" content="black-translucent"/>
                <meta name="apple-mobile-web-app-title" content="HODL BTC"/>

                // ECharts 5.6.1 (self-hosted to eliminate floating CDN/SRI breakage)
                <script defer src="/js/vendor/echarts.min.js"></script>
                <script defer src="/js/stats.js"></script>

                // Fallback for browsers without WebAssembly (e.g. Vanadium)
                <script defer src="/js/wasm-fallback.js"></script>

                // Image lightbox for guide steps
                <script defer src="/js/lightbox.js"></script>

                // Collapsible sections within step content
                <script defer src="/js/sections.js"></script>

                // Route-scoped Block Heartbeat loader (avoids downloading 18 ES modules / ~755 KB
                // on non-Heartbeat routes) + parallel snapshot prefetch on direct Heartbeat visits.
                <script>"
                    window.__hbEnsureLoaded = function() {
                        if (typeof window.initHeartbeat === 'function') return Promise.resolve();
                        if (!window.__hbModulePromise) {
                            window.__hbModulePromise = import('/js/heartbeat.js').catch(function(err) {
                                window.__hbModulePromise = null;
                                throw err;
                            });
                        }
                        return window.__hbModulePromise;
                    };
                    window.__hbWhenLoaded = function(cb) {
                        window.__hbEnsureLoaded().then(function() { cb(true); }, function() { cb(false); });
                    };
                    if (location.pathname === '/observatory/heartbeat' || location.pathname === '/observatory/heartbeat/') {
                        window.__hbEnsureLoaded().catch(function() {});
                        var __hbCtrl = typeof AbortController === 'function' ? new AbortController() : null;
                        var __hbP = fetch('/api/stats/heartbeat/snapshot', __hbCtrl ? { signal: __hbCtrl.signal } : undefined);
                        __hbP.catch(function() {});
                        window.__hbEarlySnapshot = {
                            ts: Date.now(),
                            promise: __hbP,
                            abort: __hbCtrl ? function() { __hbCtrl.abort(); } : null
                        };
                    }
                "</script>

                // Service Worker registration (PWA) with update detection
                <script>"
                    if ('serviceWorker' in navigator) {
                        navigator.serviceWorker.register('/sw.js').then(function(reg) {
                            reg.addEventListener('updatefound', function() {
                                var newSW = reg.installing;
                                if (!newSW) return;
                                newSW.addEventListener('statechange', function() {
                                    if (newSW.state === 'installed' && navigator.serviceWorker.controller) {
                                        var banner = document.createElement('div');
                                        banner.id = 'sw-update-banner';
                                        banner.style.cssText = 'position:fixed;bottom:24px;right:24px;z-index:99999;background:#0d2137;border:1px solid rgba(247,147,26,0.4);border-radius:12px;padding:12px 18px;display:flex;align-items:center;gap:12px;box-shadow:0 8px 32px rgba(0,0,0,0.4);font-family:Inter,system-ui,sans-serif';
                                        banner.innerHTML = '<span style=\"color:rgba(255,255,255,0.7);font-size:13px\">Update available</span><button style=\"background:#f7931a;color:#0a1a2e;border:none;padding:6px 14px;border-radius:8px;font-size:12px;font-weight:600;cursor:pointer\">Refresh</button>';
                                        banner.querySelector('button').addEventListener('click', function() {
                                            newSW.postMessage('SKIP_WAITING');
                                            banner.remove();
                                        });
                                        document.body.appendChild(banner);
                                    }
                                });
                            });
                        });
                        navigator.serviceWorker.addEventListener('controllerchange', function() {
                            window.location.reload();
                        });
                    }
                "</script>

                // Analytics
                <script async src="https://www.poeticmetric.com/pm.js"></script>

                <HydrationScripts options/>
                <MetaTags/>
                <link rel="stylesheet" id="leptos" href="/pkg/we_hodl_btc.css"/>
            </head>
            <body class="bg-[#123c64]">
                <App/>
            </body>
        </html>
    }
}

/// Root application component. Provides meta context and renders the router
/// with NavBar, page routes, and Footer.
#[component]
pub fn App() -> impl IntoView {
    provide_meta_context();

    view! {
        <Title text="We Hodl BTC - The Bitcoin Observatory & Self-Custody Guides"/>

        <Router>
            // min-h-screen, not a fixed height: guide pages are long and a fixed-height flex
            // container squashes them. The banner sits above the navbar to lead every page.
            <div class="flex flex-col min-h-screen">
                <AdvisoryBanner/>
                <NavBar/>
                <main class="flex-1">
                    <Routes fallback=|| {
                        set_not_found_status();
                        view! {
                            <Title text="Page Not Found | We Hodl BTC"/>
                            <Meta name="description" content="The requested page could not be found on We Hodl BTC."/>
                            <Meta name="robots" content="noindex"/>
                            <div class="flex flex-col items-center justify-center min-h-[60vh] px-6 opacity-0 animate-fadeinone">
                                <div class="text-[4rem] lg:text-[5rem] font-title text-white/10 font-bold mb-4">"404"</div>
                                <h1 class="text-xl lg:text-2xl text-white font-semibold mb-2">"Page not found"</h1>
                                <p class="text-sm text-white/50 mb-8 text-center max-w-sm">"The page you're looking for doesn't exist or has been moved."</p>
                                <a href="/" class="inline-flex items-center gap-2 px-5 py-2.5 bg-[#f7931a] text-white text-sm font-medium rounded-xl hover:bg-[#f4a949] hover:scale-[1.02] active:scale-[0.98] transition-all duration-200">
                                    "Go Home"
                                    <svg class="w-4 h-4" fill="none" stroke="currentColor" viewBox="0 0 24 24">
                                        <path stroke-linecap="round" stroke-linejoin="round" stroke-width="2" d="M9 5l7 7-7 7"/>
                                    </svg>
                                </a>
                            </div>
                        }
                    }>
                        <Route path=path!("/") view=HomePage/>
                        <Route path=path!("/guides") view=GuideSelector/>
                        <Route path=path!("/guides/:level") view=GuideLevelSelector/>
                        <Route path=path!("/guides/:level/:segment") view=GuideTwoSegment/>
                        <Route path=path!("/guides/:level/:platform/:wallet") view=GuideWalletPage/>
                        // Observatory: parent route wraps all sub-pages with shared shell
                        <ParentRoute path=path!("/observatory") view=ObservatoryPage>
                            <Route path=path!("/") view=ObservatoryOverview/>
                            <Route path=path!("/charts/network") view=NetworkChartsPage/>
                            <Route path=path!("/charts/fees") view=FeeChartsPage/>
                            <Route path=path!("/charts/mining") view=MiningChartsPage/>
                            <Route path=path!("/charts/embedded") view=EmbeddedChartsPage/>
                            <Route path=path!("/charts/post-quantum") view=PostQuantumChartsPage/>
                            <Route path=path!("/chart/:slug") view=SingleChartPage/>
                            <Route path=path!("/horizon") view=SignalingPage/>
                            <Route path=path!("/logbook") view=StatsSummaryPage/>
                            <Route path=path!("/almanac") view=OnThisDayPage/>
                            <Route path=path!("/archives") view=HallOfFamePage/>
                            <Route path=path!("/heartbeat") view=HeartbeatPage/>
                            <Route path=path!("/tx/:txid") view=RedirectTxAnatomy/>
                            <Route path=path!("/lookout") view=WhaleWatchPage/>
                            // 301 redirects from the pre-rename URLs. Each old
                            // path renders a small "redirecting" view that
                            // sets the SSR response to 301 + Location header
                            // AND kicks off a client-side navigate for the
                            // rare case where someone reaches an old URL via
                            // an in-app SPA link (all internal links have
                            // been updated to the new paths, so the
                            // client-side case is belt-and-suspenders only).
                            <Route path=path!("/charts") view=|| redirect_permanent("/observatory/charts/network")/>
                            <Route path=path!("/signaling") view=|| redirect_permanent("/observatory/horizon")/>
                            <Route path=path!("/stats") view=|| redirect_permanent("/observatory/logbook")/>
                            <Route path=path!("/on-this-day") view=|| redirect_permanent("/observatory/almanac")/>
                            <Route path=path!("/hall-of-fame") view=|| redirect_permanent("/observatory/archives")/>
                            <Route path=path!("/whale-watch") view=|| redirect_permanent("/observatory/lookout")/>
                            <Route path=path!("/learn") view=LearnIndexPage/>
                            <Route path=path!("/learn/post-quantum") view=PostQuantumLearnPage/>
                            <Route path=path!("/learn/protocols") view=ProtocolGuidePage/>
                            <Route path=path!("/learn/methodology") view=MethodologyPage/>
                            <Route path=path!("/*any") view=|| {
                                set_not_found_status();
                                view! {
                                    <Title text="Page Not Found | The Bitcoin Observatory | We Hodl BTC"/>
                                    <Meta name="description" content="This Bitcoin Observatory page could not be found."/>
                                    <Meta name="robots" content="noindex"/>
                                    <div class="flex flex-col items-center justify-center min-h-[40vh] px-6">
                                        <div class="text-[4rem] font-title text-white/10 font-bold mb-4">"404"</div>
                                        <h1 class="text-xl text-white font-semibold mb-2">"Page not found"</h1>
                                        <p class="text-sm text-white/50 mb-8">"This observatory page doesn\u{2019}t exist."</p>
                                        <a href="/observatory" class="px-5 py-2.5 bg-[#f7931a] text-white text-sm font-medium rounded-xl hover:bg-[#f4a949] transition-all">"Back to Observatory"</a>
                                    </div>
                                }
                            }/>
                        </ParentRoute>
                        // Other routes
                        <Route path=path!("/blog") view=BlogPage/>
                        <Route path=path!("/faq") view=FaqPage/>
                        <Route path=path!("/about") view=AboutPage/>
                        <Route path=path!("/coldcard-migration") view=ColdcardAdvisoryPage/>
                    </Routes>
                </main>
                <Footer/>
            </div>
        </Router>
    }
}

/// Set HTTP 404 Not Found on the SSR response so missing URLs are real 404s
/// rather than soft 404s carrying HTTP 200 OK. No-op during WASM hydration.
pub fn set_not_found_status() {
    #[cfg(feature = "ssr")]
    {
        if let Some(response) = use_context::<leptos_axum::ResponseOptions>() {
            response.set_status(axum::http::StatusCode::NOT_FOUND);
        }
    }
}

/// Issue a permanent (301) redirect to `target`. Used as the view function
/// for old URL paths that were renamed. On SSR this sets the HTTP response
/// status to 301 and the Location header so browsers and crawlers treat
/// the rename as permanent (preserves SEO equity and search-index
/// canonical tracking). On client-side SPA navigation it additionally
/// pushes the new path through the router: normally unreachable since
/// every internal link was updated, but cheap belt-and-suspenders.
fn redirect_permanent(target: &'static str) -> impl IntoView {
    #[cfg(feature = "ssr")]
    {
        if let Some(response) = use_context::<leptos_axum::ResponseOptions>() {
            response.set_status(axum::http::StatusCode::MOVED_PERMANENTLY);
            response.insert_header(
                axum::http::header::LOCATION,
                axum::http::HeaderValue::from_static(target),
            );
        }
    }
    let navigate = leptos_router::hooks::use_navigate();
    Effect::new(move |_| {
        navigate(target, Default::default());
    });
    view! {
        <div
            class="flex items-center justify-center min-h-[40vh] text-white/60"
            role="status"
            aria-live="polite"
        >
            <p>"Redirecting\u{2026}"</p>
        </div>
    }
}

/// Clean shareable Transaction Anatomy link (`/observatory/tx/:txid`).
///
/// Validates the path parameter (`8..=64` ASCII hex chars) and issues a 307
/// Temporary Redirect to `/observatory/heartbeat?tx=<txid>&anatomy=1` (307
/// rather than 301 so a future standalone `/observatory/tx/:txid` page can
/// take over without cached browser redirects). Invalid txids return 404.
#[component]
fn RedirectTxAnatomy() -> impl IntoView {
    let params = leptos_router::hooks::use_params_map();
    let raw = params.read_untracked().get("txid").unwrap_or_default();
    let clean = crate::stats::heartbeat_client::normalize_tx_route_param(&raw);

    #[cfg(feature = "ssr")]
    if let Some(response) = use_context::<leptos_axum::ResponseOptions>() {
        if let Some(ref txid) = clean {
            let dest = format!("/observatory/heartbeat?tx={txid}&anatomy=1");
            if let Ok(val) = axum::http::HeaderValue::from_str(&dest) {
                response.set_status(axum::http::StatusCode::TEMPORARY_REDIRECT);
                response.insert_header(axum::http::header::LOCATION, val);
            }
        } else {
            response.set_status(axum::http::StatusCode::NOT_FOUND);
        }
    }

    if let Some(txid) = clean {
        let dest = format!("/observatory/heartbeat?tx={txid}&anatomy=1");
        let navigate = leptos_router::hooks::use_navigate();
        Effect::new(move |_| {
            navigate(
                &dest,
                leptos_router::NavigateOptions {
                    replace: true,
                    ..Default::default()
                },
            );
        });
        view! {
            <div
                class="flex items-center justify-center min-h-[40vh] text-white/60"
                role="status"
                aria-live="polite"
            >
                <p>"Opening Transaction Anatomy\u{2026}"</p>
            </div>
        }
        .into_any()
    } else {
        view! {
            <Title text="Invalid Transaction ID | We Hodl BTC"/>
            <Meta name="description" content="The requested Bitcoin transaction ID is not valid. Expected an 8 to 64 character hexadecimal TXID."/>
            <Meta name="robots" content="noindex"/>
            <div class="flex flex-col items-center justify-center min-h-[40vh] px-6 text-center">
                <div class="text-[4rem] font-title text-white/10 font-bold mb-4">"404"</div>
                <h1 class="text-xl text-white font-semibold mb-2">"Invalid transaction ID"</h1>
                <p class="text-sm text-white/50 mb-8">"Expected an 8 to 64 character hexadecimal Bitcoin TXID."</p>
                <a href="/observatory/heartbeat" class="px-5 py-2.5 bg-[#f7931a] text-white text-sm font-medium rounded-xl hover:bg-[#f4a949] transition-all">"Open Heartbeat"</a>
            </div>
        }
        .into_any()
    }
}
