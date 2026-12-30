//! Shared state, components, and chart memo macro for the Observatory.
//!
//! This module re-exports from submodules and contains the remaining components
//! (ChartSettingsPanel, ObservatoryNav, BlockDetailModal, ChartPageSkeleton,
//! ChartPageLayout) plus the `chart_memo!` macro.

// Submodules
mod drawer;
mod jump_bar;
mod range;
mod state;
mod url_sync;

// Re-export everything so `use super::shared::*` continues to work
pub use drawer::*;
pub use jump_bar::*;
pub use range::*;
pub use state::*;
#[cfg(feature = "hydrate")]
pub use url_sync::build_chart_page_url;

use leptos::html::Div;
use leptos::portal::Portal;
use leptos::prelude::*;
use leptos_router::hooks::use_location;
use leptos_use::on_click_outside;

// ---------------------------------------------------------------------------
// Chart memo macro: pure derivation, no timing issues
// ---------------------------------------------------------------------------

/// Build a chart option as a derived Signal with parent-level caching.
/// On first compute, stores the result in ObservatoryState::chart_cache.
/// On subsequent evaluations (e.g. returning to a tab), returns the cached
/// value instantly.
///
/// Nothing clears this cache. It is not invalidated when the range or overlays
/// change: both are part of the key, so a change simply misses. The only
/// removal is the size trim below. An earlier version of this comment claimed
/// an Effect cleared it on range change, which is the sort of claim that stops
/// the next reader from noticing that the key was incomplete.
#[macro_export]
macro_rules! chart_memo {
    // With an extra cache-key fragment, for a chart whose daily builder reads
    // something beyond the dashboard rows.
    //
    // **Not optional sugar.** The cache is keyed by call site, range and a
    // fingerprint of the dashboard rows, and the cached-base path below
    // returns the stored string *without evaluating the builder closure*. So
    // a second input is invisible to the key and, worse, stops being a
    // tracked dependency the moment a base hit occurs.
    //
    // Difficulty Adjustment is the case. `state.retargets` is derived from
    // the resolved days, so it cannot start fetching until they land, and a
    // resource keeps its previous value while refetching. Switching from a
    // per-block range, where it resolves to an empty list, to any daily
    // range therefore builds the chart from the new days and the old empty
    // list, which yields the honest-looking "No difficulty adjustment in
    // this range". That is non-null, so it is cached under the new key and
    // re-served for the rest of the session even after the real rows arrive.
    // Found by review on 2026-09-16.
    ($data:expr, $range:expr, $overlays:expr, $extra_key:expr,
     |$blocks:ident| $per_block:expr, |$days:ident| $daily:expr) => {
        $crate::chart_memo!(@build $data, $range, $overlays, $extra_key,
            |$blocks| $per_block, |$days| $daily)
    };
    ($data:expr, $range:expr, $overlays:expr, |$blocks:ident| $per_block:expr, |$days:ident| $daily:expr) => {
        $crate::chart_memo!(@build $data, $range, $overlays, String::new(),
            |$blocks| $per_block, |$days| $daily)
    };
    (@build $data:expr, $range:expr, $overlays:expr, $extra_key:expr, |$blocks:ident| $per_block:expr, |$days:ident| $daily:expr) => {{
        use $crate::routes::observatory::shared::DashboardData;
        // Generate a unique cache key from the macro call site
        let cache_key =
            concat!(file!(), ":", line!(), ":", column!()).to_string();
        let state = leptos::prelude::expect_context::<
            $crate::routes::observatory::shared::ObservatoryState,
        >();
        let cache = state.chart_cache.clone();
        let data_loading = state.data_loading;
        leptos::prelude::Signal::derive(move || {
            // While the resource is refetching for a new range, dashboard_data
            // still holds the previous range's payload. Computing here would
            // serialize a chart from stale rows under the new range key,
            // wasted because the skeleton covers it and the next eval
            // overwrites it once fresh data arrives. Returning empty also
            // leaves the existing canvas alone (Chart Effect skips empty).
            if data_loading.get() {
                return String::new();
            }
            let r = $range.get();
            let flags = $overlays.get();
            // MUST read data to track it as reactive dependency, otherwise
            // the derive won't re-run when new data arrives after range change.
            let data_opt = $data.get().and_then(|(_, r)| r.ok());
            // Data fingerprint, so a cached chart is never served for a
            // different payload. Row count ALONE is not enough: two windows of
            // the same range have the same length, so switching away from a
            // range and back after the tip advanced hit a stale entry and
            // re-served the older chart. Include the first and last identity
            // (height per-block, date daily) so the window itself is keyed.
            let data_fp = data_opt
                .as_ref()
                .map(|d| match d {
                    DashboardData::PerBlock(ref b) => format!(
                        "b{}:{}:{}",
                        b.len(),
                        b.first().map(|x| x.height).unwrap_or(0),
                        b.last().map(|x| x.height).unwrap_or(0),
                    ),
                    DashboardData::Daily(ref d) => format!(
                        "d{}:{}:{}",
                        d.len(),
                        d.first().map(|x| x.date.as_str()).unwrap_or(""),
                        d.last().map(|x| x.date.as_str()).unwrap_or(""),
                    ),
                })
                .unwrap_or_default();

            // Two-level cache: base chart (expensive) keyed without overlays,
            // final result (with overlays) keyed with full overlay flags.
            let base_key =
                format!("{}:{}:{}:{}", cache_key, r, data_fp, $extra_key);
            let full_key = format!("{}:{}", base_key, flags.cache_key());

            // Check full cache (base + overlays)
            if let Ok(c) = cache.lock() {
                if let Some((_, cached)) = c.get(&full_key) {
                    return cached.clone();
                }
            }

            // Try to reuse cached base chart (avoids recomputing on overlay toggle)
            let base_json = if let Ok(c) = cache.lock() {
                c.get(&base_key).map(|(_, v)| v.clone())
            } else {
                None
            };

            let (base, is_daily) = if let Some(ref cached_base) = base_json {
                // Determine is_daily from data without recomputing chart
                let daily = data_opt
                    .as_ref()
                    .map(|d| matches!(d, DashboardData::Daily(_)))
                    .unwrap_or(false);
                (cached_base.clone(), daily)
            } else {
                // Compute base chart from scratch
                let computed = data_opt
                    .map(|data| {
                        let (value, daily) = match data {
                            DashboardData::PerBlock(ref $blocks) => {
                                ($per_block, false)
                            }
                            DashboardData::Daily(ref $days) => ($daily, true),
                        };
                        if value.is_null() {
                            (String::new(), daily)
                        } else {
                            (serde_json::to_string(&value).unwrap_or_default(), daily)
                        }
                    })
                    .unwrap_or_default();
                // Cache the base chart
                if !computed.0.is_empty() {
                    if let Ok(mut c) = cache.lock() {
                        let seq = $crate::routes::observatory::shared::CHART_CACHE_SEQ
                            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        c.insert(base_key, (seq, computed.0.clone()));
                    }
                }
                computed
            };

            if base.is_empty() {
                return base;
            }

            // Apply overlays on top of base chart
            let result = if let Ok(mut value) = serde_json::from_str::<serde_json::Value>(&base) {
                $crate::stats::charts::apply_overlays(&mut value, &flags, is_daily);
                // After the overlays, because the right axis this rescales
                // does not exist until price or chain size has added it, and
                // because both scales are refused or allowed per chart by
                // inspecting the built option. That is what lets two global
                // switches cover charts of every shape without any of these
                // call sites declaring anything.
                $crate::stats::charts::apply_scales(&mut value, &flags);
                serde_json::to_string(&value).unwrap_or_default()
            } else {
                base
            };

            if !result.is_empty() {
                if let Ok(mut c) = cache.lock() {
                    // LRU-style eviction: keep 150 newest, remove oldest 50+
                    if c.len() > 200 {
                        let mut by_seq: Vec<(String, u64)> = c
                            .iter()
                            .map(|(k, (seq, _))| (k.clone(), *seq))
                            .collect();
                        by_seq.sort_unstable_by_key(|(_, seq)| *seq);
                        let to_remove = by_seq.len().saturating_sub(150);
                        for (key, _) in by_seq.into_iter().take(to_remove) {
                            c.remove(&key);
                        }
                    }
                    let seq = $crate::routes::observatory::shared::CHART_CACHE_SEQ
                        .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    c.insert(full_key, (seq, result.clone()));
                }
            }
            result
        })
    }};
}

// ---------------------------------------------------------------------------
// Reusable components (kept in shared.rs as they're small and tightly coupled)
// ---------------------------------------------------------------------------

/// Unified chart-settings floating panel. Replaces the earlier split between
/// the bottom-left OverlayPanel and the bottom-right FloatingRangePicker:
/// a single ⚙ button opens a panel with two tabs (Overlays / Range),
/// matching how users actually reach for these controls together.
///
/// Only visible on chart pages: on dashboard/Heartbeat/Lookout/etc. there
/// are no per-chart settings to adjust, so the button would be noise.
/// `class:hidden` keeps the div in the DOM to avoid the SSR/hydrate
/// mismatch that conditional rendering via `<Show>` triggers when
/// `use_location()` is involved.
#[component]
pub fn ChartSettingsPanel() -> impl IntoView {
    let state = expect_context::<ObservatoryState>();
    let location = use_location();
    let hide = Signal::derive(move || {
        let path = location.pathname.get();
        !path.starts_with("/observatory/charts/")
    });

    view! {
        <div style="z-index: 10000" class="fixed right-4 bottom-4" class:hidden=hide>
            <Show
                when=move || state.chart_settings_open.get()
                fallback=move || view! {
                    // Floating settings button styled to match Basecamp's
                    // help FAB: dark background circle with a full-opacity
                    // orange border and a full-opacity orange icon: the
                    // fill is the site's own surface color, not a bright
                    // pop. Same treatment as the left-side drawer so the
                    // two floating affordances read as a matched pair.
                    <button
                        type="button"
                        class="group bg-[#0d2137] border sm:border-[3px] border-[#f7931a]/70 hover:border-[#f4a949] text-[#f7931a]/80 hover:text-[#f4a949] rounded-full p-2.5 sm:p-3 shadow-lg shadow-black/30 cursor-pointer transition-all hover:scale-105 animate-fadeinone"
                        aria-label="Open chart settings"
                        on:click=move |_| state.set_chart_settings_open.set(true)
                    >
                        // Sliders/settings icon.
                        <svg class="w-5 h-5 sm:w-7 sm:h-7" fill="none" stroke="currentColor" viewBox="0 0 24 24" stroke-width="2">
                            <path stroke-linecap="round" stroke-linejoin="round" d="M6 13.5V3.75m0 9.75a1.5 1.5 0 0 1 0 3m0-3a1.5 1.5 0 0 0 0 3m0 3.75V16.5m12-3V3.75m0 9.75a1.5 1.5 0 0 1 0 3m0-3a1.5 1.5 0 0 0 0 3m0 3.75V16.5m-6-9V3.75m0 3.75a1.5 1.5 0 0 1 0 3m0-3a1.5 1.5 0 0 0 0 3m0 9.75V10.5"/>
                        </svg>
                        <span class="absolute right-full mr-2 top-1/2 -translate-y-1/2 bg-[#0d2137] border border-white/10 text-white/60 text-xs px-2.5 py-1 rounded-lg whitespace-nowrap opacity-0 group-hover:opacity-100 transition-opacity pointer-events-none">"Settings"</span>
                    </button>
                }
            >
                <div class="bg-[#0d2137] border border-white/10 rounded-xl shadow-xl min-w-[260px]">
                    // Header: tabs + close
                    <div class="flex items-center justify-between border-b border-white/5 px-4 pt-3 pb-0">
                        <div class="flex gap-4">
                            // "Axes", not "Range". The tab holds how the data
                            // is sliced and how it is drawn, which are both
                            // axis decisions, and the scale switches were
                            // sitting under Overlays where they drew nothing.
                            <ChartSettingsTabButton
                                tab=ChartSettingsTab::Range
                                label="Axes"
                            />
                            <ChartSettingsTabButton
                                tab=ChartSettingsTab::Overlays
                                label="Overlays"
                            />
                        </div>
                        <button
                            class="text-white/30 hover:text-white/60 cursor-pointer p-0.5 -mt-1"
                            aria-label="Close chart settings"
                            on:click=move |_| state.set_chart_settings_open.set(false)
                        >
                            <svg class="w-4 h-4" fill="none" stroke="currentColor" viewBox="0 0 24 24" stroke-width="2">
                                <path stroke-linecap="round" stroke-linejoin="round" d="M6 18L18 6M6 6l12 12"/>
                            </svg>
                        </button>
                    </div>
                    // Body: active tab's content.
                    <div class="p-4">
                        {move || match state.chart_settings_tab.get() {
                            ChartSettingsTab::Overlays => view! {
                                <OverlaysTabContent/>
                            }.into_any(),
                            ChartSettingsTab::Range => view! {
                                <RangeSelector/>
                                <ScaleSettings/>
                            }.into_any(),
                        }}
                    </div>
                </div>
            </Show>
        </div>
    }
}

/// Both value-axis scales, in the tab that owns how the chart is drawn.
///
/// Lived in the Overlays tab, which was wrong twice over: a scale is not
/// something drawn on top of the chart, and a reader looking for it had no
/// reason to open a tab named after annotations. The second switch appears
/// only once something owns the right axis, since there is otherwise nothing
/// for it to move.
#[component]
fn ScaleSettings() -> impl IntoView {
    use super::metric_tips::{MetricTip, CHART_LOG_SCALE};
    let state = expect_context::<ObservatoryState>();
    view! {
        <div class="border-t border-white/10 pt-3 mt-3">
            <div class="flex items-center gap-1.5 mb-2">
                <p class="text-[0.6rem] uppercase tracking-widest text-white/30">
                    "Scale"
                </p>
                <MetricTip tip=CHART_LOG_SCALE label="Linear vs logarithmic scale"/>
            </div>
            <label class="flex items-center gap-2 cursor-pointer group">
                <input
                    type="checkbox"
                    class="accent-[#f7931a] w-4 h-4 cursor-pointer"
                    prop:checked=move || state.overlay_log_scale.get()
                    on:change=move |_| state.set_overlay_log_scale.update(|v| *v = !*v)
                />
                <span class="text-[0.9rem] text-white/60 group-hover:text-white/80 transition-colors">
                    "Logarithmic axis"
                </span>
            </label>
            <p class="text-[0.7rem] text-white/30 mt-1 ml-6">
                "Applies at any range. Ignored on percentage and stacked charts, where a second scale cannot be read against the bands"
            </p>
            <Show when=move || state.overlay_flags.get().has_right_axis()>
                <label class="flex items-center gap-2 cursor-pointer group mt-2.5">
                    <input
                        type="checkbox"
                        class="accent-[#edc474] w-4 h-4 cursor-pointer"
                        prop:checked=move || state.overlay_right_log_scale.get()
                        on:change=move |_| state.set_overlay_right_log_scale.update(|v| *v = !*v)
                    />
                    <span class="text-[0.9rem] text-white/60 group-hover:text-white/80 transition-colors">
                        "Logarithmic overlay axis"
                    </span>
                </label>
                <p class="text-[0.7rem] text-white/30 mt-1 ml-6">
                    "Scales the right-hand axis on its own, so an overlay spanning several orders of magnitude stays readable without moving the metric beside it"
                </p>
            </Show>
        </div>
    }
}

#[component]
fn ChartSettingsTabButton(
    tab: ChartSettingsTab,
    #[prop(into)] label: &'static str,
) -> impl IntoView {
    let state = expect_context::<ObservatoryState>();
    let active = move || state.chart_settings_tab.get() == tab;
    view! {
        <button
            class=move || {
                if active() {
                    "text-sm font-semibold text-[#f7931a] border-b-2 border-[#f7931a] pb-2 transition-colors cursor-pointer"
                } else {
                    "text-sm font-medium text-white/40 hover:text-white/70 border-b-2 border-transparent pb-2 transition-colors cursor-pointer"
                }
            }
            on:click=move |_| state.set_chart_settings_tab.set(tab)
        >
            {label}
        </button>
    }
}

/// Linear/log switch for the chart pages, sitting next to the range.
///
/// The same flag is also in the settings panel with the annotations, since
/// that is where it belongs conceptually, but a control nobody finds is a
/// control nobody uses: the overlays spent months effectively hidden behind
/// that panel. Both drive one signal, so they cannot disagree.
#[component]
fn ScaleToggle() -> impl IntoView {
    use super::metric_tips::{MetricTip, CHART_LOG_SCALE};
    let state = expect_context::<ObservatoryState>();
    let on = state.overlay_log_scale;
    let set_on = state.set_overlay_log_scale;
    view! {
        <div class="inline-flex items-center gap-2.5">
            <div
                class="inline-flex items-center gap-0.5 bg-[#0a1a2e] rounded-lg p-0.5 sm:p-1 border border-white/15"
                role="group"
                aria-label="Y-axis scale"
            >
                <button
                    type="button"
                    aria-pressed=move || if on.get() { "false" } else { "true" }
                    class=move || if on.get() {
                        "px-2 sm:px-2.5 py-1 text-[11px] sm:text-xs rounded-md font-medium text-white/70 hover:text-white hover:bg-white/5 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 transition-all cursor-pointer"
                    } else {
                        "px-2 sm:px-2.5 py-1 text-[11px] sm:text-xs rounded-md bg-[#f7931a] text-black font-semibold focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 cursor-pointer"
                    }
                    data-tip="Linear value axis (equal vertical steps = equal differences)"
                    on:click=move |_| set_on.set(false)
                >
                    "Linear"
                </button>
                <button
                    type="button"
                    aria-pressed=move || if on.get() { "true" } else { "false" }
                    class=move || if on.get() {
                        "px-2 sm:px-2.5 py-1 text-[11px] sm:text-xs rounded-md bg-[#f7931a] text-black font-semibold focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 cursor-pointer"
                    } else {
                        "px-2 sm:px-2.5 py-1 text-[11px] sm:text-xs rounded-md font-medium text-white/70 hover:text-white hover:bg-white/5 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 transition-all cursor-pointer"
                    }
                    data-tip="Logarithmic value axis (equal vertical steps = equal multiples; positive values only)"
                    on:click=move |_| set_on.set(true)
                >
                    "Log"
                </button>
            </div>
            <MetricTip tip=CHART_LOG_SCALE label="Linear vs logarithmic scale"/>
        </div>
    }
}

#[component]
fn OverlaysTabContent() -> impl IntoView {
    use super::metric_tips::{
        DynamicMetricTip, CHART_OVERLAY_BIPS, CHART_OVERLAY_CHAIN_SIZE,
        CHART_OVERLAY_CORE, CHART_OVERLAY_EVENTS, CHART_OVERLAY_HALVINGS,
        CHART_OVERLAY_PRICE,
    };
    let state = expect_context::<ObservatoryState>();
    let price_tip = Signal::derive(move || {
        if state.price_sparse.get() {
            "Price is sampled every 4 days, so this range is too short to draw it.\n\nChoose a range of at least 4 days to enable the BTC/USD overlay".to_string()
        } else {
            CHART_OVERLAY_PRICE.tip_text()
        }
    });
    view! {
        <div class="space-y-2.5">
            <OverlayCheckbox label="Halvings" color="#f7931a" icon="- -" tip=CHART_OVERLAY_HALVINGS checked=state.overlay_halvings on_toggle=state.set_overlay_halvings/>
            <OverlayCheckbox label="BIP Activations" color="#3b96c8" icon="\u{2026}" tip=CHART_OVERLAY_BIPS checked=state.overlay_bips on_toggle=state.set_overlay_bips/>
            <OverlayCheckbox label="Core Releases" color="#9b6de0" icon="\u{2026}" tip=CHART_OVERLAY_CORE checked=state.overlay_core on_toggle=state.set_overlay_core/>
            <OverlayCheckbox label="Events" color="#d96363" icon="\u{2605}" tip=CHART_OVERLAY_EVENTS checked=state.overlay_events on_toggle=state.set_overlay_events/>
            <div class="flex items-center gap-2">
                <label class="flex items-center gap-2 cursor-pointer group min-w-0">
                    <input
                        type="checkbox"
                        class="accent-[#edc474] w-4 h-4 cursor-pointer disabled:cursor-not-allowed disabled:opacity-40"
                        prop:checked=move || state.overlay_price.get()
                        prop:disabled=move || state.price_sparse.get()
                        on:change=move |_| state.set_overlay_price.update(|v| *v = !*v)
                    />
                    <span
                        class=move || if state.price_sparse.get() {
                            "text-[0.9rem] text-white/35"
                        } else {
                            "text-[0.9rem] text-white/60 group-hover:text-white/80 transition-colors"
                        }
                    >"Price (USD)"</span>
                </label>
                <DynamicMetricTip tip=price_tip label="Price (USD) overlay"/>
                {move || if state.price_loading.get() {
                    view! {
                        <svg class="w-4 h-4 ml-auto animate-spin text-caution-text/60" fill="none" viewBox="0 0 24 24">
                            <circle class="opacity-25" cx="12" cy="12" r="10" stroke="currentColor" stroke-width="4"></circle>
                            <path class="opacity-75" fill="currentColor" d="M4 12a8 8 0 018-8V0C5.373 0 0 5.373 0 12h4zm2 5.291A7.962 7.962 0 014 12H0c0 3.042 1.135 5.824 3 7.938l3-2.647z"></path>
                        </svg>
                    }.into_any()
                } else {
                    view! { <span class="text-sm text-caution-text/70 ml-auto">"$"</span> }.into_any()
                }}
            </div>
            <OverlayCheckbox label="Chain Size" color="#34b37a" icon="GB" tip=CHART_OVERLAY_CHAIN_SIZE checked=state.overlay_chain_size on_toggle=state.set_overlay_chain_size/>
        </div>
    }
}

#[component]
fn OverlayCheckbox(
    #[prop(into)] label: &'static str,
    #[prop(into)] color: &'static str,
    #[prop(into)] icon: &'static str,
    tip: super::metric_tips::MetricTipDef,
    checked: ReadSignal<bool>,
    on_toggle: WriteSignal<bool>,
) -> impl IntoView {
    view! {
        <div class="flex items-center gap-2">
            <label class="flex items-center gap-2 cursor-pointer group min-w-0">
                <input
                    type="checkbox"
                    class="w-4 h-4 cursor-pointer"
                    style=format!("accent-color: {color}")
                    prop:checked=move || checked.get()
                    on:change=move |_| on_toggle.update(|v| *v = !*v)
                />
                <span class="text-[0.9rem] text-white/60 group-hover:text-white/80 transition-colors">{label}</span>
            </label>
            <super::metric_tips::MetricTip tip=tip label=label/>
            <span class="text-sm ml-auto" style=format!("color: {}60", color)>{icon}</span>
        </div>
    }
}

/// Unified Observatory Mode top bar (replaces the global site navbar on all
/// `/observatory/*` routes so the Observatory feels like a cohesive full-width
/// application rather than a nested page-within-a-page).
///
/// Layout:
/// - **Row 1 (56px sticky bar):** Left-aligned `We Hodl BTC` home link + `/`
///   separator + telescope badge & `The Observatory` title + 8 primary section
///   tabs (underline indicator) + right-aligned live node ticker (reading from
///   `ObservatoryState` and `LiveContext`, zero extra fetches) and icon-only
///   site menu button (`☰`) opening the right-anchored site popover. On `<lg`
///   screens, the 8 primary tabs flow cleanly into a left-aligned horizontally
///   scrollable strip directly below the brand row.
/// - **Row 2 (Chart sub-bar):** Left-aligned chart categories (`Network`, `Fees`,
///   `Mining`, `Embedded`, `Post-Quantum`) plus reference links (`Methodology`,
///   `Protocols`), shown only on `/observatory/charts/*` pages.
#[component]
pub fn ObservatoryNav() -> impl IntoView {
    let state = expect_context::<ObservatoryState>();
    let live_ctx = expect_context::<LiveContext>();

    let (site_menu_open, set_site_menu_open) = signal(false);
    let site_menu_ref = NodeRef::<Div>::new();
    let _ =
        on_click_outside(site_menu_ref, move |_| set_site_menu_open.set(false));

    let pages: Vec<(&'static str, &'static str)> = vec![
        ("/observatory", "Readings"),
        ("/observatory/heartbeat", "Heartbeat"),
        // Charts links to the default sub-page (Network); active-state
        // highlighting uses `/observatory/charts` as the prefix so any
        // chart sub-page keeps the tab lit.
        ("/observatory/charts/network", "Charts"),
        ("/observatory/logbook", "Logbook"),
        ("/observatory/almanac", "Almanac"),
        ("/observatory/archives", "The Archives"),
        ("/observatory/lookout", "The Lookout"),
        ("/observatory/horizon", "Horizon"),
    ];

    let charts: Vec<(&'static str, &'static str)> = vec![
        ("/observatory/charts/network", "Network"),
        ("/observatory/charts/fees", "Fees"),
        ("/observatory/charts/mining", "Mining"),
        ("/observatory/charts/embedded", "Embedded"),
        ("/observatory/charts/post-quantum", "Post-Quantum"),
    ];

    let location = use_location();

    // Check if any chart category or solo chart page is active (shows the Row 2 sub-bar).
    let on_charts = Signal::derive({
        let chart_prefixes: Vec<String> =
            charts.iter().map(|(h, _)| h.to_string()).collect();
        move || {
            let path = location.pathname.get();
            chart_prefixes.iter().any(|p| path.starts_with(p))
                || path.starts_with("/observatory/chart/")
        }
    });

    // Live node ticker text (height + next-block fee) from shared ObservatoryState.
    let ticker_height = Signal::derive(move || {
        state
            .cached_live
            .get()
            .map(|l| {
                format!(
                    "#{}",
                    crate::routes::observatory::helpers::format_number(
                        l.blockchain.blocks
                    )
                )
            })
            .unwrap_or_else(|| "Live node".to_string())
    });
    let ticker_fee = Signal::derive(move || {
        state
            .cached_live
            .get()
            .and_then(|l| {
                let r = l.next_block_fee;
                if r <= 0.0 {
                    None
                } else if r >= 100.0 {
                    Some(format!("{r:.0} sat/vB"))
                } else if r >= 1.0 {
                    Some(format!("{r:.1} sat/vB"))
                } else {
                    Some(format!("{r:.2} sat/vB"))
                }
            })
            .unwrap_or_default()
    });
    let ticker_height_pulse = use_value_pulse(ticker_height);
    let ticker_fee_pulse = use_value_pulse(ticker_fee);

    let pages_desktop = pages.clone();
    let pages_mobile = pages;

    view! {
        <header class="sticky top-0 z-30 w-full bg-[#123c64] border-b border-white/15 text-white">
            // Row 1: Brand breadcrumb + desktop tabs + live ticker & site menu
            <div class="max-w-[1750px] mx-auto px-3 sm:px-4 lg:px-5 xl:px-8 h-14 flex items-center gap-2 sm:gap-3 lg:gap-2.5 xl:gap-4">
                // Left cluster: direct Home link + Observatory breadcrumb identity
                <div class="flex items-center gap-1.5 sm:gap-2.5 shrink-0 min-w-0">
                    <a
                        href="/"
                        class="font-title text-[15px] sm:text-xl lg:text-lg xl:text-xl font-medium tracking-wide text-white/95 hover:text-[#f7931a] focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 rounded-lg transition-colors leading-none whitespace-nowrap shrink-0"
                    >
                        "We Hodl BTC"
                    </a>

                    <span class="text-white/30 text-lg font-light select-none shrink-0" aria-hidden="true">"/"</span>

                    <a
                        href="/observatory"
                        class="inline-flex items-center gap-1.5 sm:gap-2 group shrink-0 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 rounded-lg"
                    >
                        <span class="hidden sm:flex w-7 h-7 rounded-lg bg-[#0d2137]/85 border border-[#f7931a]/45 group-hover:border-[#f7931a]/80 items-center justify-center shrink-0 transition-colors">
                            <svg class="w-4 h-4" viewBox="0 0 24 24" fill="none" aria-hidden="true">
                                <path d="M12.2 12.6L8 20.2M12.2 12.6L16.4 20.2" stroke="rgba(255,255,255,0.78)" stroke-width="1.8" stroke-linecap="round"/>
                                <path d="M3.2 14.3L5.6 13.2" stroke="#f7931a" stroke-width="2.1" stroke-linecap="round"/>
                                <path d="M5.4 11.7L18.1 5.2L20.1 9.1L7.2 14.6Z" fill="#f7931a"/>
                                <path d="M18.3 4.8L20.5 9.2" stroke="#ffd199" stroke-width="1.4" stroke-linecap="round"/>
                            </svg>
                        </span>
                        <span class="font-title text-[15px] sm:text-lg lg:text-base xl:text-lg font-semibold tracking-[0.02em] text-white group-hover:text-[#f7931a] transition-colors leading-none whitespace-nowrap">
                            <span class="hidden sm:inline">"The "</span>
                            "Observatory"
                        </span>
                    </a>
                </div>

                // Desktop primary tabs (inline from lg+ / 1024px so 13-14" laptops
                // keep a single 56px header instead of losing 42px to a second row)
                <nav
                    aria-label="Observatory navigation"
                    class="hidden lg:flex items-stretch h-14 gap-0.5 2xl:gap-1.5 flex-1 min-w-0 overflow-x-auto scrollbar-hide"
                >
                    {pages_desktop.into_iter().map(|(href, label)| {
                        let href_str = href.to_string();
                        view! {
                            <a
                                href=href
                                class=move || {
                                    let path = location.pathname.get();
                                    let active = if href_str == "/observatory" {
                                        path == "/observatory"
                                    } else if href_str == "/observatory/charts/network" {
                                        path.starts_with("/observatory/charts")
                                            || path.starts_with("/observatory/chart/")
                                    } else {
                                        path.starts_with(&href_str)
                                    };
                                    if active {
                                        "inline-flex items-center px-1.5 xl:px-2.5 2xl:px-3 text-xs xl:text-[13px] 2xl:text-[13.5px] font-semibold text-[#f7931a] border-b-2 border-[#f7931a] focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 focus-visible:ring-inset transition-colors whitespace-nowrap"
                                    } else {
                                        "inline-flex items-center px-1.5 xl:px-2.5 2xl:px-3 text-xs xl:text-[13px] 2xl:text-[13.5px] font-medium text-white/75 hover:text-white border-b-2 border-transparent focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 focus-visible:ring-inset transition-colors whitespace-nowrap"
                                    }
                                }
                            >
                                {label}
                            </a>
                        }
                    }).collect::<Vec<_>>()}
                </nav>

                // Right cluster: quick jump bar + live node ticker pill + site menu button
                <div class="ml-auto flex items-center gap-1 sm:gap-2 shrink-0">
                    <ObservatoryJumpBar/>
                    <a
                        href="/observatory/heartbeat"
                        title="Live archival node telemetry: open Block Heartbeat"
                        class="inline-flex items-center gap-1 sm:gap-2 bg-[#0d2137]/80 border border-white/15 hover:border-[#f7931a]/50 rounded-full px-2 sm:px-3 py-1 text-[11px] sm:text-xs font-mono text-white/90 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 transition-colors shrink-0"
                    >
                        <span
                            class=move || if live_ctx.connected.get() {
                                "w-1.5 h-1.5 rounded-full bg-safe shadow-[0_0_8px_rgba(60,179,124,0.65)] shrink-0"
                            } else {
                                "w-1.5 h-1.5 rounded-full bg-white/35 shrink-0"
                            }
                        ></span>
                        <span class=move || format!("rounded px-0.5 {}", ticker_height_pulse.get())>
                            {move || ticker_height.get()}
                        </span>
                        {move || {
                            let fee = ticker_fee.get();
                            (!fee.is_empty()).then(move || view! {
                                <span class="hidden sm:inline lg:hidden min-[1100px]:inline text-white/45">"\u{b7}"</span>
                                <span class=move || format!("hidden sm:inline lg:hidden min-[1100px]:inline text-[#f7931a] font-semibold rounded px-0.5 {}", ticker_fee_pulse.get())>
                                    {fee.clone()}
                                </span>
                            })
                        }}
                    </a>

                    <div
                        node_ref=site_menu_ref
                        class="relative shrink-0"
                        on:keydown=move |ev: leptos::ev::KeyboardEvent| {
                            if ev.key() == "Escape" && site_menu_open.get() {
                                set_site_menu_open.set(false);
                            }
                        }
                    >
                        <button
                            id="obs-site-switcher-btn"
                            type="button"
                            aria-label="Site navigation"
                            aria-haspopup="menu"
                            aria-expanded=move || site_menu_open.get().to_string()
                            title="Site navigation (Home, Guides, Help Desk, About)"
                            class=move || {
                                if site_menu_open.get() {
                                    "inline-flex items-center justify-center w-9 h-9 sm:w-10 sm:h-10 sm:-mr-1.5 text-[#f7931a] bg-white/[0.10] rounded-xl focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 transition-colors cursor-pointer shrink-0"
                                } else {
                                    "inline-flex items-center justify-center w-9 h-9 sm:w-10 sm:h-10 sm:-mr-1.5 text-white/85 hover:text-white hover:bg-white/[0.08] rounded-xl focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 transition-colors cursor-pointer shrink-0"
                                }
                            }
                            on:click=move |_| set_site_menu_open.update(|v| *v = !*v)
                        >
                            <span class="relative w-[18px] h-[14px] pointer-events-none" aria-hidden="true">
                                <span class=move || {
                                    if site_menu_open.get() {
                                        "absolute left-0 top-[6px] w-full h-[1.75px] rounded-full bg-current rotate-45 transition-all duration-200 origin-center"
                                    } else {
                                        "absolute left-0 top-0 w-full h-[1.75px] rounded-full bg-current transition-all duration-200 origin-center"
                                    }
                                }></span>
                                <span class=move || {
                                    if site_menu_open.get() {
                                        "absolute right-0 top-[6px] w-full h-[1.75px] rounded-full bg-current opacity-0 scale-x-0 transition-all duration-200"
                                    } else {
                                        "absolute right-0 top-[6px] w-[13px] h-[1.75px] rounded-full bg-current transition-all duration-200"
                                    }
                                }></span>
                                <span class=move || {
                                    if site_menu_open.get() {
                                        "absolute left-0 top-[6px] w-full h-[1.75px] rounded-full bg-current -rotate-45 transition-all duration-200 origin-center"
                                    } else {
                                        "absolute left-0 top-[12px] w-full h-[1.75px] rounded-full bg-current transition-all duration-200 origin-center"
                                    }
                                }></span>
                            </span>
                        </button>

                        // Right-anchored site navigation popover (mirrors NavBar dropdown)
                        <div
                            role="menu"
                            class="absolute right-0 top-full mt-2.5 z-50 w-72 overflow-hidden"
                            class:hidden=move || !site_menu_open.get()
                        >
                            <div class="bg-[#0a1a2d]/95 backdrop-blur-md border border-white/15 rounded-2xl shadow-[0_24px_60px_rgba(0,0,0,0.48)] ring-1 ring-white/[0.05] p-2 animate-slidedown">
                                // Primary destinations
                                <div class="space-y-1">
                                    <a
                                        href="/"
                                        role="menuitem"
                                        class="group flex items-center gap-3 px-2.5 py-2.5 rounded-xl border border-transparent text-white/90 hover:bg-white/[0.07] hover:text-white focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 transition-colors"
                                        on:click=move |_| set_site_menu_open.set(false)
                                    >
                                        <span class="w-8 h-8 rounded-lg bg-[#f7931a]/12 border border-[#f7931a]/25 flex items-center justify-center shrink-0">
                                            <svg class="w-4 h-4 text-[#f7931a]" fill="none" stroke="currentColor" viewBox="0 0 24 24" stroke-width="1.9" aria-hidden="true">
                                                <path stroke-linecap="round" stroke-linejoin="round" d="M3 10.5L12 3l9 7.5M5.25 9.75V19.5a1.5 1.5 0 001.5 1.5h3.75v-6h3v6h3.75a1.5 1.5 0 001.5-1.5V9.75"/>
                                            </svg>
                                        </span>
                                        <span class="min-w-0 flex-1">
                                            <span class="block text-[13.5px] font-semibold leading-tight group-hover:text-[#f4a949] transition-colors">
                                                "Home"
                                            </span>
                                            <span class="block text-[11px] text-white/50 leading-snug mt-0.5">
                                                "Front door & project overview"
                                            </span>
                                        </span>
                                        <span class="text-xs text-white/30 group-hover:text-[#f7931a] transition-colors shrink-0" aria-hidden="true">
                                            "\u{2192}"
                                        </span>
                                    </a>

                                    <a
                                        href="/guides"
                                        role="menuitem"
                                        class="group flex items-center gap-3 px-2.5 py-2.5 rounded-xl border border-transparent text-white/90 hover:bg-white/[0.07] hover:text-white focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 transition-colors"
                                        on:click=move |_| set_site_menu_open.set(false)
                                    >
                                        <span class="w-8 h-8 rounded-lg bg-[#f7931a]/12 border border-[#f7931a]/25 flex items-center justify-center shrink-0">
                                            <svg class="w-4 h-4 text-[#f7931a]" fill="none" stroke="currentColor" viewBox="0 0 24 24" stroke-width="1.9" aria-hidden="true">
                                                <path stroke-linecap="round" stroke-linejoin="round" d="M12 6.253v13m0-13C10.832 5.477 9.246 5 7.5 5S4.168 5.477 3 6.253v13C4.168 18.477 5.754 18 7.5 18s3.332.477 4.5 1.253m0-13C13.168 5.477 14.754 5 16.5 5c1.747 0 3.332.477 4.5 1.253v13C19.832 18.477 18.247 18 16.5 18c-1.746 0-3.332.477-4.5 1.253"/>
                                            </svg>
                                        </span>
                                        <span class="min-w-0 flex-1">
                                            <span class="block text-[13.5px] font-semibold leading-tight group-hover:text-[#f4a949] transition-colors">
                                                "Self-Custody Guides"
                                            </span>
                                            <span class="block text-[11px] text-white/50 leading-snug mt-0.5">
                                                "Step-by-step wallet walkthroughs"
                                            </span>
                                        </span>
                                        <span class="text-xs text-white/30 group-hover:text-[#f7931a] transition-colors shrink-0" aria-hidden="true">
                                            "\u{2192}"
                                        </span>
                                    </a>
                                </div>

                                <div class="my-1.5 border-t border-white/10"></div>

                                // Secondary pages (aligned on the same w-8 icon rail)
                                <div class="space-y-0.5">
                                    <a
                                        href="/observatory/learn/post-quantum"
                                        role="menuitem"
                                        class="group flex items-center gap-3 px-2.5 py-2 rounded-xl text-[13px] font-medium text-white/85 hover:bg-white/[0.07] hover:text-white focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 transition-colors"
                                        on:click=move |_| set_site_menu_open.set(false)
                                    >
                                        <span class="w-8 h-8 rounded-lg bg-[#f7931a]/12 border border-[#f7931a]/25 flex items-center justify-center shrink-0">
                                            <svg class="w-4 h-4 text-[#f7931a]" fill="none" stroke="currentColor" viewBox="0 0 24 24" stroke-width="1.8" aria-hidden="true">
                                                <path stroke-linecap="round" stroke-linejoin="round" d="M9 12.75 11.25 15 15 9.75m-3-7.036A11.959 11.959 0 0 1 3.598 6 11.99 11.99 0 0 0 3 9.749c0 5.592 3.824 10.29 9 11.623 5.176-1.332 9-6.03 9-11.622 0-1.31-.21-2.571-.598-3.751h-.152c-3.196 0-6.1-1.248-8.25-3.285Z"/>
                                            </svg>
                                        </span>
                                        <span>"Post-Quantum & SHRINCS"</span>
                                    </a>
                                    <a
                                        href="/faq"
                                        role="menuitem"
                                        class="group flex items-center gap-3 px-2.5 py-2 rounded-xl text-[13px] font-medium text-white/80 hover:bg-white/[0.07] hover:text-white focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 transition-colors"
                                        on:click=move |_| set_site_menu_open.set(false)
                                    >
                                        <span class="w-8 h-8 rounded-lg bg-white/[0.05] border border-white/10 group-hover:bg-[#f7931a]/10 group-hover:border-[#f7931a]/30 flex items-center justify-center shrink-0 transition-colors">
                                            <svg class="w-4 h-4 text-white/60 group-hover:text-[#f7931a] transition-colors" fill="none" stroke="currentColor" viewBox="0 0 24 24" stroke-width="1.8" aria-hidden="true">
                                                <path stroke-linecap="round" stroke-linejoin="round" d="M8.228 9c.549-1.165 2.03-2 3.772-2 2.21 0 4 1.343 4 3 0 1.4-1.278 2.575-3.006 2.907-.542.104-.994.54-.994 1.093m0 3h.01M21 12a9 9 0 11-18 0 9 9 0 0118 0z"/>
                                            </svg>
                                        </span>
                                        <span>"Help Desk"</span>
                                    </a>
                                    <a
                                        href="/about"
                                        role="menuitem"
                                        class="group flex items-center gap-3 px-2.5 py-2 rounded-xl text-[13px] font-medium text-white/80 hover:bg-white/[0.07] hover:text-white focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 transition-colors"
                                        on:click=move |_| set_site_menu_open.set(false)
                                    >
                                        <span class="w-8 h-8 rounded-lg bg-white/[0.05] border border-white/10 group-hover:bg-[#f7931a]/10 group-hover:border-[#f7931a]/30 flex items-center justify-center shrink-0 transition-colors">
                                            <svg class="w-4 h-4 text-white/60 group-hover:text-[#f7931a] transition-colors" fill="none" stroke="currentColor" viewBox="0 0 24 24" stroke-width="1.8" aria-hidden="true">
                                                <path stroke-linecap="round" stroke-linejoin="round" d="M13 16h-1v-4h-1m1-4h.01M21 12a9 9 0 11-18 0 9 9 0 0118 0z"/>
                                            </svg>
                                        </span>
                                        <span>"About"</span>
                                    </a>
                                </div>
                            </div>
                        </div>
                    </div>
                </div>
            </div>

            // Mobile / tablet primary tabs (<lg): clean full-width left-aligned row
            // with a subtle right-edge fade on phones to signal horizontal scroll.
            <div class="relative lg:hidden border-t border-white/10">
                <nav
                    aria-label="Observatory navigation"
                    class="flex items-center gap-4 sm:gap-5 overflow-x-auto scrollbar-hide pl-3 pr-8 sm:px-4 lg:px-8 py-2.5"
                >
                    {pages_mobile.into_iter().map(|(href, label)| {
                        let href_str = href.to_string();
                        view! {
                            <a
                                href=href
                                class=move || {
                                    let path = location.pathname.get();
                                    let active = if href_str == "/observatory" {
                                        path == "/observatory"
                                    } else if href_str == "/observatory/charts/network" {
                                        path.starts_with("/observatory/charts")
                                            || path.starts_with("/observatory/chart/")
                                    } else {
                                        path.starts_with(&href_str)
                                    };
                                    if active {
                                        "text-[13px] font-semibold text-[#f7931a] border-b-2 border-[#f7931a] pb-0.5 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 rounded-sm transition-colors whitespace-nowrap shrink-0"
                                    } else {
                                        "text-[13px] font-medium text-white/80 hover:text-white border-b-2 border-transparent pb-0.5 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 rounded-sm transition-colors whitespace-nowrap shrink-0"
                                    }
                                }
                            >
                                {label}
                            </a>
                        }
                    }).collect::<Vec<_>>()}
                </nav>
                <div
                    class="sm:hidden pointer-events-none absolute inset-y-0 right-0 w-9 bg-gradient-to-l from-[#123c64] via-[#123c64]/80 to-transparent"
                    aria-hidden="true"
                ></div>
            </div>

            // Row 2: Left-aligned Chart explorer sub-bar (only visible on /observatory/charts/*).
            // `class:hidden` keeps the div in the DOM to avoid SSR/hydrate mismatch.
            <div
                class="bg-[#0e3052]/85 border-t border-white/10"
                class:hidden=move || !on_charts.get()
            >
                <div class="max-w-[1750px] mx-auto px-3 sm:px-4 lg:px-8 py-1.5 xl:py-2 flex items-center gap-4 sm:gap-5 overflow-x-auto scrollbar-hide">
                    <span class="text-[11px] uppercase tracking-[0.12em] font-semibold text-[#a3b5c7] shrink-0">
                        "Charts"
                    </span>
                    {charts.into_iter().map(|(href, label)| {
                        let href_str = href.to_string();
                        view! {
                            <a
                                href=href
                                class=move || {
                                    let path = location.pathname.get();
                                    let active = path.starts_with(&href_str)
                                        || path
                                            .strip_prefix("/observatory/chart/")
                                            .map(|s| s.trim_end_matches('/'))
                                            .and_then(|slug| {
                                                crate::stats::charts::registry::find(slug)
                                            })
                                            .is_some_and(|meta| {
                                                meta.category.page_path() == href_str
                                            });
                                    if active {
                                        "text-[13px] font-semibold text-[#f7931a] border-b-2 border-[#f7931a]/75 pb-0.5 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 rounded-sm transition-colors whitespace-nowrap shrink-0"
                                    } else {
                                        "text-[13px] font-medium text-white/75 hover:text-white border-b-2 border-transparent pb-0.5 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 rounded-sm transition-colors whitespace-nowrap shrink-0"
                                    }
                                }
                            >
                                {label}
                            </a>
                        }
                    }).collect::<Vec<_>>()}
                    <div class="ml-auto hidden sm:flex items-center gap-4 text-xs text-white/70 shrink-0 pl-4">
                        <a href="/observatory/learn/post-quantum" class="hover:text-[#f7931a] focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 rounded transition-colors whitespace-nowrap">
                            "PQ & SHRINCS"
                        </a>
                        <a href="/observatory/learn/methodology" class="hover:text-[#f7931a] transition-colors whitespace-nowrap">
                            "Methodology"
                        </a>
                        <a href="/observatory/learn/protocols" class="hover:text-[#f7931a] transition-colors whitespace-nowrap">
                            "Protocols"
                        </a>
                    </div>
                </div>
            </div>
        </header>
    }
}

/// Returns an alternating CSS animation class (`"readings-tick-a"` /
/// `"readings-tick-b"`) whenever `value` changes from one live reading to
/// another. Returns `""` on SSR and initial client paint so first load never
/// flashes; alternating two identical keyframes guarantees back-to-back ticks
/// re-trigger cleanly with zero JS timers.
pub fn use_value_pulse(value: Signal<String>) -> Signal<&'static str> {
    let (phase, set_phase) = signal(0u8);
    let last_seen = StoredValue::new(String::new());

    Effect::new(move |_| {
        let current = value.get();
        if current.is_empty() || current == "\u{2014}" || current == "Live node"
        {
            return;
        }
        let changed =
            last_seen.with_value(|prev| !prev.is_empty() && *prev != current);
        if changed {
            set_phase.update(|p| *p = if *p == 1 { 2 } else { 1 });
        }
        last_seen.set_value(current);
    });

    Signal::derive(move || match phase.get() {
        1 => "readings-tick-a",
        2 => "readings-tick-b",
        _ => "",
    })
}

/// Clean left-aligned subpage header used across all Observatory child pages
/// (replacing the old duplicated 140px cropped banner images).
#[component]
pub fn ObservatoryPageHeader(
    #[prop(into)] title: &'static str,
    #[prop(into)] description: &'static str,
    #[prop(optional)] tip: Option<super::metric_tips::MetricTipDef>,
) -> impl IntoView {
    let segments: Vec<&'static str> = description.split(" \u{b7} ").collect();
    let has_middot = segments.len() > 1;
    view! {
        <header class="pb-3 mb-4 xl:pb-4 xl:mb-5 border-b border-white/10">
            <div class="flex items-center gap-2">
                <h1 class="text-2xl xl:text-3xl font-title font-semibold tracking-wide text-white leading-tight">
                    {title}
                </h1>
                {tip.map(|t| view! {
                    <super::metric_tips::MetricTip tip=t label=title/>
                })}
            </div>
            <p class="text-xs sm:text-sm text-white/65 mt-1 max-w-3xl leading-relaxed text-balance">
                {if has_middot {
                    segments
                        .into_iter()
                        .enumerate()
                        .map(|(i, seg)| {
                            if i == 0 {
                                view! { <span>{seg}</span> }.into_any()
                            } else {
                                view! {
                                    <span class="whitespace-nowrap">
                                        {" \u{b7} "}{seg}
                                    </span>
                                }
                                .into_any()
                            }
                        })
                        .collect_view()
                        .into_any()
                } else {
                    view! { {description} }.into_any()
                }}
            </p>
        </header>
    }
}

/// Block detail modal (shared across all chart pages)
#[component]
pub fn BlockDetailModal() -> impl IntoView {
    view! {
        // Portaled to <body> for the same reason as the chart drawer: these are
        // rendered inside ObservatoryPage's `opacity-0 animate-fadeinone`
        // section, and a forwards-filled opacity animation keeps its stacking
        // context alive after the fade ends, confining these to it. The sticky
        // navbar (z-30, root context) then paints over a z-10001 modal. Centring
        // hid it most of the time, but the backdrop never covered the navbar or
        // the advisory banner, and on a short viewport the modal's top slid
        // under the navbar. JS reaches these by `getElementById` at call time
        // rather than caching a node, so moving them out of the page subtree is
        // safe.
        <Portal>
            <div id="observatory-detail-portal-root">
            <div id="block-detail-modal" class="hidden fixed inset-0 flex items-center justify-center p-3 sm:p-5" style="z-index: 10001">
                <div class="absolute inset-0 bg-black/65 backdrop-blur-[2px]" onclick="closeBlockDetail()"></div>
                <div class="bd-modal-scroll relative bg-[#0e2a47] border border-white/15 ring-1 ring-white/[0.04] rounded-2xl shadow-[0_24px_64px_rgba(0,0,0,0.65)] w-full max-w-[600px] max-h-[85vh] overflow-y-auto overflow-x-hidden">
                    <div class="sticky top-0 z-10 flex items-center justify-between px-6 py-3.5 bg-[#0e2a47]/95 backdrop-blur-sm border-b border-white/10">
                        <span id="block-detail-title" class="text-white font-semibold tracking-tight">"Block"</span>
                        <button
                            type="button"
                            aria-label="Close block details"
                            class="w-7 h-7 inline-flex items-center justify-center rounded-lg text-white/50 hover:text-white hover:bg-white/10 text-sm cursor-pointer transition-colors"
                            onclick="closeBlockDetail()"
                        >"\u{2715}"</button>
                    </div>
                    <div id="block-detail-body" class="px-6 py-4 text-sm text-white/85 space-y-1"
                        style="--bd-label: rgba(255,255,255,0.5)"
                    ></div>
                </div>
            </div>

            // Transaction detail modal (Transaction Anatomy Inspector)
            <div id="tx-detail-modal" class="hidden fixed inset-0 flex items-center justify-center p-2.5 sm:p-5" style="z-index: 10001">
                <div class="absolute inset-0 bg-black/70 backdrop-blur-[2px]" onclick="closeTxDetail()"></div>
                <div class="bd-modal-scroll relative bg-[#0d2137] border border-white/15 ring-1 ring-white/[0.04] rounded-2xl shadow-[0_24px_64px_rgba(0,0,0,0.68)] w-full max-w-[780px] xl:max-w-[860px] 2xl:max-w-[920px] max-h-[88vh] overflow-y-auto overflow-x-hidden">
                    <div class="sticky top-0 z-10 flex items-center justify-between px-4 sm:px-6 py-3 bg-[#0d2137]/95 backdrop-blur-sm border-b border-white/10">
                        <span id="tx-detail-title" class="text-white font-semibold tracking-tight text-sm sm:text-base">"Transaction Anatomy"</span>
                        <button
                            type="button"
                            aria-label="Close transaction details"
                            class="w-7 h-7 inline-flex items-center justify-center rounded-lg text-white/70 hover:text-white hover:bg-white/10 text-sm cursor-pointer transition-colors"
                            onclick="closeTxDetail()"
                        >"\u{2715}"</button>
                    </div>
                    <div id="tx-detail-body" class="px-4 sm:px-6 py-4 text-sm text-white/90"
                        style="--bd-label: rgba(255,255,255,0.65)"
                    ></div>
                </div>
            </div>
            </div>
        </Portal>
    }
}

/// Loading skeleton for chart pages (shown while dashboard_data is loading)
#[component]
pub fn ChartPageSkeleton(#[prop(default = 3)] count: usize) -> impl IntoView {
    view! {
        <div class="space-y-10">
            {(0..count).map(|_| view! {
                <div class="bg-[#0d2137] border border-white/10 rounded-2xl p-5 lg:p-6">
                    <div class="h-4 w-48 bg-white/5 rounded mb-2"></div>
                    <div class="h-3 w-72 bg-white/5 rounded mb-4"></div>
                    <div class="h-[320px] sm:h-[360px] lg:h-[clamp(320px,50svh,520px)] flex items-center justify-center">
                        <div class="flex flex-col items-center gap-3">
                            <div class="animate-pulse">
                                <div class="w-12 h-12 rounded-lg bg-[#f7931a]/10 border border-[#f7931a]/20 flex items-center justify-center">
                                    <svg class="w-6 h-6 text-[#f7931a]/40" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.5">
                                        <rect x="3" y="3" width="18" height="18" rx="2"/>
                                        <path d="M9 3v18M15 3v18M3 9h18M3 15h18"/>
                                    </svg>
                                </div>
                            </div>
                            <span class="text-xs text-white/30">"Loading chart data..."</span>
                        </div>
                    </div>
                </div>
            }).collect::<Vec<_>>()}
        </div>
    }
}

/// Retry scrolling to a `#card-chart-...` / `#section-...` hash anchor until
/// the target element is mounted and laid out with non-zero height.
///
/// Cross-page SPA navigation mounts the destination chart page after the router
/// finishes updating `window.location`, and tabbed pages (such as Post-Quantum)
/// keep inactive tabs at `display: none` (`height == 0`) until their tab effect
/// runs. Checking layout height and aborting if the hash has moved on handles
/// both without fighting later navigations.
#[cfg(feature = "hydrate")]
fn scroll_to_anchor_when_ready(target_id: String, attempt: u8) {
    let delay_ms = if attempt == 0 { 30 } else { 50 };
    leptos::prelude::set_timeout(
        move || {
            let win = leptos::prelude::window();
            let cur_hash = win.location().hash().unwrap_or_default();
            if cur_hash.trim_start_matches('#') != target_id {
                return;
            }
            if let Some(doc) = win.document() {
                if let Some(el) = doc.get_element_by_id(&target_id) {
                    if el.get_bounding_client_rect().height() > 0.0 {
                        el.scroll_into_view();
                        return;
                    }
                }
            }
            if attempt < 8 {
                scroll_to_anchor_when_ready(target_id, attempt + 1);
            }
        },
        std::time::Duration::from_millis(delay_ms),
    );
}

/// Page wrapper for chart sub-pages.
/// Renders a crisp left-aligned page header, optional intro framing, then a
/// compact toolbar with optional section selector on the left and scale + range
/// controls on the right.
#[component]
pub fn ChartPageLayout(
    #[prop(into)] title: &'static str,
    #[prop(into)] description: &'static str,
    #[prop(optional)] tip: Option<super::metric_tips::MetricTipDef>,
    #[prop(optional, into)] seo_text: Option<&'static str>,
    #[prop(optional, into)] header: Option<ViewFn>,
    /// Content between the header and the range toolbar.
    ///
    /// The toolbar controls the charts, so it belongs next to them. A page
    /// with framing to set first pushed it hundreds of pixels away from
    /// anything it changes, where it read as part of the banner. Anything
    /// passed here renders above it instead.
    #[prop(optional, into)]
    intro: Option<ViewFn>,
    /// Hide the generic "Methodology" link when the page renders its own
    /// inline methodology & scope drawer (e.g. Post-Quantum).
    #[prop(optional)]
    hide_methodology: bool,
    children: Children,
) -> impl IntoView {
    let has_header = header.is_some();

    // Anchor on `#card-chart-...` / `#section-...` after cross-page drawer
    // jumps, hidden-tab reveals, or direct deep links.
    #[cfg(feature = "hydrate")]
    {
        let location = use_location();
        Effect::new(move |_| {
            let _path = location.pathname.get();
            let raw_hash = location.hash.get();
            let hash = if raw_hash.is_empty() {
                leptos::prelude::window()
                    .location()
                    .hash()
                    .unwrap_or_default()
            } else {
                raw_hash
            };
            let target_id = hash.trim_start_matches('#').to_string();
            if !target_id.is_empty() {
                scroll_to_anchor_when_ready(target_id, 0);
            }
        });
    }
    view! {
        {match tip {
            Some(t) => view! {
                <ObservatoryPageHeader title=title description=description tip=t/>
            }.into_any(),
            None => view! {
                <ObservatoryPageHeader title=title description=description/>
            }.into_any(),
        }}
        // SEO: crawlable description for search engines (visually hidden, accessible)
        {seo_text.map(|text| view! {
            <p class="sr-only">{text}</p>
        })}
        {intro.map(|i| view! { <>{i.run()}</> })}
        // Compact toolbar: optional section selector (left) + scale & range controls.
        // `items-start` keeps `ScaleToggle` and any left header aligned with the
        // preset row when `RangeSelector` expands its second-row Custom date picker.
        <div class="flex flex-wrap items-start justify-between gap-2.5 sm:gap-3 mb-4 xl:mb-5">
            {(has_header || !hide_methodology).then(|| view! {
                <div class=if has_header {
                    "flex items-center min-h-[34px] gap-3 flex-shrink-0"
                } else {
                    // On sm+ the Chart sub-bar already displays Methodology & Protocols
                    // right above, so only show the inline fallback on phones.
                    "flex sm:hidden items-center min-h-[30px] gap-3 flex-shrink-0"
                }>
                    {header.map(|h| view! { <>{h.run()}</> })}
                    {(!hide_methodology).then(|| view! {
                        <a href="/observatory/learn/methodology"
                            class="sm:hidden text-xs text-white/65 hover:text-[#f7931a] transition-colors"
                        >
                            "Methodology"
                        </a>
                    })}
                </div>
            })}
            <div class=if has_header {
                "sm:ml-auto flex flex-wrap items-start gap-2.5 sm:gap-3"
            } else {
                "flex flex-wrap items-start gap-2.5 sm:gap-3"
            }>
                <ScaleToggle/>
                <RangeSelector/>
            </div>
        </div>
        {children()}
        // Note: no FloatingRangePicker here: the floating Range access
        // lives in `ChartSettingsPanel` (rendered at the ObservatoryPage
        // parent level) as a tab alongside Overlays.
        <ChartDrawer/>
    }
}
