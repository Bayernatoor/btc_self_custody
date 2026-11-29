//! Shared state, components, and chart memo macro for the Observatory.
//!
//! This module re-exports from submodules and contains the remaining components
//! (ChartSettingsPanel, ObservatoryNav, BlockDetailModal, ChartPageSkeleton,
//! ChartPageLayout) plus the `chart_memo!` macro.

// Submodules
mod drawer;
mod range;
mod state;
mod url_sync;

// Re-export everything so `use super::shared::*` continues to work
pub use drawer::*;
pub use range::*;
pub use state::*;
#[cfg(feature = "hydrate")]
pub use url_sync::build_chart_page_url;

use leptos::portal::Portal;
use leptos::prelude::*;
use leptos_router::hooks::use_location;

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
        path == "/observatory"
            || path == "/observatory/logbook"
            || path == "/observatory/almanac"
            || path == "/observatory/archives"
            || path == "/observatory/heartbeat"
            || path == "/observatory/lookout"
            || path == "/observatory/horizon"
            || path == "/observatory/signaling"
            || path == "/observatory/learn"
            || path == "/observatory/learn/methodology"
            || path == "/observatory/learn/protocols"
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
                        class="group bg-[#0d2137] border sm:border-[3px] border-[#f7931a]/70 hover:border-[#ffa534] text-[#f7931a]/80 hover:text-[#ffa534] rounded-full p-2.5 sm:p-3 shadow-lg shadow-black/30 cursor-pointer transition-all hover:scale-105 animate-fadeinone"
                        title="Chart settings"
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
    let state = expect_context::<ObservatoryState>();
    view! {
        <div class="border-t border-white/10 pt-3 mt-3">
            <p class="text-[0.6rem] uppercase tracking-widest text-white/30 mb-2">
                "Scale"
            </p>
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
                        class="accent-[#e6c84e] w-4 h-4 cursor-pointer"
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
    let state = expect_context::<ObservatoryState>();
    let on = state.overlay_log_scale;
    let set_on = state.set_overlay_log_scale;
    view! {
        <div class="flex gap-1 bg-[#0a1a2e] rounded-xl p-1.5 border border-white/5">
            <button
                class=move || if on.get() {
                    "px-2.5 py-1 text-xs rounded-lg text-white/40 hover:text-white/70 hover:bg-white/5 transition-all cursor-pointer"
                } else {
                    "px-2.5 py-1 text-xs rounded-lg bg-[#f7931a] text-[#1a1a2e] font-semibold cursor-pointer"
                }
                title="Linear value axis"
                on:click=move |_| set_on.set(false)
            >
                "Linear"
            </button>
            <button
                class=move || if on.get() {
                    "px-2.5 py-1 text-xs rounded-lg bg-[#f7931a] text-[#1a1a2e] font-semibold cursor-pointer"
                } else {
                    "px-2.5 py-1 text-xs rounded-lg text-white/40 hover:text-white/70 hover:bg-white/5 transition-all cursor-pointer"
                }
                title="Logarithmic value axis, at any range. Zero and negative points cannot be plotted on it; the chart says how many were left out"
                on:click=move |_| set_on.set(true)
            >
                "Log"
            </button>
        </div>
    }
}

#[component]
fn OverlaysTabContent() -> impl IntoView {
    let state = expect_context::<ObservatoryState>();
    view! {
        <div class="space-y-2.5">
            <OverlayCheckbox label="Halvings" color="#f7931a" icon="- -" checked=state.overlay_halvings on_toggle=state.set_overlay_halvings/>
            <OverlayCheckbox label="BIP Activations" color="#4ecdc4" icon="\u{2026}" checked=state.overlay_bips on_toggle=state.set_overlay_bips/>
            <OverlayCheckbox label="Core Releases" color="#a855f7" icon="\u{2026}" checked=state.overlay_core on_toggle=state.set_overlay_core/>
            <OverlayCheckbox label="Events" color="#ef4444" icon="\u{2605}" checked=state.overlay_events on_toggle=state.set_overlay_events/>
            <label class="flex items-center gap-2 cursor-pointer group">
                // Disabled, with the reason in the title, when the window is
                // shorter than the price sampling interval. Offering a control
                // that silently draws nothing is worse than not offering it.
                <input
                    type="checkbox"
                    class="accent-[#e6c84e] w-4 h-4 cursor-pointer disabled:cursor-not-allowed disabled:opacity-40"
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
                    title=move || if state.price_sparse.get() {
                        "Price is sampled every 4 days, so this range is too short to draw it"
                    } else {
                        "The BTC price in US dollars, on its own axis"
                    }
                >"Price (USD)"</span>
                {move || if state.price_loading.get() {
                    view! {
                        <svg class="w-4 h-4 ml-auto animate-spin text-[#e6c84e]/60" fill="none" viewBox="0 0 24 24">
                            <circle class="opacity-25" cx="12" cy="12" r="10" stroke="currentColor" stroke-width="4"></circle>
                            <path class="opacity-75" fill="currentColor" d="M4 12a8 8 0 018-8V0C5.373 0 0 5.373 0 12h4zm2 5.291A7.962 7.962 0 014 12H0c0 3.042 1.135 5.824 3 7.938l3-2.647z"></path>
                        </svg>
                    }.into_any()
                } else {
                    view! { <span class="text-sm text-[#e6c84e]/60 ml-auto">"$"</span> }.into_any()
                }}
            </label>
            <OverlayCheckbox label="Chain Size" color="#10b981" icon="GB" checked=state.overlay_chain_size on_toggle=state.set_overlay_chain_size/>
        </div>
    }
}

#[component]
fn OverlayCheckbox(
    #[prop(into)] label: &'static str,
    #[prop(into)] color: &'static str,
    #[prop(into)] icon: &'static str,
    checked: ReadSignal<bool>,
    on_toggle: WriteSignal<bool>,
) -> impl IntoView {
    view! {
        <label class="flex items-center gap-2 cursor-pointer group">
            <input
                type="checkbox"
                class="w-4 h-4 cursor-pointer"
                style=format!("accent-color: {color}")
                prop:checked=move || checked.get()
                on:change=move |_| on_toggle.update(|v| *v = !*v)
            />
            <span class="text-[0.9rem] text-white/60 group-hover:text-white/80 transition-colors">{label}</span>
            <span class="text-sm ml-auto" style=format!("color: {}60", color)>{icon}</span>
        </label>
    }
}

/// Observatory navigation bar with two-tier layout.
///
/// Row 1 is ordered by how much a first-time reader gets from each page, not
/// by subject. Readings is the section index. Heartbeat and Charts come next
/// as the two pages worth arriving for, one live and one deep. Logbook
/// follows, because it answers the same "what did the network do" question
/// as Charts over a chosen window. Then the curated history, Almanac before
/// Archives, since a date is a smaller ask than a catalogue. Signaling and
/// The Lookout sit last
/// because both are still incomplete: Signaling tracks a single BIP, and the
/// Lookout's `notable_txs` is ZMQ-only with permanent gaps, so neither answers
/// its own question yet. They are ordered rather than labelled, so the nav
/// makes no claim about the site's state that would need retracting later.
///
/// Row 2 is the chart explorer sub-nav (Network, Fees, Mining, Embedded, Post-Quantum),
/// only shown when the user is actually on a /charts/* page. The main
/// "Charts" tab in Row 1 provides the entry point so charts are
/// discoverable from anywhere; once inside, Row 2 handles sub-navigation
/// between chart categories.
#[component]
pub fn ObservatoryNav() -> impl IntoView {
    let pages: Vec<(&'static str, &'static str)> = vec![
        ("/observatory", "Readings"),
        ("/observatory/heartbeat", "Heartbeat"),
        // Charts links to the default sub-page (Network); active-state
        // highlighting uses `/observatory/charts` as the prefix so any
        // chart sub-page keeps the tab lit. See the active check below.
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

    // Check if any chart tab is active (to highlight the charts row)
    let on_charts = Signal::derive({
        let chart_prefixes: Vec<String> =
            charts.iter().map(|(h, _)| h.to_string()).collect();
        move || {
            let path = location.pathname.get();
            chart_prefixes.iter().any(|p| path.starts_with(p))
        }
    });

    view! {
        <nav class="flex flex-col items-center mb-6 sm:mb-8 px-1 gap-2 sm:gap-3">
            // Row 1: Pages
            <div class="flex sm:justify-center gap-x-4 sm:gap-x-8 overflow-x-auto scrollbar-hide w-full px-2">
                {pages.into_iter().map(|(href, label)| {
                    let href_str = href.to_string();
                    view! {
                        <a
                            href=href
                            class=move || {
                                let path = location.pathname.get();
                                let active = if href_str == "/observatory" {
                                    path == "/observatory"
                                } else if href_str == "/observatory/charts/network" {
                                    // Charts tab highlights on any /charts/*
                                    // sub-page (Fees/Mining/Embedded), not
                                    // just on Network.
                                    path.starts_with("/observatory/charts")
                                } else {
                                    path.starts_with(&href_str)
                                };
                                if active {
                                    "text-sm sm:text-base font-semibold text-[#f7931a] border-b-2 border-[#f7931a] pb-1 transition-all duration-200 whitespace-nowrap active:scale-95 active:opacity-70"
                                } else {
                                    "text-sm sm:text-base font-medium text-white/40 hover:text-white/70 border-b-2 border-transparent pb-1 transition-all duration-200 whitespace-nowrap active:scale-95 active:opacity-70"
                                }
                            }
                        >
                            {label}
                        </a>
                    }
                }).collect::<Vec<_>>()}
            </div>
            // Row 2: Chart explorer sub-nav. Only shown when the user is
            // actually on a /observatory/charts/* page: elsewhere it's
            // dead pixels. `class:hidden` keeps the div in the DOM to avoid
            // the SSR/hydrate mismatch that conditional rendering via
            // <Show> triggers when use_location() is involved.
            <div
                // Scrolls inside the pill rather than pushing the document
                // wider than the viewport. At 393px the six items need 392px
                // inside 345px of room, so they spilled past the right edge
                // and every observatory chart page scrolled sideways by 8px.
                // Centred once there is room for it, left-aligned when there
                // is not, because centring overflowing flex content hides the
                // first item off the left edge where it cannot be scrolled to.
                class="flex items-center justify-start sm:justify-center gap-x-3 sm:gap-x-6 px-3 sm:px-5 py-1.5 rounded-full bg-white/[0.03] border border-white/[0.06] max-w-full overflow-x-auto [scrollbar-width:none] [&::-webkit-scrollbar]:hidden"
                class:hidden=move || !on_charts.get()
            >
                <span class="text-[10px] sm:text-[11px] uppercase tracking-widest text-white/20 mr-1 sm:mr-2 shrink-0">"Charts"</span>
                {charts.into_iter().map(|(href, label)| {
                    let href_str = href.to_string();
                    view! {
                        <a
                            href=href
                            class=move || {
                                let path = location.pathname.get();
                                let active = path.starts_with(&href_str);
                                if active {
                                    "text-xs sm:text-[13px] font-semibold text-[#f7931a] border-b border-[#f7931a]/50 pb-0.5 transition-all duration-200 whitespace-nowrap active:scale-95 active:opacity-70 shrink-0"
                                } else {
                                    "text-xs sm:text-[13px] font-medium text-white/30 hover:text-white/60 border-b border-transparent pb-0.5 transition-all duration-200 whitespace-nowrap active:scale-95 active:opacity-70 shrink-0"
                                }
                            }
                        >
                            {label}
                        </a>
                    }
                }).collect::<Vec<_>>()}
            </div>
        </nav>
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
            <div id="block-detail-modal" class="hidden fixed inset-0 flex items-center justify-center p-4" style="z-index: 10001">
                <div class="absolute inset-0 bg-black/60" onclick="closeBlockDetail()"></div>
                <div class="relative bg-[#0e2a47] border border-white/15 rounded-2xl shadow-2xl w-full max-w-md max-h-[80vh] overflow-y-auto overflow-x-hidden">
                    <div class="flex items-center justify-between px-5 py-3 border-b border-white/10">
                        <span id="block-detail-title" class="text-white font-medium">"Block"</span>
                        <button
                            class="text-white/40 hover:text-white text-lg cursor-pointer"
                            onclick="closeBlockDetail()"
                        >"\u{2715}"</button>
                    </div>
                    <div id="block-detail-body" class="px-5 py-4 text-sm text-white/80 space-y-1"
                        style="--bd-label: rgba(255,255,255,0.5)"
                    ></div>
                </div>
            </div>

            // Transaction detail modal
            <div id="tx-detail-modal" class="hidden fixed inset-0 flex items-center justify-center p-4" style="z-index: 10001">
                <div class="absolute inset-0 bg-black/60" onclick="closeTxDetail()"></div>
                <div class="relative bg-[#0e2a47] border border-white/15 rounded-2xl shadow-2xl w-full max-w-md max-h-[80vh] overflow-y-auto overflow-x-hidden">
                    <div class="flex items-center justify-between px-5 py-3 border-b border-white/10">
                        <span id="tx-detail-title" class="text-white font-medium">"Transaction"</span>
                        <button
                            class="text-white/40 hover:text-white text-lg cursor-pointer"
                            onclick="closeTxDetail()"
                        >"\u{2715}"</button>
                    </div>
                    <div id="tx-detail-body" class="px-5 py-4 text-sm text-white/80 space-y-1"
                        style="--bd-label: rgba(255,255,255,0.5)"
                    ></div>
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
                    <div class="h-[350px] lg:h-[600px] flex items-center justify-center">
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

/// Page wrapper for chart sub-pages.
/// Renders a slim hero banner with title/description, then a compact toolbar
/// with optional header content (section dropdown) on the left and the range
/// selector on the right.
#[component]
pub fn ChartPageLayout(
    #[prop(into)] title: &'static str,
    #[prop(into)] description: &'static str,
    #[prop(optional, into)] seo_text: Option<&'static str>,
    #[prop(optional, into)] header: Option<ViewFn>,
    /// Content between the hero and the range toolbar.
    ///
    /// The toolbar controls the charts, so it belongs next to them. A page
    /// with framing to set first pushed it hundreds of pixels away from
    /// anything it changes, where it read as part of the banner. Anything
    /// passed here renders above it instead.
    #[prop(optional, into)]
    intro: Option<ViewFn>,
    children: Children,
) -> impl IntoView {
    view! {
        // Slim hero banner
        <div class="relative rounded-2xl overflow-hidden mb-5">
            <img
                src="/img/observatory_hero.png"
                alt=title
                class="w-full h-[100px] sm:h-[120px] lg:h-[140px] object-cover object-center"
            />
            <div class="absolute inset-0 bg-gradient-to-t from-[#123c64] via-[#123c64]/60 to-[#123c64]/30"></div>
            <div class="absolute inset-0 flex flex-col items-center justify-end pb-3 sm:pb-4">
                <h1 class="text-xl sm:text-2xl lg:text-3xl font-title text-white mb-1 drop-shadow-lg">{title}</h1>
                <p class="text-xs sm:text-sm text-white/60 max-w-xl mx-auto px-4 text-center drop-shadow">{description}</p>
            </div>
        </div>
        // SEO: crawlable description for search engines (visually hidden, accessible)
        {seo_text.map(|text| view! {
            <p class="sr-only">{text}</p>
        })}
        {intro.map(|i| view! { <>{i.run()}</> })}
        // Compact toolbar: section selector (left) + range (right)
        <div class="flex flex-col sm:flex-row sm:items-start gap-3 mb-6">
            <div class="flex items-center gap-3 flex-shrink-0">
                {header.map(|h| view! { <>{h.run()}</> })}
                <a href="/observatory/learn/methodology"
                    class="text-xs text-white/30 hover:text-[#f7931a] transition-colors"
                >
                    "Methodology"
                </a>
            </div>
            <div class="sm:ml-auto flex items-center gap-3">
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
