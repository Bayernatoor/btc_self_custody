//! Observatory shared state and data resource creation.
//!
//! `ObservatoryState` is provided via Leptos context by the parent `ObservatoryPage`
//! and consumed by all child chart pages. It holds the time range, overlay toggles,
//! dashboard data resource, live stats cache, and chart JSON cache.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use leptos::prelude::*;
use leptos_router::hooks::use_query_map;

use crate::routes::observatory::helpers::*;
use crate::stats::charts::OverlayFlags;
use crate::stats::server_fns::*;
use crate::stats::types::*;

// ---------------------------------------------------------------------------
// Chart cache
// ---------------------------------------------------------------------------

/// Client-side chart JSON cache keyed by a composite string of chart ID, range,
/// data fingerprint, and overlay flags. Persists at the parent level across
/// Outlet navigations so switching tabs does not recompute charts.
/// Uses Arc<Mutex> for Send+Sync compatibility with SSR.
pub type ChartCache = Arc<Mutex<HashMap<String, (u64, String)>>>;
pub static CHART_CACHE_SEQ: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(0);

/// Which tab is active in the unified chart-settings panel.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ChartSettingsTab {
    Overlays,
    Range,
}

// ---------------------------------------------------------------------------
// Data enum for dashboard
// ---------------------------------------------------------------------------

/// Dashboard data payload, either per-block (short ranges, under ~5000 blocks)
/// or daily aggregates (longer ranges like 1Y+). Chart builders accept both.
#[derive(Clone)]
pub enum DashboardData {
    PerBlock(Vec<BlockSummary>),
    Daily(Vec<DailyAggregate>),
}

// ---------------------------------------------------------------------------
// Shared observatory state (provided via context)
// ---------------------------------------------------------------------------

/// Shared reactive state for the entire observatory, provided via Leptos context.
/// Holds the selected time range, overlay toggle signals, the dashboard data resource,
/// cached live node stats, and a chart JSON cache that persists across tab navigations.
#[derive(Clone)]
pub struct ObservatoryState {
    pub range: ReadSignal<String>,
    pub set_range: WriteSignal<String>,
    pub overlay_flags: Signal<OverlayFlags>,
    /// The dashboard payload **and the window it answers**. See
    /// `DashboardValue`: pairing them is what makes `data_loading` correct.
    pub dashboard_data: LocalResource<DashboardValue>,
    pub cached_live: ReadSignal<Option<LiveStats>>,
    // overlay signals (for the panel)
    pub overlay_halvings: ReadSignal<bool>,
    pub set_overlay_halvings: WriteSignal<bool>,
    pub overlay_bips: ReadSignal<bool>,
    pub set_overlay_bips: WriteSignal<bool>,
    pub overlay_core: ReadSignal<bool>,
    pub set_overlay_core: WriteSignal<bool>,
    pub overlay_price: ReadSignal<bool>,
    pub set_overlay_price: WriteSignal<bool>,
    pub overlay_chain_size: ReadSignal<bool>,
    pub set_overlay_chain_size: WriteSignal<bool>,
    pub overlay_events: ReadSignal<bool>,
    pub set_overlay_events: WriteSignal<bool>,
    pub overlay_log_scale: ReadSignal<bool>,
    pub set_overlay_log_scale: WriteSignal<bool>,
    pub overlay_right_log_scale: ReadSignal<bool>,
    pub set_overlay_right_log_scale: WriteSignal<bool>,
    /// The chart laid over the current one, by slug, or empty for none.
    ///
    /// Shared rather than page-local so it survives a refresh and can be
    /// shared in a link. That means it also survives navigation to another
    /// chart, where it may name that chart or one that cannot be compared
    /// with it, so **nothing may render this without resolving it through
    /// `registry::comparison_for` first**. It is a stored intent, not a
    /// guarantee.
    pub compare: ReadSignal<String>,
    pub set_compare: WriteSignal<String>,
    pub price_loading: Signal<bool>,
    /// True while the selected window is shorter than one price sample
    /// interval, so the price overlay would draw nothing. See
    /// `PRICE_SAMPLE_INTERVAL_SECS`.
    pub price_sparse: Signal<bool>,
    // Unified chart-settings panel (one floating button, tabs for Overlays + Range).
    // Replaces the earlier split between OverlayPanel and FloatingRangePicker.
    pub chart_settings_open: ReadSignal<bool>,
    pub set_chart_settings_open: WriteSignal<bool>,
    pub chart_settings_tab: ReadSignal<ChartSettingsTab>,
    pub set_chart_settings_tab: WriteSignal<ChartSettingsTab>,
    // chart JSON cache, persisting across Outlet navigations
    pub chart_cache: ChartCache,
    /// Bytes of chain before the visible window, so the chain-size chart and
    /// its overlay show absolute rather than range-relative values. Held here
    /// rather than on the network page because both need it, and two resources
    /// meant two identical requests per range change.
    ///
    /// Paired with the `(range, custom_from)` it answers. Those are the only
    /// inputs its fetch reads, so that pair and not the full window key is
    /// what `data_loading` compares.
    pub chain_size_offset: LocalResource<ChainSizeOffsetValue>,
    /// Block data for the whole chain today, in bytes.
    ///
    /// Calibrates the chain-size chart's disk estimate. Range-independent by
    /// design, which is the whole point: deriving the ratio from the selected
    /// window pinned every historical window's disk line to today's disk size.
    /// It has no reactive dependencies, so it is fetched once per page rather
    /// than per range change.
    pub chain_size_total: LocalResource<u64>,
    /// The difficulty retargets inside the loaded daily window, plus the epoch
    /// before it, paired with the window they answer as `DashboardValue` is.
    ///
    /// Read by Difficulty Adjustment at daily resolution and by nothing else,
    /// but held here rather than on the mining page because the single-chart
    /// view needs the same rows and because it is derived from
    /// `dashboard_data`. Empty at per-block ranges, where difficulty is read
    /// off the blocks themselves.
    ///
    /// Costs one request per daily range change on every observatory page,
    /// including those with no difficulty chart, which is the trade
    /// `chain_size_offset` already makes. A 2.1ms query returning at most
    /// ~480 rows for the whole chain.
    pub retargets: LocalResource<RetargetsValue>,
    /// Monotonic `(nonce, query)` trigger fired by the global Jump Bar when
    /// jumping to a block or TX while already mounted on `/observatory/heartbeat`.
    pub heartbeat_jump: RwSignal<Option<(u64, String)>>,
    // true while the dashboard data resource hasn't yet resolved a value
    // for the *currently selected* range/custom-window.
    pub data_loading: Signal<bool>,
    // Custom date range (set when range == "custom")
    pub custom_from: ReadSignal<Option<String>>,
    pub set_custom_from: WriteSignal<Option<String>>,
    pub custom_to: ReadSignal<Option<String>>,
    pub set_custom_to: WriteSignal<Option<String>>,
}

/// Parse a "YYYY-MM-DD" date string to a Unix timestamp (midnight UTC).
pub fn date_to_ts(date: &str) -> Option<u64> {
    chrono::NaiveDate::parse_from_str(date, "%Y-%m-%d")
        .ok()
        .and_then(|d| d.and_hms_opt(0, 0, 0))
        .map(|dt| dt.and_utc().timestamp() as u64)
}

/// The last second of a date, for the **inclusive** end of a window.
///
/// Every timestamp query in `db.rs` is inclusive at both ends, and the tip
/// timestamp that the named ranges pass as their end is a real block time, so
/// an exclusive convention would drop the newest block from every chart. The
/// window therefore has to be closed, and a date picked as "to" has to become
/// the last instant of that day rather than the first instant of the next one.
///
/// Not a whole day added. `query_daily_aggregates_fast` reads the pre-computed
/// table with `day <= date(to_ts)`, and `date` of the next midnight is the
/// next day, so 1 January to 31 March 2020 returns 92 rows ending 1 April. Its
/// raw twin has `timestamp <= to_ts`, where a block landing exactly on
/// midnight opens a one-block partial day. One convention, one helper.
pub fn date_to_ts_end(date: &str) -> Option<u64> {
    date_to_ts(date).map(|t| t + 86_399)
}

/// The window a fetch was issued for: the range name and the two custom dates.
pub type WindowKey = (String, Option<String>, Option<String>);

/// How far apart the price samples are, in seconds.
///
/// **Measured, not assumed.** `fetch_price_history_all` asks blockchain.info
/// for `timespan=all`, and that endpoint reduces resolution for a long span:
/// on 2026-09-21 it returned 1,618 points spaced exactly 345,600,000 ms apart,
/// which is four days. It is the only price series the site fetches, and it is
/// cached for an hour and then filtered client-side, so **every** range gets
/// four-day sampling rather than the daily figure the overlay's copy used to
/// claim.
///
/// Probe, against a running server:
///
/// ```text
/// curl -s -X POST localhost:8000/api/stats_price_history \
///   -d 'from_ts=0&to_ts=4000000000' | head -c 300
/// ```
///
/// If a future endpoint change tightens the spacing, this constant is the one
/// place to correct, and the toggle it gates relaxes on its own.
pub const PRICE_SAMPLE_INTERVAL_SECS: u64 = 4 * 86_400;

/// Whether a window of `span_secs` is too short for the price series to draw.
///
/// A line needs two points. Samples sit one interval apart, so a window
/// narrower than the interval can contain at most one of them, and one point
/// with `symbol: "none"` paints nothing.
pub fn price_window_too_short(span_secs: u64) -> bool {
    span_secs < PRICE_SAMPLE_INTERVAL_SECS
}

/// A dashboard payload and **the window it answers**, which travel together.
///
/// The window is part of the value rather than recorded beside it, because
/// carried in the value the stamp cannot arrive early or late: it arrives as
/// the data. Both alternatives have an ordering to get wrong. An `Effect`
/// stamping the ambient range stamps the new range onto the old payload, since
/// a `LocalResource` keeps its previous one while refetching; the fetch
/// stamping its own window on the way out writes *inside* the future, landing
/// before the value reaches the resource.
///
/// The `Result` is inside, so a failed fetch still says which window failed
/// rather than leaving the flag stuck and the skeleton spinning.
pub type DashboardValue = (WindowKey, Result<DashboardData, String>);

/// The daily window a retarget list answers, as `(from_ts, to_ts)`, or `None`
/// at per-block ranges where difficulty is read off the blocks themselves.
pub type DailyWindow = Option<(u64, u64)>;

/// Retargets paired with the daily window they answer.
pub type RetargetsValue = (DailyWindow, Result<Vec<Retarget>, String>);

/// Bytes of chain before the window, paired with the `(range, custom_from)`
/// that fetch read. Deliberately narrower than `WindowKey`: the fetch does not
/// read `custom_to`, so comparing against the full key would never match.
pub type ChainSizeOffsetValue = ((String, Option<String>), u64);

/// Dashboard rows for the selected range: `PerBlock` under ~5,000 blocks,
/// `Daily` aggregates above it, and either for a custom date window.
pub fn create_dashboard_resource(
    range: ReadSignal<String>,
    custom_from: ReadSignal<Option<String>>,
    custom_to: ReadSignal<Option<String>>,
    charts_needed: ReadSignal<bool>,
) -> LocalResource<DashboardValue> {
    LocalResource::new(move || {
        let active = charts_needed.get();
        let r = range.get();
        let cf = custom_from.get();
        let ct = custom_to.get();
        let stamp = (r.clone(), cf.clone(), ct.clone());
        async move {
            if !active {
                return (
                    ("__idle__".to_string(), None, None),
                    Ok(DashboardData::Daily(Vec::new())),
                );
            }
            let out = async move {
                let stats = fetch_stats_summary_cached().await?;

                // Custom date range: timestamp-based queries directly
                if r == "custom" {
                    if let (Some(from_str), Some(to_str)) = (cf, ct) {
                        let from_ts = date_to_ts(&from_str).unwrap_or(0);
                        let to_ts = date_to_ts_end(&to_str)
                            .unwrap_or(stats.latest_timestamp);
                        // **Ask the chain how many blocks are in the window,
                        // do not divide the span by 600.** Blocks are not ten
                        // minutes apart: 2017-11-19 to 2017-12-19 holds 5,055
                        // blocks against an estimate of 4,320, so the
                        // per-block arm is taken and `fetch_blocks_by_ts`
                        // rejects it against its 5,000-row cap, failing every
                        // chart on the page for a window that serves fine as
                        // daily. The server enforces the same cap rather than
                        // trusting the estimate.
                        let real_blocks =
                            match fetch_height_range(from_ts, to_ts).await {
                                Ok(Some((lo, hi))) => hi.saturating_sub(lo) + 1,
                                // No blocks in the window, or the lookup
                                // failed. Fall back to the old estimate
                                // rather than failing outright.
                                _ => to_ts.saturating_sub(from_ts) / 600,
                            };
                        if uses_daily_aggregates(real_blocks) {
                            let days = fetch_daily_aggregates(from_ts, to_ts)
                                .await
                                .map_err(|e| e.to_string())?;
                            return Ok::<_, String>(DashboardData::Daily(days));
                        }
                        // A height span is within a few blocks of the row
                        // count the server caps on, because an out-of-order
                        // timestamp can put a block either side of the
                        // boundary. So a window that measures just under the
                        // cap can still be refused, and the honest answer to
                        // that is the daily arm rather than an error page.
                        match fetch_blocks_by_ts(from_ts, to_ts).await {
                            Ok(blocks) => {
                                return Ok(DashboardData::PerBlock(blocks))
                            }
                            Err(_) => {
                                let days =
                                    fetch_daily_aggregates(from_ts, to_ts)
                                        .await
                                        .map_err(|e| e.to_string())?;
                                return Ok(DashboardData::Daily(days));
                            }
                        }
                    }
                }

                let n = range_to_blocks(&r);
                let is_daily = uses_daily_aggregates(n);

                if is_daily {
                    let from_ts = if is_all_range(&r) {
                        0
                    } else {
                        stats
                            .latest_timestamp
                            .saturating_sub(n.saturating_mul(600))
                    };
                    let days =
                        fetch_daily_aggregates(from_ts, stats.latest_timestamp)
                            .await
                            .map_err(|e| e.to_string())?;
                    Ok::<_, String>(DashboardData::Daily(days))
                } else {
                    let from = stats
                        .min_height
                        .max(stats.max_height.saturating_sub(n));
                    let blocks = fetch_blocks(from, stats.max_height)
                        .await
                        .map_err(|e| e.to_string())?;
                    Ok(DashboardData::PerBlock(blocks))
                }
            }
            .await;
            (stamp, out)
        }
    })
}

/// Initialize shared observatory state from URL query params and provide via context.
/// Returns the state struct.
pub fn provide_observatory_state() -> ObservatoryState {
    let query = use_query_map();
    let location = leptos_router::hooks::use_location();

    // Latch `charts_needed` once the user visits any `/observatory/charts/*` or
    // `/observatory/chart/*` route. Non-chart routes (Heartbeat, Readings,
    // Lookout, Logbook, Almanac, Horizon, Archives, Learn) never read
    // `dashboard_data`, `chain_size_offset`, `chain_size_total`, `retargets`,
    // or `price_history`, so gating them avoids ~6 unnecessary API requests on
    // every landing while preserving parent-level caching once Charts opens.
    let is_chart_path = |p: &str| {
        p.starts_with("/observatory/charts")
            || p.starts_with("/observatory/chart/")
    };
    let (charts_needed, set_charts_needed) =
        signal(is_chart_path(&location.pathname.get_untracked()));
    Effect::new(move |_| {
        if is_chart_path(&location.pathname.get())
            && !charts_needed.get_untracked()
        {
            set_charts_needed.set(true);
        }
    });

    // Read initial values from URL
    let initial_range = query
        .read_untracked()
        .get("range")
        .filter(|r| !r.is_empty())
        .unwrap_or_else(|| "1y".to_string());

    let initial_overlays: Vec<String> = query
        .read_untracked()
        .get("overlays")
        .filter(|s| !s.is_empty())
        .map(|s| s.split(',').map(|s| s.to_string()).collect())
        .unwrap_or_default();

    // A permalink carries the view, not just the data: which range, which
    // annotations, which scale on each axis and what is laid over the chart.
    // Anything omitted here silently resets on refresh, which is how the
    // scale toggles behaved before and read as the control not working.
    let initial_scale_log = query
        .read_untracked()
        .get("scale")
        .is_some_and(|v| v == "log");
    let initial_right_scale_log = query
        .read_untracked()
        .get("overlay_scale")
        .is_some_and(|v| v == "log");
    // Stored unvalidated on purpose. Validity depends on which chart is being
    // viewed, which this function does not know, so the page resolves it
    // through `registry::comparison_for` on every render instead.
    let initial_compare = query
        .read_untracked()
        .get("compare")
        .filter(|s| !s.is_empty())
        .unwrap_or_default();

    let initial_custom_from =
        query.read_untracked().get("from").filter(|s| !s.is_empty());
    let initial_custom_to =
        query.read_untracked().get("to").filter(|s| !s.is_empty());

    let (range, set_range) = signal(initial_range);
    let (custom_from, set_custom_from) = signal(initial_custom_from);
    let (custom_to, set_custom_to) = signal(initial_custom_to);

    // `data_loading` is wired further down, once `dashboard_data` exists.

    // Overlay toggles, initialized from URL
    let (overlay_halvings, set_overlay_halvings) =
        signal(initial_overlays.iter().any(|s| s == "halvings"));
    let (overlay_bips, set_overlay_bips) =
        signal(initial_overlays.iter().any(|s| s == "bips"));
    let (overlay_core, set_overlay_core) =
        signal(initial_overlays.iter().any(|s| s == "core"));
    let (overlay_price, set_overlay_price) =
        signal(initial_overlays.iter().any(|s| s == "price"));
    let (overlay_chain_size, set_overlay_chain_size) =
        signal(initial_overlays.iter().any(|s| s == "chain_size"));
    let (overlay_events, set_overlay_events) =
        signal(initial_overlays.iter().any(|s| s == "events"));
    let (chart_settings_open, set_chart_settings_open) = signal(false);
    // Default tab is Range: users change the time window far more often
    // than they toggle overlays, so leading with Range matches their
    // actual reach-for-this-first behavior.
    let (chart_settings_tab, set_chart_settings_tab) =
        signal(ChartSettingsTab::Range);

    // URL query params are read on mount (above) and synced back via
    // history.replaceState (see Effect at end of function). Direct replaceState
    // avoids the race conditions that navigate() caused with Outlet transitions.

    // Price history: fetch once when enabled on a chart route, cache so toggling overlay is instant
    let price_history_resource = LocalResource::new(move || {
        let enabled = charts_needed.get() && overlay_price.get();
        async move {
            if !enabled {
                return Vec::new();
            }
            let mut data: Vec<(u64, f64)> =
                match fetch_price_history(0, 4_000_000_000).await {
                    // A price of zero is not a price. blockchain.info's
                    // series runs from the genesis block, and the 148 points
                    // from 2009-01-03 to 2010-08-14 report 0.00 because
                    // Bitcoin had no USD market before mid-2010, not because
                    // it was worth nothing. Plotted, they drew the overlay
                    // along the axis floor for eighteen months and were then
                    // counted as non-plottable on a log axis, where the
                    // notice reported them as points the data could not show.
                    // Absent is not zero, which is the same correction made
                    // to the fee percentiles and the daily rates.
                    Ok(pts) => pts
                        .into_iter()
                        .filter(|p| p.price_usd > 0.0)
                        .map(|p| (p.timestamp_ms, p.price_usd))
                        .collect(),
                    Err(e) => {
                        leptos::logging::warn!(
                            "Price history fetch failed: {e}"
                        );
                        Vec::new()
                    }
                };
            if let Ok(live_stats) = fetch_live_stats().await {
                let now_ms = chrono::Utc::now().timestamp() as u64 * 1000;
                if live_stats.network.price_usd > 0.0 {
                    let last_ts = data.last().map(|&(ts, _)| ts).unwrap_or(0);
                    if now_ms > last_ts {
                        data.push((now_ms, live_stats.network.price_usd));
                    }
                }
            }
            data
        }
    });

    let (cached_price_history, set_cached_price_history) =
        signal::<Vec<(u64, f64)>>(Vec::new());
    let price_loading = Signal::derive(move || {
        overlay_price.get() && cached_price_history.get().is_empty()
    });
    Effect::new(move |_| {
        if let Some(data) = price_history_resource.get() {
            if !data.is_empty() {
                set_cached_price_history.set(data);
            }
        }
    });

    // Live stats (auto-refresh every 6s via the countdown interval below)
    #[allow(clippy::redundant_closure)]
    let live = LocalResource::new(move || fetch_live_stats());

    let (countdown, set_countdown) = signal(5u32);
    let (_last_updated, set_last_updated) = signal("connecting...".to_string());
    // Track in-flight state so a slow response never causes overlapping 6s
    // refetches to stack up or falsely stamps "updated" before data arrives.
    // Capped at 15 ticks so a dropped fetch can never stall polling forever.
    let (live_in_flight, set_live_in_flight) = signal(true);
    let (live_in_flight_secs, set_live_in_flight_secs) = signal(0u32);
    // Track the wall-clock time of the last completed live sync and the last
    // visible 1s tick so waking from a hidden tab, bfcache restore, or OS sleep
    // triggers an immediate refetch and holds Readings timers on "Syncing..."
    // instead of flashing multi-hour stale elapsed times.
    let (last_live_sync_secs, set_last_live_sync_secs) = signal(0u64);
    let (live_resyncing, set_live_resyncing) = signal(false);
    let (live_resync_secs, set_live_resync_secs) = signal(0u32);
    let (last_visible_tick_secs, set_last_visible_tick_secs) =
        signal(utc_now_secs());

    let handle_wake = move |wall_now: u64| match classify_wake_gap(
        last_live_sync_secs.get_untracked(),
        wall_now,
    ) {
        WakeAction::None => {}
        WakeAction::RefetchQuietly => {
            if !live_in_flight.get_untracked() {
                set_countdown.set(5);
                set_live_in_flight.set(true);
                set_live_in_flight_secs.set(0);
                live.refetch();
            }
        }
        WakeAction::ResyncGated => {
            if !live_resyncing.get_untracked() {
                set_live_resyncing.set(true);
                set_live_resync_secs.set(0);
                set_countdown.set(5);
                set_live_in_flight.set(true);
                set_live_in_flight_secs.set(0);
                live.refetch();
            }
        }
    };

    #[cfg(feature = "hydrate")]
    {
        use wasm_bindgen::closure::Closure;
        use wasm_bindgen::JsCast;

        let on_visibility = Closure::<dyn FnMut()>::new(move || {
            if !leptos::prelude::document().hidden() {
                let wall_now = utc_now_secs();
                set_last_visible_tick_secs.set(wall_now);
                handle_wake(wall_now);
            }
        });
        let on_pageshow = Closure::<dyn FnMut()>::new(move || {
            if !leptos::prelude::document().hidden() {
                let wall_now = utc_now_secs();
                set_last_visible_tick_secs.set(wall_now);
                handle_wake(wall_now);
            }
        });

        let doc = leptos::prelude::document();
        let _ = doc.add_event_listener_with_callback(
            "visibilitychange",
            on_visibility.as_ref().unchecked_ref(),
        );
        if let Some(win) = leptos::web_sys::window() {
            let _ = win.add_event_listener_with_callback(
                "pageshow",
                on_pageshow.as_ref().unchecked_ref(),
            );
        }

        let stored_vis = StoredValue::new_local(Some(on_visibility));
        let stored_pageshow = StoredValue::new_local(Some(on_pageshow));
        on_cleanup(move || {
            if let Some(Some(cb)) = stored_vis.try_update_value(|v| v.take()) {
                let _ = leptos::prelude::document()
                    .remove_event_listener_with_callback(
                        "visibilitychange",
                        cb.as_ref().unchecked_ref(),
                    );
            }
            if let Some(win) = leptos::web_sys::window() {
                if let Some(Some(cb)) =
                    stored_pageshow.try_update_value(|v| v.take())
                {
                    let _ = win.remove_event_listener_with_callback(
                        "pageshow",
                        cb.as_ref().unchecked_ref(),
                    );
                }
            }
        });
    }

    leptos_use::use_interval_fn(
        move || {
            // Pause polling when tab is hidden (saves bandwidth)
            #[cfg(feature = "hydrate")]
            {
                let hidden = leptos::prelude::document().hidden();
                if hidden {
                    return;
                }
            }
            let wall_now = utc_now_secs();
            let prev_tick = last_visible_tick_secs.get_untracked();
            set_last_visible_tick_secs.set(wall_now);

            // Catch OS sleep / suspended timers even when the browser kept the
            // tab foregrounded and did not dispatch `visibilitychange`.
            if should_detect_sleep_jump(prev_tick, wall_now) {
                handle_wake(wall_now);
                if live_resyncing.get_untracked() {
                    return;
                }
            }

            // Safety valve so a dropped post-wake fetch can never leave the
            // Readings timer stuck on "Syncing...".
            if live_resyncing.get_untracked() {
                let waited = live_resync_secs.get_untracked().saturating_add(1);
                if waited >= LIVE_RESYNC_TIMEOUT_SECS {
                    set_live_resyncing.set(false);
                    set_live_resync_secs.set(0);
                } else {
                    set_live_resync_secs.set(waited);
                }
            }

            if live_in_flight.get_untracked() {
                let waited = live_in_flight_secs.get_untracked() + 1;
                if waited < 15 {
                    set_live_in_flight_secs.set(waited);
                    return;
                }
                // Safety valve: allow a fresh retry if a request vanished.
                set_live_in_flight.set(false);
                set_live_in_flight_secs.set(0);
            }
            set_countdown.update(|c| {
                if *c == 0 {
                    *c = 5;
                    set_live_in_flight.set(true);
                    set_live_in_flight_secs.set(0);
                    live.refetch();
                } else {
                    *c -= 1;
                }
            });
        },
        1_000,
    );

    let (cached_live, set_cached_live) = signal::<Option<LiveStats>>(None);
    let (connected, set_connected) = signal(false);
    let (unhealthy_streak, set_unhealthy_streak) = signal(0u32);
    let (node_unhealthy, set_node_unhealthy) = signal(false);
    Effect::new(move |_| match live.get() {
        Some(Ok(stats)) => {
            set_live_in_flight.set(false);
            set_live_in_flight_secs.set(0);
            set_live_resyncing.set(false);
            set_live_resync_secs.set(0);
            set_last_live_sync_secs.set(utc_now_secs());
            let healthy = !stats.stale;
            let (next_streak, unhealthy) = next_node_health_streak(
                unhealthy_streak.get_untracked(),
                healthy,
            );
            set_unhealthy_streak.set(next_streak);
            set_node_unhealthy.set(unhealthy);
            set_cached_live.set(Some(stats));
            set_connected.set(true);
            if healthy || _last_updated.get_untracked() == "connecting..." {
                set_last_updated.set(format!(
                    "updated {}",
                    chrono::Local::now().format("%H:%M:%S")
                ));
            }
        }
        Some(Err(_)) => {
            set_live_in_flight.set(false);
            set_live_in_flight_secs.set(0);
            set_live_resyncing.set(false);
            set_live_resync_secs.set(0);
            let (next_streak, unhealthy) = next_node_health_streak(
                unhealthy_streak.get_untracked(),
                false,
            );
            set_unhealthy_streak.set(next_streak);
            set_node_unhealthy.set(unhealthy);
            if unhealthy {
                set_connected.set(false);
            }
        }
        None => {} // still loading
    });

    // Store live-related signals in context for overview page
    provide_context(LiveContext {
        live,
        countdown,
        set_countdown,
        last_updated: _last_updated,
        set_last_updated,
        connected,
        node_unhealthy,
        last_live_sync_secs,
        live_resyncing,
    });

    // Lives in the parent (ObservatoryPage) and stays alive across Outlet
    // navigations. Child pages read it from context, so switching pages
    // neither refetches nor flashes a loading state.
    let dashboard_data =
        create_dashboard_resource(range, custom_from, custom_to, charts_needed);

    // True while the live (range, custom_from, custom_to) has not yet been
    // resolved by the dashboard_data resource.
    //
    // `LocalResource::get` returns the *previous* resolved value while a
    // refetch is in flight, so `chart_memo` never produces an empty string and
    // the skeleton would otherwise never show. Even a 1Y to 1M recompute is
    // ~28 charts over ~4,320 per-block rows, several seconds on mobile.
    //
    // **The window is read off the payload**, so "has the new data arrived" is
    // answered by the data rather than by a stamp kept beside it. See
    // `DashboardValue` for why a stamp cannot be ordered correctly.
    //
    // An out-of-order completion shows the older window and puts the skeleton
    // back until the newer one lands: a spurious skeleton rather than a stale
    // chart, which is the right way round for this to fail.

    // Whether the selected window is too short for the price series to draw.
    //
    // A window shorter than one `PRICE_SAMPLE_INTERVAL_SECS` holds at most one
    // sample, and one point with `symbol: "none"` draws nothing: the legend
    // gains a "Price (USD)" entry and the plot gains no line.
    //
    // Read off the loaded rows rather than the range name, because a custom
    // window of two days is just as short and `range_to_blocks` maps "custom"
    // to 999,999. Daily resolution starts at thousands of blocks, so those
    // windows are never short enough to matter.
    //
    // Borrowed and memoized, for the same reason as `data_loading`: this needs
    // two timestamps, not a copy of every block in the window.
    let price_sparse_memo = Memo::new(move |_| {
        dashboard_data
            .with(|v| {
                let (_, res) = v.as_ref()?;
                match res.as_ref().ok()? {
                    DashboardData::PerBlock(blocks) => {
                        let first = blocks.first()?.timestamp;
                        let last = blocks.last()?.timestamp;
                        Some(price_window_too_short(last.saturating_sub(first)))
                    }
                    DashboardData::Daily(_) => Some(false),
                }
            })
            .unwrap_or(false)
    });
    let price_sparse: Signal<bool> = price_sparse_memo.into();

    // Fetch cumulative size offset (total bytes before visible window)
    let chain_size_offset = LocalResource::new(move || {
        let active = charts_needed.get();
        let r = range.get();
        let cf = custom_from.get();
        // Stamped with `(range, custom_from)` and **not** the full window key,
        // because those are the only two inputs this body reads. Stamping it
        // with `custom_to` as well would compare against a key this resource
        // never refetches for, and `data_loading` would latch true forever the
        // first time only the end date moved.
        let stamp = (r.clone(), cf.clone());
        async move {
            if !active {
                return (("__idle__".to_string(), None), 0u64);
            }
            if r == "custom" {
                // Custom range: use timestamp-based cumulative size query
                if let Some(from_str) = cf {
                    let from_ts = date_to_ts(&from_str).unwrap_or(0);
                    if from_ts == 0 {
                        return (stamp, 0u64);
                    }
                    let bytes = fetch_cumulative_size_before_ts(from_ts)
                        .await
                        .unwrap_or(0);
                    return (stamp, bytes);
                }
                return (stamp, 0u64);
            }
            if is_all_range(&r) {
                return (stamp, 0u64); // ALL range starts from genesis
            }
            let n = range_to_blocks(&r);
            let stats = fetch_stats_summary_cached().await.ok();
            let bytes = if uses_daily_aggregates(n) {
                // Daily windows start on the UTC midnight of `latest_timestamp - n*600`
                // (matching `query_daily_aggregates_fast`), so align the cumulative
                // byte offset to the exact same UTC-day boundary instead of height (F8).
                let from_ts = stats
                    .map(|s| {
                        s.latest_timestamp.saturating_sub(n.saturating_mul(600))
                    })
                    .unwrap_or(0);
                let day_start_ts = (from_ts / 86_400) * 86_400;
                if day_start_ts > 0 {
                    fetch_cumulative_size_before_ts(day_start_ts)
                        .await
                        .unwrap_or(0)
                } else {
                    0u64
                }
            } else {
                let from_height = stats
                    .map(|s| s.min_height.max(s.max_height.saturating_sub(n)))
                    .unwrap_or(0);
                if from_height > 0 {
                    fetch_cumulative_size(from_height).await.unwrap_or(0)
                } else {
                    0u64
                }
            };
            (stamp, bytes)
        }
    });

    // A timestamp past any block, so this asks for the whole chain. Not
    // `u64::MAX`, which cannot bind to the query's i64 parameter; 4e9 is the
    // year 2096 and comfortably inside it.
    let chain_size_total = LocalResource::new(move || {
        let active = charts_needed.get();
        async move {
            if !active {
                return 0u64;
            }
            fetch_cumulative_size_before_ts(4_000_000_000)
                .await
                .unwrap_or(0)
        }
    });

    // The window the loaded days describe, which is exactly what `retargets`
    // has to answer. Shared with `data_loading` so the gate and the fetch
    // cannot disagree about which window is current. None at per-block
    // ranges, which read difficulty off the blocks they already have.
    //
    // **`with`, not `get`, and a `Memo`, not a derive.** `LocalResource::get`
    // clones its value, and the window travels inside the payload, so reading
    // it with `get` clones up to 5,000 `BlockSummary` rows to look at a
    // three-field key. `data_loading` reads this at the head of every
    // `chart_memo!`, so a 30-card page paid that clone on the order of a
    // hundred times per reactive pass.
    let daily_window: Memo<DailyWindow> = Memo::new(move |_| {
        dashboard_data.with(|v| {
            let (_, res) = v.as_ref()?;
            let data = res.as_ref().ok()?;
            match data {
                DashboardData::Daily(days) => {
                    let first = days.first()?;
                    let last = days.last()?;
                    Some((
                        date_to_ts(&first.date)?,
                        date_to_ts_end(&last.date)?,
                    ))
                }
                DashboardData::PerBlock(_) => None,
            }
        })
    });
    // The retarget blocks inside the loaded window, for the one chart that
    // cannot read them off the daily rows. Keyed on the resolved days rather
    // than on the range, so the retargets and the days cannot end up covering
    // different periods.
    let retargets = LocalResource::new(move || {
        let window = daily_window.get();
        async move {
            // Stamped with the derived window, for the same reason
            // `DashboardValue` is: this resource keeps its previous list while
            // refetching, so without the stamp the difficulty chart holds the
            // previous window's retargets for a frame.
            let out = match window {
                // The error is kept rather than flattened to an empty list.
                // An empty list is a real answer here ("no retarget in this
                // window"), so a failed fetch that became one would draw a
                // chart asserting that nothing happened. The consumer shows
                // the loading state instead.
                Some((from_ts, to_ts)) => {
                    fetch_retargets(from_ts, to_ts).await.map_err(|e| {
                        leptos::logging::warn!("Retarget fetch failed: {e}");
                        e.to_string()
                    })
                }
                None => Ok(Vec::new()),
            };
            (window, out)
        }
    });

    // **Every window-keyed input, not just the rows.** A chart option is built
    // from more than the rows: `chain_size_offset` and `retargets` are their
    // own resources, each keeping its previous value while refetching, so each
    // answers the *previous* window for a while after the new rows land.
    // Gating on the rows alone publishes new rows beside stale everything-else.
    //
    // Each comparison is against exactly the inputs that resource reads.
    // `chain_size_offset` never reads `custom_to`, so comparing its stamp to
    // the full window key would latch this true forever the first time only
    // the end date moved; `retargets` is keyed on the window the days
    // describe, so it is compared against that.
    //
    // `chain_size_total` and the price history are deliberately absent: both
    // are range-independent, fetched once, and filtered client-side.
    // A `Memo`, and every read borrows rather than clones. `get()` on a
    // resource clones its whole value, and this is read at the head of every
    // `chart_memo!` before the cache check, so in the derive form a 30-card
    // page cloned the payload on the order of a hundred times per reactive
    // pass. Nothing here needs more than the keys.
    let data_loading_memo = Memo::new(move |_| {
        let want = (range.get(), custom_from.get(), custom_to.get());
        let rows_stale = dashboard_data
            .with(|v| v.as_ref().is_none_or(|(have, _)| have != &want));
        let offset_want = (want.0.clone(), want.1.clone());
        let offset_stale = chain_size_offset
            .with(|v| v.as_ref().is_none_or(|(have, _)| have != &offset_want));
        let wanted_daily = daily_window.get();
        let retargets_stale = retargets
            .with(|v| v.as_ref().is_none_or(|(have, _)| have != &wanted_daily));
        rows_stale || offset_stale || retargets_stale
    });
    let data_loading: Signal<bool> = data_loading_memo.into();

    // Pre-compute chain size cumulative data (with offset for absolute values)
    let cached_chain_size_data = {
        let (cached, set_cached) = signal::<Vec<(u64, f64)>>(Vec::new());
        Effect::new(move |_| {
            let offset_bytes =
                chain_size_offset.get().map(|(_, b)| b).unwrap_or(0);
            let result = dashboard_data
                .get()
                .and_then(|(_, r)| r.ok())
                .map(|data| {
                    let mut cumulative: f64 =
                        offset_bytes as f64 / 1_000_000_000.0;
                    match data {
                        DashboardData::PerBlock(ref blocks) => blocks
                            .iter()
                            .map(|b| {
                                cumulative += b.size as f64 / 1_000_000_000.0;
                                (
                                    b.timestamp * 1000,
                                    (cumulative * 1000.0).round() / 1000.0,
                                )
                            })
                            .collect(),
                        DashboardData::Daily(ref days) => days
                            .iter()
                            .filter_map(|d| {
                                cumulative += d.avg_size * d.block_count as f64
                                    / 1_000_000_000.0;
                                let ts = chrono::NaiveDate::parse_from_str(
                                    &d.date, "%Y-%m-%d",
                                )
                                .map(|dt| {
                                    dt.and_hms_opt(12, 0, 0)
                                        .unwrap()
                                        .and_utc()
                                        .timestamp()
                                        as u64
                                        * 1000
                                })
                                .ok()?;
                                Some((
                                    ts,
                                    (cumulative * 1000.0).round() / 1000.0,
                                ))
                            })
                            .collect(),
                    }
                })
                .unwrap_or_default();
            set_cached.set(result);
        });
        Signal::derive(move || cached.get())
    };

    // Not an annotation like the others, but it belongs to the same bundle:
    // it is applied after the base chart is built and so shares the cache
    // generation. Naming it `overlay_*` keeps it with the flags it travels
    // with rather than implying it draws something.
    let (overlay_log_scale, set_overlay_log_scale) = signal(initial_scale_log);
    // The right axis, which only exists while price or chain size is on. Kept
    // separate from `overlay_log_scale` so a reader can put price on a log
    // axis, where six decades are readable, without moving the metric they
    // came to look at onto a scale they did not ask for.
    let (overlay_right_log_scale, set_overlay_right_log_scale) =
        signal(initial_right_scale_log);
    let (compare, set_compare) = signal(initial_compare);

    let overlay_flags = Signal::derive(move || {
        // `price_sparse` as well as the toggle, so a window too short to draw
        // the series does not carry it. The toggle is a stored preference and
        // survives a range change, so without this a reader who turned price
        // on at 1Y and then moved to 1D kept a "Price (USD)" legend entry
        // beside no line, and the toggle stayed checked while disabled.
        let price_data = if overlay_price.get() && !price_sparse.get() {
            cached_price_history.get()
        } else {
            Vec::new()
        };

        let chain_size_data = if overlay_chain_size.get() {
            cached_chain_size_data.get()
        } else {
            Vec::new()
        };

        OverlayFlags {
            halvings: overlay_halvings.get(),
            bip_activations: overlay_bips.get(),
            core_releases: overlay_core.get(),
            events: overlay_events.get(),
            price_data,
            chain_size_data,
            log_scale: overlay_log_scale.get(),
            right_log_scale: overlay_right_log_scale.get(),
        }
    });

    // Chart JSON cache, invalidated when range or overlay flags change
    let chart_cache: ChartCache = Arc::new(Mutex::new(HashMap::new()));

    let state = ObservatoryState {
        range,
        set_range,
        chain_size_offset,
        chain_size_total,
        retargets,
        overlay_flags,
        dashboard_data,
        cached_live,
        overlay_halvings,
        set_overlay_halvings,
        overlay_bips,
        set_overlay_bips,
        overlay_core,
        set_overlay_core,
        overlay_price,
        set_overlay_price,
        overlay_chain_size,
        set_overlay_chain_size,
        overlay_events,
        set_overlay_events,
        overlay_log_scale,
        set_overlay_log_scale,
        overlay_right_log_scale,
        set_overlay_right_log_scale,
        compare,
        set_compare,
        price_loading,
        price_sparse,
        chart_settings_open,
        set_chart_settings_open,
        chart_settings_tab,
        set_chart_settings_tab,
        chart_cache,
        data_loading,
        custom_from,
        set_custom_from,
        custom_to,
        set_custom_to,
        heartbeat_jump: RwSignal::new(None),
    };

    // Sync state changes back to URL via history.replaceState (bypasses router)
    #[cfg(feature = "hydrate")]
    {
        let location = leptos_router::hooks::use_location();
        let mut first = true;
        Effect::new(move |_| {
            let r = range.get();
            let cf = custom_from.get();
            let ct = custom_to.get();
            let overlays = [
                ("halvings", overlay_halvings.get()),
                ("bips", overlay_bips.get()),
                ("core", overlay_core.get()),
                ("price", overlay_price.get()),
                ("chain_size", overlay_chain_size.get()),
                ("events", overlay_events.get()),
            ];
            let scales = super::url_sync::Scales {
                left_log: overlay_log_scale.get(),
                right_log: overlay_right_log_scale.get(),
            };
            let cmp = compare.get();
            if first {
                first = false;
                return;
            }
            let pathname = location.pathname.get();
            // Only write to the entry that is actually on screen.
            //
            // This writes with `replaceState`, which edits whichever history
            // entry is current. The effect also re-runs when the router's
            // pathname changes, so during a navigation it can fire while the
            // browser still has the previous entry current, stamping the new
            // page's query string onto the old page's history entry. Going
            // back then lands on a URL that never existed.
            //
            // Comparing the router's view of the path against the browser's
            // is what tells the two apart: equal means the navigation has
            // settled and this entry is ours to edit.
            let live = leptos::prelude::window()
                .location()
                .pathname()
                .unwrap_or_default();
            if live != pathname {
                return;
            }
            // Only rewrite chart/logbook query parameters on routes that actually
            // own range/overlay/scale state. Other Observatory routes (Heartbeat,
            // Almanac, Lookout, Horizon, Archives, Readings, Learn) own their own
            // query strings (?block=, ?tx=, ?date=, ?tab=) and must never have
            // them wiped by chart URL sync (F5).
            let is_range_route = pathname.starts_with("/observatory/charts")
                || pathname.starts_with("/observatory/chart/")
                || pathname == "/observatory/logbook";
            if !is_range_route {
                return;
            }
            let search = leptos::prelude::window()
                .location()
                .search()
                .unwrap_or_default();
            let current_section =
                super::url_sync::get_query_param(&search, "section");
            let current_tab = super::url_sync::get_query_param(&search, "tab");
            super::url_sync::sync_url_to_state(
                &pathname,
                &r,
                &overlays,
                current_section.as_deref(),
                current_tab.as_deref(),
                cf.as_deref(),
                ct.as_deref(),
                scales,
                &cmp,
            );
        });
    }

    provide_context(state.clone());
    state
}

/// Consecutive unhealthy live-stats polls (either fetch error or
/// `LiveStats.stale == true`) required before surfacing the node-disconnected
/// banner and stale badges. At the ~6s poll interval this absorbs ~12-18s of
/// transient blips (tab wake, deploy swap, brief Core validation pause) while
/// still reporting sustained outages honestly.
pub const NODE_UNHEALTHY_POLL_THRESHOLD: u32 = 3;

/// Pure debounce transition for client-side live-stats health tracking.
/// Returns `(next_streak, is_unhealthy)`. Any healthy poll resets the streak
/// to `0` and clears the warning immediately.
pub fn next_node_health_streak(prev_streak: u32, healthy: bool) -> (u32, bool) {
    if healthy {
        (0, false)
    } else {
        let next = prev_streak.saturating_add(1);
        (next, next >= NODE_UNHEALTHY_POLL_THRESHOLD)
    }
}

/// Age threshold (seconds) past the last completed `fetch_live_stats()` poll
/// at which a returning hidden/sleeping tab is treated as stale. While the
/// immediate post-wake refetch is in flight, Readings freezes wall-clock
/// elapsed deltas and displays `"Syncing..."` instead of flashing a bogus
/// multi-hour Next Block timer.
pub const LIVE_WAKE_STALE_SECS: u64 = 45;

/// Age threshold (seconds) past the last completed poll at which returning to
/// a hidden tab triggers an immediate silent refetch without entering the
/// `"Syncing..."` gate.
pub const LIVE_WAKE_REFETCH_SECS: u64 = 6;

/// Maximum visible seconds to remain in the post-wake `"Syncing..."` gate
/// before releasing it as a safety valve (e.g. if a browser dropped the fetch).
pub const LIVE_RESYNC_TIMEOUT_SECS: u32 = 10;

/// What action `LiveContext` should take when a tab becomes visible again or
/// recovers from OS timer suspension.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WakeAction {
    /// Last sync is still fresh; let normal 6s polling continue untouched.
    None,
    /// Brief absence (`6..45s`): refetch immediately in the background without
    /// hiding elapsed timers behind a syncing state.
    RefetchQuietly,
    /// Long absence (`>= 45s`): freeze elapsed deltas behind a syncing state
    /// until the immediate refetch resolves.
    ResyncGated,
}

/// Decide how to handle a tab wake or timer-gap event given the wall-clock
/// time of the last completed live sync (`last_sync_secs`) and current UTC
/// wall-clock seconds (`now_secs`).
pub fn classify_wake_gap(last_sync_secs: u64, now_secs: u64) -> WakeAction {
    if last_sync_secs == 0 {
        return WakeAction::None;
    }
    let gap = now_secs.saturating_sub(last_sync_secs);
    if gap >= LIVE_WAKE_STALE_SECS {
        WakeAction::ResyncGated
    } else if gap >= LIVE_WAKE_REFETCH_SECS {
        WakeAction::RefetchQuietly
    } else {
        WakeAction::None
    }
}

/// True when the gap between consecutive visible 1-second timer ticks exceeds
/// [`LIVE_WAKE_STALE_SECS`], indicating the browser or OS suspended timers
/// (e.g. laptop sleep while the tab stayed foregrounded).
pub fn should_detect_sleep_jump(prev_tick_secs: u64, now_secs: u64) -> bool {
    prev_tick_secs > 0
        && now_secs.saturating_sub(prev_tick_secs) >= LIVE_WAKE_STALE_SECS
}

fn utc_now_secs() -> u64 {
    chrono::Utc::now().timestamp().max(0) as u64
}

/// Live stats context (for overview page auto-refresh UI)
#[derive(Clone)]
pub struct LiveContext {
    pub live: LocalResource<Result<LiveStats, ServerFnError>>,
    pub countdown: ReadSignal<u32>,
    pub set_countdown: WriteSignal<u32>,
    pub last_updated: ReadSignal<String>,
    pub set_last_updated: WriteSignal<String>,
    pub connected: ReadSignal<bool>,
    /// Debounced unhealthy flag shared by `NodeStatusBanner`, Heartbeat's
    /// `NODE STALE` badge, and Readings' live indicator so none of them flash
    /// on single transient hiccups and all stay synchronized.
    pub node_unhealthy: ReadSignal<bool>,
    /// Wall-clock UTC seconds of the last completed `fetch_live_stats()`
    /// response (`0` until the first response arrives).
    pub last_live_sync_secs: ReadSignal<u64>,
    /// True while an immediate post-wake/post-sleep refetch is in flight after
    /// a long hidden gap (`>= LIVE_WAKE_STALE_SECS`). Readings freezes
    /// wall-clock elapsed deltas and shows `"Syncing..."` until cleared.
    pub live_resyncing: ReadSignal<bool>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wake_gap_classification_handles_initial_short_and_long_absences() {
        // Before any live sync has landed, never enter the wake gate.
        assert_eq!(classify_wake_gap(0, 1_700_000_000), WakeAction::None);

        let t0 = 1_700_000_000;
        // Clock skew backwards or fresh (< 6s) -> no extra action.
        assert_eq!(classify_wake_gap(t0, t0 - 5), WakeAction::None);
        assert_eq!(classify_wake_gap(t0, t0 + 5), WakeAction::None);

        // Brief tab switch (6s..44s) -> silent immediate refetch, no syncing flash.
        assert_eq!(
            classify_wake_gap(t0, t0 + LIVE_WAKE_REFETCH_SECS),
            WakeAction::RefetchQuietly
        );
        assert_eq!(
            classify_wake_gap(t0, t0 + LIVE_WAKE_STALE_SECS - 1),
            WakeAction::RefetchQuietly
        );

        // Long hidden tab or sleep (>= 45s, e.g. hours) -> gate timers on resync.
        assert_eq!(
            classify_wake_gap(t0, t0 + LIVE_WAKE_STALE_SECS),
            WakeAction::ResyncGated
        );
        assert_eq!(
            classify_wake_gap(t0, t0 + 3 * 3600),
            WakeAction::ResyncGated
        );

        // Sleep-jump detector ignores normal 1s ticks (even during outages)
        // and only triggers when wall-clock jumps past the stale threshold.
        assert!(!should_detect_sleep_jump(0, t0));
        assert!(!should_detect_sleep_jump(t0, t0 + 1));
        assert!(!should_detect_sleep_jump(t0, t0 + LIVE_WAKE_STALE_SECS - 1));
        assert!(should_detect_sleep_jump(t0, t0 + LIVE_WAKE_STALE_SECS));
        assert!(should_detect_sleep_jump(t0, t0 + 7200));
    }

    #[test]
    fn node_health_debounce_ignores_transient_blips_and_surfaces_sustained_outage(
    ) {
        // 1st and 2nd consecutive misses stay quiet.
        let (streak, unhealthy) = next_node_health_streak(0, false);
        assert_eq!(streak, 1);
        assert!(!unhealthy);

        let (streak, unhealthy) = next_node_health_streak(streak, false);
        assert_eq!(streak, 2);
        assert!(!unhealthy);

        // Any healthy poll before threshold resets cleanly.
        let (streak, unhealthy) = next_node_health_streak(streak, true);
        assert_eq!(streak, 0);
        assert!(!unhealthy);

        // Sustained outage hits threshold on poll #3 and stays unhealthy.
        let (streak, unhealthy) = next_node_health_streak(0, false);
        let (streak, _) = next_node_health_streak(streak, false);
        let (streak, unhealthy_at_3) = next_node_health_streak(streak, false);
        assert!(!unhealthy);
        assert_eq!(streak, NODE_UNHEALTHY_POLL_THRESHOLD);
        assert!(unhealthy_at_3);

        let (streak, still_unhealthy) = next_node_health_streak(streak, false);
        assert_eq!(streak, NODE_UNHEALTHY_POLL_THRESHOLD + 1);
        assert!(still_unhealthy);

        // First healthy poll clears the banner immediately.
        let (streak, recovered) = next_node_health_streak(streak, true);
        assert_eq!(streak, 0);
        assert!(!recovered);
    }
}
