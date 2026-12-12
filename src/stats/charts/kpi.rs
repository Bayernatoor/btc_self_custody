//! Key figures for the single-chart view, read back out of the built option.
//!
//! # Why read the option JSON rather than the data slice
//!
//! A number printed beside a chart must come from the same series the chart
//! drew, or the two disagree in front of the reader. Recomputing from the
//! `&[BlockSummary]` slice looks equivalent and is not: builders drop leading
//! points, apply moving averages, round, and in a few cases derive the plotted
//! value from two fields. Reading the option back makes the figures the
//! plotted values by construction. Click-to-detail was the same class of
//! error: a tooltip and a modal answering one click from two sources.
//!
//! # Why the figures differ by shape
//!
//! An average across six stacked bands is not a fact about anything, so this
//! does not compute one. Each shape gets the figures that are true for it, and
//! `Unavailable` is a real answer rather than a zero.

use super::registry::{Shape, Unit};

/// One plotted point: `x` is the millisecond timestamp where the series has
/// one, `y` the plotted value.
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub struct Point {
    /// Millisecond timestamp, for the per-block charts whose series carry
    /// `[ts, value, height]`.
    pub x: Option<f64>,
    pub y: f64,
    /// Position in the series, so a daily chart's date can be recovered from
    /// the category axis. Daily builders emit bare numbers and put the dates
    /// on `xAxis.data`, so `x` is `None` for every one of them and the peak
    /// and low would otherwise render with no date at all.
    pub idx: usize,
}

/// Active ECharts `datazoom` slice passed from the chart canvas so Key Facts
/// follow the reader's zoomed window in real time.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ZoomWindow {
    /// Start percentage in `0.0..=100.0`.
    pub start_pct: f64,
    /// End percentage in `0.0..=100.0`.
    pub end_pct: f64,
    /// Exact start axis value when ECharts supplies it (millisecond timestamp
    /// on a time axis, or 0-based category index on a category axis).
    pub start_value: Option<f64>,
    /// Exact end axis value when ECharts supplies it.
    pub end_value: Option<f64>,
}

impl ZoomWindow {
    /// True when the slider or brush is narrowed inside the full range.
    pub fn is_active(self) -> bool {
        let s = self.start_pct.clamp(0.0, 100.0);
        let e = self.end_pct.clamp(0.0, 100.0);
        (s > 0.05 || e < 99.95) && e >= s
    }
}

/// Figures for one chart over the selected range (or zoomed window).
#[derive(Clone, Debug, PartialEq)]
pub enum Kpis {
    /// A single series against time: the common case.
    Series {
        average: f64,
        peak: Point,
        low: Point,
        first: f64,
        last: f64,
        /// The final plotted point in the active window (for `Latest: YYYY-MM-DD`).
        last_point: Point,
        /// Empirical percentile rank (0..=100) of `last` within the active
        /// window (`count(y <= last) / observations * 100`, rounded).
        percentile: u8,
        observations: usize,
        /// `xAxis.data` when the chart uses a category axis, so the caller can
        /// label the peak and low. Empty for a time axis, where `Point::x`
        /// carries the timestamp instead.
        axis_labels: Vec<String>,
    },
    /// Stacked bands, where the totals and the leading band are the facts and
    /// an average is not.
    Bands {
        /// Every band summed across every point, or `None` when the unit does
        /// not total: see [`Unit::totals_over_a_range`].
        ///
        /// This is the figure the rail's own "over selected range" heading
        /// promises, and for a long time the rail did not have it. Over
        /// December 2019 Witness Version Count reported a total of 367, which
        /// is one arbitrary block, against the 3,165,546 witness outputs the chart counts in that window.
        total_range: Option<f64>,
        /// The stacked total averaged over the points in the range, or `None`
        /// on a chart whose bands sum to 100 by construction.
        ///
        /// **This tests differently from `total_range`, and the difference is
        /// one real chart.** Totalling needs an extensive unit, so it is
        /// refused for every `Percent` chart. Averaging needs only that the
        /// stacked total mean something, which it does for
        /// `all-embedded-share`: a `StackedAbsolute` chart of two shares that
        /// sum to about 7%, not to 100. Reusing either test for the other
        /// would either sum a percentage chart or drop a real average from that
        /// same one.
        average_total: Option<f64>,
        /// Every band summed at the last point, which is what the right edge
        /// of the chart shows.
        total_latest: f64,
        /// The largest band over the range where the unit totals, and at the
        /// last point where it does not, so this always agrees with whichever
        /// total is the meaningful one.
        dominant: String,
        dominant_share_pct: f64,
        /// Whether `dominant_share_pct` was taken over the whole range or at
        /// the last point.
        ///
        /// **Carried rather than re-derived, because the label used to guess
        /// and guessed wrong.** The renderer had no `unit`, so it inferred the
        /// basis from `total_range.is_some()`, which is a *stricter* condition
        /// than the one that chose the basis: it also requires
        /// `points_are_interval_totals`. On a chart whose unit totals but
        /// whose points are daily per-block means, the share was computed over
        /// the range and labelled "of latest total". Measured 2026-10-21 on
        /// OP_RETURN Volume: Runes printed as "91.4% of latest total" beside a
        /// latest total it was 78.6% of.
        dominant_over_range: bool,
        band_count: usize,
        observations: usize,
    },
    /// A donut or histogram: no time axis, so concentration is the fact.
    Categorical {
        top_name: String,
        top_value: f64,
        top_share_pct: f64,
        entries: usize,
    },
    /// No series, or nothing numeric in it. Rendered as "not available for
    /// this range", never as zero.
    Unavailable,
    /// Nothing has resolved yet, so no figure is known and none is claimed.
    ///
    /// Distinct from [`Kpis::Unavailable`], which is an assertion about the
    /// data: that this chart has nothing to show for this range. During a
    /// load that assertion is not yet true and the rail was making it
    /// anyway, beside a chart area correctly saying "Loading chart data".
    /// On the slow mobile recompute that is several seconds of a wrong
    /// claim, indistinguishable from the real no-daily-builder case. Found
    /// by review on 2026-09-16.
    Loading,
    /// There is data, and no single average, peak or change describes it.
    ///
    /// Two causes, which is why the variant and its message are **neutral
    /// about the reason**. Transaction Batching plots several measurements at
    /// the same x, so any one figure describes neither. Mining Diversity plots
    /// a single gauge value, where the average, peak and low are three
    /// restatements of one number. Naming either cause is false for the other.
    ///
    /// Distinct from [`Kpis::Unavailable`] because the reader's next move
    /// differs: a shorter range fixes an empty range and fixes neither of
    /// these, so sharing "Not available for this range" told someone looking
    /// at Batching to go and change the range.
    NotSummarizable,
}

/// Pull the y value out of one data element, which builders emit either as a
/// bare number or as `[x, y, ..]` with the extra slot carrying block height.
fn point_of(
    idx: usize,
    v: &serde_json::Value,
    x_is_time: bool,
) -> Option<Point> {
    match v {
        serde_json::Value::Number(n) => Some(Point {
            x: None,
            y: n.as_f64()?,
            idx,
        }),
        serde_json::Value::Array(a) => match a.as_slice() {
            [x, y, ..] => Some(Point {
                // Only where the axis actually is time. A scatter against a
                // value axis puts its x in the same slot: fee pressure plots
                // [weight_util_pct, median_fee, height], and reading 95.2 as
                // a millisecond timestamp dated its peak to 1970-01-01. A
                // confidently wrong fact reads worse than a missing one.
                x: if x_is_time { x.as_f64() } else { None },
                y: y.as_f64()?,
                idx,
            }),
            [y] => Some(Point {
                x: None,
                y: y.as_f64()?,
                idx,
            }),
            [] => None,
        },
        // `{ name, value }`, which the donut builders use.
        serde_json::Value::Object(o) => Some(Point {
            x: None,
            y: o.get("value")?.as_f64()?,
            idx,
        }),
        _ => None,
    }
}

/// `xAxis.data`, the category labels. Daily charts put their dates here and
/// emit bare numbers in the series, so this is the only place the date of a
/// peak or low can come from for them.
/// The category labels, from whichever axis carries them.
///
/// `yAxis` as well as `xAxis`, because a horizontal bar chart puts its
/// categories on y. Reading x alone left Empty Blocks by Pool with no labels
/// to find, so its rail named the largest entry "#0" instead of "SpiderPool".
fn axis_labels(opt: &serde_json::Value) -> Vec<String> {
    ["xAxis", "yAxis"]
        .into_iter()
        .filter_map(|axis| {
            opt.get(axis)?.get("data")?.as_array().map(|a| {
                a.iter()
                    .map(|v| v.as_str().unwrap_or_default().to_string())
                    .collect::<Vec<String>>()
            })
        })
        .find(|labels| labels.iter().any(|l| !l.is_empty()))
        .unwrap_or_default()
}

/// Whether the chart's x axis carries timestamps.
fn x_axis_is_time(opt: &serde_json::Value) -> bool {
    let axis = match opt.get("xAxis") {
        Some(serde_json::Value::Array(a)) => a.first(),
        other => other,
    };
    axis.and_then(|a| a.get("type")).and_then(|t| t.as_str()) == Some("time")
}

fn series_points(s: &serde_json::Value, x_is_time: bool) -> Vec<Point> {
    s.get("data")
        .and_then(|d| d.as_array())
        .map(|a| {
            a.iter()
                .enumerate()
                .filter_map(|(i, v)| point_of(i, v, x_is_time))
                .collect()
        })
        .unwrap_or_default()
}

fn series_name(s: &serde_json::Value) -> String {
    s.get("name")
        .and_then(|n| n.as_str())
        .unwrap_or("series")
        .to_string()
}

/// A series that accompanies another rather than measuring something of its
/// own, so it must not be mistaken for the metric when one is picked.
///
/// Two ways to be one, and the order matters. A builder that **declares** it
/// with `COMPANION_MARKER` is believed outright; that is how Chain Size's
/// "Disk Size (est.)" is recognised, being block data times today's storage
/// overhead rather than a second measurement. Everything else falls back to
/// the naming convention the smoothing series follow ("144-block MA", "7d
/// MA"), which is a proxy and is kept only because it already covers them all.
fn is_companion(s: &serde_json::Value) -> bool {
    if s.get(super::COMPANION_MARKER).and_then(|v| v.as_bool()) == Some(true) {
        return true;
    }
    let n = series_name(s).to_ascii_lowercase();
    n.contains(" ma") || n.contains("moving average") || n.ends_with("ma")
}

/// Key figures for the metric's own axis, which is the usual case.
pub fn compute(
    option_json: &str,
    shape: Shape,
    unit: Unit,
    points_are_interval_totals: bool,
) -> Kpis {
    compute_axis_windowed(
        option_json,
        shape,
        unit,
        points_are_interval_totals,
        0,
        None,
    )
}

/// Key figures for the metric's own axis restricted to an active zoom window.
pub fn compute_windowed(
    option_json: &str,
    shape: Shape,
    unit: Unit,
    points_are_interval_totals: bool,
    zoom: Option<ZoomWindow>,
) -> Kpis {
    compute_axis_windowed(
        option_json,
        shape,
        unit,
        points_are_interval_totals,
        0,
        zoom,
    )
}

/// Key figures for a cumulative stock chart (e.g. live UTXO set BTC balances),
/// where summing consecutive block/day snapshots is meaningless so both range
/// totals and range-summed band ranking are disabled.
pub fn compute_stock(option_json: &str, shape: Shape, unit: Unit) -> Kpis {
    compute_axis_inner(option_json, shape, unit, false, 0, true, None)
}

/// Windowed variant of [`compute_stock`].
pub fn compute_stock_windowed(
    option_json: &str,
    shape: Shape,
    unit: Unit,
    zoom: Option<ZoomWindow>,
) -> Kpis {
    compute_axis_inner(option_json, shape, unit, false, 0, true, zoom)
}

/// Key figures for one axis of a chart.
///
/// Axis 0 is the metric. Axis 1 is whatever was laid over it, and a reader
/// comparing two series wants the same five numbers for both: an overlay you
/// can see the shape of but not read the peak of is half a comparison.
///
/// `shape` is the *compared* chart's shape when reading axis 1, not the host
/// chart's, since it decides whether these read as a series, as bands or as
/// categories.
pub fn compute_axis(
    option_json: &str,
    shape: Shape,
    unit: Unit,
    points_are_interval_totals: bool,
    axis: u64,
) -> Kpis {
    compute_axis_inner(
        option_json,
        shape,
        unit,
        points_are_interval_totals,
        axis,
        false,
        None,
    )
}

/// Windowed variant of [`compute_axis`].
pub fn compute_axis_windowed(
    option_json: &str,
    shape: Shape,
    unit: Unit,
    points_are_interval_totals: bool,
    axis: u64,
    zoom: Option<ZoomWindow>,
) -> Kpis {
    compute_axis_inner(
        option_json,
        shape,
        unit,
        points_are_interval_totals,
        axis,
        false,
        zoom,
    )
}

fn compute_axis_inner(
    option_json: &str,
    shape: Shape,
    unit: Unit,
    points_are_interval_totals: bool,
    axis: u64,
    is_stock: bool,
    zoom: Option<ZoomWindow>,
) -> Kpis {
    // An empty option is what every caller passes while its data is in
    // flight, so it means "not yet" rather than "nothing to show".
    if option_json.is_empty() {
        return Kpis::Loading;
    }
    let Ok(opt) = serde_json::from_str::<serde_json::Value>(option_json) else {
        return Kpis::Unavailable;
    };
    let Some(series) = opt.get("series").and_then(|s| s.as_array()) else {
        return Kpis::Unavailable;
    };
    let series: Vec<serde_json::Value> = series
        .iter()
        .filter(|s| {
            s.get("yAxisIndex").and_then(|i| i.as_u64()).unwrap_or(0) == axis
        })
        .cloned()
        .collect();
    if series.is_empty() {
        return Kpis::Unavailable;
    }

    let active_zoom = zoom.filter(|z| z.is_active());

    match shape {
        Shape::Donut | Shape::Histogram => categorical(&opt, &series),
        Shape::Gauge => Kpis::NotSummarizable,
        Shape::StackedAbsolute | Shape::StackedPercent => bands(
            &opt,
            &series,
            x_axis_is_time(&opt),
            unit,
            shape,
            points_are_interval_totals,
            is_stock,
            active_zoom,
        ),
        _ => single_series(&opt, &series, active_zoom),
    }
}

/// Filter a chronological vector of points to an active [`ZoomWindow`].
fn filter_points_for_zoom(
    pts: Vec<Point>,
    x_is_time: bool,
    axis_len: usize,
    zoom: Option<ZoomWindow>,
) -> Vec<Point> {
    let Some(z) = zoom.filter(|z| z.is_active()) else {
        return pts;
    };
    if pts.is_empty() {
        return pts;
    }
    let s_pct = z.start_pct.clamp(0.0, 100.0) / 100.0;
    let e_pct = z.end_pct.clamp(0.0, 100.0) / 100.0;

    if x_is_time {
        if let (Some(lo), Some(hi)) = (z.start_value, z.end_value) {
            let (lo, hi) = if lo <= hi { (lo, hi) } else { (hi, lo) };
            return pts
                .into_iter()
                .filter(|p| p.x.is_some_and(|x| x >= lo - 1.0 && x <= hi + 1.0))
                .collect();
        }
        let mut xs = pts.iter().filter_map(|p| p.x);
        if let Some(first_x) = xs.next() {
            let (min_x, max_x) = xs
                .fold((first_x, first_x), |(mn, mx), x| (mn.min(x), mx.max(x)));
            let span = (max_x - min_x).max(0.0);
            let lo = min_x + span * s_pct;
            let hi = min_x + span * e_pct;
            return pts
                .into_iter()
                .filter(|p| p.x.is_some_and(|x| x >= lo - 1.0 && x <= hi + 1.0))
                .collect();
        }
    }

    // Category axis (or non-time fallback): slice by 0-based index.
    let (lo_idx, hi_idx) =
        if let (Some(lo), Some(hi)) = (z.start_value, z.end_value) {
            let (lo, hi) = if lo <= hi { (lo, hi) } else { (hi, lo) };
            (lo.floor().max(0.0) as usize, hi.ceil().max(0.0) as usize)
        } else {
            let max_idx = pts.iter().map(|p| p.idx).max().unwrap_or(0);
            let denom = axis_len.saturating_sub(1).max(max_idx) as f64;
            (
                (denom * s_pct).floor().max(0.0) as usize,
                (denom * e_pct).ceil().max(0.0) as usize,
            )
        };
    pts.into_iter()
        .filter(|p| p.idx >= lo_idx && p.idx <= hi_idx)
        .collect()
}

fn single_series(
    opt: &serde_json::Value,
    series: &[serde_json::Value],
    zoom: Option<ZoomWindow>,
) -> Kpis {
    let x_is_time = x_axis_is_time(opt);
    // Prefer series that measure something; fall back to everything, so a
    // chart made only of companions still reports.
    let metric: Vec<&serde_json::Value> = series
        .iter()
        .filter(|s| !is_companion(s) && !series_points(s, x_is_time).is_empty())
        .collect();
    let metric = if metric.is_empty() {
        series
            .iter()
            .filter(|s| !series_points(s, x_is_time).is_empty())
            .collect()
    } else {
        metric
    };
    if metric.is_empty() {
        return Kpis::Unavailable;
    }
    if metric.len() > 1 {
        let mut seen = std::collections::HashSet::new();
        let concurrent = metric.iter().any(|s| {
            series_points(s, x_is_time).iter().any(|p| {
                let key = match p.x {
                    Some(x) => (true, x.to_bits()),
                    None => (false, p.idx as u64),
                };
                !seen.insert(key)
            })
        });
        if concurrent {
            return Kpis::NotSummarizable;
        }
    }
    let mut pts: Vec<Point> = metric
        .iter()
        .flat_map(|s| series_points(s, x_is_time))
        .collect();
    if metric.len() > 1 {
        pts.sort_by(|a, b| match (a.x, b.x) {
            (Some(x), Some(y)) => {
                x.partial_cmp(&y).unwrap_or(std::cmp::Ordering::Equal)
            }
            _ => a.idx.cmp(&b.idx),
        });
    }
    let labels = axis_labels(opt);
    let pts = filter_points_for_zoom(pts, x_is_time, labels.len(), zoom);
    if pts.is_empty() {
        return Kpis::Unavailable;
    }

    let sum: f64 = pts.iter().map(|p| p.y).sum();
    let average = sum / pts.len() as f64;
    let peak = pts
        .iter()
        .fold(pts[0], |a, b| if b.y > a.y { *b } else { a });
    let low = pts
        .iter()
        .fold(pts[0], |a, b| if b.y < a.y { *b } else { a });
    let last_point = pts[pts.len() - 1];
    let le_count = pts.iter().filter(|p| p.y <= last_point.y).count();
    let percentile = ((le_count as f64 / pts.len() as f64) * 100.0)
        .round()
        .clamp(0.0, 100.0) as u8;

    Kpis::Series {
        average,
        peak,
        low,
        first: pts[0].y,
        last: last_point.y,
        last_point,
        percentile,
        observations: pts.len(),
        axis_labels: labels,
    }
}

#[allow(clippy::too_many_arguments)]
fn bands(
    opt: &serde_json::Value,
    series: &[serde_json::Value],
    x_is_time: bool,
    unit: Unit,
    shape: Shape,
    points_are_interval_totals: bool,
    is_stock: bool,
    zoom: Option<ZoomWindow>,
) -> Kpis {
    let labels_len = axis_labels(opt).len();
    let mut latest: Vec<(String, f64)> = Vec::new();
    let mut summed: Vec<(String, f64)> = Vec::new();
    let mut observations = 0usize;
    let mut filled: std::collections::BTreeSet<usize> =
        std::collections::BTreeSet::new();
    for s in series {
        let pts = filter_points_for_zoom(
            series_points(s, x_is_time),
            x_is_time,
            labels_len,
            zoom,
        );
        if pts.is_empty() {
            continue;
        }
        observations = observations.max(pts.len());
        filled.extend(pts.iter().map(|p| p.idx));
        let name = series_name(s);
        latest.push((name.clone(), pts[pts.len() - 1].y));
        summed.push((name, pts.iter().map(|p| p.y).sum()));
    }
    if latest.is_empty() {
        return Kpis::Unavailable;
    }
    let total_latest: f64 = latest.iter().map(|(_, v)| *v).sum();
    // Rank the bands on whichever total is meaningful, so "largest band" and
    // the share beside it never describe a different window from each other.
    let dominant_over_range = unit.totals_over_a_range() && !is_stock;
    let totals = if dominant_over_range {
        &summed
    } else {
        &latest
    };
    let (dominant, top) = totals
        .iter()
        .fold(&totals[0], |a, b| if b.1 > a.1 { b } else { a })
        .clone();
    let denominator: f64 = totals.iter().map(|(_, v)| *v).sum();

    let grand_sum: f64 = summed.iter().map(|(_, v)| *v).sum();

    Kpis::Bands {
        // Two conditions, because two different things can make a total
        // meaningless: a unit that does not add up (a share), and points that
        // are not extensive for their own interval (a daily per-block mean).
        // Either alone lets one through.
        total_range: (unit.totals_over_a_range() && points_are_interval_totals)
            .then_some(grand_sum),
        // Refused only where the bands sum to 100 at every point by
        // construction, which would report "100%" as though it were a
        // measurement of this range rather than of the chart's own shape.
        average_total: (shape != Shape::StackedPercent && !filled.is_empty())
            .then(|| grand_sum / filled.len() as f64),
        total_latest,
        dominant,
        dominant_over_range,
        dominant_share_pct: if denominator > 0.0 {
            top / denominator * 100.0
        } else {
            0.0
        },
        band_count: latest.len(),
        observations,
    }
}

fn categorical(opt: &serde_json::Value, series: &[serde_json::Value]) -> Kpis {
    let x_is_time = x_axis_is_time(opt);
    // A donut carries its labels on the data objects; a histogram carries them
    // on the category axis, positionally.
    let s = match series
        .iter()
        .find(|s| !series_points(s, x_is_time).is_empty())
    {
        Some(s) => s,
        None => return Kpis::Unavailable,
    };
    let data = match s.get("data").and_then(|d| d.as_array()) {
        Some(d) => d,
        None => return Kpis::Unavailable,
    };
    let labels = axis_labels(opt);

    let mut entries: Vec<(String, f64)> = Vec::new();
    for (i, v) in data.iter().enumerate() {
        let Some(p) = point_of(i, v, x_is_time) else {
            continue;
        };
        let name = v
            .get("name")
            .and_then(|n| n.as_str())
            .map(str::to_string)
            .or_else(|| labels.get(i).cloned())
            .unwrap_or_else(|| format!("#{i}"));
        entries.push((name, p.y));
    }
    if entries.is_empty() {
        return Kpis::Unavailable;
    }
    let total: f64 = entries.iter().map(|(_, v)| *v).sum();
    let (top_name, top_value) = entries
        .iter()
        .fold(&entries[0], |a, b| if b.1 > a.1 { b } else { a })
        .clone();

    Kpis::Categorical {
        top_name,
        top_value,
        top_share_pct: if total > 0.0 {
            top_value / total * 100.0
        } else {
            0.0
        },
        entries: entries.len(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Two series on one axis, disjoint in x: one measurement drawn in two
    /// colours. Every point belongs to the reader's single series, so all of
    /// them count.
    ///
    /// Written from what the reader sees rather than from the code: a real
    /// sequence of -10, +20, -10, +20 has four observations, averages +5 and
    /// runs from -10 to +20. Restating the implementation is how the last
    /// three bugs in this file survived their own tests.
    #[test]
    fn a_metric_split_by_sign_is_read_as_one_series() {
        let json = r#"{"xAxis": {"type": "time"}, "series":[
            {"name":"Harder","data":[[2000,20.0],[4000,20.0]]},
            {"name":"Easier","data":[[1000,-10.0],[3000,-10.0]]}]}"#;
        match compute(json, Shape::Bar, Unit::Count, true) {
            Kpis::Series {
                average,
                peak,
                low,
                first,
                last,
                observations,
                ..
            } => {
                assert_eq!(observations, 4);
                assert!((average - 5.0).abs() < 1e-9);
                assert_eq!(peak.y, 20.0);
                assert_eq!(low.y, -10.0);
                // Chronological, so the earliest easing and the latest rise,
                // not the first and last array elements.
                assert_eq!(first, -10.0);
                assert_eq!(last, 20.0);
            }
            other => panic!("expected Series, got {other:?}"),
        }
    }

    /// Two series at the same x: two different measurements. There is no
    /// honest single average, peak or change across them, so the rail must
    /// decline rather than blend.
    ///
    /// The blend is what shipped: inputs and outputs per transaction were
    /// concatenated into one figure, doubling the observation count and
    /// reporting a change that described neither series.
    #[test]
    fn two_measurements_at_the_same_x_report_nothing() {
        let json = r#"{"xAxis": {"type": "time"}, "series":[
            {"name":"Outputs/Tx","data":[[1000,2.0],[2000,2.2]]},
            {"name":"Inputs/Tx","data":[[1000,1.4],[2000,1.5]]}]}"#;
        assert!(matches!(
            compute(json, Shape::Line, Unit::Count, true),
            Kpis::NotSummarizable
        ));
    }

    /// The same distinction on a category axis, where points carry no x and
    /// position is all there is. A sparse series pads with nulls, so the
    /// positions stay disjoint and the split metric still reads as one.
    #[test]
    fn the_split_survives_a_category_axis() {
        let json = r#"{"xAxis": {"type": "category", "data":["a","b","c","d"]},
            "series":[
            {"name":"Harder","data":[null,20.0,null,20.0]},
            {"name":"Easier","data":[-10.0,null,-10.0,null]}]}"#;
        match compute(json, Shape::Bar, Unit::Count, true) {
            Kpis::Series { observations, .. } => assert_eq!(observations, 4),
            other => panic!("expected Series, got {other:?}"),
        }
        let both = r#"{"xAxis": {"type": "category", "data":["a","b"]},
            "series":[
            {"name":"Outputs/Tx","data":[2.0,2.2]},
            {"name":"Inputs/Tx","data":[1.4,1.5]}]}"#;
        assert!(matches!(
            compute(both, Shape::Line, Unit::Count, true),
            Kpis::NotSummarizable
        ));
    }

    #[test]
    fn series_figures_come_from_the_plotted_points() {
        let json = r#"{"xAxis": {"type": "time"}, "series":[{"name":"TPS","data":[
            [1000,3.0,900],[2000,7.0,901],[3000,5.0,902]]}]}"#;
        match compute(json, Shape::Line, Unit::Count, true) {
            Kpis::Series {
                average,
                peak,
                low,
                first,
                last,
                observations,
                ..
            } => {
                assert_eq!(observations, 3);
                assert!((average - 5.0).abs() < 1e-9);
                assert_eq!(
                    peak,
                    Point {
                        x: Some(2000.0),
                        y: 7.0,
                        idx: 1
                    }
                );
                assert_eq!(
                    low,
                    Point {
                        x: Some(1000.0),
                        y: 3.0,
                        idx: 0
                    }
                );
                assert_eq!(first, 3.0);
                assert_eq!(last, 5.0);
            }
            other => panic!("expected Series, got {other:?}"),
        }
    }

    /// A moving average smooths the primary series; reporting its average as
    /// the chart's average would quietly answer a different question.
    #[test]
    fn moving_average_series_is_not_mistaken_for_the_primary() {
        let json = r#"{"xAxis": {"type": "time"}, "series":[
            {"name":"144-block MA","data":[[1000,100.0],[2000,100.0]]},
            {"name":"Fees","data":[[1000,1.0],[2000,3.0]]}]}"#;
        match compute(json, Shape::Line, Unit::Count, true) {
            Kpis::Series { average, .. } => {
                assert!((average - 2.0).abs() < 1e-9)
            }
            other => panic!("expected Series, got {other:?}"),
        }
    }

    /// A horizontal bar chart names its entries, rather than numbering them.
    ///
    /// Categories sit on `yAxis` when the bars run sideways, and the rail
    /// read `xAxis` alone, so Empty Blocks by Pool reported its largest
    /// entry as "#0". The value and the share were right the whole time,
    /// which is why nothing failed.
    #[test]
    fn a_sideways_bar_chart_takes_its_labels_from_the_y_axis() {
        let json = r#"{
            "xAxis": {"type": "value", "name": "Empty Blocks"},
            "yAxis": {"type": "category", "data": ["SpiderPool", "AntPool"]},
            "series": [{"name": "Empty Blocks", "data": [30, 17]}]
        }"#;
        match compute(json, Shape::Histogram, Unit::Count, true) {
            Kpis::Categorical {
                top_name,
                top_value,
                entries,
                ..
            } => {
                assert_eq!(top_name, "SpiderPool");
                assert_eq!(top_value, 30.0);
                assert_eq!(entries, 2);
            }
            other => panic!("expected Categorical, got {other:?}"),
        }
    }

    /// If every series is an average, report one rather than nothing.
    #[test]
    fn a_chart_made_only_of_averages_still_reports() {
        let json = r#"{"xAxis": {"type": "time"}, "series":[{"name":"7d MA","data":[[1,2.0],[2,4.0]]}]}"#;
        assert!(matches!(
            compute(json, Shape::Line, Unit::Count, true),
            Kpis::Series {
                observations: 2,
                ..
            }
        ));
    }

    const TWO_BANDS: &str = r#"{"xAxis": {"type": "time"}, "series":[
            {"name":"P2PKH","data":[[1,10.0],[2,20.0]],"stack":"t"},
            {"name":"P2TR","data":[[1,50.0],[2,60.0]],"stack":"t"}]}"#;

    /// The leading band's share and its label must describe the same window.
    ///
    /// They did not. The renderer had no `unit`, so it inferred the basis from
    /// `total_range.is_some()`. That flag carries an **extra** condition,
    /// `points_are_interval_totals`, which the basis choice does not. A chart
    /// whose unit adds up but whose points are daily per-block means therefore
    /// had its share taken over the whole range and printed "of latest total".
    ///
    /// Measured on OP_RETURN Volume, 2026-10-21: Runes read "91.4% of latest
    /// total" directly beneath a latest total it was 78.6% of. Two adjacent
    /// lines, two different populations, and the number was never wrong, only
    /// the label.
    ///
    /// This case is the divergence itself: `total_range` is `None` while the
    /// ranking is still over the range.
    #[test]
    fn the_leading_band_label_names_the_window_the_share_was_taken_over() {
        match compute(TWO_BANDS, Shape::StackedAbsolute, Unit::Count, false) {
            Kpis::Bands {
                total_range,
                dominant_over_range,
                dominant_share_pct,
                ..
            } => {
                assert_eq!(
                    total_range, None,
                    "points that are not interval totals must not report a \
                     range total; if this changes the test no longer covers \
                     the divergence it was written for"
                );
                assert!(
                    dominant_over_range,
                    "the unit still adds up, so the band was ranked over the \
                     range. Inferring the basis from total_range here is what \
                     produced the wrong label."
                );
                // 10+20+50+60 = 140 over the range, so the 50+60 band is 110
                // of it. At the last point alone it would be 60 of 80, 75%.
                assert!(
                    (dominant_share_pct - 110.0 / 140.0 * 100.0).abs() < 0.01,
                    "share is over the range, not the last point: got {dominant_share_pct}"
                );
            }
            other => panic!("expected Bands, got {other:?}"),
        }
    }

    #[test]
    fn stacked_reports_both_totals_and_a_leading_band_not_an_average() {
        match compute(TWO_BANDS, Shape::StackedAbsolute, Unit::Count, true) {
            Kpis::Bands {
                total_range,
                average_total,
                total_latest,
                dominant,
                dominant_share_pct,
                dominant_over_range,
                band_count,
                observations,
            } => {
                assert_eq!(band_count, 2);
                assert_eq!(observations, 2);
                assert!(
                    dominant_over_range,
                    "a Count unit adds up over time, so the leading band is \
                     ranked over the range and its label must say so"
                );
                // 10+20+50+60 across the window, against 20+60 at the last
                // point. The rail reports both because they answer different
                // questions and it used to offer only the second.
                assert_eq!(total_range, Some(140.0));
                // 140 over the two x positions the bands reach, not over the
                // four points they plot between them: the stacked total at
                // one x is one observation however many bands compose it.
                assert_eq!(average_total, Some(70.0));
                assert!((total_latest - 80.0).abs() < 1e-9);
                assert_eq!(dominant, "P2TR");
                // 110/140 over the range, NOT 60/80 at the last point: the
                // share has to describe the same window as the total it is
                // quoted against.
                assert!((dominant_share_pct - 78.571_428).abs() < 1e-5);
            }
            other => panic!("expected Bands, got {other:?}"),
        }
    }

    /// A total is refused when the points are means, however countable they are.
    ///
    /// The unit gate cannot see this. `witness-versions` is `Unit::Count`, and
    /// counts add up, but above 5,000 blocks the daily builder plots a
    /// per-block *mean* per day under an axis labelled "Avg Outputs". Summing
    /// a year of those gave **2,267,947** against a true **323,439,450**
    /// witness outputs, 143 times too small, under a heading promising the
    /// range. Eight of the nine totalling stacked charts declare
    /// `MeanOfPerBlockValues`; only `address-types` declares `DailyTotal`.
    ///
    /// The average is deliberately still reported: a mean of daily per-block
    /// means is still a per-block mean, 6,179.7 against a true 6,176.8 over
    /// the same window.
    #[test]
    fn a_total_is_refused_when_the_points_are_means_not_interval_totals() {
        match compute(TWO_BANDS, Shape::StackedAbsolute, Unit::Count, false) {
            Kpis::Bands {
                total_range,
                average_total,
                ..
            } => {
                assert_eq!(total_range, None);
                assert_eq!(average_total, Some(70.0));
            }
            other => panic!("expected Bands, got {other:?}"),
        }
    }

    /// The one chart the two rules disagree about, which is why there are two.
    ///
    /// `all-embedded-share` is `StackedAbsolute` declaring `Percent`: two
    /// shares of block bytes that sum to about 7%, not to 100. Its total must
    /// be refused, because a sum of shares is not a share. Its average must
    /// not be, because the mean combined share over a window is exactly what
    /// the chart is for.
    ///
    /// Collapsing the two tests into one breaks a real chart either way:
    /// gating the average on the unit drops this average, and gating the
    /// total on the shape sums six percentage charts.
    #[test]
    fn a_stacked_absolute_chart_of_shares_averages_but_does_not_total() {
        match compute(TWO_BANDS, Shape::StackedAbsolute, Unit::Percent, true) {
            Kpis::Bands {
                total_range,
                average_total,
                ..
            } => {
                assert_eq!(total_range, None);
                assert_eq!(average_total, Some(70.0));
            }
            other => panic!("expected Bands, got {other:?}"),
        }
    }

    /// A total of shares is not a share, so a percentage chart reports none.
    ///
    /// Mutation-verified by declaring `Unit::Count` here: the range total
    /// becomes `Some(140.0)`, which on a 100%-stacked chart claims the bands
    /// sum to 140% of something.
    #[test]
    fn a_percentage_chart_reports_no_range_total_and_ranks_at_the_last_point() {
        match compute(TWO_BANDS, Shape::StackedPercent, Unit::Percent, true) {
            Kpis::Bands {
                total_range,
                average_total,
                total_latest,
                dominant_share_pct,
                ..
            } => {
                assert_eq!(total_range, None);
                // Nor an average: a 100%-stacked chart's total is 100 at
                // every point by construction, so averaging it reports the
                // chart's shape rather than anything about this range.
                assert_eq!(average_total, None);
                assert!((total_latest - 80.0).abs() < 1e-9);
                // Ranked at the last point, 60/80, because there is no
                // meaningful range denominator to rank against.
                assert!((dominant_share_pct - 75.0).abs() < 1e-9);
            }
            other => panic!("expected Bands, got {other:?}"),
        }
    }

    #[test]
    fn donut_reports_concentration_from_named_slices() {
        let json = r#"{"xAxis": {"type": "time"}, "series":[{"name":"Pools","data":[
            {"name":"Foundry","value":30.0},{"name":"AntPool","value":70.0}]}]}"#;
        match compute(json, Shape::Donut, Unit::Count, true) {
            Kpis::Categorical {
                top_name,
                top_value,
                top_share_pct,
                entries,
            } => {
                assert_eq!(top_name, "AntPool");
                assert!((top_value - 70.0).abs() < 1e-9);
                assert!((top_share_pct - 70.0).abs() < 1e-9);
                assert_eq!(entries, 2);
            }
            other => panic!("expected Categorical, got {other:?}"),
        }
    }

    /// A histogram's labels live on the category axis, matched positionally.
    #[test]
    fn histogram_takes_its_label_from_the_category_axis() {
        let json = r#"{"xAxis":{"data":["0-1","1-2","2-3"]},
                       "series":[{"name":"Blocks","data":[5.0,40.0,2.0]}]}"#;
        match compute(json, Shape::Histogram, Unit::Count, true) {
            Kpis::Categorical {
                top_name, entries, ..
            } => {
                assert_eq!(top_name, "1-2");
                assert_eq!(entries, 3);
            }
            other => panic!("expected Categorical, got {other:?}"),
        }
    }

    /// The skeleton shows an empty option while a range refetches, and a
    /// no-data chart has no series. Neither may render as zero.
    #[test]
    fn empty_and_malformed_options_are_unavailable_not_zero() {
        for json in [
            "{}",
            r#"{"xAxis": {"type": "time"}, "series":[]}"#,
            "not json",
            r#"{"xAxis": {"type": "time"}, "series":[{"data":[]}]}"#,
        ] {
            assert_eq!(
                compute(json, Shape::Line, Unit::Count, true),
                Kpis::Unavailable,
                "expected Unavailable for {json:?}"
            );
        }
    }

    /// The empty string is what a caller passes while its data is in
    /// flight, and it is the one input that must not read as an assertion
    /// about the data.
    ///
    /// Every consumer returns `String::new()` while `data_loading` is true,
    /// so "" meant the rail claimed "Not available for this range" beside a
    /// chart area still showing its skeleton. A malformed or genuinely empty
    /// option stays `Unavailable`, because those are answers.
    #[test]
    fn an_option_that_has_not_arrived_is_loading_not_unavailable() {
        assert_eq!(compute("", Shape::Line, Unit::Count, true), Kpis::Loading);
        assert_eq!(compute("", Shape::Donut, Unit::Count, true), Kpis::Loading);
        // Still an assertion where the option exists and holds nothing.
        assert_eq!(
            compute("{}", Shape::Line, Unit::Count, true),
            Kpis::Unavailable
        );
    }

    /// Daily builders emit bare numbers and keep their dates on the category
    /// axis. Without the index and the labels, the peak and low in the rail
    /// rendered with no date at all for every long range, which is most of
    /// them.
    #[test]
    fn daily_charts_expose_the_axis_label_for_their_extremes() {
        let json = r#"{"xAxis":{"data":["2026-01-01","2026-01-02","2026-01-03"]},
                       "series":[{"name":"Avg Tx Count","data":[10.0,99.0,20.0]}]}"#;
        match compute(json, Shape::Line, Unit::Count, true) {
            Kpis::Series {
                peak,
                low,
                axis_labels,
                ..
            } => {
                assert_eq!(peak.x, None, "daily series carry no timestamp");
                assert_eq!(peak.idx, 1);
                assert_eq!(axis_labels.get(peak.idx).unwrap(), "2026-01-02");
                assert_eq!(axis_labels.get(low.idx).unwrap(), "2026-01-01");
            }
            other => panic!("expected Series, got {other:?}"),
        }
    }

    /// Equal extremes must resolve to the same point every render, or the
    /// reported date flickers between two dates with the same value.
    #[test]
    fn equal_extremes_resolve_deterministically() {
        let json = r#"{"xAxis": {"type": "time"}, "series":[{"name":"x","data":[[1,5.0],[2,5.0],[3,5.0]]}]}"#;
        match compute(json, Shape::Line, Unit::Count, true) {
            Kpis::Series { peak, low, .. } => {
                assert_eq!(peak.x, Some(1.0));
                assert_eq!(low.x, Some(1.0));
            }
            other => panic!("expected Series, got {other:?}"),
        }
    }

    /// A price overlay, a chain-size overlay and a comparison series all live
    /// on the right axis and are not part of the metric. Counting one as a
    /// band made "latest total" the sum of fees in BTC and a dollar price.
    #[test]
    fn right_axis_series_are_not_counted_as_bands() {
        let stacked = |extra: &str| {
            format!(
                r#"{{"series": [
                    {{"name": "Subsidy", "stack": "t", "yAxisIndex": 0,
                      "data": [10.0, 12.0]}},
                    {{"name": "Fees", "stack": "t", "yAxisIndex": 0,
                      "data": [1.0, 2.0]}}
                    {extra}
                ]}}"#
            )
        };
        let alone =
            compute(&stacked(""), Shape::StackedAbsolute, Unit::Count, true);
        let with_price = compute(
            &stacked(
                r#", {"name": "Price (USD)", "yAxisIndex": 1,
                      "data": [90000.0, 95000.0]}"#,
            ),
            Shape::StackedAbsolute,
            Unit::Count,
            true,
        );
        match (alone, with_price) {
            (
                Kpis::Bands {
                    total_latest: a,
                    band_count: ab,
                    ..
                },
                Kpis::Bands {
                    total_latest: b,
                    band_count: bb,
                    ..
                },
            ) => {
                assert_eq!(a, 14.0, "12 BTC subsidy plus 2 BTC fees");
                assert_eq!(
                    b, a,
                    "the overlay changed the total the metric reports"
                );
                assert_eq!(ab, 2);
                assert_eq!(bb, 2, "the overlay was counted as a third band");
            }
            other => panic!("expected Bands, got {other:?}"),
        }
    }

    /// And the single-series path must keep reading the metric, not the line
    /// laid over it, whatever order the series end up in.
    #[test]
    fn right_axis_series_are_not_mistaken_for_the_metric() {
        let json = r#"{"xAxis": {"type": "time"}, "series": [
            {"name": "Difficulty", "yAxisIndex": 0,
             "data": [[1, 100.0], [2, 200.0]]},
            {"name": "Price (USD)", "yAxisIndex": 1,
             "data": [[1, 90000.0], [2, 95000.0]]}
        ]}"#;
        match compute(json, Shape::Line, Unit::Count, true) {
            Kpis::Series { peak, .. } => {
                assert_eq!(peak.y, 200.0, "read the overlay instead");
            }
            other => panic!("expected Series, got {other:?}"),
        }
    }

    /// A chart whose only series is on the right axis has no metric to
    /// describe, and a number invented from the overlay would be a claim
    /// about data the chart is not about.
    #[test]
    fn a_chart_with_nothing_on_the_left_axis_reports_nothing() {
        let json = r#"{"xAxis": {"type": "time"}, "series": [
            {"name": "Price (USD)", "yAxisIndex": 1, "data": [[1, 9.0]]}
        ]}"#;
        // `Unavailable`, not `NotSummarizable`: there is nothing here to
        // summarise rather than too many things, and the two now render
        // different sentences.
        assert!(matches!(
            compute(json, Shape::Line, Unit::Count, true),
            Kpis::Unavailable
        ));
    }

    /// A scatter against a value axis puts its x in the same slot a time
    /// series does. Fee pressure plots [weight_util_pct, median_fee, height],
    /// and reading 95.2 as a millisecond timestamp dated its peak to
    /// 1970-01-01 in the Key facts rail.
    #[test]
    fn a_value_axis_x_is_not_read_as_a_timestamp() {
        let json = r#"{"xAxis": {"type": "value"}, "series": [
            {"name": "Fee pressure", "data": [[95.2, 12.0, 800000],
                                              [40.1, 3.0, 800001]]}
        ]}"#;
        match compute(json, Shape::Scatter, Unit::Count, true) {
            Kpis::Series { peak, low, .. } => {
                assert_eq!(peak.y, 12.0);
                assert!(peak.x.is_none(), "95.2 was read as a timestamp");
                assert!(low.x.is_none());
            }
            other => panic!("expected a series: {other:?}"),
        }
        // And a real time axis still carries its timestamp through.
        let timed = r#"{"xAxis": {"type": "time"}, "series": [
            {"name": "Difficulty", "data": [[1700000000000.0, 5.0]]}
        ]}"#;
        match compute(timed, Shape::Line, Unit::Count, true) {
            Kpis::Series { peak, .. } => {
                assert_eq!(peak.x, Some(1700000000000.0))
            }
            other => panic!("expected a series: {other:?}"),
        }
    }

    /// A chart may split one measurement across several series so the bars
    /// can be coloured by sign. Difficulty adjustment draws "Harder" and
    /// "Easier" separately, each holding only its own half, and reading the
    /// first meant the average excluded every easing retarget, the low could
    /// never be negative, and the count was short.
    #[test]
    fn a_metric_split_across_series_is_read_whole() {
        let json = r#"{"xAxis": {"type": "time"}, "series": [
            {"name": "Harder", "data": [[1, 5.0], [3, 11.0]]},
            {"name": "Easier", "data": [[2, -27.9], [4, -3.0]]}
        ]}"#;
        match compute(json, Shape::Bar, Unit::Count, true) {
            Kpis::Series {
                peak,
                low,
                observations,
                average,
                ..
            } => {
                assert_eq!(observations, 4, "counted only one half");
                assert_eq!(peak.y, 11.0);
                assert_eq!(low.y, -27.9, "the largest easing never appeared");
                assert!(
                    (average - (5.0 + 11.0 - 27.9 - 3.0) / 4.0).abs() < 1e-9
                );
            }
            other => panic!("expected a series: {other:?}"),
        }
    }

    /// Concatenating put all of one series before all of the other, and
    /// `change` read that order rather than time. A real sequence of -10,
    /// +20, -10, +20 reported -30 instead of +30.
    #[test]
    fn a_split_metric_reports_change_in_time_order() {
        // Interleaved in time, split by sign for colouring.
        let json = r#"{"xAxis": {"type": "time"}, "series": [
            {"name": "Harder", "data": [[2, 20.0], [4, 20.0]]},
            {"name": "Easier", "data": [[1, -10.0], [3, -10.0]]}
        ]}"#;
        match compute(json, Shape::Bar, Unit::Count, true) {
            Kpis::Series {
                first,
                last,
                observations,
                ..
            } => {
                assert_eq!(observations, 4);
                assert_eq!(first, -10.0, "the earliest point is at x=1");
                assert_eq!(last, 20.0, "the latest point is at x=4");
                assert_eq!(last - first, 30.0, "change read in series order");
            }
            other => panic!("expected a series: {other:?}"),
        }
    }

    /// A moving average is still a smoothing of its neighbour, not a second
    /// half of the metric, and must stay out of the figures.
    #[test]
    fn a_moving_average_is_still_excluded_when_several_series_are_read() {
        let json = r#"{"xAxis": {"type": "time"}, "series": [
            {"name": "Fee Rate", "data": [[1, 10.0], [2, 20.0]]},
            {"name": "144-block MA", "data": [[1, 1000.0], [2, 2000.0]]}
        ]}"#;
        match compute(json, Shape::Line, Unit::Count, true) {
            Kpis::Series {
                peak, observations, ..
            } => {
                assert_eq!(observations, 2);
                assert_eq!(peak.y, 20.0, "read the smoothing line");
            }
            other => panic!("expected a series: {other:?}"),
        }
    }

    /// Axis 1 is the comparison, and reading it must give that series'
    /// figures rather than the metric's. The same filter that keeps an
    /// overlay out of the metric's numbers is what makes this possible.
    #[test]
    fn each_axis_reports_its_own_series() {
        let json = r#"{"xAxis": {"type": "time"}, "series": [
            {"name": "Difficulty", "yAxisIndex": 0,
             "data": [[1, 100.0], [2, 300.0]]},
            {"name": "Tx Count", "yAxisIndex": 1,
             "data": [[1, 4000.0], [2, 5000.0]]}
        ]}"#;
        match (
            compute_axis(json, Shape::Line, Unit::Count, true, 0),
            compute_axis(json, Shape::Line, Unit::Count, true, 1),
        ) {
            (Kpis::Series { peak: a, .. }, Kpis::Series { peak: b, .. }) => {
                assert_eq!(a.y, 300.0, "axis 0 should read the metric");
                assert_eq!(b.y, 5000.0, "axis 1 should read the comparison");
            }
            other => panic!("expected two series: {other:?}"),
        }
    }

    /// Asking for an axis nothing is plotted against reports nothing, rather
    /// than falling back to the metric and labelling it as the comparison.
    #[test]
    fn an_axis_with_no_series_reports_nothing() {
        let json = r#"{"xAxis": {"type": "time"}, "series": [
            {"name": "Difficulty", "yAxisIndex": 0, "data": [[1, 100.0]]}
        ]}"#;
        assert!(matches!(
            compute_axis(json, Shape::Line, Unit::Count, true, 1),
            Kpis::Unavailable
        ));
    }

    #[test]
    fn windowed_kpis_slice_category_axis_by_index_and_update_percentile() {
        let json = r#"{
            "xAxis": {"type": "category", "data": ["2026-01-01","2026-01-02","2026-01-03","2026-01-04","2026-01-05"]},
            "series": [{"name": "Tx Count", "data": [100, 200, 500, 300, 400]}]
        }"#;
        let zoom = ZoomWindow {
            start_pct: 25.0,
            end_pct: 75.0,
            start_value: Some(1.0),
            end_value: Some(3.0),
        };
        match compute_windowed(
            json,
            Shape::Line,
            Unit::Count,
            false,
            Some(zoom),
        ) {
            Kpis::Series {
                average,
                peak,
                low,
                first,
                last,
                last_point,
                percentile,
                observations,
                ..
            } => {
                assert_eq!(observations, 3);
                assert!((average - (200.0 + 500.0 + 300.0) / 3.0).abs() < 1e-9);
                assert_eq!(peak.y, 500.0);
                assert_eq!(peak.idx, 2);
                assert_eq!(low.y, 200.0);
                assert_eq!(low.idx, 1);
                assert_eq!(first, 200.0);
                assert_eq!(last, 300.0);
                assert_eq!(last_point.idx, 3);
                // 200 and 300 are <= 300 out of 3 points => 67%
                assert_eq!(percentile, 67);
            }
            other => panic!("expected Series, got {other:?}"),
        }
    }

    #[test]
    fn windowed_kpis_slice_time_axis_and_bands() {
        let json = r#"{
            "xAxis": {"type": "time"},
            "series": [
                {"name": "A", "data": [[1000, 10], [2000, 20], [3000, 30], [4000, 40]]},
                {"name": "B", "data": [[1000, 5], [2000, 50], [3000, 5], [4000, 5]]}
            ]
        }"#;
        let zoom = ZoomWindow {
            start_pct: 30.0,
            end_pct: 70.0,
            start_value: Some(2000.0),
            end_value: Some(3000.0),
        };
        match compute_windowed(
            json,
            Shape::StackedAbsolute,
            Unit::Count,
            true,
            Some(zoom),
        ) {
            Kpis::Bands {
                total_range,
                total_latest,
                dominant,
                observations,
                ..
            } => {
                assert_eq!(observations, 2);
                assert_eq!(total_range, Some(20.0 + 30.0 + 50.0 + 5.0));
                assert_eq!(total_latest, 35.0);
                assert_eq!(dominant, "B");
            }
            other => panic!("expected Bands, got {other:?}"),
        }
    }
}
