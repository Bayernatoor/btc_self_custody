//! Formatting and utility helpers for the stats page.

use crate::stats::types::uses_daily_aggregates;
use chrono::Datelike;
use leptos::prelude::*;

/// Create a reactive chart description that changes based on whether
/// the current range shows per-block or daily-averaged data.
///
/// For `"custom"` ranges, reads the resolved `DashboardData` variant from
/// [`super::shared::ObservatoryState`] so short custom windows (e.g. 2 days)
/// display their per-block description rather than the daily one.
pub fn chart_desc(
    range: ReadSignal<String>,
    per_block: &'static str,
    daily: &'static str,
) -> Signal<String> {
    let dashboard_data = use_context::<super::shared::ObservatoryState>()
        .map(|s| s.dashboard_data);
    Signal::derive(move || {
        let r = range.get();
        let is_daily = if r == "custom" {
            dashboard_data
                .map(|dd| {
                    dd.with(|v| {
                        !matches!(
                            v,
                            Some((
                                _,
                                Ok(super::shared::DashboardData::PerBlock(_))
                            ))
                        )
                    })
                })
                .unwrap_or(true)
        } else {
            uses_daily_aggregates(range_to_blocks(&r))
        };
        if is_daily {
            daily.to_string()
        } else {
            per_block.to_string()
        }
    })
}

/// Return `true` when the range preset represents the full history from Genesis.
pub fn is_all_range(range: &str) -> bool {
    range == "all"
}

/// Convert a range string (1d, 1w, 1m, etc.) to approximate block count.
///
/// `"all"` and `"custom"` return `u64::MAX` so they never silently clip early
/// blocks once chain height passes 1,000,000 (or timestamp arithmetic passes
/// ~19 years). Callers computing timestamps must check [`is_all_range`] or use
/// `saturating_mul(600)`.
pub fn range_to_blocks(range: &str) -> u64 {
    match range {
        "1d" => 144,
        "1w" => 1_008,
        "1m" => 4_320,
        "3m" => 12_960,
        "6m" => 25_920,
        "ytd" => {
            // Days since Jan 1 of current year × 144 blocks/day
            let now = chrono::Utc::now();
            let jan1 = chrono::NaiveDate::from_ymd_opt(now.year(), 1, 1)
                .expect("Jan 1 is always valid")
                .and_hms_opt(0, 0, 0)
                .expect("00:00:00 is always valid")
                .and_utc();
            let days = (now - jan1).num_days().max(1) as u64;
            days * 144
        }
        "1y" => 52_560,
        "2y" => 105_120,
        "5y" => 262_800,
        "10y" => 525_600,
        "all" => u64::MAX,
        "custom" => u64::MAX, // custom ranges always use daily aggregates
        _ => 12_960,
    }
}

/// Format a u64 with comma separators.
pub fn format_number(n: u64) -> String {
    let s = n.to_string();
    let bytes = s.as_bytes();
    bytes
        .rchunks(3)
        .rev()
        .map(|c| std::str::from_utf8(c).expect("digit chars are valid UTF-8"))
        .collect::<Vec<_>>()
        .join(",")
}

/// Format a large number in compact human-readable form (1.24M, 84.2K, etc.).
pub fn format_compact(n: u64) -> String {
    if n >= 1_000_000_000 {
        format!("{:.2}B", n as f64 / 1_000_000_000.0)
    } else if n >= 1_000_000 {
        format!("{:.2}M", n as f64 / 1_000_000.0)
    } else if n >= 10_000 {
        format!("{:.1}K", n as f64 / 1_000.0)
    } else {
        format_number(n)
    }
}

/// Format bytes as human-readable size (MB or GB).
pub fn format_data_size(bytes: u64) -> String {
    let gb = bytes as f64 / 1_000_000_000.0;
    if gb >= 1.0 {
        format!("{:.2} GB", gb)
    } else {
        format!("{:.1} MB", bytes as f64 / 1_000_000.0)
    }
}

/// Format a f64 with comma separators and fixed decimal places.
pub fn format_number_f64(n: f64, decimals: usize) -> String {
    let rounded = format!("{:.prec$}", n, prec = decimals);
    let (sign, rest) = match rounded.strip_prefix('-') {
        Some(r) => ("-", r),
        None => ("", rounded.as_str()),
    };
    // Add commas to the integer part (excluding any leading '-')
    let parts: Vec<&str> = rest.split('.').collect();
    let int_part = parts[0];
    let bytes = int_part.as_bytes();
    let formatted = bytes
        .rchunks(3)
        .rev()
        .map(|c| std::str::from_utf8(c).expect("digit chars are valid UTF-8"))
        .collect::<Vec<_>>()
        .join(",");
    if parts.len() > 1 {
        format!("{sign}{formatted}.{}", parts[1])
    } else {
        format!("{sign}{formatted}")
    }
}

/// Safely write `text` to the browser clipboard when `navigator.clipboard` is
/// available (i.e. secure HTTPS/localhost contexts). Returns `true` if the
/// write was initiated, or `false` on SSR / insecure HTTP contexts where
/// `navigator.clipboard` is undefined (avoiding a JS TypeError).
pub fn copy_to_clipboard(text: &str) -> bool {
    #[cfg(feature = "hydrate")]
    {
        if let Some(win) = leptos::web_sys::window() {
            let nav = win.navigator();
            let has_clipboard = leptos::web_sys::js_sys::Reflect::get(
                &nav,
                &wasm_bindgen::JsValue::from_str("clipboard"),
            )
            .ok()
            .is_some_and(|v| !v.is_undefined() && !v.is_null());
            if has_clipboard {
                let _ = nav.clipboard().write_text(text);
                return true;
            }
        }
        false
    }
    #[cfg(not(feature = "hydrate"))]
    {
        let _ = text;
        false
    }
}

/// Poll two futures concurrently to completion without adding a WASM dependency.
pub async fn join2<F1, F2>(f1: F1, f2: F2) -> (F1::Output, F2::Output)
where
    F1: std::future::Future,
    F2: std::future::Future,
{
    let mut f1 = std::pin::pin!(f1);
    let mut f2 = std::pin::pin!(f2);
    let mut o1 = None;
    let mut o2 = None;
    std::future::poll_fn(|cx| {
        if o1.is_none() {
            if let std::task::Poll::Ready(v) = f1.as_mut().poll(cx) {
                o1 = Some(v);
            }
        }
        if o2.is_none() {
            if let std::task::Poll::Ready(v) = f2.as_mut().poll(cx) {
                o2 = Some(v);
            }
        }
        if o1.is_some() && o2.is_some() {
            std::task::Poll::Ready((o1.take().unwrap(), o2.take().unwrap()))
        } else {
            std::task::Poll::Pending
        }
    })
    .await
}

/// Poll three futures concurrently to completion without adding a WASM dependency.
pub async fn join3<F1, F2, F3>(
    f1: F1,
    f2: F2,
    f3: F3,
) -> (F1::Output, F2::Output, F3::Output)
where
    F1: std::future::Future,
    F2: std::future::Future,
    F3: std::future::Future,
{
    let ((a, b), c) = join2(join2(f1, f2), f3).await;
    (a, b, c)
}

/// Client-side single-flight + 30s cached wrapper around `fetch_stats_summary`.
///
/// Multiple chart resources (`dashboard_data`, `chain_size_offset`,
/// `histograms_server`, `use_extended_series`, `mining_data`, etc.) all need
/// `StatsSummary` at the same time on mount and on range changes. Coalescing
/// concurrent calls and caching for 30s collapses 3-4 redundant
/// `/api/stats_summary` fetches per page load into 1.
pub async fn fetch_stats_summary_cached(
) -> Result<crate::stats::types::StatsSummary, String> {
    #[cfg(feature = "hydrate")]
    {
        use std::cell::RefCell;
        use std::rc::Rc;
        use std::task::{Poll, Waker};

        const TTL_MS: f64 = 30_000.0;

        struct InFlight {
            result: Option<Result<crate::stats::types::StatsSummary, String>>,
            wakers: Vec<Waker>,
        }

        struct Slot {
            cached: Option<(f64, crate::stats::types::StatsSummary)>,
            in_flight: Option<Rc<RefCell<InFlight>>>,
        }

        thread_local! {
            static SLOT: RefCell<Slot> = const {
                RefCell::new(Slot {
                    cached: None,
                    in_flight: None,
                })
            };
        }

        let now_ms = leptos::web_sys::js_sys::Date::now();
        let existing = SLOT.with(|slot| {
            let mut s = slot.borrow_mut();
            if let Some((ts, ref summary)) = s.cached {
                if now_ms >= ts && now_ms - ts < TTL_MS {
                    return Ok(summary.clone());
                }
            }
            if let Some(ref flight) = s.in_flight {
                return Err(flight.clone());
            }
            let flight = Rc::new(RefCell::new(InFlight {
                result: None,
                wakers: Vec::new(),
            }));
            s.in_flight = Some(flight.clone());
            let flight_task = flight.clone();
            leptos::task::spawn_local(async move {
                let res = crate::stats::server_fns::fetch_stats_summary()
                    .await
                    .map_err(|e| e.to_string());
                let done_ms = leptos::web_sys::js_sys::Date::now();
                SLOT.with(|slot| {
                    let mut s = slot.borrow_mut();
                    if let Ok(ref ok) = res {
                        s.cached = Some((done_ms, ok.clone()));
                    }
                    s.in_flight = None;
                });
                let wakers = {
                    let mut f = flight_task.borrow_mut();
                    f.result = Some(res);
                    std::mem::take(&mut f.wakers)
                };
                for w in wakers {
                    w.wake();
                }
            });
            Err(flight)
        });

        match existing {
            Ok(summary) => Ok(summary),
            Err(flight) => {
                std::future::poll_fn(|cx| {
                    let mut f = flight.borrow_mut();
                    if let Some(ref res) = f.result {
                        Poll::Ready(res.clone())
                    } else {
                        f.wakers.push(cx.waker().clone());
                        Poll::Pending
                    }
                })
                .await
            }
        }
    }
    #[cfg(not(feature = "hydrate"))]
    {
        crate::stats::server_fns::fetch_stats_summary()
            .await
            .map_err(|e| e.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stats::types::MAX_PER_BLOCK_RANGE;

    #[test]
    fn format_number_zero() {
        assert_eq!(format_number(0), "0");
    }

    #[test]
    fn format_number_small() {
        assert_eq!(format_number(999), "999");
    }

    #[test]
    fn format_number_thousands() {
        assert_eq!(format_number(1_000), "1,000");
        assert_eq!(format_number(52_416), "52,416");
    }

    #[test]
    fn format_number_millions() {
        assert_eq!(format_number(182_300_000), "182,300,000");
    }

    #[test]
    fn format_compact_small() {
        assert_eq!(format_compact(0), "0");
        assert_eq!(format_compact(999), "999");
        assert_eq!(format_compact(9_999), "9,999");
    }

    #[test]
    fn format_compact_thousands() {
        assert_eq!(format_compact(10_000), "10.0K");
        assert_eq!(format_compact(84_200), "84.2K");
        assert_eq!(format_compact(999_999), "1000.0K");
    }

    #[test]
    fn format_compact_millions() {
        assert_eq!(format_compact(1_000_000), "1.00M");
        assert_eq!(format_compact(1_240_000), "1.24M");
        assert_eq!(format_compact(182_300_000), "182.30M");
    }

    #[test]
    fn format_compact_billions() {
        assert_eq!(format_compact(1_000_000_000), "1.00B");
        assert_eq!(format_compact(48_200_000_000), "48.20B");
    }

    #[test]
    fn format_f64_with_commas() {
        assert_eq!(format_number_f64(3241.5, 2), "3,241.50");
        assert_eq!(format_number_f64(0.12, 2), "0.12");
        assert_eq!(format_number_f64(1_000_000.0, 0), "1,000,000");
    }

    #[test]
    fn range_to_blocks_presets() {
        assert_eq!(range_to_blocks("1d"), 144);
        assert_eq!(range_to_blocks("1w"), 1_008);
        assert_eq!(range_to_blocks("1y"), 52_560);
        assert_eq!(range_to_blocks("all"), u64::MAX);
        assert!(is_all_range("all"));
        assert!(!is_all_range("1y"));
    }

    #[test]
    fn all_range_reaches_genesis_past_block_one_million() {
        let max_height = 1_500_000u64;
        let latest_ts = 2_000_000_000u64; // year 2033
        let n = range_to_blocks("all");
        assert_eq!(max_height.saturating_sub(n), 0);
        assert_eq!(latest_ts.saturating_sub(n.saturating_mul(600)), 0);
        assert!(uses_daily_aggregates(n));
    }

    #[test]
    fn range_to_blocks_unknown_defaults() {
        assert_eq!(range_to_blocks("invalid"), 12_960);
    }

    /// Any range the client resolves to per-block mode must be servable by
    /// `fetch_blocks`, which rejects spans larger than `MAX_PER_BLOCK_RANGE`.
    ///
    /// This failed for three days every February: YTD is `days * 144`, so on
    /// days 32 to 34 it produced 4,608 / 4,752 / 4,896 blocks, which passed the
    /// client's `<= 5000` per-block gate but exceeded the server's independent
    /// 4,500 cap. Every chart page hard-errored with "Block range too large".
    #[test]
    fn per_block_ranges_are_always_servable() {
        // Mirrors create_dashboard_resource: per-block mode requests the
        // window [tip - n, tip], so the span it asks for is exactly n.
        let tip = 900_000u64;
        let servable =
            |n: u64| !crate::stats::types::block_range_too_large(tip - n, tip);

        for preset in
            ["1d", "1w", "1m", "3m", "6m", "1y", "2y", "5y", "10y", "all"]
        {
            let n = range_to_blocks(preset);
            if !uses_daily_aggregates(n) {
                assert!(
                    servable(n),
                    "preset {preset} takes per-block mode at {n} blocks, but \
                     fetch_blocks would reject that span"
                );
            }
        }

        // YTD is the case that actually broke: `days * 144` swept through a
        // window no fixed preset ever landed in. Exercise every day of a year.
        for days in 1..=366u64 {
            let n = days * 144;
            if !uses_daily_aggregates(n) {
                assert!(
                    servable(n),
                    "YTD on day {days} takes per-block mode at {n} blocks, but \
                     fetch_blocks would reject that span"
                );
            }
        }
    }

    /// The two predicates must partition every possible range with no gap: a
    /// range is either daily or servable per-block, never neither.
    #[test]
    fn mode_switch_has_no_dead_zone() {
        let tip = 900_000u64;
        for n in 1..=MAX_PER_BLOCK_RANGE * 2 {
            let daily = uses_daily_aggregates(n);
            let servable =
                !crate::stats::types::block_range_too_large(tip - n, tip);
            assert!(
                daily || servable,
                "range of {n} blocks is neither served as daily aggregates nor \
                 accepted by fetch_blocks: it would hard-error with no fallback"
            );
        }
    }
}

/// The height and timestamp window a range actually asks for, resolving a
/// custom date range against the chain.
///
/// **Every caller needing a window must come through here.**
/// `range_to_blocks("custom")` is 999,999, so a caller reading `range` alone
/// silently widens a custom window to the whole chain: the pool charts then
/// describe all of history while the difficulty charts above them describe
/// the selected dates, and editing the dates never refetches because `range`
/// stays "custom".
///
/// Returns `(from_height, to_height, from_ts, to_ts)`. A custom window with
/// no blocks in it returns a **reversed height range**, `(1, 0)`, so a
/// caller can see there is nothing to ask for. Querying the tip instead
/// would answer a question nobody asked.
pub async fn resolve_window(
    range: &str,
    custom_from: Option<String>,
    custom_to: Option<String>,
    stats: &crate::stats::types::StatsSummary,
) -> Result<(u64, u64, u64, u64), String> {
    if is_all_range(range) {
        return Ok((
            stats.min_height,
            stats.max_height,
            0,
            stats.latest_timestamp,
        ));
    }
    let n = range_to_blocks(range);
    if range != "custom" {
        return Ok((
            stats.min_height.max(stats.max_height.saturating_sub(n)),
            stats.max_height,
            stats.latest_timestamp.saturating_sub(n.saturating_mul(600)),
            stats.latest_timestamp,
        ));
    }
    let from_ts = custom_from
        .as_deref()
        .and_then(super::shared::date_to_ts)
        .unwrap_or(0);
    let to_ts = custom_to
        .as_deref()
        .and_then(super::shared::date_to_ts_end)
        .unwrap_or(stats.latest_timestamp);
    // The conversion cannot be done arithmetically: dividing a duration by
    // the 600-second target gives a length in blocks, not a position, which
    // is how a request for April 2024 came back holding the most recent 61
    // days.
    match crate::stats::server_fns::fetch_height_range(from_ts, to_ts)
        .await
        .map_err(|e| e.to_string())?
    {
        Some((lo, hi)) => Ok((lo, hi, from_ts, to_ts)),
        None => Ok((1, 0, from_ts, to_ts)),
    }
}

/// Stamped key identifying the currently selected chart window.
pub type WindowStamp = (String, Option<String>, Option<String>);

/// Stamped `LocalResource` fetching `ExtendedSeriesData` (per-block or daily)
/// through `resolve_window` so every chart page and `single_chart` agree.
pub fn use_extended_series(
    state: &super::shared::ObservatoryState,
    enabled: bool,
) -> LocalResource<(
    WindowStamp,
    Result<crate::stats::types::ExtendedSeriesData, String>,
)> {
    let range = state.range;
    let custom_from = state.custom_from;
    let custom_to = state.custom_to;
    LocalResource::new(move || {
        let r = range.get();
        let cf = custom_from.get();
        let ct = custom_to.get();
        let stamp = (r.clone(), cf.clone(), ct.clone());
        async move {
            if !enabled {
                return (stamp, Err(String::new()));
            }
            let out = async move {
                let stats = fetch_stats_summary_cached().await?;
                let (from, to, from_ts, to_ts) =
                    resolve_window(&r, cf.clone(), ct.clone(), &stats).await?;
                if from > to {
                    return Ok(
                        crate::stats::types::ExtendedSeriesData::default(),
                    );
                }
                let span = to.saturating_sub(from);
                let daily = crate::stats::types::uses_daily_aggregates(span);
                let (lo, hi) =
                    if daily { (from_ts, to_ts) } else { (from, to) };
                crate::stats::server_fns::fetch_extended_series(lo, hi, daily)
                    .await
                    .map_err(|e| e.to_string())
            }
            .await;
            (stamp, out)
        }
    })
}

/// Stamped `LocalResource` fetching `MergedMiningSeriesData` through `resolve_window`.
pub fn use_merged_mining_series(
    state: &super::shared::ObservatoryState,
    enabled: bool,
) -> LocalResource<(
    WindowStamp,
    Result<crate::stats::types::MergedMiningSeriesData, String>,
)> {
    let range = state.range;
    let custom_from = state.custom_from;
    let custom_to = state.custom_to;
    LocalResource::new(move || {
        let r = range.get();
        let cf = custom_from.get();
        let ct = custom_to.get();
        let stamp = (r.clone(), cf.clone(), ct.clone());
        async move {
            if !enabled {
                return (stamp, Err(String::new()));
            }
            let out = async move {
                let stats = fetch_stats_summary_cached().await?;
                let (from, to, from_ts, to_ts) =
                    resolve_window(&r, cf.clone(), ct.clone(), &stats).await?;
                if from > to {
                    return Ok(
                        crate::stats::types::MergedMiningSeriesData::default(),
                    );
                }
                let span = to.saturating_sub(from);
                let daily = crate::stats::types::uses_daily_aggregates(span);
                let (lo, hi) =
                    if daily { (from_ts, to_ts) } else { (from, to) };
                crate::stats::server_fns::fetch_merged_mining_series(
                    lo, hi, daily,
                )
                .await
                .map_err(|e| e.to_string())
            }
            .await;
            (stamp, out)
        }
    })
}

/// Build an ECharts option JSON signal from a stamped `ExtendedSeriesData` resource.
pub fn extended_chart_option(
    res: LocalResource<(
        WindowStamp,
        Result<crate::stats::types::ExtendedSeriesData, String>,
    )>,
    state: &super::shared::ObservatoryState,
    builder: fn(&crate::stats::types::ExtendedSeriesData) -> serde_json::Value,
) -> Signal<String> {
    let range = state.range;
    let custom_from = state.custom_from;
    let custom_to = state.custom_to;
    let overlay_flags = state.overlay_flags;
    Signal::derive(move || {
        let want = (range.get(), custom_from.get(), custom_to.get());
        let flags = overlay_flags.get();
        let Some((stamp, Ok(data))) = res.get() else {
            return String::new();
        };
        if stamp != want {
            return String::new();
        }
        let mut v = builder(&data);
        if v.is_null() {
            return String::new();
        }
        crate::stats::charts::apply_overlays(&mut v, &flags, data.is_daily);
        crate::stats::charts::apply_scales(&mut v, &flags);
        serde_json::to_string(&v).unwrap_or_default()
    })
}

/// Build an ECharts option JSON signal from a stamped `MergedMiningSeriesData` resource.
pub fn merged_mining_chart_option(
    res: LocalResource<(
        WindowStamp,
        Result<crate::stats::types::MergedMiningSeriesData, String>,
    )>,
    state: &super::shared::ObservatoryState,
    builder: fn(
        &crate::stats::types::MergedMiningSeriesData,
    ) -> serde_json::Value,
) -> Signal<String> {
    let range = state.range;
    let custom_from = state.custom_from;
    let custom_to = state.custom_to;
    let overlay_flags = state.overlay_flags;
    Signal::derive(move || {
        let want = (range.get(), custom_from.get(), custom_to.get());
        let flags = overlay_flags.get();
        let Some((stamp, Ok(data))) = res.get() else {
            return String::new();
        };
        if stamp != want {
            return String::new();
        }
        let mut v = builder(&data);
        if v.is_null() {
            return String::new();
        }
        crate::stats::charts::apply_overlays(&mut v, &flags, data.is_daily);
        crate::stats::charts::apply_scales(&mut v, &flags);
        serde_json::to_string(&v).unwrap_or_default()
    })
}

#[cfg(test)]
mod window_tests {
    /// Every resource that takes a window must resolve it through
    /// `resolve_window`, not derive one from `range` alone.
    ///
    /// This is a source check rather than a behavioural one, because the
    /// defect it guards is structural: six resources each did their own
    /// arithmetic, and `range_to_blocks("custom")` is 999,999, so a custom
    /// window silently became the whole chain. A private helper in
    /// `single_chart.rs` claimed in its own doc comment to be "shared here
    /// so the three cannot disagree" while being callable from nowhere else.
    ///
    /// The pattern to catch is `latest_timestamp.saturating_sub(n * 600)`:
    /// deriving a window's start by multiplying a block count by the target
    /// interval. That is right for a named range and wrong for a custom one,
    /// and `resolve_window` is the one place allowed to do it.
    #[test]
    fn no_page_derives_its_own_window() {
        const PAGES: &[(&str, &str)] = &[
            ("mining.rs", include_str!("mining.rs")),
            ("network.rs", include_str!("network.rs")),
            ("fees.rs", include_str!("fees.rs")),
            ("embedded.rs", include_str!("embedded.rs")),
            ("single_chart.rs", include_str!("single_chart.rs")),
        ];
        for (name, src) in PAGES {
            assert!(
                !src.contains("saturating_sub(n * 600)"),
                "{name} derives a window from a block count. A custom range \
                 maps to 999,999 blocks, so that reads as the whole chain. \
                 Use helpers::resolve_window."
            );
        }
        // And the shared one is the exception that does the arithmetic, so
        // the check above is not vacuous.
        assert!(
            include_str!("helpers.rs").contains("saturating_sub(n * 600)"),
            "resolve_window no longer resolves a named range, so the guard \
             above is passing for the wrong reason"
        );
    }

    /// The price overlay is refused where it could only draw nothing.
    ///
    /// The price series is sampled every four days, measured off the live
    /// endpoint rather than assumed: see `PRICE_SAMPLE_INTERVAL_SECS`. A line
    /// needs two points, so a window shorter than one interval holds at most
    /// one, and one point with `symbol: "none"` paints no line. On 2026-09-21 a
    /// 1D chart offered the overlay, accepted it, added a "Price (USD)" legend
    /// entry and drew nothing, which reads as a broken chart rather than as
    /// missing data.
    ///
    /// The threshold is in seconds and the toggle derives from it, so this
    /// pins the arithmetic rather than the wiring.
    #[test]
    fn the_price_overlay_needs_a_window_longer_than_its_sampling_interval() {
        use crate::routes::observatory::shared::{
            price_window_too_short, PRICE_SAMPLE_INTERVAL_SECS,
        };
        assert_eq!(
            PRICE_SAMPLE_INTERVAL_SECS, 345_600,
            "the measured spacing was 345,600,000 ms. If the endpoint changed, \
             re-run the probe in the constant's docs and record the new figure \
             there rather than editing this number to match a guess."
        );
        let day = 86_400;
        // A one-day window cannot hold two samples four days apart.
        assert!(price_window_too_short(day), "1D must be refused");
        // A week can, so it is left alone. This is the half that stops the
        // guard becoming "disable price on anything short".
        assert!(
            !price_window_too_short(7 * day),
            "1W spans more than one sampling interval and must stay available"
        );
        // The boundary itself, both sides.
        assert!(price_window_too_short(PRICE_SAMPLE_INTERVAL_SECS - 1));
        assert!(!price_window_too_short(PRICE_SAMPLE_INTERVAL_SECS));
        // And the copy no longer calls it daily, which it did while the data
        // was four-day sampled.
        let chart = include_str!("single_chart.rs");
        assert!(
            !chart.contains("The daily BTC price"),
            "the price overlay's hint calls the series daily again; it is \
             sampled every 4 days"
        );
    }

    /// The window a payload answers travels **inside** the payload.
    ///
    /// `data_loading` asks whether the dashboard data on hand belongs to the
    /// window now selected. A `LocalResource` keeps its previous payload while
    /// a refetch is in flight, so both ways of stamping it *beside* the data
    /// flash the previous range's chart:
    ///
    /// 1. An `Effect` stamping the ambient range whenever the resource holds
    ///    any value stamps a window the data does not answer.
    /// 2. The fetch stamping its own window writes inside the future, so it
    ///    lands *before* the value reaches the resource and the flag clears
    ///    one step ahead of the data every time.
    ///
    /// Carried in the value there is no ordering left to get wrong, so this
    /// guard rejects both shapes by name.
    #[test]
    fn the_window_a_payload_answers_travels_inside_it() {
        let state = include_str!("shared/state.rs");
        assert!(
            !state.contains("if dashboard_data.get().is_some() {"),
            "shape 1 is back: the window is being inferred from the resource \
             merely holding a value. While a refetch is in flight that value \
             is the previous window's."
        );
        assert!(
            !state.contains("let done = move ||"),
            "shape 2 is back: the fetch is stamping the window from inside \
             its own future, which completes before the value reaches the \
             resource. This clears the loading flag one step early every time."
        );
        // And the replacement is really present, so the two assertions above
        // cannot pass merely because the mechanism was deleted.
        assert!(
            state.contains("pub type DashboardValue = (WindowKey, Result<")
                && state.contains("LocalResource<DashboardValue>"),
            "the dashboard payload no longer carries the window it answers, \
             so nothing establishes when a range change has actually landed"
        );
        assert!(
            state.contains("is_none_or(|(have, _)| have != &want)"),
            "data_loading no longer compares the payload's own window against \
             the selected one"
        );
        // And it must BORROW to do it. `get()` on a resource clones its whole
        // value, so reading the window with `get()` copies up to 5,000 blocks
        // to look at a three-field key, once per `chart_memo!` call site.
        assert!(
            !state.contains("dashboard_data.get().is_none_or"),
            "data_loading is cloning the whole dashboard payload to read its \
             window. Use `with` and compare a borrow."
        );
        assert!(
            state.contains("let data_loading_memo = Memo::new("),
            "data_loading is a plain derive again, so it recomputes on every \
             one of its many reads instead of once per change"
        );
    }

    /// **Every** window-keyed input is gated, not just the rows.
    ///
    /// Pairing the window with the dashboard payload made the flash smaller
    /// and did not remove it, reported on 2026-09-21. A chart option is built
    /// from more than the rows: `chain_size_offset` and `retargets` are their
    /// own resources in shared state, `mining_data` and `buckets` are the
    /// single-chart page's own, and every one of them keeps its previous value
    /// while refetching. Clearing the gate on the rows alone published a chart
    /// assembled from new rows and stale everything else.
    ///
    /// So the count is the thing to hold. A sixth window-keyed resource added
    /// without a stamp reintroduces exactly this defect, one chart at a time,
    /// and it is invisible to every other gate in the project.
    #[test]
    fn every_window_keyed_input_is_gated_on_its_own_window() {
        let state = include_str!("shared/state.rs");
        for (name, needle) in [
            ("the dashboard rows", "let rows_stale ="),
            ("chain_size_offset", "let offset_stale ="),
            ("retargets", "let retargets_stale ="),
        ] {
            assert!(
                state.contains(needle),
                "data_loading no longer accounts for {name}, so a chart can \
                 be published from a mix of new and stale inputs"
            );
        }
        // The page-local pair are gated at their point of use rather than in
        // the shared flag, because only the charts that read them care.
        let chart = include_str!("single_chart.rs");
        assert_eq!(
            chart.matches("if stamp != want {").count(),
            5,
            "the single-chart page has {} stamp checks; it needs one for mining, \
             one for extended, one for merged mining, and one for each of the \
             two bucket arms. A resource read without comparing its stamp paints \
             the previous window.",
            chart.matches("if stamp != want {").count()
        );
        // And the resources really are stamped, so the checks above cannot
        // pass against a payload that carries no window.
        for needle in [
            "let stamp = (r.clone(), custom_from.clone(), custom_to.clone());",
            "let stamp = (r.clone(), cf.clone(), ct.clone());",
        ] {
            assert!(
                chart.contains(needle),
                "a single-chart resource stopped stamping its window: \
                 {needle}"
            );
        }
    }

    #[test]
    fn format_number_f64_handles_negative_values_cleanly() {
        assert_eq!(super::format_number_f64(0.0, 2), "0.00");
        assert_eq!(super::format_number_f64(-100.0, 2), "-100.00");
        assert_eq!(super::format_number_f64(-1_234.5, 1), "-1,234.5");
        assert_eq!(super::format_number_f64(-1_000_000.0, 0), "-1,000,000");
        assert_eq!(super::format_number_f64(12_345.67, 2), "12,345.67");
    }
}
