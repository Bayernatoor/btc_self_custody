//! The Bitcoin Observatory - live blockchain analytics dashboard.
//!
//! This is the parent module for all observatory pages. `ObservatoryPage` is the
//! parent route component that provides shared state (range, overlays, live stats,
//! chart cache) via Leptos context and renders a common shell (hero banner,
//! navigation tabs, overlay panel, block detail modal) around child pages via `Outlet`.
//!
//! Routes:
//!   /observatory                     -> Readings (live network instruments)
//!   /observatory/heartbeat           -> Heartbeat (live EKG animation)
//!   /observatory/lookout             -> The Lookout (notable tx watcher)
//!   /observatory/signaling           -> BIP signaling tracker (version bits + coinbase)
//!   /observatory/logbook             -> The Logbook (network observations by range)
//!   /observatory/almanac             -> Almanac (date-based historical lookup)
//!   /observatory/archives            -> The Archives (curated notable events)
//!   /observatory/charts/network      -> Network charts (blocks, adoption, tx metrics)
//!   /observatory/charts/fees         -> Fee charts (total fees, subsidy breakdown)
//!   /observatory/charts/mining       -> Mining charts (difficulty, pool distribution)
//!   /observatory/charts/embedded     -> Embedded data charts (OP_RETURN, inscriptions)
//!   /observatory/charts/post-quantum -> Post-quantum exposure (which outputs publish a key)
//!   /observatory/learn/post-quantum  -> Post-quantum & SHRINCS interactive guide
//!   /observatory/learn/protocols     -> Protocol guide
//!
//! Legacy paths with 301 redirects (declared in `src/app.rs`):
//!   /observatory/stats         -> /observatory/logbook
//!   /observatory/on-this-day   -> /observatory/almanac
//!   /observatory/hall-of-fame  -> /observatory/archives
//!   /observatory/whale-watch   -> /observatory/lookout

pub mod components;
pub mod helpers;
pub mod learn;
pub mod metric_tips;
pub mod shared;

mod embedded;
mod fees;
mod hall_of_fame;
mod heartbeat;
mod mining;
mod network;
mod on_this_day;
mod overview;
mod package_inspector;
mod post_quantum;
mod signaling;
pub(crate) mod single_chart;
mod stats;
mod whale_watch;

pub use embedded::EmbeddedChartsPage;
pub use fees::FeeChartsPage;
pub use hall_of_fame::HallOfFamePage;
pub use heartbeat::HeartbeatPage;
pub use mining::MiningChartsPage;
pub use network::NetworkChartsPage;
pub use on_this_day::OnThisDayPage;
pub use overview::ObservatoryOverview;
pub use post_quantum::PostQuantumChartsPage;
pub use signaling::SignalingPage;
pub use single_chart::SingleChartPage;
pub use stats::StatsSummaryPage;
pub use whale_watch::WhaleWatchPage;

use leptos::portal::Portal;
use leptos::prelude::*;

use shared::*;

// ---------------------------------------------------------------------------
// Parent route view: always renders Outlet unconditionally so ParentRoute
// child navigation works. Shared state is provided via context here.
// ---------------------------------------------------------------------------

/// Parent route component for the observatory. Provides `ObservatoryState`,
/// `LiveContext`, and `ObservatoryPackageModal` via context, renders the hero
/// banner (dashboard only), navigation tabs, overlay panel, block detail modal,
/// shared mempool package tree inspector modal, and the child page via `Outlet`.
#[component]
pub fn ObservatoryPage() -> impl IntoView {
    let _state = provide_observatory_state();
    let pkg_modal = package_inspector::ObservatoryPackageModal::new();
    provide_context(pkg_modal);

    let location = leptos_router::hooks::use_location();
    let navigate = StoredValue::new_local(leptos_router::hooks::use_navigate());

    // Close the shared Package Tree Inspector cleanly on route transitions.
    let last_pathname = StoredValue::new_local(String::new());
    Effect::new(move |_| {
        let path = location.pathname.get();
        let changed =
            last_pathname.with_value(|prev| !prev.is_empty() && *prev != path);
        last_pathname.set_value(path);
        if changed && pkg_modal.open.get_untracked() {
            pkg_modal.open.set(false);
        }
    });

    // Global bridge for Transaction Anatomy's "Inspect Tree ->" button across
    // every Observatory page (Lookout, Logbook, Readings, Heartbeat, etc.).
    // Replaces TX Anatomy in-place with the interactive Package Tree modal
    // using the TxLineage JSON already fetched by TX Anatomy (zero extra RPCs).
    #[cfg(feature = "hydrate")]
    let open_pkg_cb_store = {
        use wasm_bindgen::JsCast;
        let cb =
            wasm_bindgen::closure::Closure::<dyn FnMut(String, String)>::new(
                move |txid: String, lineage_json: String| {
                    let trimmed = txid.trim().to_string();
                    if trimmed.is_empty() || lineage_json.trim().is_empty() {
                        return;
                    }
                    if let Ok(lin) = serde_json::from_str::<
                        crate::stats::lineage::TxLineage,
                    >(&lineage_json)
                    {
                        pkg_modal.open_with(trimmed, lin);
                    }
                },
            );
        if let Some(win) = leptos::web_sys::window() {
            let _ = leptos::web_sys::js_sys::Reflect::set(
                &win,
                &wasm_bindgen::JsValue::from_str("__obsOpenPackageTree"),
                cb.as_ref().unchecked_ref(),
            );
        }
        StoredValue::new_local(Some(cb))
    };

    on_cleanup(move || {
        #[cfg(feature = "hydrate")]
        {
            if let Some(win) = leptos::web_sys::window() {
                let _ = leptos::web_sys::js_sys::Reflect::delete_property(
                    &win,
                    &wasm_bindgen::JsValue::from_str("__obsOpenPackageTree"),
                );
            }
            let _ = open_pkg_cb_store.try_update_value(|v| v.take());
        }
    });
    let on_dashboard =
        Signal::derive(move || location.pathname.get() == "/observatory");
    // The single-chart view is meant to be dominated by the chart, so it drops
    // the section nav and takes the full width. The nav is still one click
    // away: the breadcrumb goes back to the chart's page, and the chart
    // drawer on the left edge reaches every registered chart directly.
    let solo_chart = Signal::derive(move || {
        location.pathname.get().starts_with("/observatory/chart/")
    });
    let on_heartbeat = Signal::derive(move || {
        location.pathname.get() == "/observatory/heartbeat"
    });
    // `ChartDrawer` (w-5 sliver on phones) is only mounted on `/observatory/charts*`
    // and `/observatory/chart/*`. Non-chart pages (Readings, Lookout, Heartbeat,
    // etc.) use symmetric horizontal padding on mobile.
    let on_chart_section = Signal::derive(move || {
        let p = location.pathname.get();
        p == "/observatory/charts" || p.starts_with("/observatory/charts/")
    });

    view! {
        // Title and meta description are set per sub-page for SEO
        // **No fade on this shell, deliberately.** Every other page on the
        // site opens with `opacity-0 animate-fadeinone`, a one second fade.
        // This is a data page: the reader came for a number and the chart is
        // already the slow part, so a second of deliberate invisibility on top
        // of the fetch is cost with no benefit. Content paints as soon as it
        // exists.
        //
        // Removing it also removes the stacking context that a forwards-filled
        // opacity animation leaves behind for good, which is what confined the
        // chart drawer and the block modal and forced both into a `Portal`.
        // Those portals stay: they are correct on their own terms and nothing
        // about this change requires unpicking them.
        // Full-bleed sticky Observatory Mode Top Bar (replaces the global site
        // navbar on all /observatory/* routes).
        <ObservatoryNav/>
        <section
            class=move || if solo_chart.get() {
                // Full symmetric width on phones (ChartDrawer tab hides `< sm`
                // on single-chart routes where the breadcrumb switcher and
                // Prev/Next handle chart navigation); reserve left gutter from
                // `sm` up for the fixed `left-0` CHARTS drawer tab, and right
                // gutter from `xl` up for the symmetric KEY FACTS pull-tab.
                "max-w-none mx-auto px-2.5 sm:pl-11 sm:pr-4 lg:pl-12 lg:pr-5 xl:pr-12 pt-2 sm:pt-2.5 pb-10"
            } else if on_chart_section.get() {
                "max-w-[1750px] mx-auto pl-7 pr-3 sm:pl-11 sm:pr-4 lg:pl-11 lg:pr-8 xl:pl-12 pt-3 xl:pt-4 pb-20 xl:pb-24"
            } else if on_heartbeat.get() {
                "hb-obs-section max-w-[1750px] mx-auto px-2.5 sm:px-3.5 lg:px-4 pt-2 sm:pt-2.5 pb-12 sm:pb-16"
            } else {
                "max-w-[1750px] mx-auto px-3 sm:px-4 lg:px-8 pt-3.5 xl:pt-5 pb-12 xl:pb-20"
            }
        >
            // Split dome hero branding: only on Readings (/observatory)
            <Show when=move || on_dashboard.get()>
                <div class="grid grid-cols-1 lg:grid-cols-[1.25fr_0.95fr] lg:min-h-[9.5rem] xl:min-h-[11.5rem] 2xl:min-h-[13rem] bg-[#0d2137] border border-white/10 rounded-2xl overflow-hidden mb-4 sm:mb-5">
                    <div class="order-last lg:order-first -mt-5 lg:mt-0 px-4 pb-4 pt-0 sm:px-7 sm:pb-6 lg:px-7 lg:py-4 xl:px-9 xl:py-5 flex flex-col justify-center gap-1.5 sm:gap-2 relative z-10">
                        <h1 class="text-[26px] sm:text-3xl lg:text-[2rem] xl:text-[2.25rem] 2xl:text-[2.5rem] font-title font-semibold tracking-wide text-white leading-[1.1]">
                            "The Bitcoin Observatory"
                        </h1>
                        <p class="text-[13px] sm:text-sm xl:text-[15px] text-white/75 leading-relaxed text-pretty">
                            "Live network telemetry, historical records, and interactive charts from my own node."
                        </p>
                        <div class="flex flex-wrap items-center gap-2 sm:gap-2.5 pt-1">
                            <a
                                href="/observatory/heartbeat"
                                class="inline-flex items-center gap-1.5 px-3 sm:px-3.5 py-1.5 rounded-lg bg-white/[0.06] hover:bg-[#f7931a]/15 border border-white/15 hover:border-[#f7931a]/55 text-xs font-medium text-white/90 hover:text-[#f7931a] focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 transition-colors whitespace-nowrap"
                            >
                                <span class="sm:hidden">"Heartbeat \u{2192}"</span>
                                <span class="hidden sm:inline">"Live Mempool Heartbeat \u{2192}"</span>
                            </a>
                            <a
                                href="/observatory/charts/network"
                                class="inline-flex items-center gap-1.5 px-3 sm:px-3.5 py-1.5 rounded-lg bg-white/[0.06] hover:bg-[#f7931a]/15 border border-white/15 hover:border-[#f7931a]/55 text-xs font-medium text-white/90 hover:text-[#f7931a] focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 transition-colors whitespace-nowrap"
                            >
                                <span class="sm:hidden">{format!("{} Charts \u{2192}", crate::stats::charts::registry::CHARTS.len())}</span>
                                <span class="hidden sm:inline">{format!("Explore {} Charts \u{2192}", crate::stats::charts::registry::CHARTS.len())}</span>
                            </a>
                            <a
                                href="/observatory/almanac"
                                class="inline-flex items-center gap-1.5 px-3 sm:px-3.5 py-1.5 rounded-lg bg-white/[0.06] hover:bg-[#f7931a]/15 border border-white/15 hover:border-[#f7931a]/55 text-xs font-medium text-white/90 hover:text-[#f7931a] focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 transition-colors whitespace-nowrap"
                            >
                                <span class="sm:hidden">"Almanac \u{2192}"</span>
                                <span class="hidden sm:inline">"Today in the Almanac \u{2192}"</span>
                            </a>
                        </div>
                    </div>
                    <div class="order-first lg:order-last relative h-[126px] sm:h-[160px] lg:h-auto bg-[#091526] overflow-hidden">
                        <picture>
                            <source srcset="/img/observatory_hero.webp" type="image/webp"/>
                            <img
                                src="/img/observatory_hero.png"
                                alt="The Bitcoin Observatory dome"
                                width="1408"
                                height="768"
                                fetchpriority="high"
                                decoding="async"
                                class="absolute inset-0 w-full h-full object-cover object-[center_45%]"
                            />
                        </picture>
                        <div
                            class="hidden lg:block absolute inset-0 pointer-events-none"
                            style="background: linear-gradient(90deg, #0d2137 0%, rgba(13,33,55,0.58) 20%, rgba(13,33,55,0) 48%)"
                        ></div>
                        <div
                            class="lg:hidden absolute inset-0 pointer-events-none"
                            style="background: linear-gradient(180deg, rgba(13,33,55,0.06) 0%, rgba(13,33,55,0.48) 62%, #0d2137 100%)"
                        ></div>
                    </div>
                </div>
            </Show>
            <components::NodeStatusBanner/>
            <ChartSettingsPanel/>
            <leptos_router::components::Outlet/>
            <BlockDetailModal/>
            <Portal>
                <div id="observatory-pkg-portal-root">
                    <package_inspector::PackageTreeInspectorModal
                        open=pkg_modal.open.read_only()
                        set_open=pkg_modal.open.write_only()
                        target=pkg_modal.target.read_only()
                        pinned_heartbeat_txid=pkg_modal.pinned_heartbeat_txid.read_only()
                        on_jump_tx=Callback::new(move |target_txid: String| {
                            pkg_modal.open.set(false);
                            if let Some(cb) = pkg_modal.heartbeat_pin_cb.get_untracked() {
                                cb.run(target_txid);
                            } else {
                                let dest = format!("/observatory/heartbeat?tx={target_txid}");
                                let _ = navigate.try_with_value(|nav| {
                                    nav(&dest, Default::default());
                                });
                            }
                        })
                    />
                </div>
            </Portal>
        </section>
    }
}
