//! `/observatory/chart/:slug`: one chart, full page, with the tools that do
//! not fit on a card.
//!
//! Sits inside the `ObservatoryPage` parent route, so `range`, `dashboard_data`
//! and the overlay flags come from the shared context rather than from here.
//! Range selection therefore survives navigation in and out of this view.
//!
//! Which charts exist and how each is built lives in
//! `stats::charts::registry`; this file lays one out.

use leptos::prelude::*;
use leptos_meta::{Link, Meta, Title};
use leptos_router::hooks::use_params_map;

use super::components::{show_block_detail, Chart, DataLoadError};
use super::helpers::{
    range_to_blocks, use_extended_series, use_merged_mining_series,
};
use super::metric_tips::{
    chart_fact_tip, MetricTip, MetricTipDef, CHART_COMPARE,
    CHART_DISTRIBUTION_MODE, CHART_FEE_UNIT, CHART_FEE_WEIGHTING,
    CHART_KEY_FACTS, CHART_LOG_SCALE, CHART_METHOD_COLUMN,
    CHART_MOVING_AVERAGE, CHART_OVERLAYS_SECTION, CHART_OVERLAY_BIPS,
    CHART_OVERLAY_CHAIN_SIZE, CHART_OVERLAY_CORE, CHART_OVERLAY_EVENTS,
    CHART_OVERLAY_HALVINGS, CHART_OVERLAY_PRICE, CHART_PERCENTILE,
    CHART_RELATED_SECTION, CHART_RESOLUTION,
};
use super::shared::{DashboardData, ObservatoryState};
use crate::stats::charts::kpi::{self, Kpis};
use crate::stats::charts::registry::{
    self, ChartMeta, Daily, ExtendedChart, MiningChart, Source,
};
use crate::stats::charts::OverlayFlags;
use crate::stats::server_fns::{
    fetch_block_time_histogram, fetch_empty_blocks_by_pool,
    fetch_empty_blocks_monthly, fetch_fullness_histogram,
    fetch_miner_dominance, fetch_miner_dominance_daily,
};
use crate::stats::types::{uses_daily_aggregates, HistogramBucket, MinerShare};

#[cfg(feature = "hydrate")]
#[wasm_bindgen::prelude::wasm_bindgen]
extern "C" {
    #[wasm_bindgen(js_name = downloadChartCSV)]
    fn download_chart_csv(chart_id: &str, title: &str, range: &str);
    #[wasm_bindgen(js_name = downloadChartPNG)]
    fn download_chart_png(chart_id: &str, title: &str, meta_json: &str);
    #[wasm_bindgen(js_name = downloadChartJSON)]
    fn download_chart_json(chart_id: &str, title: &str, range: &str);
    #[wasm_bindgen(js_name = registerChartZoomHandler)]
    fn register_chart_zoom_handler(chart_id: &str, cb: &wasm_bindgen::JsValue);
    #[wasm_bindgen(js_name = unregisterChartZoomHandler)]
    fn unregister_chart_zoom_handler(chart_id: &str);
    #[wasm_bindgen(js_name = resetChartZoom)]
    fn reset_chart_zoom(chart_id: &str);
    #[wasm_bindgen(js_name = restoreFullscreenOverlays)]
    fn restore_fullscreen_overlays();
}

#[cfg(not(feature = "hydrate"))]
fn download_chart_csv(_id: &str, _title: &str, _range: &str) {}
#[cfg(not(feature = "hydrate"))]
fn download_chart_png(_id: &str, _title: &str, _meta_json: &str) {}
#[cfg(not(feature = "hydrate"))]
fn download_chart_json(_id: &str, _title: &str, _range: &str) {}
#[cfg(not(feature = "hydrate"))]
fn reset_chart_zoom(_id: &str) {}

/// Format a signed integer with ASCII thousands separators (`4035` -> `"4,035"`).
fn fmt_int_commas(n: i64) -> String {
    let neg = n < 0;
    let digits = n.unsigned_abs().to_string();
    let len = digits.len();
    let mut out = String::with_capacity(len + len / 3 + usize::from(neg));
    if neg {
        out.push('-');
    }
    for (i, ch) in digits.chars().enumerate() {
        if i > 0 && (len - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

/// Format an unsigned count with ASCII thousands separators (`4320` -> `"4,320"`).
fn fmt_usize_commas(n: usize) -> String {
    fmt_int_commas(n as i64)
}

/// English ordinal suffix for a 0..=100 percentile (`1` -> `"1st"`, `78` -> `"78th"`).
fn ordinal_pct(p: u8) -> String {
    let suffix = match (p % 100, p % 10) {
        (11..=13, _) => "th",
        (_, 1) => "st",
        (_, 2) => "nd",
        (_, 3) => "rd",
        _ => "th",
    };
    format!("{p}{suffix}")
}

/// Turn an ISO `YYYY-MM-DD` label into a direct Almanac permalink (`?date=MM-DD&year=YYYY`)
/// so peak and low dates in Key Facts jump straight to that day and scroll to that year.
fn almanac_date_href(label: Option<&str>) -> Option<String> {
    let s = label?;
    let b = s.as_bytes();
    if b.len() == 10
        && b[4] == b'-'
        && b[7] == b'-'
        && b[0..4].iter().all(u8::is_ascii_digit)
        && b[5..7].iter().all(u8::is_ascii_digit)
        && b[8..10].iter().all(u8::is_ascii_digit)
    {
        let year = &s[0..4];
        let md = &s[5..10];
        Some(format!("/observatory/almanac?date={md}&year={year}"))
    } else {
        None
    }
}

/// Miner shares plus the two empty-block groupings, as the mining page
/// fetches them. Named so the early "this chart does not need it" return
/// in the resource still pins the Ok type; without it the tuple's first
/// element infers as an unsized slice.
type MiningPayload =
    (Vec<MinerShare>, Vec<HistogramBucket>, Vec<HistogramBucket>);

/// The DOM id the chart canvas gets. Distinct from the card id on the
/// multi-chart pages so both can be mounted without colliding, which matters
/// because the CSV and PNG exports look the instance up by element id.
fn canvas_id(slug: &str) -> String {
    format!("single-chart-{slug}")
}

fn fmt_num(v: f64) -> String {
    let abs = v.abs();
    // Past T, because hash rate lives there. The network runs at about
    // 1e21 hashes a second, which stopping at T rendered as
    // "982137644.1T": arithmetically right and unreadable. E is not an
    // obscure suffix for this metric, it is the one every pool and
    // explorer quotes, so EH/s is what a reader already expects.
    if abs >= 1e21 {
        format!("{:.1}Z", v / 1e21)
    } else if abs >= 1e18 {
        format!("{:.1}E", v / 1e18)
    } else if abs >= 1e15 {
        format!("{:.1}P", v / 1e15)
    } else if abs >= 1e12 {
        format!("{:.1}T", v / 1e12)
    } else if abs >= 1e9 {
        format!("{:.1}G", v / 1e9)
    } else if abs >= 1_000_000.0 {
        format!("{:.2}M", v / 1_000_000.0)
    } else if abs >= 10_000.0 {
        format!("{:.1}k", v / 1_000.0)
    } else if abs >= 1_000.0 {
        fmt_int_commas(v.round() as i64)
    } else if abs >= 100.0 {
        format!("{v:.0}")
    } else if abs >= 1.0 {
        format!("{v:.2}")
    } else if abs >= 0.001 {
        let s = format!("{v:.4}");
        let trimmed = s.trim_end_matches('0').trim_end_matches('.');
        if trimmed == "-0" {
            "0".to_string()
        } else {
            trimmed.to_string()
        }
    } else if abs > 0.0 {
        // Genesis difficulty is 1 against a present-day 1.6e14, so the low
        // over ALL is real but tiny. "0.0000" claimed it was zero.
        format!("{v:.2e}")
    } else {
        "0".to_string()
    }
}

/// Millisecond timestamp to `YYYY-MM-DD`, for the date under a peak or low.
fn fmt_ms(ms: Option<f64>) -> Option<String> {
    let ms = ms?;
    chrono::DateTime::from_timestamp_millis(ms as i64)
        .map(|dt| dt.format("%Y-%m-%d").to_string())
}

/// Beyond this ratio between the first and last value, a percentage change
/// stops informing: the number is dominated by how small the baseline was.
const PCT_MEANINGFUL_RATIO: f64 = 10_000.0;

/// Which server-side histogram a chart needs over a long range.
///
/// The two distribution charts have no daily builder and read pre-bucketed
/// counts instead, and they read *different* buckets. Naming that here rather
/// than with a bool is what stops one being fetched for the other.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Buckets {
    Fullness,
    Time,
    None,
}

/// The buckets themselves, tagged, so the render arm cannot read a fullness
/// histogram as a block-time one.
#[derive(Clone)]
enum Histogram {
    Fullness(Vec<HistogramBucket>),
    Time(Vec<HistogramBucket>),
}

/// Build a chart from the dashboard rows already loaded for this range.
///
/// Only answers for `Source::Dashboard`, which is what `can_compare` restricts
/// comparison candidates to. The chain-size, fee and distribution charts each
/// need something beyond the rows (a disk figure, a unit, a separate fetch),
/// so they take part in a comparison as the primary chart but never as the
/// overlaid one.
fn build_from_dashboard(
    data: &DashboardData,
    m: &ChartMeta,
) -> Option<serde_json::Value> {
    match (data, m.source) {
        (DashboardData::PerBlock(b), Source::Dashboard { per_block, .. }) => {
            Some(per_block(b))
        }
        (
            DashboardData::Daily(d),
            Source::Dashboard {
                daily: Daily::Fn(f),
                ..
            },
        ) => Some(f(d)),
        _ => None,
    }
}

/// A band's share, worded so it never rounds a near-total into a total.
///
/// `{:.1}%` turns 99.999968% into "100.0%", denying the output it rounds away,
/// and a measured 0.02% into "0.0%". So the two decimal places nearest each
/// boundary report as bounds instead. Exactly 100 and exactly 0 print plainly,
/// being claims the data does support. Worked case in the tests below.
fn share_note(pct: f64, over_range: bool) -> String {
    let scope = if over_range { "total" } else { "latest total" };
    if pct >= 100.0 {
        format!("100% of {scope}")
    } else if pct > 99.9 {
        format!("over 99.9% of {scope}")
    } else if pct <= 0.0 {
        format!("0% of {scope}")
    } else if pct < 0.1 {
        format!("under 0.1% of {scope}")
    } else {
        format!("{pct:.1}% of {scope}")
    }
}

/// When a peak or low happened, however the chart encodes it. Per-block charts
/// carry a millisecond timestamp on the point; daily charts emit bare numbers
/// and keep their dates on the category axis, so those are matched by position.
fn point_label(p: &kpi::Point, axis_labels: &[String]) -> Option<String> {
    fmt_ms(p.x).or_else(|| axis_labels.get(p.idx).cloned())
}

#[component]
pub fn SingleChartPage() -> impl IntoView {
    let params = use_params_map();
    let slug =
        Signal::derive(move || params.read().get("slug").unwrap_or_default());
    let meta = Signal::derive(move || registry::find(&slug.get()));

    view! {
        <Show
            when=move || meta.get().is_some()
            fallback=move || view! { <UnknownChart slug=slug/> }
        >
            {move || meta.get().map(|m| view! { <ChartView meta=m/> })}
        </Show>
    }
}

#[component]
fn UnknownChart(slug: Signal<String>) -> impl IntoView {
    // A real 404, not a 200 carrying an apology. Every registered slug is an
    // indexable path, so a soft 404 would invite search engines to index a
    // "no such chart" page for every typo and stale link.
    #[cfg(feature = "ssr")]
    {
        if let Some(response) = use_context::<leptos_axum::ResponseOptions>() {
            response.set_status(axum::http::StatusCode::NOT_FOUND);
        }
    }
    // Rendering an empty chart frame for a bad slug would look like a broken
    // chart rather than a wrong URL, so say which it is and offer the way out.
    view! {
        <Title text="Chart not found | We Hodl BTC"/>
        <Meta name="description" content="This Bitcoin Observatory chart URL does not exist. Browse Network, Fees, Mining, Embedded Data, and Post-Quantum charts."/>
        <Meta name="robots" content="noindex"/>
        <div class="bg-[#0d2137] border border-white/10 rounded-2xl p-8 text-center">
            <h1 class="text-xl text-white font-semibold mb-2">"No such chart"</h1>
            <p class="text-sm text-white/70 mb-6">
                "There is no chart called \"" {move || slug.get()} "\"."
            </p>
            <div class="flex flex-wrap gap-2 justify-center">
                <a href="/observatory/charts/network" class="text-sm px-3 py-1.5 rounded-lg bg-white/5 text-white/85 hover:text-[#f7931a] transition-colors">"Network"</a>
                <a href="/observatory/charts/fees" class="text-sm px-3 py-1.5 rounded-lg bg-white/5 text-white/85 hover:text-[#f7931a] transition-colors">"Fees"</a>
                <a href="/observatory/charts/mining" class="text-sm px-3 py-1.5 rounded-lg bg-white/5 text-white/85 hover:text-[#f7931a] transition-colors">"Mining"</a>
                <a href="/observatory/charts/embedded" class="text-sm px-3 py-1.5 rounded-lg bg-white/5 text-white/85 hover:text-[#f7931a] transition-colors">"Embedded Data"</a>
                <a href="/observatory/charts/post-quantum" class="text-sm px-3 py-1.5 rounded-lg bg-white/5 text-white/85 hover:text-[#f7931a] transition-colors">"Post-Quantum"</a>
            </div>
        </div>
    }
}

#[component]
fn ChartView(meta: &'static ChartMeta) -> impl IntoView {
    let state = expect_context::<ObservatoryState>();
    let range = state.range;
    let set_range = state.set_range;
    let set_custom_from = state.set_custom_from;
    let set_custom_to = state.set_custom_to;
    let overlay_flags = state.overlay_flags;
    let dashboard_data = state.dashboard_data;
    let data_loading = state.data_loading;

    // On arrival at a solo chart, honor any explicit `?range=` query param
    // (needed for SPA navigation from other Observatory pages, since
    // `ObservatoryState` lives on the parent route), snap per-block-only charts
    // off daily ranges onto 1M, and snap `halving-era` onto ALL so multi-era
    // comparisons never open blank on the default 1Y window.
    Effect::new(move |ran_before: Option<()>| {
        if ran_before.is_some() {
            return;
        }
        let explicit_range = leptos_router::hooks::use_query_map()
            .read_untracked()
            .get("range")
            .filter(|r| !r.is_empty());
        if let Some(req) = explicit_range {
            if req != range.get_untracked() {
                set_custom_from.set(None);
                set_custom_to.set(None);
                set_range.set(req);
            }
            return;
        }
        if meta.slug == "halving-era" && range.get_untracked() != "all" {
            set_custom_from.set(None);
            set_custom_to.set(None);
            set_range.set("all".to_string());
        } else if !meta.has_daily()
            && uses_daily_aggregates(range_to_blocks(&range.get_untracked()))
        {
            set_custom_from.set(None);
            set_custom_to.set(None);
            set_range.set("1m".to_string());
        }
    });

    // Local toggles for the two charts that have a count/percent switch and
    // the fee unit. Defaults match what the card shows.
    let (pct_mode, set_pct_mode) = signal(true);
    let (fee_sats, set_fee_sats) = signal(false);
    // Weight-weighted (Core/mempool.space vbyte weighting) vs equal-vote per-tx
    // fee rate percentiles on `median-rate` and `fee-heatmap`.
    let (fee_weighted, set_fee_weighted) = signal(true);
    // Client-side moving-average smoothing override (Auto keeps the chart's
    // native series, Off strips any built-in MA, Window(n) draws an n-point MA).
    let (ma_mode, set_ma_mode) = signal(crate::stats::charts::MaMode::Auto);
    // Active ECharts dataZoom slice so Key Facts & Hero readout follow zoom live.
    let (zoom_window, set_zoom_window) =
        signal::<Option<kpi::ZoomWindow>>(None);
    // Inline category quick-switcher dropdown in the breadcrumb bar.
    let (switcher_open, set_switcher_open) = signal(false);
    // Default collapsed on desktop (`lg+`) so the single-chart view opens
    // full-width immediately; below `lg` the panel always stacks underneath.
    // Prominent header and right-edge cues keep Key facts & Overlays one click
    // away on wide screens.
    let (rail_open, set_rail_open) = signal(false);
    // Browser Fullscreen API support & live state for `#single-chart-card`.
    // Starts `false` for SSR/hydrate parity and enables on hydrate when supported.
    #[cfg_attr(not(feature = "hydrate"), allow(unused_variables))]
    let (fs_supported, set_fs_supported) = signal(false);
    #[cfg_attr(not(feature = "hydrate"), allow(unused_variables))]
    let (is_fullscreen, set_is_fullscreen) = signal(false);
    // Both scales and the comparison live in shared state, so a refresh or a
    // pasted link restores the view rather than resetting to linear with
    // nothing laid over it.
    let log_scale = state.overlay_log_scale;
    let set_log_scale = state.set_overlay_log_scale;
    let right_log_scale = state.overlay_right_log_scale;
    let set_right_log_scale = state.set_overlay_right_log_scale;
    let compare = state.compare;
    let set_compare = state.set_compare;
    let needs_extended = matches!(meta.source, Source::Extended(_));
    let needs_merged = matches!(meta.source, Source::MergedMining);
    let extended_data = use_extended_series(&state, needs_extended);
    let merged_data = use_merged_mining_series(&state, needs_merged);
    // Which resolution is actually in play, read off the data rather than the
    // range name: `range_to_blocks` maps "custom" to 999,999, so the name
    // always reads as daily even for a short custom window the resource
    // correctly fetched per block.
    let resolved_daily = Signal::derive(move || match meta.source {
        Source::Extended(_) => match extended_data.get() {
            Some((_, Ok(ext))) => ext.is_daily,
            _ => uses_daily_aggregates(range_to_blocks(&range.get())),
        },
        Source::MergedMining => match merged_data.get() {
            Some((_, Ok(mm))) => mm.is_daily,
            _ => uses_daily_aggregates(range_to_blocks(&range.get())),
        },
        _ => match dashboard_data.get() {
            Some((_, Ok(DashboardData::Daily(_)))) => true,
            Some((_, Ok(DashboardData::PerBlock(_)))) => false,
            _ => uses_daily_aggregates(range_to_blocks(&range.get())),
        },
    });

    // The stored slug is an intent, not a guarantee: it survives navigation to
    // another chart and can name this chart, one that cannot be paired with
    // it, or one with no daily builder at this range. Re-resolving it every
    // render through the registry's validator turns all of those into None
    // rather than a broken chart.
    let compare_meta = Signal::derive(move || {
        // Price and chain size take the right axis first, so a comparison
        // cannot be drawn beside them. `apply_comparison` already refuses on
        // that ground; refusing here too is what stops the picker, its
        // description and the URL advertising a comparison that is not drawn.
        //
        // Read off the toggles, not the fetched series. Those arrive
        // asynchronously, so under SSR and the first client render they are
        // empty, and this would resolve a comparison about to be displaced.
        if state.overlay_price.get() || state.overlay_chain_size.get() {
            return None;
        }
        registry::comparison_for(meta, &compare.get(), resolved_daily.get())
    });
    // One occupant at a time, the constraint the price and chain-size
    // toggles already enforce between themselves. A comparison joins that
    // group rather than claiming a third axis, because three value axes on
    // one plot is a chart nobody can read.
    let compare_holds_axis =
        Signal::derive(move || compare_meta.get().is_some());
    // Clear a slug that cannot be drawn. Rendering is already safe without
    // this, since `compare_meta` is None; what it fixes is the picker still
    // showing a name and the URL still carrying a slug for a comparison that
    // is not on screen.
    Effect::new(move |_| {
        let slug = compare.get();
        if !slug.is_empty() && compare_meta.get().is_none() {
            set_compare.set(String::new());
        }
    });
    let has_right_axis = Signal::derive(move || {
        (meta.supports_overlays() && overlay_flags.get().has_right_axis())
            || compare_holds_axis.get()
    });

    let needs_mining = matches!(meta.source, Source::Mining(_));
    let which_buckets = match meta.source {
        Source::FullnessDist => Buckets::Fullness,
        Source::TimeDist => Buckets::Time,
        _ => Buckets::None,
    };
    let needs_buckets = !matches!(which_buckets, Buckets::None);

    // Both resources are created unconditionally so the component's shape does
    // not depend on the slug, but neither fetches unless this chart needs it.
    // Firing four mining requests to render a TPS chart would be a real cost.
    let mining_data = LocalResource::new(move || {
        let r = range.get();
        let custom_from = state.custom_from.get();
        let custom_to = state.custom_to.get();
        // Stamped, for the same reason `DashboardValue` is: the resource keeps
        // the previous window's payload while refetching, so every reader has
        // to check the stamp matches the window now selected rather than that
        // a payload merely exists.
        let stamp = (r.clone(), custom_from.clone(), custom_to.clone());
        async move {
            let out = async move {
                if !needs_mining {
                    return Err(String::new());
                }
                let stats =
                    super::helpers::fetch_stats_summary_cached().await?;
                // Mining queries take heights, the picker gives dates, and the
                // window has to be anchored at **both** ends. A duration
                // converted to a block count and counted back from the tip
                // gives a length, not a position, which answers a question
                // about April 2024 with the most recent 61 days and looks
                // entirely correct. So a custom window asks the chain where it
                // sits; named ranges do count back from the tip, which is
                // exactly what they mean.
                let (from, to, from_ts, to_ts) =
                    super::helpers::resolve_window(
                        &r,
                        custom_from.clone(),
                        custom_to.clone(),
                        &stats,
                    )
                    .await?;
                // An empty window, so nothing is fetched at all. The endpoints
                // reject a reversed range, and a 500 would read as a server fault
                // rather than as a range holding no blocks.
                if from > to {
                    return Ok::<MiningPayload, String>((
                        Vec::new(),
                        Vec::new(),
                        Vec::new(),
                    ));
                }
                // Which resolution, from the window that is actually being
                // fetched rather than from the range name. `range_to_blocks` maps
                // "custom" to 999,999, so this always read as daily even for a
                // two-day window.
                let span = to.saturating_sub(from) + 1;
                let miners_fut = async move {
                    if uses_daily_aggregates(span) {
                        fetch_miner_dominance_daily(from_ts, to_ts).await
                    } else {
                        fetch_miner_dominance(from, to).await
                    }
                };
                let (miners_res, monthly_res, by_pool_res) =
                    super::helpers::join3(
                        miners_fut,
                        fetch_empty_blocks_monthly(from, to),
                        fetch_empty_blocks_by_pool(from, to),
                    )
                    .await;
                let miners = miners_res.map_err(|e| e.to_string())?;
                let empty_monthly = monthly_res.map_err(|e| e.to_string())?;
                let empty_by_pool = by_pool_res.map_err(|e| e.to_string())?;
                Ok::<MiningPayload, String>((
                    miners,
                    empty_monthly,
                    empty_by_pool,
                ))
            }
            .await;
            (stamp, out)
        }
    });

    // The two distribution charts have no daily builder. For long ranges they
    // read server-side histogram buckets instead, which is why they cannot be
    // expressed as a per-block/daily pair like the other 53.
    let buckets = LocalResource::new(move || {
        let r = range.get();
        // Read here so the resource re-runs when the dates change. A custom
        // window that only tracked `range` fetched from timestamp 0 to the
        // tip, which is all of history, and never refetched when the dates
        // were edited because `range` stayed "custom".
        let cf = state.custom_from.get();
        let ct = state.custom_to.get();
        let stamp = (r.clone(), cf.clone(), ct.clone());
        async move {
            let out = async move {
                let n = range_to_blocks(&r);
                if !needs_buckets
                    || (r != "custom" && !uses_daily_aggregates(n))
                {
                    return None;
                }
                let stats =
                    super::helpers::fetch_stats_summary_cached().await.ok()?;
                let (from, to, from_ts, to_ts) =
                    super::helpers::resolve_window(
                        &r,
                        cf.clone(),
                        ct.clone(),
                        &stats,
                    )
                    .await
                    .ok()?;
                if from > to {
                    return match which_buckets {
                        Buckets::Fullness => {
                            Some(Histogram::Fullness(Vec::new()))
                        }
                        Buckets::Time => Some(Histogram::Time(Vec::new())),
                        Buckets::None => None,
                    };
                }
                if !uses_daily_aggregates(to.saturating_sub(from) + 1) {
                    return None;
                }
                // Which histogram depends on the chart. Fetching only the
                // fullness one left time-dist with nothing to read, so its daily
                // arm returned empty and the page showed a loading state that
                // never resolved.
                match which_buckets {
                    Buckets::Fullness => {
                        fetch_fullness_histogram(from_ts, to_ts)
                            .await
                            .ok()
                            .map(Histogram::Fullness)
                    }
                    Buckets::Time => fetch_block_time_histogram(from_ts, to_ts)
                        .await
                        .ok()
                        .map(Histogram::Time),
                    Buckets::None => None,
                }
            }
            .await;
            (stamp, out)
        }
    });

    // A `Memo`, not `get_untracked` and not a plain `.get()`. Untracked reads
    // 0, since live stats arrive after the first render and their arrival
    // triggers no rebuild, so Chain Size draws one series until an unrelated
    // toggle forces a recompute. A plain `.get()` rebuilds every chart on
    // every live tick. `Memo` compares first, so the rebuild follows the
    // number actually moving.
    let disk_size_gb = Memo::new(move |_| {
        state
            .cached_live
            .get()
            .map(|s| s.network.chain_size_gb)
            .unwrap_or(0.0)
    });

    let option = Signal::derive(move || {
        // The macro-driven charts return empty while a range refetches so the
        // previous range's rows are never serialized under the new key. Same
        // guard here, or this view flashes a chart built from stale rows.
        if data_loading.get() {
            return String::new();
        }
        let flags = overlay_flags.get();
        let pct = pct_mode.get();
        let sats = fee_sats.get();
        let weighted = fee_weighted.get();
        let ma = if meta.supports_ma_toggle() {
            ma_mode.get()
        } else {
            crate::stats::charts::MaMode::Auto
        };
        let logv = log_scale.get() && meta.supports_log();

        let cmp = compare_meta.get();

        // `cmp_option` is threaded in rather than read from a signal here so
        // the mining branch, which has no dashboard rows to build a second
        // series from, can pass None without the comparison code caring.
        let decorate = |mut v: serde_json::Value,
                        is_daily: bool,
                        cmp_option: Option<serde_json::Value>|
         -> String {
            if v.is_null() {
                return String::new();
            }
            crate::stats::charts::apply_moving_average(&mut v, ma, is_daily);
            if meta.supports_overlays() {
                crate::stats::charts::apply_overlays(&mut v, &flags, is_daily);
            }
            // After the overlays, because `apply_overlays` sets grid.right to
            // a fixed width for its mark-line labels, and adding an axis has
            // to be the last thing that widens the plot or the axis ends up
            // drawn over them.
            if let (Some(other), Some(c)) = (cmp_option, cmp) {
                crate::stats::charts::apply_comparison(
                    &mut v,
                    &other,
                    c.title,
                    c.unit.label(),
                );
            }
            // After the overlays and the comparison, so both axes exist and
            // each is judged on the series it actually holds.
            //
            // One call rather than two: the dropped-point notice counts both
            // axes before either is sanitised, and counting them separately
            // reports only the left, dropping the right's points silently.
            crate::stats::charts::apply_scales_with(
                &mut v,
                logv,
                flags.right_log_scale,
            );
            serde_json::to_string(&v).unwrap_or_default()
        };
        let finish = |v: serde_json::Value, is_daily: bool| -> String {
            decorate(v, is_daily, None)
        };

        match meta.source {
            Source::Mining(which) => {
                // Stamp must match the selected window, not merely exist.
                let want = (
                    range.get(),
                    state.custom_from.get(),
                    state.custom_to.get(),
                );
                let Some((stamp, Ok((miners, monthly, by_pool)))) =
                    mining_data.get()
                else {
                    return String::new();
                };
                if stamp != want {
                    return String::new();
                }
                let v = match which {
                    MiningChart::Dominance => {
                        crate::stats::charts::miner_dominance_chart(&miners)
                    }
                    MiningChart::Diversity => {
                        crate::stats::charts::mining_diversity_chart(&miners)
                    }
                    MiningChart::EmptyBlocks => {
                        crate::stats::charts::empty_blocks_chart(&monthly)
                    }
                    MiningChart::EmptyByPool => {
                        crate::stats::charts::empty_blocks_by_pool_chart(
                            &by_pool,
                        )
                    }
                };
                // Only the empty-blocks histogram carries a time-ish axis the
                // annotations can land on; a donut has nothing to annotate.
                match which {
                    MiningChart::EmptyBlocks => finish(v, true),
                    _ => serde_json::to_string(&v).unwrap_or_default(),
                }
            }
            Source::Extended(which) => {
                let want = (
                    range.get(),
                    state.custom_from.get(),
                    state.custom_to.get(),
                );
                let Some((stamp, Ok(ext))) = extended_data.get() else {
                    return String::new();
                };
                if stamp != want {
                    return String::new();
                }
                let v = match which {
                    ExtendedChart::PqExposedStock => {
                        crate::stats::charts::pq_exposed_stock_chart(&ext)
                    }
                    ExtendedChart::UtxoValueByType => {
                        crate::stats::charts::utxo_value_by_type_chart(&ext)
                    }
                    ExtendedChart::SameTxReuse => {
                        crate::stats::charts::same_tx_reuse_chart(&ext)
                    }
                    ExtendedChart::CoinjoinActivity => {
                        crate::stats::charts::coinjoin_activity_chart(&ext)
                    }
                    ExtendedChart::TimelocksSpending => {
                        crate::stats::charts::timelocks_spending_chart(&ext)
                    }
                    ExtendedChart::WitnessSplit => {
                        crate::stats::charts::witness_split_chart(&ext)
                    }
                    ExtendedChart::Sub1ZeroFeeTxs => {
                        crate::stats::charts::sub1_zerofee_txs_chart(&ext)
                    }
                    ExtendedChart::UnclaimedRewards => {
                        crate::stats::charts::unclaimed_rewards_chart(&ext)
                    }
                };
                finish(v, ext.is_daily)
            }
            Source::MergedMining => {
                let want = (
                    range.get(),
                    state.custom_from.get(),
                    state.custom_to.get(),
                );
                let Some((stamp, Ok(mm))) = merged_data.get() else {
                    return String::new();
                };
                if stamp != want {
                    return String::new();
                }
                let v = crate::stats::charts::merged_mining_tags_chart(&mm);
                finish(v, mm.is_daily)
            }
            _ => {
                let Some((_, Ok(data))) = dashboard_data.get() else {
                    return String::new();
                };
                // Built from the same rows over the same range as the primary
                // chart, which is the whole reason `can_compare` is restricted
                // to dashboard-sourced charts: no second request, and the two
                // series cannot end up describing different periods.
                let cmp_option =
                    cmp.and_then(|c| build_from_dashboard(&data, c));
                let finish = |v: serde_json::Value, is_daily: bool| -> String {
                    decorate(v, is_daily, cmp_option.clone())
                };
                let disk_gb = disk_size_gb.get();
                let offset =
                    state.chain_size_offset.get().map(|(_, b)| b).unwrap_or(0);
                let chain_total = state.chain_size_total.get().unwrap_or(0);
                let unit = if sats { "sats" } else { "btc" };

                match (&data, meta.source) {
                    (
                        DashboardData::PerBlock(blocks),
                        Source::Dashboard { per_block, .. },
                    ) => {
                        let v = match meta.slug {
                            "median-rate" => {
                                crate::stats::charts::median_fee_rate_chart_mode(
                                    blocks, weighted,
                                )
                            }
                            "fee-heatmap" => {
                                crate::stats::charts::fee_rate_heatmap_chart_mode(
                                    blocks, weighted,
                                )
                            }
                            _ => per_block(blocks),
                        };
                        finish(v, false)
                    }
                    (
                        DashboardData::Daily(days),
                        Source::Dashboard { daily, .. },
                    ) => match daily {
                        Daily::Fn(f) => {
                            let v = if meta.slug == "median-rate" {
                                crate::stats::charts::median_fee_rate_chart_daily_mode(
                                    days, weighted,
                                )
                            } else {
                                f(days)
                            };
                            finish(v, true)
                        }
                        Daily::Unavailable => String::new(),
                    },
                    (DashboardData::PerBlock(blocks), Source::ChainSize) => {
                        finish(
                            crate::stats::charts::chain_size_chart(
                                blocks,
                                disk_gb,
                                offset,
                                chain_total,
                            ),
                            false,
                        )
                    }
                    (DashboardData::Daily(days), Source::ChainSize) => finish(
                        crate::stats::charts::chain_size_chart_daily(
                            days,
                            disk_gb,
                            offset,
                            chain_total,
                        ),
                        true,
                    ),
                    (
                        DashboardData::PerBlock(blocks),
                        Source::DiffAdjustment,
                    ) => finish(
                        crate::stats::charts::difficulty_adjustment_chart(
                            blocks,
                        ),
                        false,
                    ),
                    // Daily needs the retarget blocks, since a day's mean
                    // difficulty is a blend wherever a retarget lands
                    // mid-day. Until they arrive, nothing is drawn rather
                    // than a chart with no bars, which would read as a window
                    // holding no retargets.
                    (DashboardData::Daily(days), Source::DiffAdjustment) => {
                        let Some((_, Ok(rows))) = state.retargets.get() else {
                            return String::new();
                        };
                        finish(
                            crate::stats::charts::difficulty_adjustment_chart_daily(
                                days, &rows,
                            ),
                            true,
                        )
                    }
                    (DashboardData::PerBlock(blocks), Source::Fees) => finish(
                        crate::stats::charts::fees_chart_unit(blocks, unit),
                        false,
                    ),
                    (DashboardData::Daily(days), Source::Fees) => finish(
                        crate::stats::charts::fees_chart_daily_unit(days, unit),
                        true,
                    ),
                    (DashboardData::PerBlock(blocks), Source::FullnessDist) => {
                        let v = if pct {
                            crate::stats::charts::block_fullness_distribution_pct_chart(blocks)
                        } else {
                            crate::stats::charts::block_fullness_distribution_chart(blocks)
                        };
                        serde_json::to_string(&v).unwrap_or_default()
                    }
                    (DashboardData::PerBlock(blocks), Source::TimeDist) => {
                        let v = if pct {
                            crate::stats::charts::block_time_distribution_pct_chart(blocks)
                        } else {
                            crate::stats::charts::block_time_distribution_chart(
                                blocks,
                            )
                        };
                        serde_json::to_string(&v).unwrap_or_default()
                    }
                    // Long ranges: the distributions come from server-side
                    // buckets rather than from the daily aggregates.
                    (DashboardData::Daily(_), Source::FullnessDist) => {
                        // Stamp must match the selected window, same as
                        // the mining arm above.
                        let want = (
                            range.get(),
                            state.custom_from.get(),
                            state.custom_to.get(),
                        );
                        let Some((stamp, Some(Histogram::Fullness(b)))) =
                            buckets.get()
                        else {
                            return String::new();
                        };
                        if stamp != want {
                            return String::new();
                        }
                        let v = if pct {
                            crate::stats::charts::block_fullness_histogram_from_buckets_pct(&b)
                        } else {
                            crate::stats::charts::block_fullness_histogram_from_buckets(&b)
                        };
                        serde_json::to_string(&v).unwrap_or_default()
                    }
                    (DashboardData::Daily(_), Source::TimeDist) => {
                        // Stamp must match the selected window, same as
                        // the mining arm above.
                        let want = (
                            range.get(),
                            state.custom_from.get(),
                            state.custom_to.get(),
                        );
                        let Some((stamp, Some(Histogram::Time(b)))) =
                            buckets.get()
                        else {
                            return String::new();
                        };
                        if stamp != want {
                            return String::new();
                        }
                        let v = if pct {
                            crate::stats::charts::block_time_histogram_from_buckets_pct(&b)
                        } else {
                            crate::stats::charts::block_time_histogram_from_buckets(&b)
                        };
                        serde_json::to_string(&v).unwrap_or_default()
                    }
                    // Mining is handled above; the compiler cannot see that.
                    (
                        _,
                        Source::Mining(_)
                        | Source::Extended(_)
                        | Source::MergedMining,
                    ) => String::new(),
                }
            }
        }
    });

    // Reset zoom whenever any control rebuilds `option` with a fresh 0..100
    // DataZoom (range, custom dates, resolution, MA, scale, overlays, compare),
    // so HeroStatReadout, Key Facts, and PNG exports never stay pinned to a
    // stale slice after the canvas snaps back to the full window.
    Effect::new(move |_| {
        let _ = range.get();
        let _ = state.custom_from.get();
        let _ = state.custom_to.get();
        let _ = resolved_daily.get();
        let _ = ma_mode.get();
        let _ = log_scale.get();
        let _ = right_log_scale.get();
        let _ = compare.get();
        let _ = overlay_flags.get();
        let _ = pct_mode.get();
        let _ = fee_sats.get();
        let _ = fee_weighted.get();
        set_zoom_window.set(None);
    });
    Effect::new(move |prev: Option<bool>| {
        let cur = resolved_daily.get();
        if let Some(was) = prev {
            if was != cur {
                set_ma_mode.set(crate::stats::charts::MaMode::Auto);
            }
        }
        cur
    });

    // A chart with no daily builder draws nothing at long ranges. Saying which
    // ranges it supports is the honest version of an empty frame.
    let daily_gap =
        Signal::derive(move || !meta.has_daily() && resolved_daily.get());

    let kpis = Signal::derive(move || {
        if daily_gap.get() {
            return kpi::Kpis::Unavailable;
        }
        let z = zoom_window.get();
        if meta.is_cumulative_stock() {
            kpi::compute_stock_windowed(&option.get(), meta.shape, meta.unit, z)
        } else {
            kpi::compute_windowed(
                &option.get(),
                meta.shape,
                meta.unit,
                meta.plots_interval_totals(resolved_daily.get()),
                z,
            )
        }
    });
    // The same key figures for the comparison series (axis 1), synced to the
    // active zoom window alongside the primary series.
    let compare_kpis = Signal::derive(move || {
        let z = zoom_window.get();
        compare_meta.get().map(|c| {
            (
                c,
                kpi::compute_axis_windowed(
                    &option.get(),
                    c.shape,
                    c.unit,
                    c.plots_interval_totals(resolved_daily.get()),
                    1,
                    z,
                ),
            )
        })
    });

    // True when the active data fetch for this chart came back an error.
    let load_failed = Memo::new(move |_| match meta.source {
        Source::Mining(_) => mining_data.with(|v| {
            v.as_ref()
                .is_some_and(|(_, r)| matches!(r, Err(msg) if !msg.is_empty()))
        }),
        Source::Extended(_) => extended_data.with(|v| {
            v.as_ref()
                .is_some_and(|(_, r)| matches!(r, Err(msg) if !msg.is_empty()))
        }),
        Source::MergedMining => merged_data.with(|v| {
            v.as_ref()
                .is_some_and(|(_, r)| matches!(r, Err(msg) if !msg.is_empty()))
        }),
        _ => {
            dashboard_data.with(|v| v.as_ref().is_some_and(|(_, r)| r.is_err()))
        }
    });

    let cid = canvas_id(meta.slug);

    #[cfg(feature = "hydrate")]
    {
        use wasm_bindgen::closure::Closure;
        use wasm_bindgen::JsCast;
        let cid_reg = cid.clone();
        let cb = Closure::<dyn Fn(f64, f64, f64, f64)>::new(
            move |start_pct: f64,
                  end_pct: f64,
                  start_val: f64,
                  end_val: f64| {
                let z = kpi::ZoomWindow {
                    start_pct,
                    end_pct,
                    start_value: start_val.is_finite().then_some(start_val),
                    end_value: end_val.is_finite().then_some(end_val),
                };
                if z.is_active() {
                    let _ = set_zoom_window.try_set(Some(z));
                } else {
                    let _ = set_zoom_window.try_set(None);
                }
            },
        );
        register_chart_zoom_handler(&cid_reg, cb.as_ref().unchecked_ref());
        let holder = StoredValue::new_local(Some(cb));
        let cid_unreg = cid.clone();
        // Close the category chart switcher on Escape.
        let esc_cb = Closure::<dyn Fn(leptos::ev::KeyboardEvent)>::new(
            move |ev: leptos::ev::KeyboardEvent| {
                if ev.key() == "Escape" && switcher_open.get_untracked() {
                    let _ = set_switcher_open.try_set(false);
                }
            },
        );
        if let Some(doc) = leptos::prelude::window().document() {
            let _ = doc.add_event_listener_with_callback(
                "keydown",
                esc_cb.as_ref().unchecked_ref(),
            );
        }
        let esc_holder = StoredValue::new_local(Some(esc_cb));
        // Detect standard Fullscreen API support post-hydration (avoids dead
        // buttons on iOS Safari / legacy webkit-only browsers and keeps
        // SSR/hydrate DOM identical).
        Effect::new(move |_| {
            if let Some(doc) = leptos::prelude::window().document() {
                let supported = leptos::web_sys::js_sys::Reflect::get(
                    &doc,
                    &wasm_bindgen::JsValue::from_str("fullscreenEnabled"),
                )
                .ok()
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
                let _ = set_fs_supported.try_set(supported);
            }
        });
        let fs_cb = Closure::<dyn Fn()>::new(move || {
            let active = leptos::prelude::window()
                .document()
                .and_then(|doc| doc.fullscreen_element())
                .is_some_and(|el| el.id() == "single-chart-card");
            let _ = set_is_fullscreen.try_set(active);
        });
        if let Some(doc) = leptos::prelude::window().document() {
            let _ = doc.add_event_listener_with_callback(
                "fullscreenchange",
                fs_cb.as_ref().unchecked_ref(),
            );
        }
        let fs_holder = StoredValue::new_local(Some(fs_cb));
        on_cleanup(move || {
            unregister_chart_zoom_handler(&cid_unreg);
            let _ = holder.try_update_value(|slot| slot.take());
            let _ = esc_holder.try_update_value(|slot| {
                if let Some(cb) = slot.take() {
                    if let Some(doc) = leptos::prelude::window().document() {
                        let _ = doc.remove_event_listener_with_callback(
                            "keydown",
                            cb.as_ref().unchecked_ref(),
                        );
                    }
                }
            });
            let _ = fs_holder.try_update_value(|slot| {
                if let Some(cb) = slot.take() {
                    if let Some(doc) = leptos::prelude::window().document() {
                        let _ = doc.remove_event_listener_with_callback(
                            "fullscreenchange",
                            cb.as_ref().unchecked_ref(),
                        );
                        // Reparent portaled modals/tooltips back to <body>
                        // synchronously BEFORE Leptos detaches `#single-chart-card`
                        // or `exit_fullscreen()` queues an async event.
                        restore_fullscreen_overlays();
                        if doc
                            .fullscreen_element()
                            .is_some_and(|el| el.id() == "single-chart-card")
                        {
                            doc.exit_fullscreen();
                        }
                    }
                }
            });
        });
    }

    let active_overlay_count = Signal::derive(move || {
        if !meta.supports_overlays() {
            return 0usize;
        }
        let flags = overlay_flags.get();
        usize::from(flags.halvings)
            + usize::from(flags.bip_activations)
            + usize::from(flags.core_releases)
            + usize::from(flags.events)
            + usize::from(state.overlay_price.get())
            + usize::from(state.overlay_chain_size.get())
            + usize::from(compare_meta.get().is_some())
    });
    let rail_toggle_label_full = if meta.supports_overlays() {
        "Key facts & Overlays"
    } else {
        "Key facts"
    };
    let rail_toggle_label_short = if meta.supports_overlays() {
        "Facts & Overlays"
    } else {
        "Key facts"
    };

    let is_zoomed = Signal::derive(move || {
        zoom_window.get().is_some_and(kpi::ZoomWindow::is_active)
    });
    let active_unit = Signal::derive(move || {
        if matches!(meta.source, Source::Fees) && fee_sats.get() {
            registry::Unit::Sats
        } else {
            meta.unit
        }
    });
    let live_tip_height = Memo::new(move |_| {
        state
            .cached_live
            .get()
            .map(|s| s.blockchain.blocks)
            .filter(|&h| h > 0)
    });
    let trigger_png_download = {
        let cid_png = cid.clone();
        move || {
            let u = active_unit.get_untracked();
            let (latest_str, delta_str) = match kpis.get_untracked() {
                Kpis::Series { first, last, .. } => {
                    let latest_s = u.qualify(&fmt_num(last));
                    let change = last - first;
                    let delta_s = if meta.reports_change()
                        && first != 0.0
                        && (last / first).abs() < PCT_MEANINGFUL_RATIO
                    {
                        let p = change / first.abs() * 100.0;
                        format!("{p:+.1}%")
                    } else {
                        String::new()
                    };
                    (latest_s, delta_s)
                }
                Kpis::Bands { total_latest, .. } => {
                    (u.qualify(&fmt_num(total_latest)), String::new())
                }
                _ => (String::new(), String::new()),
            };
            let is_daily = resolved_daily.get_untracked();
            let ma_label = match ma_mode.get_untracked() {
                crate::stats::charts::MaMode::Auto => String::new(),
                crate::stats::charts::MaMode::Off => "Raw".to_string(),
                crate::stats::charts::MaMode::Window(n) => {
                    if is_daily {
                        format!("{n}D MA")
                    } else {
                        format!("{n}b MA")
                    }
                }
            };
            let meta_payload = serde_json::json!({
                "slug": meta.slug,
                "range": range.get_untracked().to_uppercase(),
                "resolution": if is_daily { "Daily" } else { "Per-block" },
                "scale": if log_scale.get_untracked() && meta.supports_log() { "Log" } else { "Linear" },
                "ma": ma_label,
                "compare": compare_meta.get_untracked().map(|c| c.title).unwrap_or_default(),
                "zoomed": is_zoomed.get_untracked(),
                "latest": latest_str,
                "delta": delta_str,
                "tipHeight": live_tip_height.get_untracked(),
                "dateUtc": chrono::Utc::now().format("%Y-%m-%d").to_string(),
            });
            download_chart_png(&cid_png, meta.title, &meta_payload.to_string());
        }
    };
    let category_charts = registry::charts_in_category(meta.category);
    let (prev_chart, next_chart) = registry::category_neighbors(meta);
    let show_resolution_badge = !matches!(
        meta.shape,
        registry::Shape::Donut
            | registry::Shape::Gauge
            | registry::Shape::Histogram
    );
    let mode = move || {
        if resolved_daily.get() {
            "1 point = 1 day".to_string()
        } else {
            "1 point = 1 block".to_string()
        }
    };
    let title_tag = format!("{} | Bitcoin Chart | We Hodl BTC", meta.title);
    let desc_tag = meta_description(meta);

    // Self-referential, absolute, and deliberately without the query string.
    // This page accepts `?range=`, `?overlays=`, `?compare=` and two custom
    // dates, so without a canonical every combination a reader shares is a
    // separate indexable URL for the same page.
    let canonical =
        format!("https://www.wehodlbtc.com/observatory/chart/{}", meta.slug);
    let dataset_ld = crate::extras::schema::chart_dataset_json_ld(
        meta.title,
        meta.slug,
        meta.category.label(),
        &desc_tag,
    );
    let cat_crumb = match meta.category {
        registry::Category::Network => "Network Charts",
        registry::Category::Fees => "Fee Charts",
        registry::Category::Mining => "Mining Charts",
        registry::Category::Embedded => "Embedded Data Charts",
        registry::Category::PostQuantum => "Post-Quantum Charts",
    };
    let crumb_ld = crate::extras::schema::observatory_breadcrumbs(&[
        (cat_crumb, meta.category.page_path()),
        (meta.title, ""),
    ]);

    let og_image = format!(
        "https://www.wehodlbtc.com/api/stats/og/chart/{}.png",
        meta.slug
    );

    view! {
        <Title text=title_tag.clone()/>
        <Meta name="description" content=desc_tag.clone()/>
        <crate::extras::schema::SocialMeta
            title=title_tag
            description=desc_tag
            url=canonical.clone()
            image=og_image
        />
        <Link rel="canonical" href=canonical/>
        <crate::extras::schema::JsonLd data=dataset_ld/>
        <crate::extras::schema::JsonLd data=crumb_ld/>

        // Breadcrumb + Category Quick-Switcher + Prev/Next surfing (left) & Quiet Resolution (right)
        <div class="mb-2 lg:mb-2.5 flex flex-wrap items-center justify-between gap-2 text-xs sm:text-sm">
            <div class="flex flex-wrap items-center gap-2 min-w-0">
                <div class="flex items-center gap-2 relative min-w-0">
                    <a
                        href=meta.category.page_path()
                        class="text-white/85 hover:text-[#f7931a] transition-colors shrink-0 font-medium"
                    >
                        {meta.category.label()} " charts"
                    </a>
                    <span class="text-white/55 shrink-0">"/"</span>
                    <button
                        type="button"
                        class="inline-flex items-center gap-1.5 px-2.5 py-1 rounded-lg bg-white/[0.07] hover:bg-white/[0.12] border border-white/15 hover:border-[#f7931a]/50 text-white font-medium transition-colors cursor-pointer min-w-0"
                        aria-expanded=move || switcher_open.get()
                        on:click=move |_| set_switcher_open.update(|v| *v = !*v)
                    >
                        <span class="truncate">{meta.title}</span>
                        <svg class="w-3.5 h-3.5 text-white/80 shrink-0" fill="none" stroke="currentColor" viewBox="0 0 24 24" stroke-width="2">
                            <path stroke-linecap="round" stroke-linejoin="round" d="m19.5 8.25-7.5 7.5-7.5-7.5"/>
                        </svg>
                    </button>
                    <Show when=move || switcher_open.get()>
                        <div
                            class="fixed inset-0 z-30"
                            on:click=move |_| set_switcher_open.set(false)
                        ></div>
                        <div class="absolute top-full left-0 mt-1.5 w-72 max-h-80 overflow-y-auto bg-[#0b1d30] border border-white/20 rounded-xl p-1.5 shadow-2xl shadow-black/60 z-40">
                            <p class="px-2.5 py-1.5 text-xs font-semibold uppercase tracking-wider text-white/80">
                                {meta.category.label()} " charts (" {category_charts.len()} ")"
                            </p>
                            {category_charts.iter().map(|c| {
                                let is_cur = c.slug == meta.slug;
                                view! {
                                    <a
                                        href=format!("/observatory/chart/{}", c.slug)
                                        class=if is_cur {
                                            "flex items-center justify-between px-2.5 py-1.5 rounded-lg text-sm bg-[#f7931a]/15 text-[#f7931a] font-semibold"
                                        } else {
                                            "flex items-center justify-between px-2.5 py-1.5 rounded-lg text-sm text-white/90 hover:bg-white/[0.08] hover:text-white transition-colors"
                                        }
                                        on:click=move |_| set_switcher_open.set(false)
                                    >
                                        <span class="truncate">{c.title}</span>
                                        {(!is_cur).then(|| view! { <span class="text-white/55 ml-2 shrink-0">"\u{2192}"</span> })}
                                    </a>
                                }
                            }).collect_view()}
                            <div class="mt-1.5 pt-1.5 border-t border-white/10 space-y-1">
                                <p class="px-2.5 pt-0.5 text-[0.65rem] font-semibold uppercase tracking-wider text-white/55">
                                    "Categories"
                                </p>
                                <div class="flex flex-wrap gap-1 px-1.5 pb-1">
                                    {[
                                        ("/observatory/charts/network", "Network", registry::Category::Network),
                                        ("/observatory/charts/fees", "Fees", registry::Category::Fees),
                                        ("/observatory/charts/mining", "Mining", registry::Category::Mining),
                                        ("/observatory/charts/embedded", "Embedded", registry::Category::Embedded),
                                        ("/observatory/charts/post-quantum", "Post-Quantum", registry::Category::PostQuantum),
                                    ].into_iter().map(|(href, label, cat)| {
                                        let is_active = cat == meta.category;
                                        view! {
                                            <a
                                                href=href
                                                class=if is_active {
                                                    "px-2 py-0.5 rounded-md text-xs font-semibold bg-[#f7931a]/15 text-[#f7931a] border border-[#f7931a]/35"
                                                } else {
                                                    "px-2 py-0.5 rounded-md text-xs font-medium text-white/80 hover:text-white bg-white/[0.05] hover:bg-white/[0.10] border border-white/10 transition-colors"
                                                }
                                                on:click=move |_| set_switcher_open.set(false)
                                            >
                                                {label}
                                            </a>
                                        }
                                    }).collect_view()}
                                </div>
                                <a
                                    href="/observatory/charts/network"
                                    class="flex items-center justify-between px-2.5 py-1.5 rounded-lg text-xs font-medium text-[#f7931a] hover:bg-white/[0.06] transition-colors"
                                    on:click=move |_| set_switcher_open.set(false)
                                >
                                    <span>"Browse all charts"</span>
                                    <span>"\u{2192}"</span>
                                </a>
                            </div>
                        </div>
                    </Show>
                </div>
                {(prev_chart.is_some() || next_chart.is_some()).then(|| view! {
                    <div class="inline-flex items-center rounded-lg bg-[#0d2137] border border-white/15 overflow-hidden text-xs font-medium shrink-0">
                        {prev_chart.map(|p| view! {
                            <a
                                href=format!("/observatory/chart/{}", p.slug)
                                aria-label=format!("Previous chart: {}", p.title)
                                data-tip=format!("Previous: {}", p.title)
                                class="px-2.5 py-1 text-white/90 hover:text-[#f7931a] hover:bg-white/[0.07] transition-colors"
                            >
                                "\u{2190} Prev"
                            </a>
                        })}
                        {next_chart.map(|n| view! {
                            <a
                                href=format!("/observatory/chart/{}", n.slug)
                                aria-label=format!("Next chart: {}", n.title)
                                data-tip=format!("Next: {}", n.title)
                                class="px-2.5 py-1 border-l border-white/15 text-white/90 hover:text-[#f7931a] hover:bg-white/[0.07] transition-colors"
                            >
                                "Next \u{2192}"
                            </a>
                        })}
                    </div>
                })}
            </div>

            {show_resolution_badge.then(|| view! {
                <span class="hidden sm:inline-flex items-center gap-1.5 text-xs font-mono text-white/85 shrink-0">
                    <span>{mode}</span>
                    <MetricTip tip=CHART_RESOLUTION label="Chart resolution"/>
                </span>
            })}
        </div>

        <div class=move || if rail_open.get() {
            "grid grid-cols-1 lg:grid-cols-[1fr_17.5rem] xl:grid-cols-[1fr_19rem] 2xl:grid-cols-[1fr_20rem] gap-3 lg:gap-4 items-start"
        } else {
            "grid grid-cols-1 gap-3 lg:gap-4 items-start"
        }>
            // -- chart column --
            <div
                id="single-chart-card"
                class="bg-[#0d2137] border border-white/10 rounded-2xl p-3 sm:p-4 lg:px-5 lg:py-3.5 min-w-0 lg:col-start-1 lg:row-start-1"
            >
                <div class="flex flex-col gap-2 mb-2 lg:mb-2.5 shrink-0">
                    <div class="flex flex-wrap items-start justify-between gap-x-4 gap-y-2">
                        <div class="flex-[1_1_20rem] min-w-0">
                            <h1 class="text-lg sm:text-xl xl:text-[1.375rem] text-white font-semibold leading-snug">{meta.title}</h1>
                            <p class="sc-fullscreen-hide-short text-xs sm:text-sm text-white/85 mt-0.5 leading-snug">{move || {
                                if resolved_daily.get() {
                                    meta.desc_daily
                                } else {
                                    meta.desc_per_block
                                }
                            }}</p>
                        </div>

                        <div class="flex flex-wrap items-start gap-2 min-w-0 ml-auto justify-end">
                            {meta.supports_log().then(|| view! {
                                <ScaleSwitch
                                    on=log_scale
                                    set_on=set_log_scale
                                    axis_label=Signal::derive(move || if has_right_axis.get() {
                                        meta.unit.label().to_string()
                                    } else {
                                        String::new()
                                    })
                                    title_log="Logarithmic value axis (equal steps = equal multiples; positive values only)"
                                />
                            })}
                            <Show when=move || has_right_axis.get()>
                                <ScaleSwitch
                                    on=right_log_scale
                                    set_on=set_right_log_scale
                                    axis_label=Signal::derive(move || right_axis_label(&overlay_flags.get(), compare_meta.get()))
                                    title_log="Logarithmic right axis for the price overlay, chain size, or compared chart (positive values only)"
                                    explain=false
                                />
                            </Show>
                            <RailRange
                                resolved_daily=resolved_daily
                                has_daily=meta.has_daily()
                                show_resolution_badge=false
                            />
                            // Prominent desktop rail toggle (hidden in fullscreen via CSS)
                            <button
                                type="button"
                                class=move || if rail_open.get() {
                                    "sc-rail-toggle hidden lg:inline-flex items-center gap-1.5 h-8 px-2.5 rounded-lg bg-white/[0.06] hover:bg-white/[0.12] border border-white/15 hover:border-[#f7931a]/50 text-xs font-medium text-white/85 hover:text-[#f7931a] focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 transition-colors cursor-pointer whitespace-nowrap shrink-0"
                                } else {
                                    "sc-rail-toggle hidden lg:inline-flex items-center gap-1.5 h-8 px-2.5 rounded-lg bg-[#f7931a]/14 hover:bg-[#f7931a]/24 border border-[#f7931a]/50 hover:border-[#f7931a]/80 text-xs font-semibold text-[#f7931a] shadow-[0_0_16px_rgba(247,147,26,0.12)] focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 transition-colors cursor-pointer whitespace-nowrap shrink-0"
                                }
                                aria-controls="single-chart-rail"
                                aria-expanded=move || if rail_open.get() { "true" } else { "false" }
                                data-tip=move || if rail_open.get() {
                                    "Hide side panel and expand chart to full width"
                                } else if meta.supports_overlays() {
                                    "Open Key facts, event markers, and chart overlays"
                                } else {
                                    "Open Key facts and related charts"
                                }
                                on:click=move |_| set_rail_open.update(|v| *v = !*v)
                            >
                                {move || if rail_open.get() {
                                    view! {
                                        <span>"Hide panel"</span>
                                        <svg class="w-3.5 h-3.5 shrink-0" fill="none" stroke="currentColor" viewBox="0 0 24 24" stroke-width="2" aria-hidden="true">
                                            <path stroke-linecap="round" stroke-linejoin="round" d="M13 5l7 7-7 7M5 5l7 7-7 7"/>
                                        </svg>
                                    }.into_any()
                                } else {
                                    let count = active_overlay_count.get();
                                    view! {
                                        <svg class="w-3.5 h-3.5 shrink-0" fill="none" stroke="currentColor" viewBox="0 0 24 24" stroke-width="1.9" aria-hidden="true">
                                            <rect x="3" y="4" width="18" height="16" rx="2"/>
                                            <path stroke-linecap="round" d="M15 4v16"/>
                                        </svg>
                                        <span class="xl:hidden">{rail_toggle_label_short}</span>
                                        <span class="hidden xl:inline">{rail_toggle_label_full}</span>
                                        {(count > 0).then(|| view! {
                                            <span class="inline-flex items-center justify-center min-w-[1.125rem] h-[1.125rem] px-1 rounded-full bg-[#f7931a] text-[#0d2137] text-[0.65rem] font-bold font-mono tabular-nums leading-none">
                                                {count}
                                                <span class="sr-only">" active overlays"</span>
                                            </span>
                                        })}
                                    }.into_any()
                                }}
                            </button>
                            // Native browser fullscreen toggle (revealed post-hydration when supported)
                            <button
                                type="button"
                                class=move || if fs_supported.get() {
                                    "inline-flex items-center justify-center w-8 h-8 rounded-lg bg-white/[0.06] hover:bg-white/[0.12] border border-white/15 hover:border-[#f7931a]/55 text-white/80 hover:text-[#f7931a] focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 transition-colors cursor-pointer shrink-0"
                                } else {
                                    "hidden"
                                }
                                aria-pressed=move || if is_fullscreen.get() { "true" } else { "false" }
                                aria-label="Fullscreen chart"
                                data-tip=move || if is_fullscreen.get() { "Exit fullscreen (Esc)" } else { "Expand chart to full monitor" }
                                on:click=move |_| {
                                    #[cfg(feature = "hydrate")]
                                    {
                                        let doc = leptos::prelude::document();
                                        if doc.fullscreen_element().is_some() {
                                            doc.exit_fullscreen();
                                        } else if let Some(el) = doc.get_element_by_id("single-chart-card") {
                                            let _ = el.request_fullscreen();
                                        }
                                    }
                                }
                            >
                                {move || if is_fullscreen.get() {
                                    view! {
                                        <svg class="w-4 h-4" fill="none" stroke="currentColor" viewBox="0 0 24 24" stroke-width="2" aria-hidden="true">
                                            <path stroke-linecap="round" stroke-linejoin="round" d="M9 9V4.5M9 9H4.5M9 9 3.75 3.75M9 15v4.5M9 15H4.5M9 15l-5.25 5.25M15 9h4.5M15 9V4.5M15 9l5.25-5.25M15 15h4.5M15 15v4.5m0-4.5 5.25 5.25"/>
                                        </svg>
                                    }.into_any()
                                } else {
                                    view! {
                                        <svg class="w-4 h-4" fill="none" stroke="currentColor" viewBox="0 0 24 24" stroke-width="2" aria-hidden="true">
                                            <path stroke-linecap="round" stroke-linejoin="round" d="M3.75 3.75v4.5m0-4.5h4.5m-4.5 0L9 9M3.75 20.25v-4.5m0 4.5h4.5m-4.5 0L9 15M20.25 3.75h-4.5m4.5 0v4.5m0-4.5L15 9m5.25 11.25h-4.5m4.5 0v-4.5m0 4.5L15 15"/>
                                        </svg>
                                    }.into_any()
                                }}
                            </button>
                        </div>
                    </div>

                    // Hero stat readout: Latest reading + delta + historical percentile
                    <div class="sc-fullscreen-hide-short">
                        <HeroStatReadout
                            kpis=kpis
                            unit=active_unit
                            reports_change=meta.reports_change()
                            range=range
                            is_zoomed=is_zoomed
                        />
                    </div>
                </div>

                <div
                    id="single-chart-stage"
                    class="relative w-full h-[62svh] min-h-[320px] max-h-[560px] sm:h-[64svh] sm:max-h-[640px] lg:h-[calc(100svh-17.5rem)] lg:min-h-[420px] lg:max-h-[1060px]"
                >
                    <Chart id=cid.clone() option=option class="w-full h-full".to_string()/>
                    <Show when=move || daily_gap.get()>
                        <div class="absolute inset-0 flex items-center justify-center bg-[#0d2137] rounded-xl px-6">
                            <div class="text-center max-w-sm">
                                <p class="text-white text-sm font-medium mb-1">"Not available at this range"</p>
                                <p class="text-white/80 text-xs mb-3">
                                    "This chart is computed per block. Pick 1M or shorter."
                                </p>
                                <button
                                    type="button"
                                    on:click=move |_| {
                                        set_custom_from.set(None);
                                        set_custom_to.set(None);
                                        set_range.set("1m".to_string());
                                    }
                                    class="inline-flex items-center gap-1.5 px-3 py-1.5 rounded-lg text-xs font-semibold bg-[#f7931a]/15 hover:bg-[#f7931a]/25 text-[#f7931a] border border-[#f7931a]/45 hover:border-[#f7931a]/75 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 transition-colors cursor-pointer"
                                >
                                    "Switch to 1M"
                                </button>
                            </div>
                        </div>
                    </Show>
                    <Show when=move || load_failed.get()>
                        <div class="absolute inset-0 flex items-center justify-center bg-[#0d2137] rounded-xl">
                            <DataLoadError on_retry=Callback::new(move |_| {
                                match meta.source {
                                    Source::Mining(_) => mining_data.refetch(),
                                    Source::Extended(_) => extended_data.refetch(),
                                    Source::MergedMining => merged_data.refetch(),
                                    _ => state.dashboard_data.refetch(),
                                }
                            })/>
                        </div>
                    </Show>
                    <Show when=move || !load_failed.get() && !daily_gap.get() && (option.get().is_empty() || data_loading.get())>
                        <div class="absolute inset-0 flex items-center justify-center bg-[#0d2137] rounded-xl">
                            <span class="text-sm text-white/80">"Loading chart data..."</span>
                        </div>
                    </Show>
                </div>

                // Above-the-fold bottom action strip: MA smoothing + chart controls (left) & Exports/Share (right)
                <div class="sc-fullscreen-hide-short mt-2.5 pt-2.5 border-t border-white/10 flex flex-wrap items-center justify-between gap-2.5 shrink-0">
                    <div class="flex flex-wrap items-center gap-3">
                        {meta.supports_ma_toggle().then(|| view! {
                            <Show when=move || !daily_gap.get()>
                                <div class="flex items-center gap-2">
                                    <span class="inline-flex items-center gap-1 text-xs font-semibold text-white/90">
                                        <span>"MA"</span>
                                        <MetricTip tip=CHART_MOVING_AVERAGE label="Moving average"/>
                                    </span>
                                    <div class=SEGMENTED_GROUP>
                                        <button
                                            type="button"
                                            class=move || segmented_button_subtle(ma_mode.get() == crate::stats::charts::MaMode::Auto)
                                            data-tip="Default moving average for this chart"
                                            on:click=move |_| set_ma_mode.set(crate::stats::charts::MaMode::Auto)
                                        >"Auto"</button>
                                        <button
                                            type="button"
                                            class=move || segmented_button_subtle(ma_mode.get() == crate::stats::charts::MaMode::Off)
                                            data-tip="Show raw plotted points only"
                                            on:click=move |_| set_ma_mode.set(crate::stats::charts::MaMode::Off)
                                        >"Off"</button>
                                        <button
                                            type="button"
                                            class=move || {
                                                let w = if resolved_daily.get() { 7 } else { 144 };
                                                segmented_button_subtle(ma_mode.get() == crate::stats::charts::MaMode::Window(w))
                                            }
                                            aria-label=move || if resolved_daily.get() { "7-day trailing moving average" } else { "144-block trailing moving average" }
                                            data-tip="Short trailing moving average (7 days daily, 144 blocks per-block)"
                                            on:click=move |_| {
                                                let w = if resolved_daily.get_untracked() { 7 } else { 144 };
                                                set_ma_mode.set(crate::stats::charts::MaMode::Window(w));
                                            }
                                        >{move || if resolved_daily.get() { "7D" } else { "144b" }}</button>
                                        <button
                                            type="button"
                                            class=move || {
                                                let w = if resolved_daily.get() { 30 } else { 1008 };
                                                segmented_button_subtle(ma_mode.get() == crate::stats::charts::MaMode::Window(w))
                                            }
                                            aria-label=move || if resolved_daily.get() { "30-day trailing moving average" } else { "1,008-block trailing moving average" }
                                            data-tip="Long trailing moving average (30 days daily, 1,008 blocks per-block)"
                                            on:click=move |_| {
                                                let w = if resolved_daily.get_untracked() { 30 } else { 1008 };
                                                set_ma_mode.set(crate::stats::charts::MaMode::Window(w));
                                            }
                                        >{move || if resolved_daily.get() { "30D" } else { "1008b" }}</button>
                                    </div>
                                </div>
                            </Show>
                        })}

                        {matches!(meta.source, Source::FullnessDist | Source::TimeDist).then(|| view! {
                            <div class="flex items-center gap-2">
                                <span class="inline-flex items-center gap-1 text-xs font-semibold text-white/90">
                                    <span>"Show as"</span>
                                    <MetricTip tip=CHART_DISTRIBUTION_MODE label="Histogram display mode"/>
                                </span>
                                <div class=SEGMENTED_GROUP>
                                    <button
                                        type="button"
                                        class=move || segmented_button_subtle(pct_mode.get())
                                        on:click=move |_| set_pct_mode.set(true)
                                    >"%"</button>
                                    <button
                                        type="button"
                                        class=move || segmented_button_subtle(!pct_mode.get())
                                        on:click=move |_| set_pct_mode.set(false)
                                    >"count"</button>
                                </div>
                            </div>
                        })}

                        {matches!(meta.source, Source::Fees).then(|| view! {
                            <div class="flex items-center gap-2">
                                <span class="inline-flex items-center gap-1 text-xs font-semibold text-white/90">
                                    <span>"Unit"</span>
                                    <MetricTip tip=CHART_FEE_UNIT label="Fee unit"/>
                                </span>
                                <div class=SEGMENTED_GROUP>
                                    <button
                                        type="button"
                                        class=move || segmented_button_subtle(!fee_sats.get())
                                        on:click=move |_| set_fee_sats.set(false)
                                    >"BTC"</button>
                                    <button
                                        type="button"
                                        class=move || segmented_button_subtle(fee_sats.get())
                                        on:click=move |_| set_fee_sats.set(true)
                                    >"sats"</button>
                                </div>
                            </div>
                        })}

                        {matches!(meta.slug, "median-rate" | "fee-heatmap").then(|| view! {
                            <Show when=move || !daily_gap.get()>
                                <div class="flex items-center gap-2">
                                    <span class="inline-flex items-center gap-1 text-xs font-semibold text-white/90">
                                        <span>"Weighting"</span>
                                        <MetricTip tip=CHART_FEE_WEIGHTING label="Fee rate weighting"/>
                                    </span>
                                    <div class=SEGMENTED_GROUP>
                                        <button
                                            type="button"
                                            class=move || segmented_button_subtle(fee_weighted.get())
                                            data-tip="Weights each transaction by its virtual size in vbytes, matching Bitcoin Core and mempool.space"
                                            on:click=move |_| set_fee_weighted.set(true)
                                        >"By vbyte"</button>
                                        <button
                                            type="button"
                                            class=move || segmented_button_subtle(!fee_weighted.get())
                                            data-tip="Gives every transaction one equal vote, showing what the typical transaction paid"
                                            on:click=move |_| set_fee_weighted.set(false)
                                        >"By tx"</button>
                                    </div>
                                </div>
                            </Show>
                        })}
                    </div>

                    <div class="flex flex-wrap items-center gap-1.5 sm:gap-2">
                        <ExportButton
                            label="PNG"
                            hint="Download a 2x annotated PNG with title, active range/scale, and node-verified attribution"
                            highlight=true
                            on_click=trigger_png_download
                        />
                        <ExportButton
                            label="CSV"
                            hint="Download the plotted series as comma-separated values"
                            on_click={
                                let id = cid.clone();
                                move || download_chart_csv(&id, meta.title, &range.get_untracked())
                            }
                        />
                        <ExportButton
                            label="JSON"
                            hint="Download the plotted series as JSON, with block heights where available"
                            on_click={
                                let id = cid.clone();
                                move || download_chart_json(&id, meta.title, &range.get_untracked())
                            }
                        />
                        <CopyPageLinkButton/>
                    </div>
                </div>
            </div>

            // -- about & formula/citation card --
            <div class="bg-[#0d2137] border border-white/10 rounded-2xl p-4 lg:p-5 lg:col-start-1 lg:row-start-2">
                <h2 class="text-xs uppercase tracking-widest text-white font-bold mb-3">
                    "About this metric"
                </h2>
                {match meta.about {
                    Some(copy) => view! {
                        <div class="space-y-3 max-w-3xl lg:max-w-[72rem] lg:grid lg:grid-cols-2 lg:gap-x-10 lg:gap-y-0 lg:space-y-0 lg:items-start">
                            {copy.definition.map(|d| view! {
                                <div class="space-y-3 max-w-[34rem]">
                                {d.split("\n\n")
                                    .enumerate()
                                    .map(|(i, para)| view! {
                                        <div>
                                            {(i == 0).then(|| view! {
                                                <h3 class=ABOUT_LABEL>"Definition"</h3>
                                            })}
                                            <p class="text-sm text-white/90 leading-relaxed">
                                                {copy_with_links(para)}
                                            </p>
                                        </div>
                                    })
                                    .collect_view()}
                                </div>
                            })}
                            <div class="space-y-3 max-w-[34rem]">
                            {copy.technical.split("\n\n")
                                .enumerate()
                                .map(|(i, para)| view! {
                                    <div>
                                        {(i == 0).then(|| view! {
                                            <h3 class=ABOUT_LABEL>
                                                "How it is measured"
                                            </h3>
                                        })}
                                        <p class="text-sm text-white/90 leading-relaxed">
                                            {copy_with_links(para)}
                                        </p>
                                    </div>
                                })
                                .collect_view()}
                            </div>
                        </div>
                    }.into_any(),
                    None => view! { <div></div> }.into_any(),
                }}

                <FormulaCitationDrawer
                    meta=meta
                    resolved_daily=resolved_daily
                    range=range
                    compare=compare
                    tip_height=live_tip_height
                />

                <p class="text-xs text-white/80 mt-3">
                    "Measured from my own Bitcoin node. "
                    <a href="/observatory/learn/methodology" class="text-white underline decoration-white/35 hover:text-[#f7931a] hover:decoration-[#f7931a] transition-colors">
                        "Methodology"
                    </a>
                </p>
            </div>

            // -- right sticky rail --
            <aside
                id="single-chart-rail"
                tabindex="-1"
                class=move || if rail_open.get() {
                    "space-y-3.5 lg:col-start-2 lg:row-start-1 lg:row-span-2 lg:sticky lg:top-[4.25rem] focus:outline-none"
                } else {
                    "space-y-3.5 lg:hidden focus:outline-none"
                }
            >
                <RailSection
                    title="Key facts"
                    tip=CHART_KEY_FACTS
                >
                    <div class="flex items-center justify-between gap-2 mb-2.5">
                        <p class=move || if is_zoomed.get() {
                            "text-xs uppercase tracking-wider text-[#f7931a] font-semibold"
                        } else {
                            "text-xs uppercase tracking-wider text-white/80 font-medium"
                        }>
                            {move || if is_zoomed.get() {
                                "over zoomed window"
                            } else {
                                "over selected range"
                            }}
                        </p>
                        <Show when=move || is_zoomed.get()>
                            <button
                                type="button"
                                class="px-2.5 py-0.5 text-xs font-semibold rounded-md bg-[#f7931a]/20 border border-[#f7931a]/55 text-[#f7931a] hover:bg-[#f7931a]/30 transition-colors cursor-pointer"
                                on:click={
                                    let cid_rst = cid.clone();
                                    move |_| {
                                        set_zoom_window.set(None);
                                        reset_chart_zoom(&cid_rst);
                                    }
                                }
                            >
                                "Reset zoom"
                            </button>
                        </Show>
                    </div>
                    <KeyFacts
                        kpis=kpis
                        reports_change=meta.reports_change()
                        unit=active_unit
                    />
                    {move || compare_kpis.get().map(|(c, k)| {
                        let body = if matches!(k, kpi::Kpis::Loading) {
                            view! {
                                <p class="text-xs text-white/75">"Loading..."</p>
                            }.into_any()
                        } else if matches!(k, kpi::Kpis::Unavailable) {
                            view! {
                                <p class="text-xs text-white/80 leading-relaxed">
                                    "Nothing to draw over this range, so it is not on the chart. Try a longer one."
                                </p>
                            }.into_any()
                        } else {
                            view! {
                                <KeyFacts kpis=Signal::derive(move || k.clone()) unit=c.unit reports_change=c.reports_change()/>
                            }.into_any()
                        };
                        view! {
                            <div class="border-t border-white/10 mt-3 pt-3">
                                <p class="text-xs uppercase tracking-wider text-info-text font-semibold mb-2 flex items-center gap-1.5">
                                    <span class="inline-block w-2 h-2 rounded-full bg-info shrink-0"></span>
                                    {c.title}
                                </p>
                                {body}
                            </div>
                        }
                    })}
                </RailSection>

                {meta.supports_overlays().then(|| view! {
                    <RailSection
                        title="Overlays"
                        tip=CHART_OVERLAYS_SECTION
                    >
                        <OverlayToggles
                            meta=meta
                            compare=compare
                            set_compare=set_compare
                            compare_meta=compare_meta
                            compare_holds_axis=compare_holds_axis
                            daily=resolved_daily
                        />
                    </RailSection>
                })}

                {
                    let rel = registry::related(meta, 4);
                    (!rel.is_empty()).then(|| view! {
                        <div class="hidden lg:block">
                            <RailSection
                                title="Related"
                                tip=CHART_RELATED_SECTION
                            >
                                <div class="space-y-1">
                                    {rel.into_iter().map(|r| view! {
                                        <a
                                            href=format!("/observatory/chart/{}", r.slug)
                                            class="flex items-center justify-between px-2 py-1.5 -mx-2 rounded-lg text-sm text-white/90 hover:text-[#f7931a] hover:bg-white/[0.06] transition-colors"
                                        >
                                            <span class="truncate">{r.title}</span>
                                            <span class="text-white/55 text-xs ml-2 shrink-0">"\u{2192}"</span>
                                        </a>
                                    }).collect_view()}
                                </div>
                            </RailSection>
                        </div>
                    })
                }
            </aside>
        </div>

        // Mobile Related links (desktop copy lives in the right rail above)
        {
            let rel = registry::related(meta, 4);
            (!rel.is_empty()).then(|| view! {
                <div class="mt-3 lg:hidden">
                    <RailSection
                        title="Related"
                        tip=CHART_RELATED_SECTION
                    >
                        <div class="flex flex-col sm:flex-row sm:flex-wrap gap-1.5">
                            {rel.into_iter().map(|r| view! {
                                <a
                                    href=format!("/observatory/chart/{}", r.slug)
                                    class="block sm:inline-block text-center sm:text-left px-2.5 py-1.5 rounded-lg bg-white/5 text-sm text-white/85 hover:text-[#f7931a] hover:bg-white/10 transition-colors"
                                >
                                    {r.title}
                                </a>
                            }).collect_view()}
                        </div>
                    </RailSection>
                </div>
            })
        }
        // Symmetric right-edge pull-tab on wide displays (`xl+`) when the side
        // panel is collapsed, mirroring the left `CHARTS` drawer tab so Key
        // facts & Overlays stay unmistakably discoverable on large monitors.
        <button
            type="button"
            class=move || if rail_open.get() {
                "hidden"
            } else {
                "fixed right-0 top-1/3 -translate-y-1/4 h-[20vh] min-h-[7rem] w-8 hidden xl:flex flex-col items-center justify-center gap-2 bg-[#0d2137] border-[3px] border-r-0 border-[#f7931a]/70 hover:border-[#f4a949] rounded-l-lg cursor-pointer hover:bg-[#143050] hover:w-9 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 transition-all group shadow-lg shadow-black/30 z-20"
            }
            aria-controls="single-chart-rail"
            aria-expanded=move || if rail_open.get() { "true" } else { "false" }
            aria-label=if meta.supports_overlays() {
                "Open Key facts and Overlays panel"
            } else {
                "Open Key facts panel"
            }
            data-tip=if meta.supports_overlays() {
                "Open Key facts, event markers, and chart overlays"
            } else {
                "Open Key facts and related charts"
            }
            on:click=move |_| {
                set_rail_open.set(true);
                #[cfg(feature = "hydrate")]
                {
                    use wasm_bindgen::JsCast;
                    leptos::prelude::request_animation_frame(move || {
                        if let Some(el) = leptos::prelude::document()
                            .get_element_by_id("single-chart-rail")
                        {
                            if let Ok(html_el) =
                                el.dyn_into::<leptos::web_sys::HtmlElement>()
                            {
                                let _ = html_el.focus();
                            }
                        }
                    });
                }
            }
        >
            <svg class="w-4 h-4 text-[#f7931a]/85 group-hover:text-[#f4a949] transition-colors shrink-0" fill="none" stroke="currentColor" viewBox="0 0 24 24" stroke-width="2" aria-hidden="true">
                <rect x="3" y="4" width="18" height="16" rx="2"/>
                <path stroke-linecap="round" d="M15 4v16"/>
            </svg>
            <span
                class="text-[0.625rem] font-bold tracking-[0.18em] uppercase text-[#f7931a]/85 group-hover:text-[#f4a949] transition-colors whitespace-nowrap"
                style="writing-mode: vertical-rl"
            >
                "Key facts"
            </span>
            {move || (active_overlay_count.get() > 0).then(|| view! {
                <span class="w-2 h-2 rounded-full bg-[#f7931a] shadow-[0_0_8px_rgba(247,147,26,0.85)] shrink-0"></span>
            })}
        </button>
        <super::shared::ChartDrawer hide_on_mobile=true/>
    }
}

/// A Linear/Log pair for one value axis.
///
/// Extracted because the page can show two of them, and two copies of the
/// markup would be two places for the active-state styling to drift apart.
/// The label is what distinguishes them, so it is a signal: it appears only
/// once there is a second switch to be confused with.
#[component]
fn ScaleSwitch(
    on: ReadSignal<bool>,
    set_on: WriteSignal<bool>,
    axis_label: Signal<String>,
    title_log: &'static str,
    /// Whether this switch carries the linear-versus-log explanation.
    ///
    /// The page can show two of these, and they are the same control applied
    /// to different axes, so the explanation is the same for both. Printing
    /// it twice, a few centimetres apart, teaches a reader that the icons
    /// repeat themselves.
    #[prop(default = true)]
    explain: bool,
) -> impl IntoView {
    let cls = move |active: bool| segmented_button(active);
    view! {
        <div class="flex items-center gap-2.5">
            {explain.then(|| view! {
                <MetricTip tip=CHART_LOG_SCALE label="Linear vs logarithmic scale"/>
            })}
            <Show when=move || !axis_label.get().is_empty()>
                <span class="text-xs text-white/85 whitespace-nowrap">
                    {move || axis_label.get()}
                </span>
            </Show>
            <div class=SEGMENTED_GROUP>
                <button
                    type="button"
                    class=move || cls(!on.get())
                    data-tip="Linear value axis (equal vertical steps = equal differences)"
                    on:click=move |_| set_on.set(false)
                >
                    "Linear"
                </button>
                <button
                    type="button"
                    class=move || cls(on.get())
                    data-tip=title_log
                    on:click=move |_| set_on.set(true)
                >
                    "Log"
                </button>
            </div>
        </div>
    }
}

/// The label above each half of the About block.
///
/// On its own line rather than a run-in span, which at `text-white/70` inside
/// a `text-white/85` paragraph read as faded prose rather than as a label.
///
/// `0.65rem` rather than the card headings' `0.7rem`. Matching them left
/// colour carrying the whole hierarchy, so three headings read as one level to
/// anyone who does not separate orange from white (WCAG 1.4.1).
const ABOUT_LABEL: &str = "text-xs uppercase tracking-widest text-[#f7931a] \
     font-semibold mb-1.5";

/// Render one paragraph of About copy, turning `[label](target)` into a link.
///
/// Two kinds of target. `block:409,008` opens the block modal, the same one a
/// click on a chart point opens, so a height named in the prose is reachable
/// without leaving the page or sending the reader to a third-party explorer.
/// Anything else becomes an `href`.
///
/// Deliberately not a markdown crate, and deliberately narrow. The About
/// fields are read as plain strings by the drift rows, the page-description
/// guard and the number guard, so the markup has to leave the words around it
/// untouched. The height is written with its thousands separator inside the
/// target as well as the label, so adding a link introduces no figure the
/// number guard has not already seen.
///
/// Anything the parser does not recognise is emitted verbatim rather than
/// swallowed: an unmatched bracket costs a reader one stray character, where
/// eating to the end of the paragraph costs them the sentence.
pub(super) fn copy_with_links(para: &str) -> Vec<AnyView> {
    parse_copy(para)
        .into_iter()
        .map(|seg| match seg {
            Segment::Text(t) => t.to_string().into_any(),
            Segment::Link { label, href } => view! {
                <a href=href.to_string() class="text-[#f7931a] hover:underline">
                    {label.to_string()}
                </a>
            }
            .into_any(),
            Segment::Block { label, height } => block_link(label, height),
        })
        .collect()
}

/// One piece of a parsed paragraph. Split out from the rendering so the
/// parser can be tested without a DOM.
#[derive(Debug, PartialEq)]
enum Segment<'a> {
    Text(&'a str),
    Link { label: &'a str, href: &'a str },
    Block { label: &'a str, height: u64 },
}

fn parse_copy(para: &str) -> Vec<Segment<'_>> {
    let mut out = Vec::new();
    let mut rest = para;
    while let Some(open) = rest.find('[') {
        let after = &rest[open + 1..];
        let Some(close) = after.find("](") else { break };
        let target_start = close + 2;
        let Some(end) = after[target_start..].find(')') else {
            break;
        };
        let label = &after[..close];
        let target = &after[target_start..target_start + end];
        let seg = match target.strip_prefix("block:") {
            Some(digits) => {
                let height = digits
                    .chars()
                    .filter(|c| c.is_ascii_digit())
                    .collect::<String>()
                    .parse()
                    .unwrap_or(0);
                // A target that does not parse falls back to plain text. A
                // dead control that looks clickable is worse than prose.
                if height == 0 {
                    Segment::Text(label)
                } else {
                    Segment::Block { label, height }
                }
            }
            None => Segment::Link {
                label,
                href: target,
            },
        };
        if open > 0 {
            out.push(Segment::Text(&rest[..open]));
        }
        out.push(seg);
        rest = &after[target_start + end + 1..];
    }
    if !rest.is_empty() {
        out.push(Segment::Text(rest));
    }
    out
}

fn block_link(label: &str, height: u64) -> AnyView {
    let label = label.to_string();
    view! {
        <span
            role="button"
            tabindex="0"
            class="text-[#f7931a] hover:underline cursor-pointer"
            on:click=move |_| show_block_detail(height)
            on:keydown=move |ev: leptos::ev::KeyboardEvent| {
                if ev.key() == "Enter" || ev.key() == " " {
                    ev.prevent_default();
                    show_block_detail(height);
                }
            }
        >
            {label}
        </span>
    }
    .into_any()
}

/// The tray a related set of buttons sits in, so two sets side by side read as
/// two controls rather than one long strip. The chart header puts the axis
/// scale and the range next to each other, and with only a gap between them
/// "Log" and "1D" look like neighbours in one group.
const SEGMENTED_GROUP: &str =
    "flex flex-wrap items-center gap-0.5 p-0.5 rounded-lg \
     bg-black/25 border border-white/10";

/// The grid every key-facts rail lays its tiles on. One shared constant, since
/// the three rails differ in their figures and not in their layout.
///
/// One column on a phone, two from `sm` to `lg`, one again in the 17rem
/// desktop rail. Two columns at 390px give each pair about 170px, and half
/// these rows carry a date under the value, so they come out ragged with an
/// orphan on the last line.
const FACT_GRID: &str = "grid grid-cols-2 gap-2";

fn segmented_button(active: bool) -> &'static str {
    if active {
        "px-2 py-1 text-xs rounded-md bg-[#f7931a] text-[#1a1a2e] font-semibold cursor-pointer"
    } else {
        "px-2 py-1 text-xs rounded-md text-white/85 hover:text-white hover:bg-white/10 transition-colors cursor-pointer"
    }
}

fn segmented_button_subtle(active: bool) -> &'static str {
    if active {
        "px-2.5 py-1 text-xs rounded-md bg-white/20 text-white font-semibold cursor-pointer"
    } else {
        "px-2.5 py-1 text-xs rounded-md text-white/85 hover:text-white hover:bg-white/10 transition-colors cursor-pointer"
    }
}

/// What the right axis is currently showing, for the scale switch beside it.
///
/// The label is the entire reason two Linear/Log pairs side by side are
/// readable, so any case falling through to the generic word defeats the
/// control. A comparison is checked first: it does not travel in
/// `OverlayFlags`, and it is the occupant most likely to sit beside a metric
/// switch showing a similar-looking unit.
///
/// Both overlays can be on at once, in which case they get an axis each and
/// only the first is switchable. "overlay" is honest there, since naming one
/// of two would be wrong half the time.
fn right_axis_label(
    flags: &OverlayFlags,
    compare: Option<&'static ChartMeta>,
) -> String {
    if let Some(c) = compare {
        return c.unit.label().to_string();
    }
    match (
        !flags.price_data.is_empty(),
        !flags.chain_size_data.is_empty(),
    ) {
        (true, false) => "price".to_string(),
        (false, true) => "chain size".to_string(),
        _ => "overlay".to_string(),
    }
}

/// The shared `RangeSelector` lays its twelve presets out in one non-wrapping
/// row sized for the wide settings panel, which overflows a narrow rail. So
/// this is its own wrapping grid over the same signals rather than the shared
/// component being reshaped for both.
///
/// The date inputs belong here, beside the Custom button that asks for them.
/// Only those two are duplicated, not the preset row; validation is shared
/// with the panel's picker through `validate_custom_range`, so the two cannot
/// disagree about what a valid window is.
#[component]
fn RailRange(
    /// Whether a point is a day, read off the data actually fetched rather
    /// than re-derived from the range name. Passed in rather than recomputed
    /// here because `range_to_blocks` maps "custom" to 999,999, so the name
    /// reads as daily even for a two-day custom window served per block, and
    /// two derivations of one fact are what let the label disagree with the
    /// chart beside it.
    resolved_daily: Signal<bool>,
    /// Whether this chart has a daily builder. When false, daily presets
    /// (`3M`..`ALL`) are visually muted with a hint so readers do not click
    /// blindly into an unavailable range.
    has_daily: bool,
    /// Whether to show the `1 point = 1 day / 1 block` pill. Hidden on donuts,
    /// gauges, and histograms whose points are categories rather than time.
    show_resolution_badge: bool,
) -> impl IntoView {
    const PRESETS: &[&str] = &[
        "1d", "1w", "1m", "3m", "6m", "ytd", "1y", "2y", "5y", "10y", "all",
    ];
    let is_per_block_preset = |p: &str| matches!(p, "1d" | "1w" | "1m");
    let state = expect_context::<ObservatoryState>();
    let range = state.range;
    let set_range = state.set_range;
    let set_custom_from = state.set_custom_from;
    let set_custom_to = state.set_custom_to;
    let custom_from = state.custom_from;
    let custom_to = state.custom_to;

    // Prefilled from the window in force, so opening this with a custom range
    // selected shows the dates it is showing rather than two empty inputs.
    let (picker_open, set_picker_open) =
        signal(range.get_untracked() == "custom");
    let (local_from, set_local_from) =
        signal(custom_from.get_untracked().unwrap_or_default());
    let (local_to, set_local_to) =
        signal(custom_to.get_untracked().unwrap_or_default());
    let (problem, set_problem) = signal::<Option<&'static str>>(None);

    let apply_custom = move |_| {
        let today = chrono::Utc::now().format("%Y-%m-%d").to_string();
        match super::shared::validate_custom_range(
            &local_from.get(),
            &local_to.get(),
            &today,
        ) {
            Ok((from, to)) => {
                set_problem.set(None);
                set_custom_from.set(Some(from));
                set_custom_to.set(Some(to));
                set_range.set("custom".to_string());
            }
            Err(why) => set_problem.set(Some(why)),
        }
    };

    // What one point on the chart is.
    //
    // **Says what a point is, rather than naming an aggregation.** "daily
    // averages" told a reader the method and left them to infer the unit,
    // and the resolution switch was missed entirely: it is a footnote beside
    // a bright range selector, and crossing it silently changes what every
    // point means. Inscription Block Share read 1.6% at 1M and 3.9% at 3M
    // for a month under a bug, and nothing on the page said the two numbers
    // were measured over different things.
    //
    // Reads `resolved_daily`, which comes off the data actually fetched,
    // rather than re-deriving from the range name. `range_to_blocks` maps
    // "custom" to 999,999, so the name says daily even for a two-day custom
    // window that was correctly served per block. Deriving the same fact
    // twice in one file is what let those disagree.
    let mode = move || {
        if resolved_daily.get() {
            "1 point = 1 day".to_string()
        } else {
            "1 point = 1 block".to_string()
        }
    };

    view! {
        // Wrap presets and resolution indicator inside one flex container so
        // narrow headers wrap cleanly while wide headers keep them inline.
        <div class="flex flex-col items-start 2xl:items-end min-w-0">
        <div class="flex flex-wrap items-center gap-2 w-full 2xl:w-auto 2xl:justify-end">
        // A select below `sm`, the tray above it: twelve buttons wrap to two
        // rows on a phone, costing more vertical space than the chart can
        // spare. Same split the shared `RangeSelector` uses (`range.rs:119`).
        //
        // `selected` as well as `prop:value`: the prop is applied after
        // hydration, so an SSR page would paint the control empty and read
        // 1D while the chart showed 1Y. AGENTS.md records the trap.
        <select
            aria-label="Time range"
            class="sm:hidden w-full bg-[#0a1a2e] text-white/85 text-sm border \
                   border-white/10 rounded-lg px-2.5 py-2 cursor-pointer \
                   focus:outline-none focus:border-[#f7931a]/40 \
                   [color-scheme:dark]"
            prop:value=move || range.get()
            on:change=move |ev| {
                let v = event_target_value(&ev);
                if v == "custom" {
                    set_picker_open.set(true);
                } else {
                    set_custom_from.set(None);
                    set_custom_to.set(None);
                    set_picker_open.set(false);
                    set_problem.set(None);
                    set_range.set(v);
                }
            }
        >
            {PRESETS.iter().map(|r| {
                let val = r.to_string();
                let label = r.to_uppercase();
                let mine = val.clone();
                view! {
                    <option value=val selected=move || range.get() == mine>
                        {label}
                    </option>
                }
            }).collect_view()}
            <option
                value="custom"
                selected=move || range.get() == "custom"
            >"Custom"</option>
        </select>
        <div class=format!("hidden sm:flex {SEGMENTED_GROUP} justify-start 2xl:justify-end")>
            {PRESETS.iter().map(|r| {
                let val = r.to_string();
                let label = r.to_uppercase();
                let is_on = {
                    let val = val.clone();
                    move || range.get() == val
                };
                let unavailable = !has_daily && !is_per_block_preset(r);
                let title_hint = if unavailable {
                    "Per-block chart only (pick 1M or shorter)"
                } else {
                    ""
                };
                view! {
                    <button
                        type="button"
                        class=move || {
                            if is_on() {
                                segmented_button(true)
                            } else if unavailable {
                                "px-2 py-1 text-xs rounded-md transition-colors cursor-pointer whitespace-nowrap text-white/30 hover:text-white/60 hover:bg-white/5"
                            } else {
                                segmented_button(false)
                            }
                        }
                        data-tip=title_hint
                        on:click={
                            let val = val.clone();
                            move |_| {
                                set_custom_from.set(None);
                                set_custom_to.set(None);
                                set_picker_open.set(false);
                                set_problem.set(None);
                                set_range.set(val.clone());
                            }
                        }
                    >
                        {label}
                    </button>
                }
            }).collect_view()}
            // In the same tray as the presets, with a rule in front of it:
            // it is a range like the others, but it opens a panel rather than
            // selecting one.
            <span class="w-px self-stretch bg-white/10 mx-0.5"></span>
            <button
                type="button"
                class=move || segmented_button(range.get() == "custom")
                on:click=move |_| set_picker_open.update(|v| *v = !*v)
                data-tip="Pick an exact start and end date"
            >
                "Custom"
            </button>
        </div>
        {show_resolution_badge.then(|| view! {
            <p class="inline-flex items-center gap-1.5 px-2 py-0.5 rounded-full border border-[#f7931a]/40 bg-[#f7931a]/10 text-[#f7931a] text-[0.7rem]">
                <span class="whitespace-nowrap font-mono">{mode}</span>
                <MetricTip tip=CHART_RESOLUTION label="Chart resolution"/>
            </p>
        })}
        </div>
        // The dates, under the presets and in the same column, so they appear
        // where the button that asks for them is. Wraps, because the header
        // is narrow on a phone and two inputs plus a button do not fit on one
        // line there.
        <Show when=move || picker_open.get()>
            <div class="flex flex-wrap items-center gap-1.5 mt-1.5 p-1 rounded-lg bg-black/25 border border-white/10">
                <input
                    type="date"
                    min="2009-01-03"
                    max=move || chrono::Utc::now().format("%Y-%m-%d").to_string()
                    aria-label="Range start date"
                    class="bg-[#0d2137] text-white text-xs border border-white/10 rounded-md px-1.5 py-1 focus:outline-none focus:border-[#f7931a]/40"
                    style="color-scheme: dark"
                    prop:value=move || local_from.get()
                    on:input=move |ev| set_local_from.set(event_target_value(&ev))
                />
                <span class="text-white/30 text-xs">"to"</span>
                <input
                    type="date"
                    min="2009-01-03"
                    max=move || chrono::Utc::now().format("%Y-%m-%d").to_string()
                    aria-label="Range end date"
                    class="bg-[#0d2137] text-white text-xs border border-white/10 rounded-md px-1.5 py-1 focus:outline-none focus:border-[#f7931a]/40"
                    style="color-scheme: dark"
                    prop:value=move || local_to.get()
                    on:input=move |ev| set_local_to.set(event_target_value(&ev))
                />
                <button
                    class="px-2.5 py-1 text-xs bg-[#f7931a] text-[#1a1a2e] font-semibold rounded-md cursor-pointer hover:bg-[#f4a949] transition-colors"
                    on:click=apply_custom
                >
                    "Go"
                </button>
            </div>
        </Show>
        // Why nothing happened, when nothing happened.
        <Show when=move || problem.get().is_some()>
            <p class="text-[0.7rem] text-[#f7931a] mt-1">{move || problem.get().unwrap_or_default()}</p>
        </Show>
        </div>
    }
}

#[allow(unused_variables)] // set_copied only used under hydrate feature
#[component]
fn CopyPageLinkButton() -> impl IntoView {
    let (copied, set_copied) = signal(false);
    view! {
        <button
            type="button"
            class="text-[11px] sm:text-xs px-2 py-1 sm:px-2.5 sm:py-1.5 rounded-lg bg-white/[0.07] border border-white/15 text-white/90 font-medium hover:text-[#f7931a] hover:border-[#f7931a]/45 hover:bg-white/[0.12] transition-colors cursor-pointer inline-flex items-center gap-1 sm:gap-1.5 whitespace-nowrap"
            aria-description="Copy a direct link to this chart with the current range and settings"
            data-tip="Copy a direct link to this chart with the current range and settings"
            on:click=move |_| {
                #[cfg(feature = "hydrate")]
                {
                    if let Ok(href) = leptos::prelude::window().location().href() {
                        if super::helpers::copy_to_clipboard(&href) {
                            set_copied.set(true);
                            leptos::prelude::set_timeout(
                                move || {
                                    let _ = set_copied.try_set(false);
                                },
                                std::time::Duration::from_secs(2),
                            );
                        }
                    }
                }
            }
        >
            {move || if copied.get() {
                view! {
                    <svg class="w-3 h-3 sm:w-3.5 sm:h-3.5 text-[#f7931a]" fill="none" stroke="currentColor" viewBox="0 0 24 24" stroke-width="2">
                        <path stroke-linecap="round" stroke-linejoin="round" d="M4.5 12.75l6 6 9-13.5"/>
                    </svg>
                    <span class="text-[#f7931a]">"Copied"</span>
                }.into_any()
            } else {
                view! {
                    <svg class="w-3 h-3 sm:w-3.5 sm:h-3.5" fill="none" stroke="currentColor" viewBox="0 0 24 24" stroke-width="1.8">
                        <path stroke-linecap="round" stroke-linejoin="round" d="M13.19 8.688a4.5 4.5 0 0 1 1.242 7.244l-4.5 4.5a4.5 4.5 0 0 1-6.364-6.364l1.757-1.757m9.364-9.364a4.5 4.5 0 0 1 6.364 6.364l-1.757 1.757m-7.07 7.07 4.243-4.243"/>
                    </svg>
                    <span>"Copy link"</span>
                }.into_any()
            }}
        </button>
    }
}

#[component]
fn ExportButton(
    label: &'static str,
    hint: &'static str,
    #[prop(default = false)] highlight: bool,
    on_click: impl Fn() + 'static,
) -> impl IntoView {
    let cls = if highlight {
        "text-[11px] sm:text-xs px-2 py-1 sm:px-2.5 sm:py-1.5 rounded-lg bg-[#f7931a]/20 border border-[#f7931a]/55 text-[#f7931a] font-semibold hover:bg-[#f7931a]/30 transition-colors cursor-pointer inline-flex items-center gap-1 sm:gap-1.5 whitespace-nowrap"
    } else {
        "text-[11px] sm:text-xs px-2 py-1 sm:px-2.5 sm:py-1.5 rounded-lg bg-white/[0.07] border border-white/15 text-white/90 font-medium hover:text-[#f7931a] hover:border-[#f7931a]/45 hover:bg-white/[0.12] transition-colors cursor-pointer inline-flex items-center gap-1 sm:gap-1.5 whitespace-nowrap"
    };
    view! {
        <button
            type="button"
            class=cls
            aria-description=hint
            data-tip=hint
            on:click=move |_| on_click()
        >
            <svg class="w-3 h-3 sm:w-3.5 sm:h-3.5" fill="none" stroke="currentColor" viewBox="0 0 24 24" stroke-width="1.8">
                <path stroke-linecap="round" stroke-linejoin="round" d="M3 16.5v2.25A2.25 2.25 0 0 0 5.25 21h13.5A2.25 2.25 0 0 0 21 18.75V16.5M16.5 12 12 16.5m0 0L7.5 12m4.5 4.5V3"/>
            </svg>
            {label}
        </button>
    }
}

/// Prominent hero reading beneath the chart title: latest value, change pill,
/// empirical percentile within the active window, and latest timestamp.
#[component]
fn HeroStatReadout(
    kpis: Signal<Kpis>,
    unit: Signal<registry::Unit>,
    reports_change: bool,
    range: ReadSignal<String>,
    is_zoomed: Signal<bool>,
) -> impl IntoView {
    view! {
        {move || match kpis.get() {
            Kpis::Series {
                first,
                last,
                last_point,
                percentile,
                observations,
                axis_labels,
                ..
            } => {
                let u = unit.get();
                let change = last - first;
                let pct = (reports_change
                    && first != 0.0
                    && (last / first).abs() < PCT_MEANINGFUL_RATIO)
                    .then(|| change / first.abs() * 100.0);
                let signed_abs = format!(
                    "{}{}",
                    if change >= 0.0 { "+" } else { "" },
                    fmt_num(change)
                );
                let delta_pill = if reports_change {
                    let text = match pct {
                        Some(p) => format!("{p:+.1}% ({signed_abs})"),
                        None if matches!(u, registry::Unit::Percent) => {
                            format!("{signed_abs} pp")
                        }
                        None => u.qualify(&signed_abs),
                    };
                    let positive = change >= 0.0;
                    Some((text, positive))
                } else {
                    None
                };
                let scope_lbl = if is_zoomed.get() {
                    "window".to_string()
                } else {
                    range.get().to_uppercase()
                };
                let latest_dt = point_label(&last_point, &axis_labels);
                view! {
                    <div class="flex flex-wrap items-center gap-x-3 gap-y-1.5 pt-0.5">
                        <span class="text-2xl sm:text-[1.65rem] font-mono font-bold tracking-tight text-white tabular-nums">
                            {u.qualify(&fmt_num(last))}
                        </span>
                        {delta_pill.map(|(txt, pos)| view! {
                            <span class=if pos {
                                "px-2.5 py-0.5 rounded-full text-xs font-mono font-semibold bg-safe-tint/10 text-safe-text border border-safe-tint/25 tabular-nums"
                            } else {
                                "px-2.5 py-0.5 rounded-full text-xs font-mono font-semibold bg-alert-tint/10 text-alert-text border border-alert-tint/25 tabular-nums"
                            }>
                                {txt}
                            </span>
                        })}
                        {(observations >= 5).then(|| view! {
                            <span class="inline-flex items-center gap-1.5">
                                <span class="px-2.5 py-0.5 rounded-full text-xs font-mono font-medium bg-white/10 text-white border border-white/20 tabular-nums">
                                    {format!("{} pct of {scope_lbl}", ordinal_pct(percentile))}
                                </span>
                                <MetricTip tip=CHART_PERCENTILE label="Percentile rank"/>
                            </span>
                        })}
                        {latest_dt.map(|dt| view! {
                            <span class="text-xs font-mono text-white/85 tabular-nums">
                                <span class="text-white/75">"Latest: "</span>
                                <span class="text-white font-medium">{dt}</span>
                            </span>
                        })}
                    </div>
                }.into_any()
            }
            Kpis::Bands {
                total_latest,
                dominant,
                dominant_share_pct,
                dominant_over_range,
                ..
            } => {
                let u = unit.get();
                view! {
                    <div class="flex flex-wrap items-center gap-x-3 gap-y-1.5 pt-0.5">
                        <span class="text-2xl sm:text-[1.65rem] font-mono font-bold tracking-tight text-white tabular-nums">
                            {u.qualify(&fmt_num(total_latest))}
                        </span>
                        <span class="text-xs font-mono text-white/85">"latest total"</span>
                        <span class="px-2.5 py-0.5 rounded-full text-xs font-mono font-medium bg-white/10 text-white border border-white/20">
                            {format!("{dominant}: {}", share_note(dominant_share_pct, dominant_over_range))}
                        </span>
                    </div>
                }.into_any()
            }
            _ => view! { <div></div> }.into_any(),
        }}
    }
}

/// Collapsible Formula, Population & Citation accordion auto-generated from
/// `ChartMeta.measurements` so documentation can never drift from code.
#[allow(unused_variables)]
#[component]
fn FormulaCitationDrawer(
    meta: &'static ChartMeta,
    resolved_daily: Signal<bool>,
    range: ReadSignal<String>,
    compare: ReadSignal<String>,
    tip_height: Memo<Option<u64>>,
) -> impl IntoView {
    let (copied_kind, set_copied_kind) = signal::<Option<&'static str>>(None);
    let (cite_mode, set_cite_mode) = signal("md");

    let build_citation = move |fmt: &str| -> String {
        let state = expect_context::<ObservatoryState>();
        let range_val = range.get();
        let r = range_val.to_uppercase();
        let cmp = compare.get();
        let mut url = format!(
            "https://www.wehodlbtc.com/observatory/chart/{}?range={range_val}",
            meta.slug,
        );
        if range_val == "custom" {
            if let (Some(f), Some(t)) =
                (state.custom_from.get(), state.custom_to.get())
            {
                url.push_str(&format!("&from={f}&to={t}"));
            }
        }
        if !cmp.is_empty() {
            url.push_str(&format!("&compare={cmp}"));
        }
        let today = chrono::Utc::now().format("%Y-%m-%d").to_string();
        let tip_note = match tip_height.get() {
            Some(h) => {
                format!("tip #{}, {today} UTC", fmt_int_commas(h as i64))
            }
            None => format!("{today} UTC"),
        };
        if fmt == "bib" {
            let key_slug = meta.slug.replace('-', "_");
            let key_date = today.replace('-', "");
            format!(
                "@misc{{wehodlbtc_{key_slug}_{key_date},\n  title={{{title}}},\n  author={{We Hodl BTC Observatory}},\n  url={{{url}}},\n  note={{Verified from my own Bitcoin node ({tip_note}, range {r})}}\n}}",
                title = meta.title
            )
        } else {
            format!(
                "[{title}]({url}) · We Hodl BTC Observatory (my own Bitcoin node, {tip_note})",
                title = meta.title
            )
        }
    };

    let trigger_copy = move |fmt: &'static str| {
        set_cite_mode.set(fmt);
        #[cfg(feature = "hydrate")]
        {
            let text = build_citation(fmt);
            if super::helpers::copy_to_clipboard(&text) {
                set_copied_kind.set(Some(fmt));
                leptos::prelude::set_timeout(
                    move || {
                        let _ = set_copied_kind.try_set(None);
                    },
                    std::time::Duration::from_secs(2),
                );
            }
        }
    };

    view! {
        <details class="mt-4 border border-white/15 rounded-xl bg-[#091726] overflow-hidden group/formula">
            <summary class="px-3 sm:px-3.5 py-2.5 flex items-center justify-between gap-2 cursor-pointer list-none [&::-webkit-details-marker]:hidden hover:bg-white/[0.04] transition-colors">
                <span class="text-xs sm:text-sm font-semibold text-white">
                    "Formula, Population & Citation"
                </span>
                <span class="inline-flex items-center gap-1.5 text-[11px] sm:text-xs font-mono text-white/80 shrink-0 whitespace-nowrap">
                    <span class="sm:hidden">{move || if resolved_daily.get() { "Daily" } else { "Per-block" }}</span>
                    <span class="hidden sm:inline">{move || if resolved_daily.get() { "Daily resolution" } else { "Per-block resolution" }}</span>
                    <svg class="w-4 h-4 transition-transform group-open/formula:rotate-180 shrink-0" fill="none" stroke="currentColor" viewBox="0 0 24 24" stroke-width="2">
                        <path stroke-linecap="round" stroke-linejoin="round" d="m19.5 8.25-7.5 7.5-7.5-7.5"/>
                    </svg>
                </span>
            </summary>
            <div class="px-3 sm:px-3.5 py-3 border-t border-white/10 space-y-3.5">
                // Mobile stacked cards (avoids cramped multi-column horizontal scroll on phones)
                <div class="md:hidden space-y-2.5">
                    {meta.measurements.iter().map(|m| {
                        view! {
                            <div class="rounded-lg bg-[#06101b] border border-white/10 p-3 space-y-2">
                                <div class="flex items-center justify-between gap-2">
                                    <span class="text-sm font-semibold text-white leading-snug">
                                        {move || {
                                            if resolved_daily.get() && !m.series_daily.is_empty() {
                                                m.series_daily
                                            } else if !m.series.is_empty() {
                                                m.series
                                            } else {
                                                meta.title
                                            }
                                        }}
                                    </span>
                                    {move || {
                                        let method = if resolved_daily.get() {
                                            m.method_daily
                                        } else {
                                            m.method_per_block
                                        };
                                        let badge_cls = "inline-block px-2 py-0.5 rounded-full text-[11px] font-mono bg-white/[0.06] text-white/80 border border-white/12 shrink-0 cursor-help";
                                        let aria_lbl = format!("{}: {}", method.label(), method.explanation());
                                        view! {
                                            <span
                                                class=badge_cls
                                                role="button"
                                                tabindex="0"
                                                aria-label=aria_lbl
                                                data-tip=method.explanation()
                                                data-tip-click=""
                                            >
                                                {method.label()}
                                            </span>
                                        }
                                    }}
                                </div>
                                <p class="text-xs text-white/90 leading-relaxed">{m.quantity}</p>
                                <div class="text-xs text-white/80">
                                    <span class="text-white/60 font-medium">"Aggregation: "</span>
                                    {move || {
                                        let agg = if resolved_daily.get() { m.daily } else { m.per_block };
                                        agg.label()
                                    }}
                                </div>
                                <p class="text-xs text-white/80 leading-relaxed pt-1.5 border-t border-white/[0.08]">
                                    {m.population}
                                </p>
                            </div>
                        }
                    }).collect_view()}
                </div>

                // Desktop / tablet 5-column table
                <div class="hidden md:block overflow-x-auto">
                    <table class="w-full text-left border-collapse text-xs">
                        <thead>
                            <tr class="text-xs uppercase tracking-wider text-white/80 border-b border-white/15">
                                <th class="pb-2 pr-3 font-semibold">"Series"</th>
                                <th class="pb-2 pr-3 font-semibold">"Quantity"</th>
                                <th class="pb-2 pr-3 font-semibold">
                                    <span class="inline-flex items-center gap-1.5">
                                        <span>"Method"</span>
                                        <MetricTip tip=CHART_METHOD_COLUMN label="Measurement method"/>
                                    </span>
                                </th>
                                <th class="pb-2 pr-3 font-semibold">"Aggregation"</th>
                                <th class="pb-2 font-semibold">"Population & exclusions"</th>
                            </tr>
                        </thead>
                        <tbody class="divide-y divide-white/[0.08]">
                            {meta.measurements.iter().map(|m| {
                                view! {
                                    <tr>
                                        <td class="py-2 pr-3 font-semibold text-white whitespace-nowrap">
                                            {move || {
                                                if resolved_daily.get() && !m.series_daily.is_empty() {
                                                    m.series_daily
                                                } else if !m.series.is_empty() {
                                                    m.series
                                                } else {
                                                    meta.title
                                                }
                                            }}
                                        </td>
                                        <td class="py-2 pr-3 text-white/90">{m.quantity}</td>
                                        <td class="py-2 pr-3 whitespace-nowrap">
                                            {move || {
                                                let method = if resolved_daily.get() {
                                                    m.method_daily
                                                } else {
                                                    m.method_per_block
                                                };
                                                let badge_cls = "inline-block px-2 py-0.5 rounded-full text-xs font-mono bg-white/[0.06] text-white/80 border border-white/12 cursor-help";
                                                let aria_lbl = format!("{}: {}", method.label(), method.explanation());
                                                view! {
                                                    <span
                                                        class=badge_cls
                                                        role="button"
                                                        tabindex="0"
                                                        aria-label=aria_lbl
                                                        data-tip=method.explanation()
                                                        data-tip-click=""
                                                    >
                                                        {method.label()}
                                                    </span>
                                                }
                                            }}
                                        </td>
                                        <td class="py-2 pr-3 text-white/90">
                                            {move || {
                                                let agg = if resolved_daily.get() { m.daily } else { m.per_block };
                                                agg.label()
                                            }}
                                        </td>
                                        <td class="py-2 text-white/90 leading-relaxed">{m.population}</td>
                                    </tr>
                                }
                            }).collect_view()}
                        </tbody>
                    </table>
                </div>

                <div class="pt-2.5 border-t border-white/10 space-y-2">
                    <div class="flex flex-wrap items-center justify-between gap-2">
                        <span class="text-xs uppercase tracking-wider text-white/85 font-semibold">
                            "Cite / reproduce"
                        </span>
                        <div class="flex items-center gap-2">
                            <button
                                type="button"
                                class="px-2.5 py-1 rounded-md text-xs font-medium bg-white/[0.08] border border-white/15 text-white hover:border-[#f7931a]/50 hover:text-[#f7931a] transition-colors cursor-pointer"
                                on:click=move |_| trigger_copy("md")
                            >
                                {move || if copied_kind.get() == Some("md") { "Copied Markdown" } else { "Copy Markdown" }}
                            </button>
                            <button
                                type="button"
                                class="px-2.5 py-1 rounded-md text-xs font-medium bg-white/[0.08] border border-white/15 text-white hover:border-[#f7931a]/50 hover:text-[#f7931a] transition-colors cursor-pointer"
                                on:click=move |_| trigger_copy("bib")
                            >
                                {move || if copied_kind.get() == Some("bib") { "Copied BibTeX" } else { "Copy BibTeX" }}
                            </button>
                        </div>
                    </div>
                    <pre class="p-3 rounded-lg bg-[#06101b] border border-white/15 font-mono text-xs text-white/90 whitespace-pre-wrap break-words leading-relaxed">
                        {move || build_citation(cite_mode.get())}
                    </pre>
                </div>
            </div>
        </details>
    }
}

#[component]
fn RailSection(
    title: &'static str,
    /// Optional canonical `?` tooltip explaining this rail section.
    #[prop(optional)]
    tip: Option<MetricTipDef>,
    children: Children,
) -> impl IntoView {
    // A native `<details>`, open by default, rather than a signal and a click
    // handler: on a phone the rail stacks under the chart, so three
    // always-open cards are a long scroll. Native brings its own keyboard
    // handling and renders identically under SSR, where a signal seeded from
    // a media query would not.
    // Render the `?` trigger as a sibling OUTSIDE `<details>/<summary>` so it
    // never nests an interactive `<button>` inside the disclosure `<summary>`.
    view! {
        <div class="relative bg-[#0d2137] border border-white/10 rounded-2xl">
            <details open class="group/sec p-4">
                // `list-none` kills the marker in Firefox and Chrome;
                // `::-webkit-details-marker` is still needed for Safari, which
                // would otherwise draw a triangle beside our own chevron.
                <summary class="text-xs uppercase tracking-widest text-white font-bold flex items-center gap-1.5 pr-7 lg:pr-6 cursor-pointer list-none [&::-webkit-details-marker]:hidden lg:cursor-default">
                    <span>{title}</span>
                    // The chevron is the only affordance saying this collapses,
                    // so it is hidden where collapsing is pointless.
                    <svg
                        class="w-3.5 h-3.5 ml-auto text-white/75 transition-transform group-open/sec:rotate-180 lg:hidden"
                        fill="none" stroke="currentColor" viewBox="0 0 24 24" stroke-width="2"
                    >
                        <path stroke-linecap="round" stroke-linejoin="round" d="m19.5 8.25-7.5 7.5-7.5-7.5"/>
                    </svg>
                </summary>
                <div class="mt-3">{children()}</div>
            </details>
            {tip.map(|t| view! {
                <div class="absolute top-[17px] right-10 lg:right-4 z-10 flex items-center">
                    <MetricTip tip=t label=title/>
                </div>
            })}
        </div>
    }
}

/// Short, plain-English `<meta name="description">` and `og:description` for a
/// chart page.
///
/// Every registered chart gets a single concise sentence (~45-105 chars) so
/// shared links on X, Nostr, Discord, and search results immediately explain
/// what is being linked, with no robotic unit templates or interactive UI
/// instructions ("Click legend items", "Select ALL", "in the range").
pub(crate) fn meta_description(meta: &ChartMeta) -> String {
    if let Some(curated) = curated_meta_description(meta.slug) {
        return curated.to_string();
    }
    // Fallback for any newly added chart not yet in the curated table: take
    // the first clean sentence from the chart's own description, strip UI
    // hints, and bound on a word boundary.
    let raw = if meta.has_daily() {
        meta.desc_daily
    } else {
        meta.desc_per_block
    };
    let first_sentence = raw.split(". ").next().unwrap_or(raw).trim();
    let cleaned = first_sentence
        .replace(" present in the selected range", "")
        .replace(" within this range", "")
        .replace(" in the range", "");
    let trimmed = cleaned.trim_end_matches('.');
    if trimmed.chars().count() <= 145 {
        format!("{trimmed}.")
    } else {
        let mut cut = 142;
        while cut > 0 && !trimmed.is_char_boundary(cut) {
            cut -= 1;
        }
        let slice = &trimmed[..cut];
        let head = match slice.rfind(char::is_whitespace) {
            Some(pos) if pos > 40 => &slice[..pos],
            _ => slice,
        };
        format!(
            "{}.",
            head.trim_end_matches(|c: char| c.is_whitespace()
                || matches!(c, ',' | ';' | ':' | '-'))
        )
    }
}

fn curated_meta_description(slug: &str) -> Option<&'static str> {
    Some(match slug {
        "all-embedded-share" => "Share of Bitcoin block weight occupied by OP_RETURN outputs and Ordinals inscription witness data.",
        "coinbase-payouts" => "Daily average number of outputs created in each Bitcoin block's coinbase transaction.",
        "inscription-envelope" => "Ordinals inscription witness data per Bitcoin block split into body payload and envelope overhead.",
        "inscription-fee-share" => "Share of total Bitcoin transaction fees paid by transactions carrying Ordinals inscriptions.",
        "inscription-share" => "Share of Bitcoin block weight occupied by Ordinals inscription witness data.",
        "inscriptions" => "Daily average number of Ordinals inscriptions embedded per Bitcoin block.",
        "op-block-share" => "Share of Bitcoin block weight spent on non-coinbase OP_RETURN outputs.",
        "opreturn-bytes" => "Daily average Bitcoin OP_RETURN script volume per block in kilobytes, broken down by protocol.",
        "opreturn-count" => "Daily average number of Bitcoin OP_RETURN outputs per block, broken down by protocol.",
        "runes-pct" => "Share of detected Bitcoin OP_RETURN outputs by protocol: Runes, Omni, Counterparty, and Other.",
        "unified-count" => "Daily average embedded data items per Bitcoin block: OP_RETURN outputs and Ordinals inscriptions.",
        "unified-volume" => "Daily average embedded data volume per Bitcoin block in kilobytes across OP_RETURN and inscriptions.",
        "avg-fee-tx" => "Daily average Bitcoin transaction fee paid per transaction, in satoshis.",
        "btc-volume" => "Daily total non-coinbase Bitcoin output value transferred on chain, in BTC.",
        "fee-heatmap" => "Bitcoin transaction fee rate percentiles from p10 to p90 across each block, in sat/vB.",
        "fee-pressure" => "Scatter plot of Bitcoin block fullness against median transaction fee rate in sat/vB.",
        "fee-revenue-share" => "Share of Bitcoin miner block revenue coming from transaction fees versus the block subsidy.",
        "fees" => "Daily average transaction fees earned by Bitcoin miners per block, in BTC.",
        "halving-era" => "Comparison of Bitcoin block size, transactions, fees, and fee share across every halving era.",
        "max-tx-fee" => "Highest single transaction fee paid in each Bitcoin block, in BTC.",
        "median-rate" => "Daily average median Bitcoin transaction fee rate per block, in sat/vB.",
        "protocol-fees" => "Daily average Bitcoin transaction fees per block paid by Ordinals inscriptions and Runes.",
        "subsidy-fees" => "Bitcoin miner revenue per block split between the scheduled block subsidy and transaction fees.",
        "hash-rate" => "Estimated daily Bitcoin network hash rate derived from mining difficulty.",
        "diff-adjustment" => "Percentage change in Bitcoin mining difficulty at each 2,016-block retarget.",
        "diff-ribbon" => "Bitcoin Difficulty Ribbon: seven moving averages of mining difficulty from 7 to 128 days.",
        "difficulty" => "Daily Bitcoin mining difficulty, adjusting every 2,016 blocks (~2 weeks).",
        "diversity" => "Bitcoin mining pool concentration measured by the Herfindahl-Hirschman Index (HHI).",
        "empty-blocks" => "Monthly count of empty Bitcoin blocks carrying only the coinbase transaction.",
        "empty-by-pool" => "Empty coinbase-only Bitcoin blocks grouped by the mining pool that mined them.",
        "miner-dominance" => "Share of Bitcoin blocks mined by each identified mining pool, with unattributed blocks separated.",
        "address-types" => "Daily total Bitcoin outputs created by script type, from legacy P2PKH to SegWit and Taproot.",
        "address-types-pct" => "Share of Bitcoin payment outputs across all six script types, from P2PK and P2PKH to Taproot.",
        "pq-exposed-value" => "Daily share of newly created Bitcoin value landing in outputs that publish a public key on chain.",
        "pq-exposure" => "Daily share of newly created Bitcoin outputs whose public key is exposed on chain at creation.",
        "pq-p2pk-creation" => "Daily average P2PK outputs created per Bitcoin block, paying directly to a raw public key.",
        "avg-tx-size" => "Daily average serialized Bitcoin transaction size in bytes.",
        "batching" => "Daily average inputs and outputs per Bitcoin transaction.",
        "chain-size" => "Cumulative Bitcoin blockchain size over time in gigabytes.",
        "cumulative-adoption" => "Running total of native SegWit v0 and Taproot outputs created on Bitcoin.",
        "fullness-dist" => "Distribution of Bitcoin blocks by weight utilization percentage, from near-empty to full.",
        "interval" => "Daily average minutes between Bitcoin blocks compared against the 10-minute target.",
        "largest-tx" => "Size of the largest single transaction in each Bitcoin block, in kilobytes.",
        "multi-velocity" => "30-day change in each Bitcoin address type's share of outputs, in percentage points.",
        "p2pkh-sunset" => "Share of Bitcoin outputs still paying legacy P2PKH addresses over time.",
        "rbf" => "Daily share of Bitcoin transactions signaling replace-by-fee (BIP 125).",
        "segwit" => "Daily share of Bitcoin transactions using Segregated Witness (SegWit).",
        "size" => "Daily average Bitcoin block size in megabytes.",
        "taproot" => "Daily average Taproot (P2TR) outputs created per Bitcoin block.",
        "taproot-spend-types" => "Daily average Taproot key-path versus script-path spends per Bitcoin block.",
        "time-dist" => "Distribution of inter-block arrival times on Bitcoin compared against the 10-minute average.",
        "tps" => "Daily average Bitcoin on-chain throughput in transactions per second.",
        "tx-type-evolution" => "Share of Bitcoin transactions by input type: Legacy, SegWit v0, and Taproot.",
        "txcount" => "Daily average number of transactions confirmed per Bitcoin block.",
        "utxo-flow" => "Daily average inputs spent versus outputs created per Bitcoin block.",
        "utxo-growth" => "Daily net change in the spendable Bitcoin UTXO set: outputs created minus inputs spent.",
        "weekday" => "Average Bitcoin transaction count and fees per block grouped by UTC day of the week.",
        "weight-util" => "Daily average Bitcoin block weight utilization as a percentage of the 4M weight unit limit.",
        "witness-pct" => "Share of Bitcoin witness outputs split between native SegWit v0 and Taproot (P2TR).",
        "witness-share" => "Witness data as a percentage of serialized Bitcoin block size.",
        "witness-versions" => "Daily average SegWit v0 versus Taproot (P2TR) output counts per Bitcoin block.",
        "pq-exposed-stock" => "Unspent BTC held in key-exposed script types (P2PK, Taproot, bare multisig) over time.",
        "utxo-value-by-type" => "Total unspent BTC held across every Bitcoin script type over time.",
        "same-tx-reuse" => "Daily Bitcoin same-transaction address reuse and legacy uncompressed 65-byte public keys.",
        "coinjoin-activity" => "Daily count of detected equal-output collaborative (CoinJoin) transactions on Bitcoin.",
        "timelocks-spending" => "Daily Bitcoin nLockTime transactions, CSV relative timelock inputs, and non-SIGHASH_ALL spends.",
        "witness-split" => "Daily Bitcoin witness stack volume split between SegWit v0 and Taproot, in megabytes.",
        "sub1-zerofee-txs" => "Daily count of sub-1 sat/vB and zero-fee non-coinbase transactions on Bitcoin.",
        "unclaimed-rewards" => "Cumulative BTC permanently left unclaimed in Bitcoin coinbase block rewards over time.",
        "merged-mining-tags" => "Daily Bitcoin blocks carrying merged-mining commitments in coinbase OP_RETURN outputs.",
        "stamps-counterparty" => "Daily count of Counterparty OP_RETURN outputs and Bitcoin Stamps transactions.",
        _ => return None,
    })
}

#[component]
fn KeyFacts(
    kpis: Signal<Kpis>,
    /// The unit currently plotted, which is not always the registry's: the
    /// fee chart switches between BTC and sats at the reader's request.
    #[prop(into)]
    unit: Signal<registry::Unit>,
    /// Whether "change" means anything for this chart. False where every
    /// point is already a difference, so `last - first` is a change of a
    /// change: see `registry::POINTS_ARE_CHANGES`. The other four figures are
    /// still right, so the tile goes rather than the rail.
    reports_change: bool,
) -> impl IntoView {
    view! {
        {move || match kpis.get() {
            Kpis::Series { average, peak, low, first, last, percentile, observations, axis_labels, .. } => {
                let change = last - first;
                let pct = (first != 0.0
                    && (last / first).abs() < PCT_MEANINGFUL_RATIO)
                    .then(|| change / first.abs() * 100.0);
                let averaged_population = matches!(
                    unit.get(),
                    registry::Unit::Percent | registry::Unit::Ratio
                )
                .then(|| {
                    format!("across {observations} points, each counting once")
                });
                let u = unit.get();
                let signed_change = format!(
                    "{}{}",
                    if change >= 0.0 { "+" } else { "" },
                    fmt_num(change)
                );
                let change_val = if matches!(u, registry::Unit::Percent) {
                    format!("{signed_change} pp")
                } else {
                    u.qualify(&signed_change)
                };
                let change_tone = if change >= 0.0 {
                    "text-safe-text"
                } else {
                    "text-alert-text"
                };
                let peak_lbl = point_label(&peak, &axis_labels);
                let peak_href = almanac_date_href(peak_lbl.as_deref());
                let low_lbl = point_label(&low, &axis_labels);
                let low_href = almanac_date_href(low_lbl.as_deref());
                view! {
                    <div class="space-y-2">
                        <div class=FACT_GRID>
                            <Fact label="average" value=u.qualify(&fmt_num(average)) note=averaged_population/>
                            {reports_change.then(|| view! {
                                <Fact
                                    label="change"
                                    value=change_val
                                    note=pct.map(|p| format!("{p:+.1}%"))
                                    value_class=change_tone
                                />
                            })}
                            <Fact label="peak" value=u.qualify(&fmt_num(peak.y)) note=peak_lbl note_href=peak_href/>
                            <Fact label="low" value=u.qualify(&fmt_num(low.y)) note=low_lbl note_href=low_href/>
                        </div>
                        <div class="flex items-center justify-between gap-2 pt-2 border-t border-white/10 text-xs text-white/90">
                            <Fact label="observations" value=fmt_usize_commas(observations) note=None inline=true/>
                            {(observations >= 5).then(|| {
                                let pct_str = format!("{} pct", ordinal_pct(percentile));
                                let aria_lbl = format!("{pct_str}: {}", CHART_PERCENTILE.body);
                                view! {
                                    <span
                                        class="font-mono font-semibold tabular-nums text-white cursor-help"
                                        role="button"
                                        tabindex="0"
                                        aria-label=aria_lbl
                                        data-tip=CHART_PERCENTILE.tip_text()
                                        data-tip-click=""
                                    >
                                        {pct_str}
                                    </span>
                                }
                            })}
                        </div>
                    </div>
                }.into_any()
            }
            Kpis::Bands { total_range, average_total, total_latest, dominant, dominant_share_pct, dominant_over_range, band_count, observations } => {
                let u = unit.get();
                view! {
                    <div class="space-y-2">
                        <div class=FACT_GRID>
                            {total_range.map(|t| view! {
                                <Fact label="range total" value=u.qualify(&fmt_num(t)) note=None/>
                            })}
                            {average_total.map(|a| view! {
                                <Fact label="average total" value=u.qualify(&fmt_num(a)) note=None/>
                            })}
                            <Fact label="latest total" value=u.qualify(&fmt_num(total_latest)) note=None/>
                            <Fact label="largest band" value=dominant note=Some(share_note(dominant_share_pct, dominant_over_range)) split_unit=false/>
                            <Fact label="bands" value=band_count.to_string() note=None/>
                            <Fact label="observations" value=fmt_usize_commas(observations) note=None/>
                        </div>
                    </div>
                }.into_any()
            }
            Kpis::Categorical { top_name, top_value, top_share_pct, entries } => {
                view! {
                    <div class=FACT_GRID>
                        <Fact label="largest" value=top_name note=Some(format!("{top_share_pct:.1}% of total")) split_unit=false/>
                        <Fact label="its value" value=fmt_num(top_value) note=None/>
                        <Fact label="entries" value=entries.to_string() note=None/>
                    </div>
                }.into_any()
            }
            // A zero here would be a claim about the data. This is not.
            Kpis::Unavailable => view! {
                <p class="text-sm text-white/85">"Not available for this range."</p>
            }.into_any(),
            // And neither is this one, yet. The chart area beside the rail
            // shows its skeleton while the rows are in flight, and the rail
            // used to assert "Not available for this range" throughout.
            Kpis::Loading => view! {
                <p class="text-sm text-white/75">"Loading..."</p>
            }.into_any(),
            Kpis::NotSummarizable => view! {
                <p class="text-sm text-white/85 leading-relaxed">
                    "A single average, peak or change is not meaningful for this chart."
                </p>
            }.into_any(),
        }}
    }
}

/// Split a formatted numeric KPI with a unit suffix (`"67.59 sat/vB"`,
/// `"-40.3k sat/vB"`, `"+12.4 pp"`) into `(number, unit)` so the number stays
/// prominent while the unit renders slightly smaller and never truncates with
/// an ellipsis inside the 2-column Key Facts grid. Non-numeric values such as
/// pool names (`"Foundry USA"`) are left intact.
fn split_numeric_unit(value: &str) -> (&str, Option<&str>) {
    let starts_numeric = value
        .as_bytes()
        .first()
        .is_some_and(|b| b.is_ascii_digit() || matches!(b, b'+' | b'-' | b'$'));
    if starts_numeric {
        if let Some((num, unit)) = value.split_once(' ') {
            if !unit.is_empty() {
                return (num, Some(unit));
            }
        }
    }
    (value, None)
}

#[component]
fn Fact(
    label: &'static str,
    #[prop(into)] value: String,
    /// Not `#[prop(optional)]`: every call site makes an explicit decision
    /// about whether a note is rendered.
    note: Option<String>,
    /// Optional permalink for the note (e.g. Peak/Low date -> Almanac).
    #[prop(default = None)]
    note_href: Option<String>,
    /// Optional Tailwind color override for the value (e.g. green/rose delta).
    #[prop(default = "text-white")]
    value_class: &'static str,
    /// Compact single-line footer layout (used for observations row).
    #[prop(default = false)]
    inline: bool,
    /// Split trailing unit suffixes (`"67.59 sat/vB"`) into smaller secondary
    /// typography. Disabled for categorical names like pool or band labels.
    #[prop(default = true)]
    split_unit: bool,
) -> impl IntoView {
    let tip = chart_fact_tip(label);
    if inline {
        return view! {
            <span class="inline-flex items-center gap-1.5 text-xs text-white/90">
                <span>{label}":"</span>
                <span class=format!("font-mono font-bold tabular-nums {value_class}")>{value}</span>
                {tip.map(|t| view! { <MetricTip tip=t label=label/> })}
            </span>
        }
        .into_any();
    }
    let value_title = value.clone();
    let (main_val, unit_suffix) = if split_unit {
        match split_numeric_unit(&value) {
            (num, Some(u)) => (num.to_string(), Some(u.to_string())),
            (all, None) => (all.to_string(), None),
        }
    } else {
        (value, None)
    };
    view! {
        <div class="bg-[#091726] border border-white/10 rounded-xl px-2.5 py-2.5 min-w-0 flex flex-col gap-0.5">
            <span class="inline-flex flex-wrap items-center gap-1 text-xs font-medium text-white/85 min-w-0">
                <span>{label}</span>
                {tip.map(|t| view! { <MetricTip tip=t label=label/> })}
            </span>
            <span class=format!("flex flex-wrap items-baseline gap-x-1 font-mono font-bold tabular-nums leading-tight {value_class}") title=value_title>
                <span class="text-[15px]">{main_val}</span>
                {unit_suffix.map(|u| view! {
                    <span class="text-xs font-medium text-white/80">{u}</span>
                })}
            </span>
            {note.map(|n| match note_href {
                Some(href) => view! {
                    <a
                        href=href
                        data-tip="Open this date in The Almanac"
                        class="block text-xs font-mono font-medium text-info-text hover:text-[#f7931a] hover:underline tabular-nums mt-0.5 truncate transition-colors"
                    >
                        {n} " \u{2192}"
                    </a>
                }.into_any(),
                None => view! {
                    <span class="block text-xs font-medium text-white/85 tabular-nums mt-0.5 leading-snug">{n}</span>
                }.into_any(),
            })}
        </div>
    }
    .into_any()
}

/// The overlay controls, always on screen rather than behind a panel.
///
/// Split into two groups because they are two different things wearing one
/// name. Event markers are vertical lines drawn against the chart's own axis.
/// Comparison series are extra data with their own scale, so they claim the
/// right axis, and that axis has exactly one occupant: picking one greys the
/// others.
#[component]
fn OverlayToggles(
    meta: &'static ChartMeta,
    compare: ReadSignal<String>,
    set_compare: WriteSignal<String>,
    /// The comparison actually being drawn, resolved by the page.
    ///
    /// Passed in rather than resolved again here. A second reading drifted
    /// from the first the moment axis contention entered the rules, and the
    /// result was a picker describing a comparison that was not on screen.
    compare_meta: Signal<Option<&'static ChartMeta>>,
    compare_holds_axis: Signal<bool>,
    /// Whether the selected range is long enough to use daily aggregates, so
    /// the picker can drop charts that have no daily variant instead of
    /// offering one that would draw nothing.
    daily: Signal<bool>,
) -> impl IntoView {
    let s = expect_context::<ObservatoryState>();
    let price_holds_axis = Signal::derive(move || {
        s.overlay_price.get() || compare_holds_axis.get()
    });
    let size_holds_axis = Signal::derive(move || {
        s.overlay_chain_size.get() || compare_holds_axis.get()
    });
    // The picker is inert while price or chain size holds the axis, the same
    // way each of those is inert while the other does.
    let overlay_holds_axis = Signal::derive(move || {
        s.overlay_price.get() || s.overlay_chain_size.get()
    });
    let groups =
        Signal::derive(move || registry::comparable_with(meta, daily.get()));
    let preset_candidates = Signal::derive(move || {
        let is_d = daily.get();
        meta.compare_presets()
            .iter()
            .filter_map(|slug| registry::comparison_for(meta, slug, is_d))
            .collect::<Vec<_>>()
    });
    view! {
        <p class="text-xs uppercase tracking-wider text-white/80 font-semibold mb-2">
            "Event markers"
        </p>
        <div class="grid grid-cols-2 gap-1.5">
            <EventPillToggle
                label="Halvings"
                dot_class="bg-[#f7931a]"
                active_class="bg-[#f7931a]/20 border-[#f7931a]/55 text-white"
                get=s.overlay_halvings set=s.set_overlay_halvings
                tip=CHART_OVERLAY_HALVINGS
            />
            <EventPillToggle
                label="BIPs"
                dot_class="bg-info"
                active_class="bg-info-tint/15 border-info-tint/45 text-white"
                get=s.overlay_bips set=s.set_overlay_bips
                tip=CHART_OVERLAY_BIPS
            />
            <EventPillToggle
                label="Core"
                dot_class="bg-[#9d8ec4]"
                active_class="bg-[#9d8ec4]/15 border-[#9d8ec4]/45 text-white"
                get=s.overlay_core set=s.set_overlay_core
                tip=CHART_OVERLAY_CORE
            />
            <EventPillToggle
                label="Events"
                dot_class="bg-alert"
                active_class="bg-alert-tint/15 border-alert-tint/45 text-white"
                get=s.overlay_events set=s.set_overlay_events
                tip=CHART_OVERLAY_EVENTS
            />
        </div>
        <p class="text-xs uppercase tracking-wider text-white/80 font-semibold mt-3.5 mb-2">
            "Comparison series"
        </p>
        <div class="space-y-2">
            <Toggle
                label="Price (USD)"
                get=s.overlay_price
                set=s.set_overlay_price
                disabled=Signal::derive(move || size_holds_axis.get() || s.price_sparse.get())
                disabled_reason=Signal::derive(move || {
                    if s.price_sparse.get() {
                        "Price is sampled every 4 days, so this range is too short to draw it"
                    } else {
                        "The right axis is taken by the other series"
                    }
                })
                tip=CHART_OVERLAY_PRICE
            />
            <Toggle
                label="Chain size"
                get=s.overlay_chain_size
                set=s.set_overlay_chain_size
                disabled=Signal::derive(move || {
                    price_holds_axis.get()
                        || meta.unit == registry::Unit::Gigabytes
                })
                disabled_reason=Signal::derive(move || {
                    if meta.unit == registry::Unit::Gigabytes {
                        "This chart already plots chain size"
                    } else {
                        "The right axis is taken by the other series"
                    }
                })
                tip=CHART_OVERLAY_CHAIN_SIZE
            />
        </div>
        <Show when=move || !groups.get().is_empty()>
            <div class="flex items-center gap-1.5 mt-3.5 mb-2">
                <p class="text-xs uppercase tracking-wider text-white/80 font-semibold">
                    "Compare with"
                </p>
                <MetricTip tip=CHART_COMPARE label="Compare with another chart"/>
            </div>
            <select
                class=move || if overlay_holds_axis.get() {
                    "w-full text-xs sm:text-sm bg-[#091726] border border-white/10 rounded-lg px-2.5 py-2 text-white/50 cursor-not-allowed [color-scheme:dark]"
                } else {
                    "w-full text-xs sm:text-sm bg-[#091726] border border-white/20 rounded-lg px-2.5 py-2 text-white hover:border-white/40 cursor-pointer [color-scheme:dark]"
                }
                prop:disabled=move || overlay_holds_axis.get()
                prop:value=move || compare.get()
                data-tip=move || if overlay_holds_axis.get() {
                    "Turn off Price or Chain size first to compare two charts"
                } else {
                    ""
                }
                on:change=move |ev| set_compare.set(event_target_value(&ev))
            >
                <option
                    class="bg-[#0d2137] text-white"
                    value=""
                    selected=move || compare.get().is_empty()
                >"None"</option>
                <For
                    each=move || groups.get()
                    key=|(cat, members)| (cat.label(), members.len())
                    let:group
                >
                    <optgroup class="bg-[#0d2137] text-white/80" label=group.0.label()>
                        {group.1.iter().map(|c| {
                            let (slug, title) = (c.slug, c.title);
                            view! {
                                <option
                                    class="bg-[#0d2137] text-white"
                                    value=slug
                                    selected=move || compare.get() == slug
                                >{title}</option>
                            }
                        }).collect_view()}
                    </optgroup>
                </For>
            </select>
            // Curated 1-click comparison preset chips
            <Show when=move || !preset_candidates.get().is_empty()>
                <div class="flex flex-wrap gap-1.5 mt-2">
                    {move || preset_candidates.get().into_iter().map(|cand| {
                        let slug = cand.slug;
                        let title = cand.title;
                        let is_active = move || compare.get() == slug && !overlay_holds_axis.get();
                        view! {
                            <button
                                type="button"
                                disabled=move || overlay_holds_axis.get()
                                data-tip=move || if overlay_holds_axis.get() {
                                    "Turn off Price or Chain size first to compare two charts"
                                } else {
                                    ""
                                }
                                class=move || if overlay_holds_axis.get() {
                                    "px-2.5 py-1 rounded-full text-xs bg-white/[0.04] border border-white/10 text-white/45 cursor-not-allowed"
                                } else if is_active() {
                                    "px-2.5 py-1 rounded-full text-xs font-semibold bg-info-tint/15 border border-info-tint/50 text-info-text cursor-pointer transition-colors"
                                } else {
                                    "px-2.5 py-1 rounded-full text-xs font-medium bg-white/[0.07] border border-white/15 text-white/90 hover:border-info-tint/50 hover:text-white cursor-pointer transition-colors"
                                }
                                on:click=move |_| {
                                    if overlay_holds_axis.get() {
                                        return;
                                    }
                                    if compare.get_untracked() == slug {
                                        set_compare.set(String::new());
                                    } else {
                                        set_compare.set(slug.to_string());
                                    }
                                }
                            >
                                {title}
                            </button>
                        }
                    }).collect_view()}
                </div>
            </Show>
        </Show>
        // The line under the picker was already spent on a constraint note,
        // so saying what the chosen chart measures costs no space and no new
        // control. It is also the moment the reader most needs it: the legend
        // gives them a name and nothing else, and "UTXO Flow" means nothing
        // until something says what it counts.
        //
        // The constraint note takes the line back when nothing is picked,
        // since that is when it applies.
        {move || match compare_meta.get() {
            Some(c) => view! {
                <p class="text-xs text-white/85 mt-2 leading-relaxed">
                    <span class="inline-block w-2 h-2 rounded-full bg-info mr-1 align-middle"></span>
                    // The same one-liner that chart's own page shows, and it
                    // switches with the range the way that page's does, so a
                    // reader who follows the link is not met with different
                    // words for the same thing.
                    {move || if daily.get() { c.desc_daily } else { c.desc_per_block }}
                    ". "
                    // Clears the comparison on the way out: the destination
                    // cannot be compared with itself, so the slug is invalid
                    // on arrival. Cleared here rather than by the reconciling
                    // effect, because the URL writer runs on every state
                    // change and would stamp `?compare=<this chart>` onto the
                    // new page first.
                    <a
                        href=format!("/observatory/chart/{}", c.slug)
                        class="text-white hover:text-[#f7931a] underline decoration-white/35 underline-offset-2 transition-colors"
                        on:click=move |_| set_compare.set(String::new())
                    >
                        "Open its chart"
                    </a>
                </p>
            }.into_any(),
            None => view! {
                <p class="text-xs text-white/75 mt-2">
                    "one at a time: they share the right axis"
                </p>
            }.into_any(),
        }}
    }
}

#[component]
fn EventPillToggle(
    label: &'static str,
    dot_class: &'static str,
    active_class: &'static str,
    get: ReadSignal<bool>,
    set: WriteSignal<bool>,
    tip: MetricTipDef,
) -> impl IntoView {
    let tip_text = tip.tip_text();
    let tip_href = tip.href.unwrap_or("");
    let tip_link = tip.link_label.unwrap_or("");
    view! {
        <button
            type="button"
            aria-pressed=move || get.get()
            aria-description=tip.body
            data-tip=tip_text
            data-tip-href=tip_href
            data-tip-link=tip_link
            class=move || if get.get() {
                format!("flex items-center gap-2 px-2.5 py-1.5 rounded-lg border text-xs font-semibold transition-colors cursor-pointer {active_class}")
            } else {
                "flex items-center gap-2 px-2.5 py-1.5 rounded-lg border border-white/15 bg-[#091726] text-xs font-medium text-white/90 hover:text-white hover:border-white/35 transition-colors cursor-pointer".to_string()
            }
            on:click=move |_| set.update(|v| *v = !*v)
        >
            <span class=move || if get.get() {
                format!("w-2 h-2 rounded-full shrink-0 {dot_class}")
            } else {
                format!("w-2 h-2 rounded-full shrink-0 opacity-75 {dot_class}")
            }></span>
            <span class="truncate">{label}</span>
        </button>
    }
}

#[component]
fn Toggle(
    label: &'static str,
    get: ReadSignal<bool>,
    set: WriteSignal<bool>,
    /// Greyed and inert when the other occupant already holds the right axis.
    /// Showing why beats silently dropping one of two selected series.
    disabled: Signal<bool>,
    /// Why it is refused, shown when disabled.
    disabled_reason: Signal<&'static str>,
    /// Canonical `?` tooltip explaining this comparison series.
    tip: MetricTipDef,
) -> impl IntoView {
    view! {
        <div class="flex items-center gap-1.5">
            <label
                class=move || if disabled.get() {
                    "flex items-center gap-2 opacity-40 cursor-not-allowed min-w-0"
                } else {
                    "flex items-center gap-2 cursor-pointer group min-w-0"
                }
                data-tip=move || if disabled.get() { disabled_reason.get() } else { "" }
            >
                <span
                    class=move || if get.get() {
                        "w-3.5 h-3.5 rounded border border-[#f7931a] bg-[#f7931a]/30 shrink-0"
                    } else {
                        "w-3.5 h-3.5 rounded border border-white/20 group-hover:border-white/40 shrink-0"
                    }
                ></span>
                <input
                    type="checkbox"
                    class="sr-only"
                    aria-label=label
                    prop:checked=move || get.get()
                    prop:disabled=move || disabled.get()
                    on:change=move |_| {
                        if !disabled.get() {
                            set.update(|v| *v = !*v);
                        }
                    }
                />
                <span class="text-sm text-white/95 group-hover:text-white transition-colors truncate">
                    {label}
                </span>
            </label>
            <MetricTip tip=tip label=label/>
        </div>
    }
}

#[cfg(test)]
mod tests {
    use super::{parse_copy, Segment};

    /// The rail's suffix ladder reaches the scale hash rate actually runs at.
    ///
    /// It stopped at T, so the network's ~1e21 hashes a second printed as
    /// "982137644.1T hashes/s": correct, and no reader gets a magnitude out
    /// of it. The ladder is SI, so difficulty keeps reading in T as before.
    #[test]
    fn the_rail_scales_past_terahashes() {
        use super::fmt_num;
        // What the Hash Rate rail was showing, and what it should show.
        assert_eq!(fmt_num(9.821376441e20), "982.1E");
        assert_eq!(fmt_num(1.1164984539e21), "1.1Z");
        // Difficulty's range is untouched: the old reasoning holds there.
        assert_eq!(fmt_num(1.55973032196072e14), "156.0T");
        assert_eq!(fmt_num(2.5e15), "2.5P");
        // And nothing below the new rungs moved.
        assert_eq!(fmt_num(1.5e9), "1.5G");
        assert_eq!(fmt_num(-1.5e18), "-1.5E");
        assert_eq!(fmt_num(0.6300), "0.63");
        assert_eq!(fmt_num(-0.9400), "-0.94");
        assert_eq!(fmt_num(0.0025), "0.0025");
        assert_eq!(fmt_num(0.5000), "0.5");
        // Thousands commas for 4-digit readings (e.g. Transaction Count).
        assert_eq!(fmt_num(4035.0), "4,035");
        assert_eq!(fmt_num(-2364.0), "-2,364");
        assert_eq!(fmt_num(5602.0), "5,602");
        assert_eq!(fmt_num(999.0), "999");
    }

    #[test]
    fn almanac_date_links_and_percentiles_format_cleanly() {
        assert_eq!(
            super::almanac_date_href(Some("2026-11-15")).as_deref(),
            Some("/observatory/almanac?date=11-15&year=2026")
        );
        assert_eq!(
            super::almanac_date_href(Some("2009-01-03")).as_deref(),
            Some("/observatory/almanac?date=01-03&year=2009")
        );
        assert_eq!(super::almanac_date_href(Some("Monday")), None);
        assert_eq!(super::almanac_date_href(Some("Block #840,000")), None);
        assert_eq!(super::almanac_date_href(None), None);

        assert_eq!(super::ordinal_pct(1), "1st");
        assert_eq!(super::ordinal_pct(2), "2nd");
        assert_eq!(super::ordinal_pct(3), "3rd");
        assert_eq!(super::ordinal_pct(11), "11th");
        assert_eq!(super::ordinal_pct(12), "12th");
        assert_eq!(super::ordinal_pct(13), "13th");
        assert_eq!(super::ordinal_pct(21), "21st");
        assert_eq!(super::ordinal_pct(78), "78th");
        assert_eq!(super::ordinal_pct(100), "100th");

        assert_eq!(
            super::split_numeric_unit("67.59 sat/vB"),
            ("67.59", Some("sat/vB"))
        );
        assert_eq!(
            super::split_numeric_unit("-40.3k sat/vB"),
            ("-40.3k", Some("sat/vB"))
        );
        assert_eq!(super::split_numeric_unit("3,456"), ("3,456", None));
        assert_eq!(
            super::split_numeric_unit("Foundry USA"),
            ("Foundry USA", None)
        );
    }

    /// A paragraph with no marker survives intact, markers become links, and
    /// anything malformed is left on the page rather than eaten.
    ///
    /// The last case is the one worth a test. An earlier shape of this parser
    /// could consume from a stray `[` to the end of the paragraph, so one
    /// mistyped bracket in the registry would silently delete a sentence from
    /// a page nobody was looking at.
    #[test]
    fn copy_markers_parse_into_text_and_links() {
        assert_eq!(
            parse_copy("plain prose, no markers"),
            vec![Segment::Text("plain prose, no markers")]
        );

        assert_eq!(
            parse_copy("the record is in block [409,008](block:409,008)."),
            vec![
                Segment::Text("the record is in block "),
                Segment::Block {
                    label: "409,008",
                    height: 409_008
                },
                Segment::Text("."),
            ]
        );

        assert_eq!(
            parse_copy("see [the method](/observatory/learn/methodology)"),
            vec![
                Segment::Text("see "),
                Segment::Link {
                    label: "the method",
                    href: "/observatory/learn/methodology"
                },
            ]
        );

        // Malformed: no target, so the whole paragraph stays readable.
        assert_eq!(
            parse_copy("an unmatched [ bracket and more words"),
            vec![Segment::Text("an unmatched [ bracket and more words")]
        );

        // A block target that is not a height renders as its own label, so
        // the reader sees the word rather than a control going nowhere.
        assert_eq!(parse_copy("[tip](block:soon)"), vec![Segment::Text("tip")]);
    }

    /// The parser loses no word of any chart's copy.
    ///
    /// `copy_with_links` runs over every About paragraph on the site, and the
    /// failure that would matter is silent: text swallowed between a marker
    /// and the end of a paragraph shows up as a sentence missing from a page
    /// nobody is reading. So this reassembles what the parser produced and
    /// checks every word of the original is still there, rather than trusting
    /// the six charts that currently carry a marker.
    #[test]
    fn no_chart_copy_loses_a_word_to_the_parser() {
        for meta in super::registry::CHARTS {
            let Some(about) = meta.about else { continue };
            let fields = [about.definition, Some(about.technical)];
            for text in fields.into_iter().flatten() {
                for para in text.split("\n\n") {
                    let rebuilt: String = parse_copy(para)
                        .into_iter()
                        .map(|seg| match seg {
                            Segment::Text(t) => t,
                            Segment::Link { label, .. } => label,
                            Segment::Block { label, .. } => label,
                        })
                        .collect();
                    // `](` only, not `block:`. Ordinary prose writes "per
                    // block: the divisor is..." with a colon, and utxo-flow
                    // does, so the target prefix is not evidence of anything
                    // on its own.
                    assert!(
                        !rebuilt.contains("]("),
                        "{}: a marker survived into the rendered text",
                        meta.slug
                    );
                    // Every word that is not itself part of a marker has to
                    // come out the other side.
                    for word in
                        para.split_whitespace().filter(|w| !w.contains("]("))
                    {
                        assert!(
                            rebuilt.contains(word.trim_matches('[')),
                            "{}: the parser dropped {word:?}",
                            meta.slug
                        );
                    }
                }
            }
        }
    }

    /// Every chart's `<meta name="description">` / `og:description` must be a
    /// concise, standalone human sentence (40..=145 chars) with no robotic
    /// template filler or interactive UI copy.
    #[test]
    fn every_chart_meta_description_is_concise_and_natural() {
        let mut seen = std::collections::HashSet::new();
        for meta in super::registry::CHARTS {
            assert!(
                super::curated_meta_description(meta.slug).is_some(),
                "{}: missing curated meta description in single_chart.rs",
                meta.slug
            );
            let d = super::meta_description(meta);
            let len = d.chars().count();
            assert!(
                (40..=145).contains(&len),
                "{}: description length {len} outside 40..=145: {d}",
                meta.slug
            );
            assert!(
                d.ends_with('.'),
                "{}: description should end with a period: {d}",
                meta.slug
            );
            for banned in [
                "measured in ",
                "Downloadable as CSV",
                "from my own node",
                "Click legend",
                "Select ALL",
                "in the range",
                "within this range",
                "per-block ranges only",
                "...",
            ] {
                assert!(
                    !d.contains(banned),
                    "{}: description contains banned phrase {banned:?}: {d}",
                    meta.slug
                );
            }
            let lower = d.to_ascii_lowercase();
            assert!(
                lower.contains("bitcoin") || lower.contains("btc"),
                "{}: description should clearly identify Bitcoin/BTC: {d}",
                meta.slug
            );
            assert!(
                seen.insert(d.clone()),
                "{}: duplicate meta description across charts: {d}",
                meta.slug
            );
        }
    }

    use super::*;

    /// This file, read back, so the guards below check what is actually
    /// rendered rather than a second list that can drift from it. Same
    /// technique the registry uses against the five page sources.
    const SELF: &str = include_str!("single_chart.rs");

    /// The leading band's share must be labelled with the basis it was
    /// computed on, which is `dominant_over_range` and nothing else.
    ///
    /// **A source-level guard, because the type system cannot express this.**
    /// `share_note` takes a `bool`, and `total_range.is_some()` is also a
    /// `bool`, so passing the wrong one compiles cleanly and prints a correct
    /// number under a wrong label. That is precisely what shipped: `kpi.rs`
    /// ranks the band over the range whenever the unit adds up over time,
    /// while `total_range` additionally requires `points_are_interval_totals`.
    /// On OP_RETURN Volume, Runes printed "91.4% of latest total" beside a
    /// latest total it was 78.6% of.
    ///
    /// The unit test beside this one pins the data. This pins the pairing,
    /// and reverting the call site to `total_range.is_some()` fails here.
    #[test]
    fn the_band_share_is_labelled_with_the_basis_it_was_computed_on() {
        // Search only the code above `mod tests`. A self-reading guard that
        // scans its own assertion text finds the pattern it is hunting for
        // and fails on itself, which is a different bug wearing the same
        // error message.
        let code = &SELF[..SELF.find("\nmod tests").unwrap_or(SELF.len())];
        let site = "share_note(dominant_share_pct,";
        let calls: Vec<&str> = code
            .match_indices(site)
            .map(|(i, _)| {
                let rest = &code[i + site.len()..];
                &rest[..rest.find(')').unwrap_or(rest.len())]
            })
            .collect();

        assert!(
            !calls.is_empty(),
            "the band-share call site was not found above the test module. \
             The parser broke, which must not read as a pass."
        );
        for arg in &calls {
            assert!(
                arg.contains("dominant_over_range"),
                "the band share is labelled from `{arg}` rather than the \
                 basis it was computed on. Inferring it from the range total \
                 is the wrong source and type-checks cleanly."
            );
        }
    }

    /// The resolution label says what a point is, and reads the resolved
    /// value rather than the range name.
    ///
    /// Two failures, one guard. The label used to read "daily averages",
    /// which names a method and leaves the unit to inference, and it was
    /// derived from `range_to_blocks`, which maps "custom" to 999,999 and so
    /// reported daily for a two-day custom window served per block.
    ///
    /// Source-read for the same reason as the other two guards here: both
    /// halves are strings and booleans that type-check whichever way round
    /// they go. Scoped above `mod tests` so this test's own prose cannot
    /// satisfy it.
    #[test]
    fn the_resolution_label_names_the_point_and_trusts_the_data() {
        let code = &SELF[..SELF.find("\nmod tests").unwrap_or(SELF.len())];
        let body = {
            let start = code.find("let mode = move || {").expect("mode");
            &code[start..start + 400]
        };
        assert!(
            body.contains("resolved_daily"),
            "the resolution label is derived from something other than \
             `resolved_daily`. The range name says daily for every custom \
             window, however short: {body}"
        );
        assert!(
            !body.contains("range_to_blocks"),
            "the resolution label is back to re-deriving from the range \
             name, which is wrong for a custom range: {body}"
        );
        for want in ["1 point = 1 day", "1 point = 1 block"] {
            assert!(
                body.contains(want),
                "the label no longer tells the reader what a point is. \
                 Expected {want:?} in: {body}"
            );
        }
    }

    /// "average" must say what population it averaged on a ratio chart.
    ///
    /// The value is a mean of plotted points, each weighted equally. On a
    /// percentage chart that is a different quantity from the share across
    /// the range, and the gap grows with the range rather than sitting in the
    /// last decimal: OP_RETURN Block Share over ALL reads 1.06% against
    /// 1.60%, measured 2026-10-22.
    ///
    /// Guarded by reading the source rather than the rendered value, for the
    /// same reason as the band-share guard above: `note` takes an
    /// `Option<String>`, so passing `None` back type-checks cleanly and
    /// nothing else in the suite would notice. Scoped above `mod tests` so
    /// this assertion's own text cannot satisfy it.
    #[test]
    fn the_average_names_its_population_on_a_ratio_chart() {
        let code = &SELF[..SELF.find("\nmod tests").unwrap_or(SELF.len())];
        let site = "<Fact label=\"average\"";
        let calls: Vec<&str> = code
            .match_indices(site)
            .map(|(i, _)| {
                let rest = &code[i + site.len()..];
                &rest[..rest.find("/>").unwrap_or(rest.len())]
            })
            .collect();

        assert!(
            !calls.is_empty(),
            "the average fact's call site was not found above the test \
             module. The parser broke, which must not read as a pass."
        );
        for arg in &calls {
            assert!(
                arg.contains("averaged_population"),
                "the average is rendered with `{arg}`, so a percentage chart \
                 states a mean of per-point shares as though it were the \
                 share over the range."
            );
        }

        // And the note itself has to exist, or the binding above could be
        // wired to something that returns `None` throughout.
        //
        // "across" is asserted rather than just the phrase, because the
        // defect this replaced was a note that read as the mean *within* a
        // point. A replacement that drops the direction reintroduces it.
        assert!(
            code.contains("across {observations} points, each counting once"),
            "the note naming what the average ranged over is gone, so the \
             binding is carrying nothing"
        );
    }

    /// Every attribute value in the file, which for these guards means every
    /// piece of user-facing copy: tooltips, titles and labels.
    fn quoted_strings() -> Vec<String> {
        let mut out = Vec::new();
        let mut rest = SELF;
        while let Some(i) = rest.find('"') {
            rest = &rest[i + 1..];
            match rest.find('"') {
                Some(j) => {
                    out.push(rest[..j].to_string());
                    rest = &rest[j + 1..];
                }
                None => break,
            }
        }
        out
    }

    /// The site's copy rule, enforced where copy is actually written rather
    /// than left to review. An emdash reaching a tooltip is the same defect as
    /// one reaching a chart title, which shipped once already.
    #[test]
    fn no_user_facing_copy_contains_an_emdash() {
        for s in quoted_strings() {
            assert!(
                !s.contains('\u{2014}') && !s.contains('\u{2013}'),
                "dash character in copy: {s}"
            );
        }
    }

    /// A key figure with no explanation is the case this feature exists to
    /// prevent: the reader sees "observations" and has nowhere to go. Adding
    /// a `Fact` without a hint has to fail rather than ship silently.
    #[test]
    fn every_key_figure_explains_itself() {
        let labels: Vec<&str> = SELF
            .split("<Fact")
            .skip(1)
            .filter_map(|chunk| {
                chunk.split("label=\"").nth(1)?.split('"').next()
            })
            .collect();
        assert!(
            labels.len() >= 10,
            "failed to parse Fact labels out of this file, found {}. The \
             parser, not the copy, is probably what broke.",
            labels.len()
        );
        for label in &labels {
            assert!(
                chart_fact_tip(label).is_some(),
                "the key figure \"{label}\" has no explanation in chart_fact_tip"
            );
        }
    }

    /// And the reverse, so a renamed label leaves a dead arm behind rather
    /// than an unexplained figure that looks explained in the source.
    #[test]
    fn no_key_figure_explanation_is_orphaned() {
        for label in [
            "average",
            "peak",
            "low",
            "change",
            "observations",
            "range total",
            "average total",
            "latest total",
            "largest band",
            "bands",
            "largest",
            "its value",
            "entries",
        ] {
            assert!(
                chart_fact_tip(label).is_some(),
                "{label} lost its tip in chart_fact_tip"
            );
            assert!(
                SELF.contains(&format!("label=\"{label}\"")),
                "chart_fact_tip explains \"{label}\", which nothing renders"
            );
        }
        assert!(chart_fact_tip("not a real label").is_none());
    }

    /// Two Linear/Log pairs side by side are only readable because each is
    /// labelled, so a case that falls through to the generic word defeats the
    /// control. The comparison case is the one that did: the function read
    /// only OverlayFlags, which a comparison does not travel in.
    #[test]
    fn the_right_axis_switch_names_whatever_is_on_that_axis() {
        use crate::stats::charts::registry;
        let price = OverlayFlags {
            price_data: vec![(1, 1.0)],
            ..Default::default()
        };
        let size = OverlayFlags {
            chain_size_data: vec![(1, 1.0)],
            ..Default::default()
        };
        assert_eq!(right_axis_label(&price, None), "price");
        assert_eq!(right_axis_label(&size, None), "chain size");

        // A comparison names its unit, and takes precedence: it is the
        // occupant, and the flags it is contending with are switched off.
        let compared = registry::CHARTS
            .iter()
            .find(|c| c.can_compare())
            .expect("a comparable chart");
        let label = right_axis_label(&OverlayFlags::default(), Some(compared));
        assert_eq!(label, compared.unit.label());
        assert_ne!(label, "overlay", "fell through to the generic word");

        // Both overlays at once get an axis each and only the first is
        // switchable, so naming one of two would be wrong half the time.
        let both = OverlayFlags {
            price_data: vec![(1, 1.0)],
            chain_size_data: vec![(1, 1.0)],
            ..Default::default()
        };
        assert_eq!(right_axis_label(&both, None), "overlay");
    }

    /// A share that is not a total is never worded as one.
    ///
    /// The case is real and exact: Witness Version Count over December 2019
    /// has SegWit v0 at 3,165,545 of the 3,165,546 witness outputs it counts,
    /// or 99.999968%. At `{:.1}%` that prints "100.0% of total", and the one
    /// output it rounds away is the first pre-activation P2TR in the chain.
    ///
    /// Both boundaries, since the same rounding at the bottom turns a measured
    /// 0.02% into "0.0%".
    #[test]
    fn a_near_total_share_is_worded_as_a_bound_not_rounded_to_a_total() {
        // The measured December 2019 figure, and its neighbour at the far end.
        assert_eq!(share_note(99.999_968, true), "over 99.9% of total");
        assert_eq!(share_note(0.02, true), "under 0.1% of total");
        // Exactly 100 and exactly 0 are claims the data supports, so they
        // print plainly rather than as bounds.
        assert_eq!(share_note(100.0, true), "100% of total");
        assert_eq!(share_note(0.0, true), "0% of total");
        // Anything away from the boundaries is unchanged.
        assert_eq!(share_note(78.571_4, true), "78.6% of total");
        // A percentage chart ranks at the last point, and says so, because
        // its tile sits under a heading that promises the range.
        assert_eq!(share_note(75.0, false), "75.0% of latest total");
        assert_eq!(share_note(99.999_968, false), "over 99.9% of latest total");
    }
}
