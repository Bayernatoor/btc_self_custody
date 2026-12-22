//! Dynamic 1200x630 SVG -> PNG Social Proof Cards for OpenGraph & X/Twitter unfurls.
//!
//! Renders node-verified chart sparklines, live Observatory overview cards, and
//! landmark block proof cards strictly from local SQLite (zero outbound Bitcoin
//! Core RPCs on crawler hits), rasterized in pure Rust via `resvg` using the
//! repo's embedded `Questrial-Regular.ttf` font so output is identical on bare
//! headless Linux servers with no system fonts installed.

use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

use axum::extract::{Path, Query, State};
use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Response};
use serde::Deserialize;

use super::api::SharedStatsState;
use super::charts::registry::{
    self, ChartMeta, Daily, ExtendedChart, MiningChart, Shape, Source, Unit,
};
use super::charts::{self};
use super::db;
use super::error::StatsError;
use super::og_plots::{build_chart_card_data, render_plot_svg};
pub use super::og_plots::{
    AlignedSeries, BadgeTone, ChartPlot, NamedSeries, RankedBarItem,
};
use super::types::{BlockSummary, DailyAggregate, HistogramBucket, MinerShare};

/// Standard OpenGraph / Twitter Card dimensions (1.91:1).
pub const OG_WIDTH: u32 = 1200;
pub const OG_HEIGHT: u32 = 630;

const CACHE_TTL: Duration = Duration::from_secs(600);
const CACHE_MAX_ENTRIES: usize = 128;

/// Bundled font bytes so `resvg` never depends on system fonts on the droplet.
const QUESTRIAL_TTF: &[u8] =
    include_bytes!("../../assets/fonts/Questrial-Regular.ttf");

static FONT_DB: LazyLock<Arc<resvg::usvg::fontdb::Database>> =
    LazyLock::new(|| {
        let mut db = resvg::usvg::fontdb::Database::new();
        db.load_font_data(QUESTRIAL_TTF.to_vec());
        db.set_sans_serif_family("Questrial");
        db.set_monospace_family("Questrial");
        Arc::new(db)
    });

type OgCacheMap = HashMap<String, (Instant, Vec<u8>)>;

static OG_CACHE: LazyLock<Mutex<OgCacheMap>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CardFormat {
    Png,
    Svg,
}

impl CardFormat {
    fn content_type(self) -> &'static str {
        match self {
            Self::Png => "image/png",
            Self::Svg => "image/svg+xml; charset=utf-8",
        }
    }
}

#[derive(Deserialize, Default)]
pub struct OgChartQuery {
    pub range: Option<String>,
}

/// Normalize optional `?range=` to a safe allow-listed range key (`1y` default).
fn normalize_range(raw: Option<&str>) -> (&'static str, i64, &'static str) {
    match raw.unwrap_or("1y").to_ascii_lowercase().as_str() {
        "1m" => ("1m", 30, "1M"),
        "3m" => ("3m", 90, "3M"),
        "6m" => ("6m", 180, "6M"),
        "2y" => ("2y", 730, "2Y"),
        "5y" => ("5y", 1825, "5Y"),
        "all" => ("all", 8000, "ALL"),
        _ => ("1y", 365, "1Y"),
    }
}

/// Split a path segment like `"txcount.png"` into `("txcount", CardFormat::Png)`.
fn split_slug_and_format(file: &str) -> Option<(&str, CardFormat)> {
    if let Some(stem) = file.strip_suffix(".png") {
        if !stem.is_empty() {
            return Some((stem, CardFormat::Png));
        }
    } else if let Some(stem) = file.strip_suffix(".svg") {
        if !stem.is_empty() {
            return Some((stem, CardFormat::Svg));
        }
    }
    None
}

/// Escape XML special characters and strip control bytes.
pub fn xml_escape(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            c if c.is_control() => out.push(' '),
            c => out.push(c),
        }
    }
    out
}

/// Truncate a string cleanly on a word boundary to at most `max_chars` characters.
pub fn truncate_words(s: &str, max_chars: usize) -> String {
    let trimmed = s.trim();
    if trimmed.chars().count() <= max_chars {
        return trimmed.to_string();
    }
    if max_chars <= 3 {
        return trimmed.chars().take(max_chars).collect();
    }
    let limit = max_chars - 3;
    let mut last_space_byte: Option<usize> = None;
    let mut limit_byte = trimmed.len();
    for (i, (byte_idx, ch)) in trimmed.char_indices().enumerate() {
        if i == limit {
            limit_byte = byte_idx;
            break;
        }
        if ch.is_whitespace() {
            last_space_byte = Some(byte_idx);
        }
    }
    // Also check if the character right at `limit` is whitespace (so the word
    // ending right at `limit` fits completely).
    if trimmed[limit_byte..]
        .chars()
        .next()
        .is_some_and(char::is_whitespace)
    {
        last_space_byte = Some(limit_byte);
    }
    let cut = match last_space_byte {
        Some(pos) if pos > 0 => pos,
        _ => limit_byte,
    };
    let head = trimmed[..cut].trim_end_matches(|c: char| {
        c.is_whitespace()
            || matches!(c, '.' | ',' | ';' | ':' | '-' | '—' | '–')
    });
    format!("{head}...")
}

/// Clean an OG card subtitle by removing interactive-UI instructions (range
/// selectors, legend toggles) that make no sense on a static social card.
fn clean_og_subtitle(raw: &str) -> String {
    let mut s = raw.trim().to_string();
    for tail in [
        ". Click legend items to toggle lines",
        ". Select ALL for the full stored history",
        ". A mean flattens the spikes, so use a range of 1M or shorter to see them",
        ". A transaction carrying both counts in both lines",
    ] {
        if let Some(stripped) = s.strip_suffix(tail) {
            s = stripped.to_string();
        }
    }
    s = s
        .replace(" present in the selected range", "")
        .replace(" within this range", "")
        .replace(" in the range", "");
    s
}

pub(crate) fn fmt_int_commas(n: u64) -> String {
    let s = n.to_string();
    let bytes = s.as_bytes();
    bytes
        .rchunks(3)
        .rev()
        .map(|c| std::str::from_utf8(c).unwrap_or(""))
        .collect::<Vec<_>>()
        .join(",")
}

pub(crate) fn fmt_metric_num(v: f64) -> String {
    let a = v.abs();
    if a >= 1e21 {
        format!("{:.1}Z", v / 1e21)
    } else if a >= 1e18 {
        format!("{:.1}E", v / 1e18)
    } else if a >= 1e15 {
        format!("{:.1}P", v / 1e15)
    } else if a >= 1e12 {
        format!("{:.1}T", v / 1e12)
    } else if a >= 1e9 {
        format!("{:.2}B", v / 1e9)
    } else if a >= 1e6 {
        format!("{:.2}M", v / 1e6)
    } else if a >= 1e4 {
        format!("{:.1}k", v / 1e3)
    } else if a >= 1000.0 {
        let sign = if v < 0.0 { "-" } else { "" };
        format!("{sign}{}", fmt_int_commas(a.round() as u64))
    } else if a >= 100.0 {
        format!("{v:.1}")
    } else if a >= 1.0 || a == 0.0 {
        format!("{v:.2}")
    } else {
        format!("{v:.4}")
    }
}

fn fmt_hashrate_compact(v: f64) -> String {
    let a = v.abs();
    if a >= 1e21 {
        format!("{:.1} ZH/s", v / 1e21)
    } else if a >= 1e18 {
        format!("{:.1} EH/s", v / 1e18)
    } else if a >= 1e15 {
        format!("{:.1} PH/s", v / 1e15)
    } else if a >= 1e12 {
        format!("{:.1} TH/s", v / 1e12)
    } else if a >= 1e9 {
        format!("{:.1} GH/s", v / 1e9)
    } else if a >= 1e6 {
        format!("{:.1} MH/s", v / 1e6)
    } else if a >= 1e3 {
        format!("{:.1} kH/s", v / 1e3)
    } else {
        format!("{v:.0} H/s")
    }
}

/// Compact unit formatting for OG cards so hero figures and stat chips never
/// overflow or clip (e.g. `850.2 EH/s`, `10.05 min`, `420 B`).
pub(crate) fn fmt_with_unit_compact(v: f64, unit: Unit) -> String {
    match unit {
        Unit::HashesPerSecond => fmt_hashrate_compact(v),
        Unit::Minutes => format!("{} min", fmt_metric_num(v)),
        Unit::Seconds => format!("{} s", fmt_metric_num(v)),
        Unit::Bytes => format!("{} B", fmt_metric_num(v)),
        _ => unit.qualify(&fmt_metric_num(v)),
    }
}

fn cache_get(key: &str) -> Option<Vec<u8>> {
    let guard = OG_CACHE.lock().ok()?;
    let (ts, bytes) = guard.get(key)?;
    if ts.elapsed() < CACHE_TTL {
        Some(bytes.clone())
    } else {
        None
    }
}

fn cache_put(key: String, bytes: Vec<u8>) {
    let Ok(mut guard) = OG_CACHE.lock() else {
        return;
    };
    let now = Instant::now();
    guard.retain(|_, (ts, _)| now.duration_since(*ts) < CACHE_TTL);
    if guard.len() >= CACHE_MAX_ENTRIES {
        if let Some(oldest_key) = guard
            .iter()
            .min_by_key(|(_, (ts, _))| *ts)
            .map(|(k, _)| k.clone())
        {
            guard.remove(&oldest_key);
        }
    }
    guard.insert(key, (now, bytes));
}

/// Rasterize an SVG document to a 1200x630 PNG byte buffer via `resvg`.
pub fn rasterize_svg_to_png(svg: &str) -> Result<Vec<u8>, String> {
    let opts = resvg::usvg::Options {
        fontdb: Arc::clone(&FONT_DB),
        font_family: "Questrial".to_string(),
        ..Default::default()
    };
    let tree = resvg::usvg::Tree::from_str(svg, &opts)
        .map_err(|e| format!("SVG parse failed: {e}"))?;
    let mut pixmap = resvg::tiny_skia::Pixmap::new(OG_WIDTH, OG_HEIGHT)
        .ok_or_else(|| "Pixmap allocation failed".to_string())?;
    let sx = OG_WIDTH as f32 / tree.size().width().max(1.0);
    let sy = OG_HEIGHT as f32 / tree.size().height().max(1.0);
    let transform = resvg::tiny_skia::Transform::from_scale(sx, sy);
    resvg::render(&tree, transform, &mut pixmap.as_mut());
    pixmap
        .encode_png()
        .map_err(|e| format!("PNG encode failed: {e}"))
}

fn respond_card(bytes: Vec<u8>, fmt: CardFormat) -> Response {
    (
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, fmt.content_type()),
            (
                header::CACHE_CONTROL,
                "public, max-age=600, stale-while-revalidate=3600",
            ),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        ],
        bytes,
    )
        .into_response()
}

/// Extract numeric y-series points from a built ECharts option so any chart
/// builder automatically drives a clean sparkline without duplicating formulas.
/// Returns `(values, first_label, last_label, dominant_band_name)`.
pub(crate) fn extract_sparkline_series(
    opt: &serde_json::Value,
    shape: Shape,
) -> (Vec<f64>, Option<String>, Option<String>, Option<String>) {
    let Some(series) = opt.get("series").and_then(|s| s.as_array()) else {
        return (Vec::new(), None, None, None);
    };
    let x_cats: Option<&[serde_json::Value]> = opt
        .get("xAxis")
        .and_then(|x| x.get("data"))
        .and_then(|d| d.as_array())
        .map(|a| a.as_slice());

    let extract_y = |pt: &serde_json::Value| -> Option<f64> {
        let v = match pt {
            serde_json::Value::Number(n) => n.as_f64(),
            serde_json::Value::Array(a) => a.get(1).and_then(|v| v.as_f64()),
            serde_json::Value::Object(m) => {
                m.get("value").and_then(|v| v.as_f64())
            }
            _ => None,
        };
        v.filter(|f| f.is_finite())
    };

    let mut raw_vals: Vec<f64> = Vec::new();
    let mut first_label: Option<String> = None;
    let mut last_label: Option<String> = None;
    let mut dominant_band: Option<String> = None;

    if matches!(shape, Shape::StackedPercent) {
        // Summing 100%-stacked bands yields a flat 100% line; instead plot the
        // band with the largest latest value so share charts show a real trend.
        let best = series
            .iter()
            .filter(|s| s.get("stack").is_some())
            .filter_map(|s| {
                let arr = s.get("data")?.as_array()?;
                let last_val =
                    arr.iter().rev().find_map(extract_y).unwrap_or(-1.0);
                let name =
                    s.get("name").and_then(|n| n.as_str()).map(str::to_string);
                Some((last_val, name, arr))
            })
            .max_by(|a, b| {
                a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal)
            });
        if let Some((_, name, arr)) = best {
            dominant_band = name;
            for pt in arr {
                if let Some(y) = extract_y(pt) {
                    raw_vals.push(y);
                }
            }
        }
    } else if matches!(shape, Shape::StackedAbsolute) {
        // Sum all stacked bands at each x index
        let stacked: Vec<&[serde_json::Value]> = series
            .iter()
            .filter(|s| s.get("stack").is_some())
            .filter_map(|s| s.get("data").and_then(|d| d.as_array()))
            .map(|a| a.as_slice())
            .collect();
        if let Some(first_band) = stacked.first() {
            let n = first_band.len();
            for i in 0..n {
                let mut sum = 0.0;
                let mut any = false;
                for band in &stacked {
                    if let Some(y) = band.get(i).and_then(extract_y) {
                        sum += y;
                        any = true;
                    }
                }
                if any {
                    raw_vals.push(sum);
                }
            }
        }
    } else if let Some(primary) = series.first() {
        if let Some(arr) = primary.get("data").and_then(|d| d.as_array()) {
            for pt in arr {
                if let Some(y) = extract_y(pt) {
                    raw_vals.push(y);
                }
            }
        }
    }

    if let Some(cats) = x_cats {
        first_label =
            cats.first().and_then(|v| v.as_str()).map(|s| s.to_string());
        last_label =
            cats.last().and_then(|v| v.as_str()).map(|s| s.to_string());
    } else if let Some(arr) = series
        .first()
        .and_then(|s| s.get("data"))
        .and_then(|d| d.as_array())
    {
        // Time axis [ms, y, ...] (applies to both single-series and stacked per-block charts).
        let ts_to_date = |pt: &serde_json::Value| -> Option<String> {
            let ms = pt.as_array()?.first()?.as_f64()? as i64;
            if ms < 1_230_768_000_000 {
                return None;
            }
            chrono::DateTime::from_timestamp_millis(ms)
                .map(|d| d.format("%Y-%m-%d").to_string())
        };
        first_label = arr.first().and_then(ts_to_date);
        last_label = arr.last().and_then(ts_to_date);
    }

    (raw_vals, first_label, last_label, dominant_band)
}

/// Downsample a numeric series to at most `max_pts` buckets while preserving
/// exact first/last endpoints and exact global min/max indices so sparkline
/// extremes always match the PEAK and LOW cards.
pub(crate) fn downsample_points(vals: &[f64], max_pts: usize) -> Vec<f64> {
    if vals.len() <= max_pts || max_pts < 4 {
        return vals.to_vec();
    }
    let last_idx = vals.len() - 1;
    let step = last_idx as f64 / (max_pts - 1) as f64;
    let mut indices: Vec<usize> = (0..max_pts)
        .map(|i| ((i as f64) * step).round() as usize)
        .map(|idx| idx.min(last_idx))
        .collect();

    // Pin exact global min and max into their nearest interior sample slots so
    // the rendered sparkline never under-reports PEAK or over-reports LOW.
    let mut min_idx = 0usize;
    let mut max_idx = 0usize;
    for (i, &v) in vals.iter().enumerate() {
        if v < vals[min_idx] {
            min_idx = i;
        }
        if v > vals[max_idx] {
            max_idx = i;
        }
    }
    for &pin in &[min_idx, max_idx] {
        if pin == 0 || pin == last_idx || indices.contains(&pin) {
            continue;
        }
        let slot = ((pin as f64) / step).round() as usize;
        let clamped = slot.clamp(1, max_pts - 2);
        // Avoid overwriting the other pinned extreme if both map to the same slot
        if indices[clamped] == min_idx || indices[clamped] == max_idx {
            let alt = if clamped + 1 < max_pts - 1 {
                clamped + 1
            } else {
                clamped - 1
            };
            indices[alt] = pin;
        } else {
            indices[clamped] = pin;
        }
    }
    indices.sort_unstable();
    indices.into_iter().map(|i| vals[i]).collect()
}

/// Build SVG `<path>` strings (line + area fill) plus peak and terminal coordinates.
pub(crate) struct SparklinePaths {
    pub(crate) line_path: String,
    pub(crate) area_path: String,
    pub(crate) last_x: f64,
    pub(crate) last_y: f64,
    pub(crate) peak_x: f64,
    pub(crate) peak_y: f64,
}

pub(crate) fn build_sparkline_paths(
    vals: &[f64],
    x0: f64,
    y0: f64,
    w: f64,
    h: f64,
) -> Option<SparklinePaths> {
    let finite: Vec<f64> =
        vals.iter().copied().filter(|v| v.is_finite()).collect();
    if finite.len() < 2 {
        return None;
    }
    let sampled = downsample_points(&finite, 180);
    let mut min_v = f64::INFINITY;
    let mut max_v = f64::NEG_INFINITY;
    let mut peak_idx = 0usize;
    for (i, &v) in sampled.iter().enumerate() {
        if v < min_v {
            min_v = v;
        }
        if v > max_v {
            max_v = v;
            peak_idx = i;
        }
    }
    let span = (max_v - min_v).abs();
    let pad = if span < 1e-12 { 1.0 } else { span * 0.08 };
    let lo = min_v - pad;
    let hi = max_v + pad;
    let denom = (hi - lo).max(1e-12);

    let n = sampled.len();
    let mut line_path = String::with_capacity(n * 16);
    let mut last_x = x0;
    let mut last_y = y0 + h;
    let mut peak_x = x0;
    let mut peak_y = y0;

    for (i, &v) in sampled.iter().enumerate() {
        let px = x0 + (i as f64 / (n - 1) as f64) * w;
        let py = y0 + h - ((v - lo) / denom) * h;
        if i == 0 {
            line_path.push_str(&format!("M {px:.1} {py:.1}"));
        } else {
            line_path.push_str(&format!(" L {px:.1} {py:.1}"));
        }
        if i == peak_idx {
            peak_x = px;
            peak_y = py;
        }
        if i == n - 1 {
            last_x = px;
            last_y = py;
        }
    }
    let base_y = y0 + h;
    let area_path = format!(
        "{line_path} L {last_x:.1} {base_y:.1} L {x0:.1} {base_y:.1} Z"
    );

    Some(SparklinePaths {
        line_path,
        area_path,
        last_x,
        last_y,
        peak_x,
        peak_y,
    })
}

/// Data assembled for rendering a chart social proof card.
pub struct ChartCardData {
    pub slug: String,
    pub title: String,
    pub subtitle: String,
    pub category: String,
    pub range_pill: String,
    pub latest_text: String,
    pub badge: Option<(String, BadgeTone)>,
    pub chips: Vec<(String, String)>,
    pub plot: ChartPlot,
    pub tip_height: Option<u64>,
    pub date_utc: String,
}

/// Render a 1200x630 dark Observatory SVG social proof card for a chart.
pub fn render_chart_card_svg(data: &ChartCardData) -> String {
    let title = xml_escape(&truncate_words(&data.title, 44));
    let subtitle =
        xml_escape(&truncate_words(&clean_og_subtitle(&data.subtitle), 104));
    let category = xml_escape(&data.category.to_ascii_uppercase());
    let range_pill = xml_escape(&data.range_pill);
    let latest = xml_escape(&data.latest_text);
    let url_footer =
        xml_escape(&format!("wehodlbtc.com/observatory/chart/{}", data.slug));
    let provenance = match data.tip_height {
        Some(h) => xml_escape(&format!(
            "Verified from my own Bitcoin node  |  Tip #{}  |  {} UTC",
            fmt_int_commas(h),
            data.date_utc
        )),
        None => xml_escape(&format!(
            "Verified from my own Bitcoin node  |  {} UTC",
            data.date_utc
        )),
    };

    // Scale hero font slightly for wide values so badge and right chips never collide.
    let latest_chars = data.latest_text.chars().count();
    let (hero_size, char_px) = if latest_chars > 14 {
        (44u32, 23u32)
    } else if latest_chars > 11 {
        (50u32, 26u32)
    } else {
        (56u32, 29u32)
    };

    // Right-aligned stat chips (up to 2 chips, 162px wide each: x=798 and x=974).
    let chip_left_edge = match data.chips.len() {
        0 => 1136u32,
        1 => 974u32,
        _ => 798u32,
    };
    let mut chips_svg = String::new();
    let shown_chips = data.chips.len().min(2);
    for (idx, (lbl, val)) in data.chips.iter().take(shown_chips).enumerate() {
        let cx = if shown_chips == 1 {
            974u32
        } else if idx == 0 {
            798u32
        } else {
            974u32
        };
        let lbl_esc = xml_escape(&lbl.to_ascii_uppercase());
        let val_trim = truncate_words(val, 14);
        let val_size = if val_trim.chars().count() > 11 {
            18
        } else {
            21
        };
        let val_esc = xml_escape(&val_trim);
        chips_svg.push_str(&format!(
            r##"<rect x="{cx}" y="176" width="162" height="66" rx="12" fill="#091726" stroke="rgba(255,255,255,0.12)" stroke-width="1"/>
<text x="{}" y="198" fill="rgba(255,255,255,0.65)" font-size="13" font-family="Questrial">{lbl_esc}</text>
<text x="{}" y="228" fill="#ffffff" font-size="{val_size}" font-family="Questrial">{val_esc}</text>"##,
            cx + 16,
            cx + 16
        ));
    }

    // Badge / Delta pill positioned neatly right of hero reading, clamped before chips.
    let badge_svg = match &data.badge {
        Some((raw_txt, tone)) if !data.latest_text.is_empty() => {
            let hero_right = 64 + (latest_chars as u32 * char_px).min(460);
            let pill_x = hero_right + 18;
            let max_pill_w = chip_left_edge.saturating_sub(pill_x + 16);
            if max_pill_w >= 88 {
                let max_chars = ((max_pill_w.saturating_sub(28)) / 10)
                    .clamp(6, 22) as usize;
                let txt = truncate_words(raw_txt, max_chars);
                let approx_w = ((txt.chars().count() as u32 * 10 + 30).max(88))
                    .min(max_pill_w);
                let escaped = xml_escape(&txt);
                let (bg, stroke, fg) = match tone {
                    BadgeTone::Positive => (
                        "rgba(60,179,124,0.20)",
                        "rgba(60,179,124,0.55)",
                        "#7ed4ab",
                    ),
                    BadgeTone::Negative => (
                        "rgba(217,99,99,0.20)",
                        "rgba(217,99,99,0.55)",
                        "#efa1a1",
                    ),
                    BadgeTone::Caution => (
                        "rgba(224,165,60,0.20)",
                        "rgba(224,165,60,0.55)",
                        "#edc474",
                    ),
                    BadgeTone::Neutral => (
                        "rgba(247,147,26,0.16)",
                        "rgba(247,147,26,0.48)",
                        "#f4a949",
                    ),
                };
                format!(
                    r##"<rect x="{pill_x}" y="206" width="{approx_w}" height="34" rx="17" fill="{bg}" stroke="{stroke}" stroke-width="1.2"/>
<text x="{}" y="229" fill="{fg}" font-size="17" font-family="Questrial" text-anchor="middle">{escaped}</text>"##,
                    pill_x + approx_w / 2
                )
            } else {
                String::new()
            }
        }
        _ => String::new(),
    };

    let plot_svg = render_plot_svg(&data.plot);

    let hero_svg = if data.latest_text.is_empty() {
        String::new()
    } else {
        format!(
            r##"<text x="64" y="238" fill="#ffffff" font-size="{hero_size}" font-family="Questrial">{latest}</text>"##
        )
    };

    let cat_w = (data.category.chars().count() as u32 * 10 + 30).max(96);
    let range_w = (data.range_pill.chars().count() as u32 * 10 + 28).max(88);
    let range_x = 1136u32.saturating_sub(range_w);
    let cat_x = range_x.saturating_sub(cat_w + 12);

    format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="1200" height="630" viewBox="0 0 1200 630">
<defs>
  <linearGradient id="bgGrad" x1="0" y1="0" x2="1" y2="1">
    <stop offset="0%" stop-color="#071422"/>
    <stop offset="100%" stop-color="#0c243d"/>
  </linearGradient>
  <linearGradient id="amberFill" x1="0" y1="0" x2="0" y2="1">
    <stop offset="0%" stop-color="#f7931a" stop-opacity="0.30"/>
    <stop offset="100%" stop-color="#f7931a" stop-opacity="0.01"/>
  </linearGradient>
  <linearGradient id="topAccent" x1="0" y1="0" x2="1" y2="0">
    <stop offset="0%" stop-color="#f7931a"/>
    <stop offset="65%" stop-color="#f7931a" stop-opacity="0.55"/>
    <stop offset="100%" stop-color="#3b96c8" stop-opacity="0.35"/>
  </linearGradient>
  <clipPath id="cardClip">
    <rect x="28" y="24" width="1144" height="582" rx="22"/>
  </clipPath>
</defs>
<rect width="1200" height="630" fill="url(#bgGrad)"/>
<rect x="28" y="24" width="1144" height="582" rx="22" fill="#0d2137"/>
<rect x="28" y="24" width="1144" height="4" fill="url(#topAccent)" clip-path="url(#cardClip)"/>
<rect x="28" y="24" width="1144" height="582" rx="22" fill="none" stroke="rgba(255,255,255,0.12)" stroke-width="1.5"/>

<!-- Brand Header -->
<circle cx="72" cy="70" r="6" fill="#f7931a"/>
<text x="90" y="76" fill="#f7931a" font-size="18" font-family="Questrial" letter-spacing="2">WE HODL BTC</text>
<text x="235" y="76" fill="rgba(255,255,255,0.45)" font-size="18" font-family="Questrial">/</text>
<text x="255" y="76" fill="rgba(255,255,255,0.88)" font-size="18" font-family="Questrial" letter-spacing="1.2">THE OBSERVATORY</text>

<!-- Category & Range Pills -->
<rect x="{cat_x}" y="52" width="{cat_w}" height="32" rx="16" fill="rgba(255,255,255,0.08)" stroke="rgba(255,255,255,0.18)" stroke-width="1"/>
<text x="{}" y="73" fill="rgba(255,255,255,0.90)" font-size="13" font-family="Questrial" text-anchor="middle">{category}</text>
<rect x="{range_x}" y="52" width="{range_w}" height="32" rx="16" fill="rgba(247,147,26,0.16)" stroke="rgba(247,147,26,0.50)" stroke-width="1"/>
<text x="{}" y="73" fill="#f7931a" font-size="13" font-family="Questrial" text-anchor="middle">{range_pill}</text>

<!-- Chart Title & Hero Value -->
<text x="64" y="134" fill="#ffffff" font-size="40" font-family="Questrial">{title}</text>
<text x="64" y="164" fill="rgba(255,255,255,0.72)" font-size="17" font-family="Questrial">{subtitle}</text>
{hero_svg}
{badge_svg}
{chips_svg}

<!-- Plot -->
{plot_svg}

<!-- Provenance Footer -->
<line x1="64" y1="548" x2="1136" y2="548" stroke="rgba(255,255,255,0.10)" stroke-width="1"/>
<text x="64" y="580" fill="#f7931a" font-size="16" font-family="Questrial">{url_footer}</text>
<text x="1136" y="580" fill="rgba(255,255,255,0.78)" font-size="15" font-family="Questrial" text-anchor="end">{provenance}</text>
</svg>"##,
        cat_x + cat_w / 2,
        range_x + range_w / 2,
    )
}

/// Data assembled for rendering the live Observatory network overview card.
pub struct NetworkCardData<'a> {
    pub tip_height: u64,
    pub latest_tx_avg: f64,
    pub latest_fee_rate: f64,
    pub total_blocks: u64,
    pub tx_sparkline: &'a [f64],
    pub start_date: Option<&'a str>,
    pub end_date: Option<&'a str>,
    pub date_utc: &'a str,
}

/// Render a 1200x630 live Observatory Network Overview card.
pub fn render_network_card_svg(data: &NetworkCardData<'_>) -> String {
    let tip_str = xml_escape(&format!("#{}", fmt_int_commas(data.tip_height)));
    let tx_str = xml_escape(&fmt_metric_num(data.latest_tx_avg));
    let fee_str = xml_escape(&format!("{:.1} sat/vB", data.latest_fee_rate));
    let blocks_str = xml_escape(&fmt_int_commas(data.total_blocks));
    let provenance = xml_escape(&format!(
        "100% Own Bitcoin Node  |  Zero Third-Party APIs  |  {} UTC",
        data.date_utc
    ));

    let plot_svg = if let Some(sp) =
        build_sparkline_paths(data.tx_sparkline, 76.0, 326.0, 1044.0, 178.0)
    {
        let start_lbl = xml_escape(data.start_date.unwrap_or("1Y ago"));
        let end_lbl = xml_escape(data.end_date.unwrap_or(data.date_utc));
        format!(
            r##"<rect x="64" y="294" width="1072" height="232" rx="14" fill="#091726" stroke="rgba(255,255,255,0.09)" stroke-width="1"/>
<text x="82" y="318" fill="rgba(255,255,255,0.68)" font-size="13" font-family="Questrial" letter-spacing="1">TRANSACTIONS PER BLOCK (1Y DAILY)</text>
<line x1="76" y1="370" x2="1120" y2="370" stroke="rgba(255,255,255,0.07)" stroke-dasharray="4 6"/>
<line x1="76" y1="436" x2="1120" y2="436" stroke="rgba(255,255,255,0.07)" stroke-dasharray="4 6"/>
<path d="{area}" fill="url(#amberFill)"/>
<path d="{line}" fill="none" stroke="#f7931a" stroke-width="3.2" stroke-linejoin="round" stroke-linecap="round"/>
<circle cx="{lx:.1}" cy="{ly:.1}" r="11" fill="rgba(247,147,26,0.28)"/>
<circle cx="{lx:.1}" cy="{ly:.1}" r="5.5" fill="#f7931a" stroke="#ffffff" stroke-width="2"/>
<text x="82" y="514" fill="rgba(255,255,255,0.58)" font-size="13" font-family="Questrial">{start_lbl}</text>
<text x="1116" y="514" fill="rgba(255,255,255,0.75)" font-size="13" font-family="Questrial" text-anchor="end">{end_lbl}</text>"##,
            area = sp.area_path,
            line = sp.line_path,
            lx = sp.last_x,
            ly = sp.last_y,
        )
    } else {
        r##"<rect x="64" y="294" width="1072" height="232" rx="14" fill="#091726" stroke="rgba(255,255,255,0.09)" stroke-width="1"/>"##
            .to_string()
    };

    format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="1200" height="630" viewBox="0 0 1200 630">
<defs>
  <linearGradient id="bgGrad" x1="0" y1="0" x2="1" y2="1">
    <stop offset="0%" stop-color="#071422"/>
    <stop offset="100%" stop-color="#0c243d"/>
  </linearGradient>
  <linearGradient id="amberFill" x1="0" y1="0" x2="0" y2="1">
    <stop offset="0%" stop-color="#f7931a" stop-opacity="0.30"/>
    <stop offset="100%" stop-color="#f7931a" stop-opacity="0.01"/>
  </linearGradient>
  <linearGradient id="topAccent" x1="0" y1="0" x2="1" y2="0">
    <stop offset="0%" stop-color="#f7931a"/>
    <stop offset="65%" stop-color="#f7931a" stop-opacity="0.55"/>
    <stop offset="100%" stop-color="#3b96c8" stop-opacity="0.35"/>
  </linearGradient>
  <clipPath id="cardClip">
    <rect x="28" y="24" width="1144" height="582" rx="22"/>
  </clipPath>
</defs>
<rect width="1200" height="630" fill="url(#bgGrad)"/>
<rect x="28" y="24" width="1144" height="582" rx="22" fill="#0d2137"/>
<rect x="28" y="24" width="1144" height="4" fill="url(#topAccent)" clip-path="url(#cardClip)"/>
<rect x="28" y="24" width="1144" height="582" rx="22" fill="none" stroke="rgba(255,255,255,0.12)" stroke-width="1.5"/>

<circle cx="72" cy="70" r="6" fill="#f7931a"/>
<text x="90" y="76" fill="#f7931a" font-size="18" font-family="Questrial" letter-spacing="2">WE HODL BTC</text>
<text x="235" y="76" fill="rgba(255,255,255,0.45)" font-size="18" font-family="Questrial">/</text>
<text x="255" y="76" fill="#ffffff" font-size="18" font-family="Questrial" letter-spacing="1.2">THE BITCOIN OBSERVATORY</text>

<text x="64" y="132" fill="#ffffff" font-size="38" font-family="Questrial">Live Bitcoin Chain Telemetry</text>
<text x="64" y="160" fill="rgba(255,255,255,0.72)" font-size="17" font-family="Questrial">Full-chain charts, live mempool Heartbeat, UTXO &amp; Post-Quantum analytics from my own node</text>

<!-- 4 Live Metric Tiles -->
<rect x="64" y="184" width="256" height="88" rx="14" fill="#091726" stroke="rgba(255,255,255,0.12)" stroke-width="1"/>
<text x="84" y="210" fill="rgba(255,255,255,0.65)" font-size="13" font-family="Questrial">CHAIN TIP</text>
<text x="84" y="252" fill="#f7931a" font-size="32" font-family="Questrial">{tip_str}</text>

<rect x="336" y="184" width="256" height="88" rx="14" fill="#091726" stroke="rgba(255,255,255,0.12)" stroke-width="1"/>
<text x="356" y="210" fill="rgba(255,255,255,0.65)" font-size="13" font-family="Questrial">AVG TXS / BLOCK</text>
<text x="356" y="252" fill="#ffffff" font-size="32" font-family="Questrial">{tx_str}</text>

<rect x="608" y="184" width="256" height="88" rx="14" fill="#091726" stroke="rgba(255,255,255,0.12)" stroke-width="1"/>
<text x="628" y="210" fill="rgba(255,255,255,0.65)" font-size="13" font-family="Questrial">MEDIAN FEE RATE</text>
<text x="628" y="252" fill="#8dc3e6" font-size="32" font-family="Questrial">{fee_str}</text>

<rect x="880" y="184" width="256" height="88" rx="14" fill="#091726" stroke="rgba(255,255,255,0.12)" stroke-width="1"/>
<text x="900" y="210" fill="rgba(255,255,255,0.65)" font-size="13" font-family="Questrial">INDEXED BLOCKS</text>
<text x="900" y="252" fill="#7ed4ab" font-size="32" font-family="Questrial">{blocks_str}</text>

{plot_svg}

<line x1="64" y1="548" x2="1136" y2="548" stroke="rgba(255,255,255,0.10)" stroke-width="1"/>
<text x="64" y="580" fill="#f7931a" font-size="16" font-family="Questrial">wehodlbtc.com/observatory</text>
<text x="1136" y="580" fill="rgba(255,255,255,0.78)" font-size="15" font-family="Questrial" text-anchor="end">{provenance}</text>
</svg>"##
    )
}

/// Render a 1200x630 landmark Block Social Proof Card.
pub fn render_block_card_svg(b: &db::FullBlockRow) -> String {
    let height_str =
        xml_escape(&format!("Block #{}", fmt_int_commas(b.height)));
    let ts_str = chrono::DateTime::from_timestamp(b.timestamp as i64, 0)
        .map(|d| d.format("%Y-%m-%d %H:%M UTC").to_string())
        .unwrap_or_else(|| "Unknown UTC".to_string());
    let miner = if b.miner.trim().is_empty() {
        "Unknown Pool".to_string()
    } else {
        truncate_words(b.miner.trim(), 28)
    };
    let hash_short = if b.hash.len() > 24 {
        format!("{}...{}", &b.hash[..14], &b.hash[b.hash.len() - 10..])
    } else {
        b.hash.clone()
    };
    let fullness_pct =
        ((b.weight as f64 / 4_000_000.0) * 100.0).clamp(0.0, 100.0);
    let fullness_w = (fullness_pct / 100.0 * 1020.0).round() as u32;
    let fees_btc = b.total_fees as f64 / 1e8;
    let size_mb = b.size as f64 / 1_000_000.0;

    let subtitle =
        xml_escape(&format!("{ts_str}  |  Mined by {miner}  |  {hash_short}"));
    let txs_val = xml_escape(&fmt_int_commas(b.tx_count));
    let fees_val = xml_escape(&format!("{fees_btc:.4} BTC"));
    let rate_val = xml_escape(&format!("{:.1} sat/vB", b.median_fee_rate));
    let size_val = xml_escape(&format!("{size_mb:.2} MB ({fullness_pct:.1}%)"));
    let footer_left =
        xml_escape(&format!("wehodlbtc.com/observatory?block={}", b.height));

    format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="1200" height="630" viewBox="0 0 1200 630">
<defs>
  <linearGradient id="bgGrad" x1="0" y1="0" x2="1" y2="1">
    <stop offset="0%" stop-color="#071422"/>
    <stop offset="100%" stop-color="#0c243d"/>
  </linearGradient>
  <linearGradient id="topAccent" x1="0" y1="0" x2="1" y2="0">
    <stop offset="0%" stop-color="#f7931a"/>
    <stop offset="65%" stop-color="#f7931a" stop-opacity="0.55"/>
    <stop offset="100%" stop-color="#3b96c8" stop-opacity="0.35"/>
  </linearGradient>
  <clipPath id="cardClip">
    <rect x="28" y="24" width="1144" height="582" rx="22"/>
  </clipPath>
</defs>
<rect width="1200" height="630" fill="url(#bgGrad)"/>
<rect x="28" y="24" width="1144" height="582" rx="22" fill="#0d2137"/>
<rect x="28" y="24" width="1144" height="4" fill="url(#topAccent)" clip-path="url(#cardClip)"/>
<rect x="28" y="24" width="1144" height="582" rx="22" fill="none" stroke="rgba(255,255,255,0.12)" stroke-width="1.5"/>

<circle cx="72" cy="70" r="6" fill="#f7931a"/>
<text x="90" y="76" fill="#f7931a" font-size="18" font-family="Questrial" letter-spacing="2">WE HODL BTC</text>
<text x="235" y="76" fill="rgba(255,255,255,0.45)" font-size="18" font-family="Questrial">/</text>
<text x="255" y="76" fill="rgba(255,255,255,0.88)" font-size="18" font-family="Questrial" letter-spacing="1.2">BLOCK PROOF CARD</text>

<text x="64" y="156" fill="#ffffff" font-size="56" font-family="Questrial">{height_str}</text>
<text x="64" y="194" fill="rgba(255,255,255,0.78)" font-size="20" font-family="Questrial">{subtitle}</text>

<!-- 4 Metric Cards -->
<rect x="64" y="232" width="524" height="106" rx="14" fill="#091726" stroke="rgba(255,255,255,0.12)" stroke-width="1"/>
<text x="88" y="264" fill="rgba(255,255,255,0.65)" font-size="14" font-family="Questrial">TRANSACTIONS CONFIRMED</text>
<text x="88" y="314" fill="#ffffff" font-size="38" font-family="Questrial">{txs_val}</text>

<rect x="612" y="232" width="524" height="106" rx="14" fill="#091726" stroke="rgba(255,255,255,0.12)" stroke-width="1"/>
<text x="636" y="264" fill="rgba(255,255,255,0.65)" font-size="14" font-family="Questrial">TOTAL FEES COLLECTED</text>
<text x="636" y="314" fill="#f7931a" font-size="38" font-family="Questrial">{fees_val}</text>

<rect x="64" y="354" width="524" height="106" rx="14" fill="#091726" stroke="rgba(255,255,255,0.12)" stroke-width="1"/>
<text x="88" y="386" fill="rgba(255,255,255,0.65)" font-size="14" font-family="Questrial">MEDIAN FEE RATE</text>
<text x="88" y="436" fill="#8dc3e6" font-size="38" font-family="Questrial">{rate_val}</text>

<rect x="612" y="354" width="524" height="106" rx="14" fill="#091726" stroke="rgba(255,255,255,0.12)" stroke-width="1"/>
<text x="636" y="386" fill="rgba(255,255,255,0.65)" font-size="14" font-family="Questrial">BLOCK SIZE &amp; WEIGHT UTILIZATION</text>
<text x="636" y="436" fill="#7ed4ab" font-size="34" font-family="Questrial">{size_val}</text>

<!-- Fullness Bar -->
<rect x="64" y="486" width="1072" height="36" rx="10" fill="#091726" stroke="rgba(255,255,255,0.10)" stroke-width="1"/>
<rect x="90" y="498" width="1020" height="12" rx="6" fill="rgba(255,255,255,0.10)"/>
<rect x="90" y="498" width="{fullness_w}" height="12" rx="6" fill="#f7931a"/>

<line x1="64" y1="548" x2="1136" y2="548" stroke="rgba(255,255,255,0.10)" stroke-width="1"/>
<text x="64" y="580" fill="#f7931a" font-size="16" font-family="Questrial">{footer_left}</text>
<text x="1136" y="580" fill="rgba(255,255,255,0.78)" font-size="15" font-family="Questrial" text-anchor="end">Verified from my own Bitcoin node</text>
</svg>"##
    )
}

/// Strip simple inline HTML tags (such as `<a href=...>` links in curated
/// Archives `short_context`) while preserving bare `<` comparisons like `< 1 sat/vB`.
pub fn strip_html_tags(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let bytes = input.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'<' {
            let next = bytes.get(i + 1).copied();
            if next.is_some_and(|c| c.is_ascii_alphabetic() || c == b'/') {
                if let Some(rel_end) = input[i + 1..].find('>') {
                    i = i + 1 + rel_end + 1;
                    continue;
                }
            }
        }
        let ch = input[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Format BTC with thousands commas on the integer part and 4 decimal places.
fn fmt_btc_commas_4(btc: f64) -> String {
    let rounded = (btc * 10_000.0).round() as u64;
    let whole = rounded / 10_000;
    let frac = rounded % 10_000;
    format!("{}.{:04} BTC", fmt_int_commas(whole), frac)
}

/// Parse an Almanac OG card stem `"MM-DD-YYYY"` (e.g. `"12-12-2010"`) into
/// validated `(month, day, year)` with `2009-01-03 <= date <= today` and
/// strictly ASCII digits (rejecting `+`-prefixed numbers and far-future dates).
pub fn parse_almanac_og_stem(stem: &str) -> Option<(u32, u32, u32)> {
    let b = stem.as_bytes();
    if b.len() != 10
        || b[2] != b'-'
        || b[5] != b'-'
        || !b[0..2].iter().all(u8::is_ascii_digit)
        || !b[3..5].iter().all(u8::is_ascii_digit)
        || !b[6..10].iter().all(u8::is_ascii_digit)
    {
        return None;
    }
    let month: u32 = stem[0..2].parse().ok()?;
    let day: u32 = stem[3..5].parse().ok()?;
    let year: u32 = stem[6..10].parse().ok()?;
    let date = chrono::NaiveDate::from_ymd_opt(year as i32, month, day)?;
    let genesis = chrono::NaiveDate::from_ymd_opt(2009, 1, 3)?;
    let today = chrono::Utc::now().date_naive();
    if date < genesis || date > today {
        return None;
    }
    Some((month, day, year))
}

/// Data assembled for rendering a single-year Almanac Social Proof Card.
pub struct AlmanacCardData {
    pub month: u32,
    pub day: u32,
    pub year: u32,
    pub block_count: u64,
    pub total_tx: u64,
    pub total_fees: u64,
    pub avg_weight_util: f64,
    pub first_block: u64,
    pub last_block: u64,
    pub price_usd: f64,
    pub event_title: Option<String>,
    pub event_context: Option<String>,
}

/// Render a 1200x630 dark Observatory SVG social proof card for a specific
/// Almanac year card (`/observatory/almanac?date=MM-DD&year=YYYY`).
pub fn render_almanac_card_svg(d: &AlmanacCardData) -> String {
    let date_label =
        chrono::NaiveDate::from_ymd_opt(d.year as i32, d.month, d.day)
            .map(|dt| dt.format("%B %-d, %Y").to_string())
            .unwrap_or_else(|| {
                format!("{:02}-{:02}-{}", d.month, d.day, d.year)
            });
    let date_pill =
        chrono::NaiveDate::from_ymd_opt(d.year as i32, d.month, d.day)
            .map(|dt| dt.format("%b %-d, %Y").to_string().to_ascii_uppercase())
            .unwrap_or_else(|| format!("{}", d.year));

    let bitcoin_age = d.year.saturating_sub(2009);
    let age_pill = if bitcoin_age == 0 {
        "GENESIS YEAR".to_string()
    } else {
        format!("YEAR {bitcoin_age}")
    };

    let block_range = if d.first_block == d.last_block {
        format!("Block #{}", fmt_int_commas(d.first_block))
    } else {
        format!(
            "Blocks #{} - #{}",
            fmt_int_commas(d.first_block),
            fmt_int_commas(d.last_block)
        )
    };

    let fees_btc = d.total_fees as f64 / 100_000_000.0;
    let fees_str = fmt_btc_commas_4(fees_btc);
    let price_str = if d.price_usd >= 1.0 {
        format!("${}", fmt_int_commas(d.price_usd.round() as u64))
    } else if d.price_usd > 0.0 {
        format!("${:.4}", d.price_usd)
    } else {
        "Pre-market".to_string()
    };

    let supply = super::types::calc_supply(d.last_block);
    let supply_str = format!("{} BTC", fmt_int_commas(supply.round() as u64));
    let mcap_sub = if d.price_usd > 0.0 {
        let mcap = supply * d.price_usd;
        if mcap >= 1e12 {
            format!("${:.2}T market cap", mcap / 1e12)
        } else if mcap >= 1e9 {
            format!("${:.1}B market cap", mcap / 1e9)
        } else if mcap >= 1e6 {
            format!("${:.0}M market cap", mcap / 1e6)
        } else {
            format!("${} market cap", fmt_int_commas(mcap.round() as u64))
        }
    } else {
        "Before exchange pricing".to_string()
    };

    let era = d.last_block / 210_000;
    let subsidy_sats = if era >= 64 {
        0u64
    } else {
        5_000_000_000u64 >> era
    };
    let subsidy = subsidy_sats as f64 / 1e8;
    let subsidy_fmt = format!("{subsidy:.8}");
    let subsidy_trimmed =
        subsidy_fmt.trim_end_matches('0').trim_end_matches('.');
    let subsidy_str = format!("{subsidy_trimmed} BTC");
    let fullness_sub = format!("{:.0}% avg block fullness", d.avg_weight_util);

    let blocks_val = xml_escape(&fmt_int_commas(d.block_count));
    let txs_val = xml_escape(&fmt_int_commas(d.total_tx));
    let fees_val = xml_escape(&fees_str);
    let price_val = xml_escape(&price_str);
    let mcap_val = xml_escape(&mcap_sub);
    let supply_val = xml_escape(&supply_str);
    let subsidy_val = xml_escape(&subsidy_str);
    let fullness_val = xml_escape(&fullness_sub);

    let title_esc = xml_escape(&date_label);
    let range_esc = xml_escape(&block_range);
    let age_esc = xml_escape(&age_pill);
    let date_pill_esc = xml_escape(&date_pill);
    let footer_left = xml_escape(&format!(
        "wehodlbtc.com/observatory/almanac?date={:02}-{:02}&year={}",
        d.month, d.day, d.year
    ));

    let age_w = (age_pill.chars().count() as u32 * 10 + 30).max(96);
    let date_w = (date_pill.chars().count() as u32 * 10 + 30).max(116);
    let date_x = 1136u32.saturating_sub(date_w);
    let age_x = date_x.saturating_sub(age_w + 12);

    // Event banner when this date/year has a curated Archives milestone.
    let (event_svg, row1_y, row2_y, tile_h) = if let Some(ref ev_title) =
        d.event_title
    {
        let ev_t = xml_escape(&truncate_words(ev_title, 62));
        let ev_c = d
            .event_context
            .as_deref()
            .map(strip_html_tags)
            .unwrap_or_default();
        let ev_c_esc = xml_escape(&truncate_words(&ev_c, 108));
        let banner = format!(
            r##"<rect x="64" y="190" width="1072" height="86" rx="14" fill="rgba(247,147,26,0.12)" stroke="rgba(247,147,26,0.42)" stroke-width="1.2"/>
<circle cx="92" cy="222" r="6" fill="#f7931a"/>
<text x="110" y="229" fill="#f7931a" font-size="23" font-family="Questrial">{ev_t}</text>
<text x="110" y="259" fill="rgba(255,255,255,0.85)" font-size="16" font-family="Questrial">{ev_c_esc}</text>"##
        );
        (banner, 294u32, 418u32, 110u32)
    } else {
        (String::new(), 218u32, 376u32, 138u32)
    };

    let lbl1_y = row1_y + 30;
    let val1_y = row1_y + if tile_h > 120 { 82 } else { 74 };
    let sub1_y = row1_y + if tile_h > 120 { 114 } else { 98 };

    let lbl2_y = row2_y + 30;
    let val2_y = row2_y + if tile_h > 120 { 82 } else { 74 };
    let sub2_y = row2_y + if tile_h > 120 { 114 } else { 98 };

    format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="1200" height="630" viewBox="0 0 1200 630">
<defs>
  <linearGradient id="bgGrad" x1="0" y1="0" x2="1" y2="1">
    <stop offset="0%" stop-color="#071422"/>
    <stop offset="100%" stop-color="#0c243d"/>
  </linearGradient>
  <linearGradient id="topAccent" x1="0" y1="0" x2="1" y2="0">
    <stop offset="0%" stop-color="#f7931a"/>
    <stop offset="65%" stop-color="#f7931a" stop-opacity="0.55"/>
    <stop offset="100%" stop-color="#3b96c8" stop-opacity="0.35"/>
  </linearGradient>
  <clipPath id="cardClip">
    <rect x="28" y="24" width="1144" height="582" rx="22"/>
  </clipPath>
</defs>
<rect width="1200" height="630" fill="url(#bgGrad)"/>
<rect x="28" y="24" width="1144" height="582" rx="22" fill="#0d2137"/>
<rect x="28" y="24" width="1144" height="4" fill="url(#topAccent)" clip-path="url(#cardClip)"/>
<rect x="28" y="24" width="1144" height="582" rx="22" fill="none" stroke="rgba(255,255,255,0.12)" stroke-width="1.5"/>

<!-- Brand Header -->
<circle cx="72" cy="70" r="6" fill="#f7931a"/>
<text x="90" y="76" fill="#f7931a" font-size="18" font-family="Questrial" letter-spacing="2">WE HODL BTC</text>
<text x="235" y="76" fill="rgba(255,255,255,0.45)" font-size="18" font-family="Questrial">/</text>
<text x="255" y="76" fill="rgba(255,255,255,0.88)" font-size="18" font-family="Questrial" letter-spacing="1.2">THE BITCOIN ALMANAC</text>

<!-- Pills -->
<rect x="{age_x}" y="52" width="{age_w}" height="32" rx="16" fill="rgba(255,255,255,0.08)" stroke="rgba(255,255,255,0.18)" stroke-width="1"/>
<text x="{}" y="73" fill="rgba(255,255,255,0.90)" font-size="13" font-family="Questrial" text-anchor="middle">{age_esc}</text>
<rect x="{date_x}" y="52" width="{date_w}" height="32" rx="16" fill="rgba(247,147,26,0.16)" stroke="rgba(247,147,26,0.50)" stroke-width="1"/>
<text x="{}" y="73" fill="#f7931a" font-size="13" font-family="Questrial" text-anchor="middle">{date_pill_esc}</text>

<!-- Date Title & Block Range -->
<text x="64" y="142" fill="#ffffff" font-size="46" font-family="Questrial">{title_esc}</text>
<text x="64" y="174" fill="rgba(255,255,255,0.72)" font-size="18" font-family="Questrial">{range_esc}  |  UTC calendar day</text>

{event_svg}

<!-- Row 1: Blocks, Transactions, Fees -->
<rect x="64" y="{row1_y}" width="344" height="{tile_h}" rx="14" fill="#091726" stroke="rgba(255,255,255,0.12)" stroke-width="1"/>
<text x="86" y="{lbl1_y}" fill="rgba(255,255,255,0.62)" font-size="13" font-family="Questrial">BLOCKS MINED</text>
<text x="86" y="{val1_y}" fill="#ffffff" font-size="34" font-family="Questrial">{blocks_val}</text>
<text x="86" y="{sub1_y}" fill="rgba(255,255,255,0.55)" font-size="13" font-family="Questrial">Confirmed on this UTC day</text>

<rect x="428" y="{row1_y}" width="344" height="{tile_h}" rx="14" fill="#091726" stroke="rgba(255,255,255,0.12)" stroke-width="1"/>
<text x="450" y="{lbl1_y}" fill="rgba(255,255,255,0.62)" font-size="13" font-family="Questrial">TRANSACTIONS</text>
<text x="450" y="{val1_y}" fill="#ffffff" font-size="34" font-family="Questrial">{txs_val}</text>
<text x="450" y="{sub1_y}" fill="rgba(255,255,255,0.55)" font-size="13" font-family="Questrial">Including coinbase txs</text>

<rect x="792" y="{row1_y}" width="344" height="{tile_h}" rx="14" fill="#091726" stroke="rgba(255,255,255,0.12)" stroke-width="1"/>
<text x="814" y="{lbl1_y}" fill="rgba(255,255,255,0.62)" font-size="13" font-family="Questrial">TOTAL FEES</text>
<text x="814" y="{val1_y}" fill="#8dc3e6" font-size="34" font-family="Questrial">{fees_val}</text>
<text x="814" y="{sub1_y}" fill="rgba(255,255,255,0.55)" font-size="13" font-family="Questrial">Paid to miners on this day</text>

<!-- Row 2: Price, Supply, Subsidy -->
<rect x="64" y="{row2_y}" width="344" height="{tile_h}" rx="14" fill="#091726" stroke="rgba(255,255,255,0.12)" stroke-width="1"/>
<text x="86" y="{lbl2_y}" fill="rgba(255,255,255,0.62)" font-size="13" font-family="Questrial">BTC PRICE (UTC CLOSE)</text>
<text x="86" y="{val2_y}" fill="#f7931a" font-size="34" font-family="Questrial">{price_val}</text>
<text x="86" y="{sub2_y}" fill="rgba(255,255,255,0.58)" font-size="13" font-family="Questrial">{mcap_val}</text>

<rect x="428" y="{row2_y}" width="344" height="{tile_h}" rx="14" fill="#091726" stroke="rgba(255,255,255,0.12)" stroke-width="1"/>
<text x="450" y="{lbl2_y}" fill="rgba(255,255,255,0.62)" font-size="13" font-family="Questrial">CIRCULATING SUPPLY</text>
<text x="450" y="{val2_y}" fill="#ffffff" font-size="30" font-family="Questrial">{supply_val}</text>
<text x="450" y="{sub2_y}" fill="rgba(255,255,255,0.55)" font-size="13" font-family="Questrial">Mined through end of day</text>

<rect x="792" y="{row2_y}" width="344" height="{tile_h}" rx="14" fill="#091726" stroke="rgba(255,255,255,0.12)" stroke-width="1"/>
<text x="814" y="{lbl2_y}" fill="rgba(255,255,255,0.62)" font-size="13" font-family="Questrial">BLOCK SUBSIDY</text>
<text x="814" y="{val2_y}" fill="#7ed4ab" font-size="34" font-family="Questrial">{subsidy_val}</text>
<text x="814" y="{sub2_y}" fill="rgba(255,255,255,0.58)" font-size="13" font-family="Questrial">{fullness_val}</text>

<!-- Footer -->
<line x1="64" y1="552" x2="1136" y2="552" stroke="rgba(255,255,255,0.10)" stroke-width="1"/>
<text x="64" y="582" fill="#f7931a" font-size="15" font-family="Questrial">{footer_left}</text>
<text x="1136" y="582" fill="rgba(255,255,255,0.78)" font-size="15" font-family="Questrial" text-anchor="end">Verified from my own Bitcoin node</text>
</svg>"##,
        age_x + age_w / 2,
        date_x + date_w / 2,
    )
}

fn query_miner_shares(
    conn: &rusqlite::Connection,
    from_ts: u64,
    to_ts: u64,
    is_all: bool,
) -> Vec<MinerShare> {
    let rows = if is_all {
        db::query_miner_dominance_daily(conn, 0, u64::MAX)
    } else {
        db::query_miner_dominance_daily(conn, from_ts, to_ts)
    }
    .unwrap_or_default();
    let total: u64 = rows.iter().map(|r| r.count).sum();
    rows.into_iter()
        .map(|r| MinerShare {
            miner: r.miner,
            count: r.count,
            percentage: if total > 0 {
                (r.count as f64 / total as f64 * 100.0 * 100.0).round() / 100.0
            } else {
                0.0
            },
        })
        .collect()
}

fn build_extended_option(
    which: ExtendedChart,
    ext: &super::types::ExtendedSeriesData,
) -> serde_json::Value {
    match which {
        ExtendedChart::PqExposedStock => charts::pq_exposed_stock_chart(ext),
        ExtendedChart::UtxoValueByType => charts::utxo_value_by_type_chart(ext),
        ExtendedChart::SameTxReuse => charts::same_tx_reuse_chart(ext),
        ExtendedChart::CoinjoinActivity => charts::coinjoin_activity_chart(ext),
        ExtendedChart::TimelocksSpending => {
            charts::timelocks_spending_chart(ext)
        }
        ExtendedChart::WitnessSplit => charts::witness_split_chart(ext),
        ExtendedChart::Sub1ZeroFeeTxs => charts::sub1_zerofee_txs_chart(ext),
        ExtendedChart::UnclaimedRewards => charts::unclaimed_rewards_chart(ext),
    }
}

/// Build the ECharts option JSON for any registered chart directly from SQLite.
///
/// Exhaustive across [`Source`] so adding a new chart source requires wiring it
/// here instead of silently falling back to an empty card.
/// Returns `(option_json, is_daily, effective_range_label)`.
pub(crate) fn build_chart_option_from_db(
    conn: &rusqlite::Connection,
    meta: &'static ChartMeta,
    explicit_range: Option<&str>,
    tip_height: u64,
    latest_ts: u64,
) -> (Option<serde_json::Value>, bool, &'static str) {
    // `halving-era` compares multiple halving eras and returns a no-data hint
    // whenever < 2 eras fall inside the window; default to ALL when no explicit
    // `?range=` was requested (matching single_chart.rs).
    let effective_raw = match explicit_range {
        Some(r) => Some(r),
        None if meta.slug == "halving-era" => Some("all"),
        None => None,
    };
    let (range_key, days_back, mut range_label) =
        normalize_range(effective_raw);
    let is_all = range_key == "all";
    let to_ts = latest_ts.max(1);
    let from_ts = if is_all {
        0
    } else {
        to_ts.saturating_sub((days_back.max(1) as u64) * 86_400)
    };
    let use_daily = meta.has_daily() && (is_all || days_back > 30);

    match meta.source {
        Source::Dashboard { per_block, daily } => {
            if use_daily {
                if let Daily::Fn(f) = daily {
                    if let Ok(rows) =
                        db::query_daily_aggregates_fast(conn, from_ts, to_ts)
                    {
                        let aggs: Vec<DailyAggregate> = rows
                            .into_iter()
                            .map(DailyAggregate::from)
                            .collect();
                        if !aggs.is_empty() {
                            return (Some(f(&aggs)), true, range_label);
                        }
                    }
                }
            }
            if days_back > 30 {
                range_label = "1M";
            }
            let block_span = (days_back.clamp(1, 30) as u64) * 144;
            let from_h = tip_height.saturating_sub(block_span);
            if let Ok(rows) = db::query_blocks(conn, from_h, tip_height) {
                let blocks: Vec<BlockSummary> =
                    rows.into_iter().map(BlockSummary::from).collect();
                if !blocks.is_empty() {
                    return (Some(per_block(&blocks)), false, range_label);
                }
            }
            (None, use_daily, range_label)
        }
        Source::Fees => {
            if use_daily {
                if let Ok(rows) =
                    db::query_daily_aggregates_fast(conn, from_ts, to_ts)
                {
                    let aggs: Vec<DailyAggregate> =
                        rows.into_iter().map(DailyAggregate::from).collect();
                    if !aggs.is_empty() {
                        return (
                            Some(charts::fees_chart_daily_unit(&aggs, "btc")),
                            true,
                            range_label,
                        );
                    }
                }
            }
            if days_back > 30 {
                range_label = "1M";
            }
            let block_span = (days_back.clamp(1, 30) as u64) * 144;
            let from_h = tip_height.saturating_sub(block_span);
            if let Ok(rows) = db::query_blocks(conn, from_h, tip_height) {
                let blocks: Vec<BlockSummary> =
                    rows.into_iter().map(BlockSummary::from).collect();
                if !blocks.is_empty() {
                    return (
                        Some(charts::fees_chart_unit(&blocks, "btc")),
                        false,
                        range_label,
                    );
                }
            }
            (None, use_daily, range_label)
        }
        Source::ChainSize => {
            if let Ok(rows) =
                db::query_daily_aggregates_fast(conn, from_ts, to_ts)
            {
                let aggs: Vec<DailyAggregate> =
                    rows.into_iter().map(DailyAggregate::from).collect();
                if !aggs.is_empty() {
                    let before_ts = (from_ts / 86_400) * 86_400;
                    let offset =
                        db::query_cumulative_size_before_ts(conn, before_ts)
                            .unwrap_or(0);
                    let chain_total = db::query_cumulative_size(
                        conn,
                        tip_height.saturating_add(1),
                    )
                    .unwrap_or(offset);
                    return (
                        Some(charts::chain_size_chart_daily(
                            &aggs,
                            0.0,
                            offset,
                            chain_total,
                        )),
                        true,
                        range_label,
                    );
                }
            }
            (None, true, range_label)
        }
        Source::DiffAdjustment => {
            if use_daily {
                if let (Ok(rows), Ok(retargets)) = (
                    db::query_daily_aggregates_fast(conn, from_ts, to_ts),
                    db::query_retargets_for_window(conn, from_ts, to_ts),
                ) {
                    let aggs: Vec<DailyAggregate> =
                        rows.into_iter().map(DailyAggregate::from).collect();
                    if !aggs.is_empty() {
                        let opt = charts::difficulty_adjustment_chart_daily(
                            &aggs, &retargets,
                        );
                        if opt
                            .get("series")
                            .and_then(|s| s.as_array())
                            .is_some_and(|a| !a.is_empty())
                        {
                            return (Some(opt), true, range_label);
                        }
                    }
                }
            }
            if days_back > 30 {
                range_label = "1M";
            }
            let block_span = (days_back.clamp(14, 30) as u64) * 144;
            let from_h = tip_height.saturating_sub(block_span);
            if let Ok(rows) = db::query_blocks(conn, from_h, tip_height) {
                let blocks: Vec<BlockSummary> =
                    rows.into_iter().map(BlockSummary::from).collect();
                if !blocks.is_empty() {
                    return (
                        Some(charts::difficulty_adjustment_chart(&blocks)),
                        false,
                        range_label,
                    );
                }
            }
            (None, use_daily, range_label)
        }
        Source::FullnessDist => {
            let (q_from, q_to) = if is_all {
                (0, u64::MAX)
            } else {
                (from_ts, to_ts)
            };
            if let Ok(rows) = db::query_fullness_histogram(conn, q_from, q_to) {
                let buckets: Vec<HistogramBucket> = rows
                    .into_iter()
                    .map(|(label, count)| HistogramBucket { label, count })
                    .collect();
                if buckets.iter().any(|b| b.count > 0) {
                    return (
                        Some(charts::block_fullness_histogram_from_buckets(
                            &buckets,
                        )),
                        true,
                        range_label,
                    );
                }
            }
            (None, true, range_label)
        }
        Source::TimeDist => {
            let (q_from, q_to) = if is_all {
                (0, u64::MAX)
            } else {
                (from_ts, to_ts)
            };
            if let Ok(rows) = db::query_block_time_histogram(conn, q_from, q_to)
            {
                let buckets: Vec<HistogramBucket> = rows
                    .into_iter()
                    .map(|(label, count)| HistogramBucket { label, count })
                    .collect();
                if buckets.iter().any(|b| b.count > 0) {
                    return (
                        Some(charts::block_time_histogram_from_buckets(
                            &buckets,
                        )),
                        true,
                        range_label,
                    );
                }
            }
            (None, true, range_label)
        }
        Source::Mining(MiningChart::Dominance) => {
            let shares = query_miner_shares(conn, from_ts, to_ts, is_all);
            if !shares.is_empty() {
                return (
                    Some(charts::miner_dominance_chart(&shares)),
                    true,
                    range_label,
                );
            }
            (None, true, range_label)
        }
        Source::Mining(MiningChart::Diversity) => {
            let shares = query_miner_shares(conn, from_ts, to_ts, is_all);
            if !shares.is_empty() {
                return (
                    Some(charts::mining_diversity_chart(&shares)),
                    true,
                    range_label,
                );
            }
            (None, true, range_label)
        }
        Source::Mining(MiningChart::EmptyBlocks) => {
            let heights = if is_all {
                Some((0, tip_height))
            } else {
                db::query_height_range_for_window(conn, from_ts, to_ts)
                    .ok()
                    .flatten()
            };
            let mut buckets: Vec<HistogramBucket> = heights
                .and_then(|(fh, th)| {
                    db::query_empty_blocks_monthly(conn, fh, th).ok()
                })
                .unwrap_or_default()
                .into_iter()
                .map(|(label, count)| HistogramBucket { label, count })
                .collect();
            if buckets.len() < 2 && explicit_range.is_none() && !is_all {
                if let Ok(rows) =
                    db::query_empty_blocks_monthly(conn, 0, tip_height)
                {
                    if !rows.is_empty() {
                        buckets = rows
                            .into_iter()
                            .map(|(label, count)| HistogramBucket {
                                label,
                                count,
                            })
                            .collect();
                        range_label = "ALL";
                    }
                }
            }
            if !buckets.is_empty() {
                return (
                    Some(charts::empty_blocks_chart(&buckets)),
                    true,
                    range_label,
                );
            }
            (None, true, range_label)
        }
        Source::Mining(MiningChart::EmptyByPool) => {
            let heights = if is_all {
                Some((0, tip_height))
            } else {
                db::query_height_range_for_window(conn, from_ts, to_ts)
                    .ok()
                    .flatten()
            };
            let mut buckets: Vec<HistogramBucket> = heights
                .and_then(|(fh, th)| {
                    db::query_empty_blocks_by_pool(conn, fh, th).ok()
                })
                .unwrap_or_default()
                .into_iter()
                .map(|(label, count)| HistogramBucket { label, count })
                .collect();
            if buckets.is_empty() && explicit_range.is_none() && !is_all {
                if let Ok(rows) =
                    db::query_empty_blocks_by_pool(conn, 0, tip_height)
                {
                    if !rows.is_empty() {
                        buckets = rows
                            .into_iter()
                            .map(|(label, count)| HistogramBucket {
                                label,
                                count,
                            })
                            .collect();
                        range_label = "ALL";
                    }
                }
            }
            if !buckets.is_empty() {
                return (
                    Some(charts::empty_blocks_by_pool_chart(&buckets)),
                    true,
                    range_label,
                );
            }
            (None, true, range_label)
        }
        Source::Extended(which) => {
            if use_daily {
                if let Ok(ext) =
                    db::query_extended_series_daily(conn, from_ts, to_ts)
                {
                    if !ext.points.is_empty() {
                        return (
                            Some(build_extended_option(which, &ext)),
                            true,
                            range_label,
                        );
                    }
                }
            }
            if days_back > 30 {
                range_label = "1M";
            }
            let block_span = (days_back.clamp(1, 30) as u64) * 144;
            let from_h = tip_height.saturating_sub(block_span);
            if let Ok(ext) =
                db::query_extended_series_blocks(conn, from_h, tip_height)
            {
                if !ext.points.is_empty() {
                    return (
                        Some(build_extended_option(which, &ext)),
                        false,
                        range_label,
                    );
                }
            }
            (None, true, range_label)
        }
        Source::MergedMining => {
            if use_daily {
                if let Ok(mm) =
                    db::query_merged_mining_series_daily(conn, from_ts, to_ts)
                {
                    if !mm.points.is_empty() {
                        return (
                            Some(charts::merged_mining_tags_chart(&mm)),
                            true,
                            range_label,
                        );
                    }
                }
            }
            if days_back > 30 {
                range_label = "1M";
            }
            let block_span = (days_back.clamp(1, 30) as u64) * 144;
            let from_h = tip_height.saturating_sub(block_span);
            if let Ok(mm) =
                db::query_merged_mining_series_blocks(conn, from_h, tip_height)
            {
                if !mm.points.is_empty() {
                    return (
                        Some(charts::merged_mining_tags_chart(&mm)),
                        false,
                        range_label,
                    );
                }
            }
            (None, true, range_label)
        }
    }
}

/// Build a complete chart card from SQLite for a given slug metadata & optional
/// `?range=` parameter (shared by the HTTP handler and automated tests).
pub(crate) fn build_chart_card_from_db(
    conn: &rusqlite::Connection,
    meta: &'static ChartMeta,
    explicit_range: Option<&str>,
    date_utc: String,
) -> Result<ChartCardData, String> {
    let stats = db::query_stats(conn).map_err(|e| format!("DB stats: {e}"))?;
    let (tip_height, latest_ts) = stats
        .map(|s| (Some(s.max_height), s.latest_timestamp))
        .unwrap_or((None, chrono::Utc::now().timestamp() as u64));

    let (opt, is_daily, range_label) = build_chart_option_from_db(
        conn,
        meta,
        explicit_range,
        tip_height.unwrap_or(0),
        latest_ts,
    );

    Ok(build_chart_card_data(
        meta,
        opt.as_ref(),
        is_daily,
        range_label,
        tip_height,
        date_utc,
    ))
}

/// `GET /api/stats/og/chart/{file}` where `file` is `<slug>.png` or `<slug>.svg`.
pub async fn get_og_chart_card(
    State(state): State<SharedStatsState>,
    Path(file): Path<String>,
    Query(query): Query<OgChartQuery>,
) -> Result<Response, StatsError> {
    let Some((slug, fmt)) = split_slug_and_format(&file) else {
        return Err(StatsError::NotFound("Unknown OG card format".into()));
    };
    let Some(meta) = registry::find(slug) else {
        return Err(StatsError::NotFound(format!("Unknown chart: {slug}")));
    };

    let explicit_range = query.range.clone();
    let cache_range_key = match explicit_range.as_deref() {
        Some(r) => normalize_range(Some(r)).0,
        None => "default",
    };
    let cache_key = format!("chart:{slug}:{cache_range_key}:{fmt:?}");
    if let Some(hit) = cache_get(&cache_key) {
        return Ok(respond_card(hit, fmt));
    }

    let db_pool = state.db.clone();
    let bytes =
        tokio::task::spawn_blocking(move || -> Result<Vec<u8>, String> {
            let conn = db_pool.get().map_err(|e| format!("DB pool: {e}"))?;
            let date_utc = chrono::Utc::now().format("%Y-%m-%d").to_string();
            let card = build_chart_card_from_db(
                &conn,
                meta,
                explicit_range.as_deref(),
                date_utc,
            )?;
            let svg = render_chart_card_svg(&card);
            match fmt {
                CardFormat::Svg => Ok(svg.into_bytes()),
                CardFormat::Png => rasterize_svg_to_png(&svg),
            }
        })
        .await
        .map_err(|e| StatsError::Rpc(format!("OG card task failed: {e}")))?
        .map_err(StatsError::Rpc)?;

    cache_put(cache_key, bytes.clone());
    Ok(respond_card(bytes, fmt))
}

/// `GET /api/stats/og/{file}` for `network.png` or `network.svg`.
pub async fn get_og_network_card(
    State(state): State<SharedStatsState>,
    Path(file): Path<String>,
) -> Result<Response, StatsError> {
    let Some((stem, fmt)) = split_slug_and_format(&file) else {
        return Err(StatsError::NotFound("Unknown OG card".into()));
    };
    if stem != "network" {
        return Err(StatsError::NotFound("Unknown OG card".into()));
    }

    let cache_key = format!("network:{fmt:?}");
    if let Some(hit) = cache_get(&cache_key) {
        return Ok(respond_card(hit, fmt));
    }

    let db_pool = state.db.clone();
    let bytes =
        tokio::task::spawn_blocking(move || -> Result<Vec<u8>, String> {
            let conn = db_pool.get().map_err(|e| format!("DB pool: {e}"))?;
            let stats =
                db::query_stats(&conn).map_err(|e| format!("DB stats: {e}"))?;
            let (tip_height, block_count, latest_ts) = stats
                .map(|s| (s.max_height, s.block_count, s.latest_timestamp))
                .unwrap_or((0, 0, chrono::Utc::now().timestamp() as u64));

            let from_ts = latest_ts.saturating_sub(365 * 86_400);
            let daily_rows =
                db::query_daily_aggregates_fast(&conn, from_ts, latest_ts)
                    .unwrap_or_default();
            let spark: Vec<f64> =
                daily_rows.iter().map(|d| d.avg_tx_count).collect();
            let latest_tx =
                daily_rows.last().map(|d| d.avg_tx_count).unwrap_or(0.0);
            let latest_fee = daily_rows
                .last()
                .map(|d| d.avg_median_fee_rate)
                .unwrap_or(0.0);
            let start_date = daily_rows.first().map(|d| d.date.as_str());
            let end_date = daily_rows.last().map(|d| d.date.as_str());
            let date_utc = chrono::Utc::now().format("%Y-%m-%d").to_string();

            let svg = render_network_card_svg(&NetworkCardData {
                tip_height,
                latest_tx_avg: latest_tx,
                latest_fee_rate: latest_fee,
                total_blocks: block_count,
                tx_sparkline: &spark,
                start_date,
                end_date,
                date_utc: &date_utc,
            });
            match fmt {
                CardFormat::Svg => Ok(svg.into_bytes()),
                CardFormat::Png => rasterize_svg_to_png(&svg),
            }
        })
        .await
        .map_err(|e| StatsError::Rpc(format!("OG network task failed: {e}")))?
        .map_err(StatsError::Rpc)?;

    cache_put(cache_key, bytes.clone());
    Ok(respond_card(bytes, fmt))
}

/// `GET /api/stats/og/block/{file}` where `file` is `<height>.png` or `<height>.svg`.
pub async fn get_og_block_card(
    State(state): State<SharedStatsState>,
    Path(file): Path<String>,
) -> Result<Response, StatsError> {
    let Some((stem, fmt)) = split_slug_and_format(&file) else {
        return Err(StatsError::NotFound(
            "Unknown block OG card format".into(),
        ));
    };
    let Ok(height) = stem.parse::<u64>() else {
        return Err(StatsError::BadRequest("Invalid block height".into()));
    };
    if height > i64::MAX as u64 {
        return Err(StatsError::NotFound(format!("Block {height} not found")));
    }

    let cache_key = format!("block:{height}:{fmt:?}");
    if let Some(hit) = cache_get(&cache_key) {
        return Ok(respond_card(hit, fmt));
    }

    let db_pool = state.db.clone();
    let row = tokio::task::spawn_blocking(move || {
        let conn = db_pool
            .get()
            .map_err(|e| StatsError::Rpc(format!("DB pool: {e}")))?;
        db::query_block_by_height(&conn, height).map_err(StatsError::Db)
    })
    .await
    .map_err(|e| StatsError::Rpc(format!("OG block task failed: {e}")))??;

    let Some(block) = row else {
        return Err(StatsError::NotFound(format!("Block {height} not found")));
    };

    let bytes =
        tokio::task::spawn_blocking(move || -> Result<Vec<u8>, String> {
            let svg = render_block_card_svg(&block);
            match fmt {
                CardFormat::Svg => Ok(svg.into_bytes()),
                CardFormat::Png => rasterize_svg_to_png(&svg),
            }
        })
        .await
        .map_err(|e| StatsError::Rpc(format!("OG block render failed: {e}")))?
        .map_err(StatsError::Rpc)?;

    cache_put(cache_key, bytes.clone());
    Ok(respond_card(bytes, fmt))
}

/// `GET /api/stats/og/almanac/{file}` where `file` is `MM-DD-YYYY.png` or `MM-DD-YYYY.svg`.
pub async fn get_og_almanac_card(
    State(state): State<SharedStatsState>,
    Path(file): Path<String>,
) -> Result<Response, StatsError> {
    let Some((stem, fmt)) = split_slug_and_format(&file) else {
        return Err(StatsError::NotFound(
            "Unknown Almanac OG card format".into(),
        ));
    };
    let Some((month, day, year)) = parse_almanac_og_stem(stem) else {
        return Err(StatsError::BadRequest(
            "Invalid Almanac date (expected MM-DD-YYYY)".into(),
        ));
    };

    let cache_key = format!("almanac:{month:02}-{day:02}-{year}:{fmt:?}");
    if let Some(hit) = cache_get(&cache_key) {
        return Ok(respond_card(hit, fmt));
    }

    let db_pool = state.db.clone();
    let price_cache = state.daily_price_table_cache.clone();
    let price_db = state.db.clone();
    let price_table = price_cache
        .get_or_compute((), || async move {
            tokio::task::spawn_blocking(move || {
                let conn = price_db
                    .get()
                    .map_err(|e| format!("Price DB pool: {e}"))?;
                super::daily_prices::PriceTable::load(&conn)
                    .map_err(|e| format!("Price DB load: {e}"))
            })
            .await
            .map_err(|e| format!("Price table task: {e}"))?
        })
        .await
        .ok()
        .unwrap_or_default();

    let day_start_ts = chrono::NaiveDate::from_ymd_opt(year as i32, month, day)
        .and_then(|d| d.and_hms_opt(0, 0, 0))
        .map(|dt| dt.and_utc().timestamp().max(0) as u64)
        .ok_or_else(|| StatsError::BadRequest("Invalid Almanac date".into()))?;
    let day_end_ts = day_start_ts.saturating_add(86_400);

    let row_opt = tokio::task::spawn_blocking(move || {
        let conn = db_pool
            .get()
            .map_err(|e| StatsError::Rpc(format!("DB pool: {e}")))?;
        db::query_almanac_day(&conn, day_start_ts, day_end_ts, year)
            .map_err(StatsError::Db)
    })
    .await
    .map_err(|e| StatsError::Rpc(format!("OG almanac task failed: {e}")))??;

    let Some(row) = row_opt else {
        return Err(StatsError::NotFound(format!(
            "No Bitcoin blocks recorded on {month:02}-{day:02}-{year}"
        )));
    };

    let (
        _y,
        block_count,
        total_tx,
        total_fees,
        _avg_size,
        avg_weight,
        _inscriptions,
        _runes,
        _segwit_txs,
        _taproot_outputs,
        first_block,
        last_block,
        _counterparty,
        _stamps,
    ) = row;

    let mut price_usd = price_table.price_at(day_start_ts + 43_200);
    if price_usd <= 0.0 {
        price_usd = super::server_fns::early_price_for(year, month);
    }

    let iso_date = format!("{year:04}-{month:02}-{day:02}");
    let first_event = super::hall_of_fame_data::HALL_OF_FAME
        .iter()
        .find(|e| e.almanac && e.date == iso_date && e.short_context.is_some());

    let card = AlmanacCardData {
        month,
        day,
        year,
        block_count,
        total_tx,
        total_fees,
        avg_weight_util: (avg_weight / 4_000_000.0 * 100.0).clamp(0.0, 100.0),
        first_block,
        last_block,
        price_usd,
        event_title: first_event.map(|e| e.title.to_string()),
        event_context: first_event
            .and_then(|e| e.short_context)
            .map(str::to_string),
    };

    let bytes =
        tokio::task::spawn_blocking(move || -> Result<Vec<u8>, String> {
            let svg = render_almanac_card_svg(&card);
            match fmt {
                CardFormat::Svg => Ok(svg.into_bytes()),
                CardFormat::Png => rasterize_svg_to_png(&svg),
            }
        })
        .await
        .map_err(|e| StatsError::Rpc(format!("OG almanac render failed: {e}")))?
        .map_err(StatsError::Rpc)?;

    // Avoid poisoning OG_CACHE or CDN caches with "Pre-market" if daily_prices
    // failed to load for a post-Aug-2010 market-era date.
    let market_era_missing_price =
        price_table.is_empty() && (year > 2010 || (year == 2010 && month >= 8));
    if market_era_missing_price {
        return Ok((
            StatusCode::OK,
            [
                (header::CONTENT_TYPE, fmt.content_type()),
                (header::CACHE_CONTROL, "no-store"),
                (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
            ],
            bytes,
        )
            .into_response());
    }

    cache_put(cache_key, bytes.clone());
    Ok(respond_card(bytes, fmt))
}

/// All supported Observatory section / editorial page OG card slugs served at
/// `/api/stats/og/page/<slug>.png` (and `.svg`).
pub const OBSERVATORY_PAGE_OG_SLUGS: &[&str] = &[
    "charts-network",
    "charts-fees",
    "charts-mining",
    "charts-embedded",
    "charts-post-quantum",
    "lookout",
    "logbook",
    "almanac",
    "archives",
    "horizon",
    "learn",
    "learn-post-quantum",
    "learn-protocols",
    "learn-methodology",
];

/// Data assembled for rendering a 1200x630 Observatory section or Learn guide
/// Open Graph card.
pub struct PageCardData {
    pub badge_left: String,
    pub badge_right: String,
    pub title: String,
    pub subtitle: String,
    pub path: String,
    pub tiles: [(String, String, &'static str); 4],
    pub highlights: [(String, String); 4],
    pub tip_height: Option<u64>,
    pub date_utc: String,
}

/// Build the structured data for one of the 14 Observatory page OG cards.
/// Counts are derived directly from compiled registries and snapshot data so
/// cards cannot drift from live site content.
pub fn build_page_card_data(
    slug: &str,
    tip_height: Option<u64>,
    date_utc: String,
) -> Option<PageCardData> {
    use super::charts::registry::Category;
    use super::charts::utxo_snapshot_data as snap;
    use super::hall_of_fame_data::HALL_OF_FAME;
    use super::horizon_data::PROPOSALS;

    let count_cat = |cat: Category| {
        registry::CHARTS
            .iter()
            .filter(|c| c.category == cat)
            .count()
    };

    let (badge_left, badge_right, title, subtitle, path, tiles, highlights) =
        match slug {
            "charts-network" => {
                let n = count_cat(Category::Network);
                (
                    "CHARTS",
                    "FULL CHAIN",
                    "Bitcoin Network Charts",
                    "Block size, weight utilization, SegWit & Taproot adoption, UTXO value, and transaction trends",
                    "observatory/charts/network",
                    [
                        ("CHARTS".into(), format!("{n} Interactive"), "#f7931a"),
                        ("COVERAGE".into(), "2009 to Tip".into(), "#ffffff"),
                        ("ADOPTION".into(), "SegWit & P2TR".into(), "#8dc3e6"),
                        ("UTXO SET".into(), "By Script Type".into(), "#7ed4ab"),
                    ],
                    [
                        ("Blocks & Capacity".into(), "Weight utilization (4 MWU), block size, TPS, and interval distributions".into()),
                        ("Script & Adoption".into(), "Legacy P2PKH sunset, SegWit v0 vs. Taproot witness split, and address share".into()),
                        ("Continuous UTXO Stock".into(), "Block-by-block UTXO set value reconstructed from genesis by script type".into()),
                        ("Spending & Privacy".into(), "BIP-125 RBF signaling, exchange batching, CoinJoin activity, and timelocks".into()),
                    ],
                )
            }
            "charts-fees" => {
                let n = count_cat(Category::Fees);
                (
                    "CHARTS",
                    "MINER REVENUE",
                    "Bitcoin Fee & Revenue Charts",
                    "Vbyte-weighted fee percentiles, total fees per block, subsidy transition, and protocol revenue",
                    "observatory/charts/fees",
                    [
                        ("CHARTS".into(), format!("{n} Interactive"), "#f7931a"),
                        ("PERCENTILES".into(), "p10 to p90".into(), "#ffffff"),
                        ("WEIGHTING".into(), "Core vByte".into(), "#8dc3e6"),
                        ("SECURITY".into(), "Subsidy vs Fees".into(), "#7ed4ab"),
                    ],
                    [
                        ("Fee Rate Distributions".into(), "Bitcoin Core vbyte-weighted and equal-weight fee medians and percentiles".into()),
                        ("Block Reward Transition".into(), "Long-term miner compensation shift from halving subsidy to transaction fees".into()),
                        ("Low-Fee & Unclaimed".into(), "Sub-1 sat/vB and zero-fee transactions plus cumulative unclaimed rewards".into()),
                        ("Protocol Fee Share".into(), "Block space demand broken down across Ordinals inscriptions, Runes, and base txs".into()),
                    ],
                )
            }
            "charts-mining" => {
                let n = count_cat(Category::Mining);
                (
                    "CHARTS",
                    "PROOF OF WORK",
                    "Bitcoin Mining & Pool Charts",
                    "Network hashrate, difficulty adjustments, 173-pool attribution, merged mining, and empty blocks",
                    "observatory/charts/mining",
                    [
                        ("CHARTS".into(), format!("{n} Interactive"), "#f7931a"),
                        ("POOLS TRACKED".into(), "173 Pools".into(), "#ffffff"),
                        ("RETARGET".into(), "2,016 Blocks".into(), "#8dc3e6"),
                        ("DIVERSITY".into(), "HHI Index".into(), "#7ed4ab"),
                    ],
                    [
                        ("Difficulty & Hashrate".into(), "Full-chain difficulty history, 7-MA difficulty ribbon, and retarget swings".into()),
                        ("Pool Attribution".into(), "173 pools via 208 coinbase tags and 220 addresses, plus OCEAN sub-miners".into()),
                        ("Merged Mining".into(), "Coinbase OP_RETURN commitments for Rootstock, CoreDAO, exSat, Hathor, Syscoin".into()),
                        ("Empty Block History".into(), "Coinbase-only blocks tracked monthly and by pool from 2009 to present".into()),
                    ],
                )
            }
            "charts-embedded" => {
                let n = count_cat(Category::Embedded);
                (
                    "CHARTS",
                    "ON-CHAIN DATA",
                    "Bitcoin Embedded Data Charts",
                    "OP_RETURN protocols, Taproot Ordinals inscriptions, BRC-20, Counterparty, and Bitcoin Stamps",
                    "observatory/charts/embedded",
                    [
                        ("CHARTS".into(), format!("{n} Interactive"), "#f7931a"),
                        ("PROTOCOLS".into(), "6 Tracked".into(), "#ffffff"),
                        ("SURFACES".into(), "OP_RET / Witness".into(), "#8dc3e6"),
                        ("DETECTION".into(), "Raw Block Bytes".into(), "#7ed4ab"),
                    ],
                    [
                        ("Unified Block Share".into(), "Non-overlapping share of block weight and byte volume across all protocols".into()),
                        ("OP_RETURN Protocols".into(), "Runes OP_13 runestones, Omni Layer, and cleartext plus RC4 Counterparty".into()),
                        ("Ordinals & BRC-20".into(), "Multi-envelope Tapscript inscription counts, envelope bytes, and fee share".into()),
                        ("Bitcoin Stamps".into(), "Bare-multisig STAMP: images and SRC-20 tokens parsed directly from scripts".into()),
                    ],
                )
            }
            "charts-post-quantum" => {
                let n = count_cat(Category::PostQuantum);
                let exposed_utxos_m = snap::exposed_utxos() as f64 / 1_000_000.0;
                let exposed_btc_m = snap::exposed_sats() as f64 / 1e8 / 1e6;
                (
                    "CHARTS",
                    "KEY EXPOSURE",
                    "Bitcoin Post-Quantum Exposure",
                    "Which Bitcoin outputs have published a raw public key on chain, verified against Bitcoin Core",
                    "observatory/charts/post-quantum",
                    [
                        ("EXPOSED UTXOS".into(), format!("{exposed_utxos_m:.2}M"), "#f7931a"),
                        ("EXPOSED BTC".into(), format!("{exposed_btc_m:.2}M BTC"), "#ffffff"),
                        ("SNAPSHOT".into(), format!("#{}", fmt_int_commas(snap::BASE_HEIGHT)), "#8dc3e6"),
                        ("SERIES".into(), format!("{n} + 2 Snapshot"), "#7ed4ab"),
                    ],
                    [
                        ("Continuous Exposed Stock".into(), "Live unspent BTC in P2PK, Taproot, and bare multisig reconstructed from genesis".into()),
                        ("Core UTXO Snapshot".into(), "Full dumptxoutset reconciled to the satoshi against gettxoutsetinfo".into()),
                        ("Creation Flow".into(), "Share of newly created outputs and BTC value exposing raw keys per block".into()),
                        ("Key Hygiene Signals".into(), "Same-transaction address reuse and legacy 65-byte uncompressed pubkey spends".into()),
                    ],
                )
            }
            "lookout" => (
                "TELEMETRY",
                "LIVE + ARCHIVE",
                "The Lookout: Notable Transactions",
                "Full-chain and real-time Bitcoin transaction forensics from genesis to the live mempool",
                "observatory/lookout",
                [
                    ("WHALES".into(), ">= $10M Eff.".into(), "#f7931a"),
                    ("DORMANT".into(), "10y+ & Satoshi".into(), "#ffffff"),
                    ("SCRIPTS".into(), "PQ & BitVM".into(), "#8dc3e6"),
                    ("VALUATION".into(), "Daily BTC/USD".into(), "#7ed4ab"),
                ],
                [
                    ("Whale & Peel Filtering".into(), "Provable self-change subtraction and rotating HD peel-chain suppression".into()),
                    ("Dormant Coin Wakes".into(), "10+ year untouched coins (>= 1 BTC) and Satoshi-era P2PK coinbase spends".into()),
                    ("Script-Level Forensics".into(), "Post-quantum P2WSH spends, Taproot BitVM leaves, and non-standard policy txs".into()),
                    ("Template DNA Directory".into(), "Canonical opcode skeleton hashing with rare and first-ever script detection".into()),
                ],
            ),
            "logbook" => (
                "TELEMETRY",
                "RANGE SUMMARY",
                "The Logbook: Chain Stats by Range",
                "Period-over-period Bitcoin network statistics and clickable single-block extremes since 2009",
                "observatory/logbook",
                [
                    ("COVERAGE".into(), "2009 to Tip".into(), "#f7931a"),
                    ("COMPARISONS".into(), "Period Deltas".into(), "#ffffff"),
                    ("EXTREMES".into(), "Block Records".into(), "#8dc3e6"),
                    ("DATA SOURCE".into(), "Archival Node".into(), "#7ed4ab"),
                ],
                [
                    ("Headline KPI Strip".into(), "Blocks, transactions, total fees, fee rates, output volume, and BTC price".into()),
                    ("Clickable Block Records".into(), "Largest block, highest fees, most Taproot, most Runes, and oldest dormant wake".into()),
                    ("Privacy & Script Metrics".into(), "CoinJoin volume, same-tx address reuse, uncompressed keys, P2A, and CSV".into()),
                    ("Flexible Windows".into(), "Preset ranges (24H to ALL) or custom dates with equal-period delta badges".into()),
                ],
            ),
            "almanac" => {
                let almanac_milestones =
                    HALL_OF_FAME.iter().filter(|e| e.almanac).count();
                (
                    "HISTORY",
                    "2009 TO TIP",
                    "The Bitcoin Almanac",
                    "What happened on any calendar date across every year of Bitcoin history (all times UTC)",
                    "observatory/almanac",
                    [
                        ("TIMESPAN".into(), "2009 to Present".into(), "#f7931a"),
                        ("CALENDAR".into(), "366 UTC Dates".into(), "#ffffff"),
                        ("MILESTONES".into(), format!("{almanac_milestones} Curated"), "#8dc3e6"),
                        ("PER-YEAR".into(), "Price & Blocks".into(), "#7ed4ab"),
                    ],
                    [
                        ("Year-by-Year Ledger".into(), "Compare blocks, transactions, fees, fullness, and supply on one date across years".into()),
                        ("Historical Pricing".into(), "UTC closing BTC/USD prices alongside circulating supply and fee pressure".into()),
                        ("Notable Transactions".into(), "Surface landmark whales, dormant wakes, and OP_RETURN messages per year".into()),
                        ("Shareable Permalinks".into(), "Jump to Genesis, Halvings, Pizza Day, or any random date with bespoke OG cards".into()),
                    ],
                )
            }
            "archives" => {
                let total = HALL_OF_FAME.len();
                (
                    "HISTORY",
                    "CURATED MUSEUM",
                    "The Archives: Landmark Blocks & TXs",
                    "Searchable museum of remarkable Bitcoin blocks, transactions, attacks, and protocol moments",
                    "observatory/archives",
                    [
                        ("ENTRIES".into(), format!("{total} Curated"), "#f7931a"),
                        ("CATEGORIES".into(), "5 Collections".into(), "#ffffff"),
                        ("INSPECTORS".into(), "Block & TX".into(), "#8dc3e6"),
                        ("TIMESPAN".into(), "Genesis to Tip".into(), "#7ed4ab"),
                    ],
                    [
                        ("Milestones & Records".into(), "Genesis block, Pizza Day, halvings, 20M BTC mined, and record fee blocks".into()),
                        ("Attacks & Stress Tests".into(), "Value overflow bug, BerkeleyDB split, CVE-2018-17144, and major exchange hacks".into()),
                        ("Protocol Moments".into(), "SegWit, Taproot, BIP activations, first Ordinals inscription, and Runes launch".into()),
                        ("Live Node Verification".into(), "Inspect any archived block or transaction directly in Transaction Anatomy".into()),
                    ],
                )
            }
            "horizon" => {
                let prop_count = PROPOSALS.len();
                (
                    "CONSENSUS",
                    "LIVE SIGNALING",
                    "Horizon: Consensus & BIP Signaling",
                    "Live BIP-9 version bits, BIP-54 compatibility, activation curves, and neutral proposal briefs",
                    "observatory/horizon",
                    [
                        ("PROPOSALS".into(), format!("{prop_count} Briefs"), "#f7931a"),
                        ("LIVE SCANNER".into(), "BIP-9 Bits 0-12".into(), "#ffffff"),
                        ("BIP-54".into(), "Coinbase Check".into(), "#8dc3e6"),
                        ("HISTORY".into(), "8 Soft Forks".into(), "#7ed4ab"),
                    ],
                    [
                        ("Live Chain Telemetry".into(), "2,016-block BIP-9 bit scanner (excluding BIP-320 ASICBoost) and BIP-54 locktimes".into()),
                        ("Activation History".into(), "Node-verified activation curves from BIP-34 through SegWit, Taproot, and BIP-110".into()),
                        ("Post-Quantum Proposals".into(), "Neutral briefs on BIP-360 P2MR, BIP-361, Waystone (#3789), and Hashstone (#3835)".into()),
                        ("Covenants & Script".into(), "Plain-English specs for BIP-54, CTV, OP_CCV, OP_CAT, CSFS/TXHASH, APO, and GSR".into()),
                    ],
                )
            }
            "learn" => (
                "REFERENCE",
                "TECHNICAL GUIDES",
                "Observatory Learn: Technical Guides",
                "Deep-dive references on post-quantum Bitcoin, embedding protocols, and Observatory methodology",
                "observatory/learn",
                [
                    ("GUIDES".into(), "3 Deep Dives".into(), "#f7931a"),
                    ("POST-QUANTUM".into(), "9 Topics + Sim".into(), "#ffffff"),
                    ("PROTOCOLS".into(), "6 Specs".into(), "#8dc3e6"),
                    ("METHODOLOGY".into(), "8 Sections".into(), "#7ed4ab"),
                ],
                [
                    ("Post-Quantum & SHRINCS".into(), "BIP-363 signatures, WOTS+C simulator, address exposure, and Waystone vs. Hashstone".into()),
                    ("Data Methodology".into(), "Raw Bitcoin Core parsing, vbyte fees, Lookout v3 forensics, and 173-pool attribution".into()),
                    ("Embedding Protocols".into(), "Side-by-side encoding, weight discount, and UTXO comparison of 6 protocols".into()),
                    ("Primary Sources".into(), "Neutral reference tone backed by archival node verification and BIP citations".into()),
                ],
            ),
            "learn-post-quantum" => (
                "TECH GUIDE",
                "9 TOPICS",
                "Post-Quantum Bitcoin & SHRINCS",
                "Interactive guide to public-key exposure, BIP-360 P2MR, BIP-363 SHRINCS, and upgrade proposals",
                "observatory/learn/post-quantum",
                [
                    ("TOPICS".into(), "9 Interactive".into(), "#f7931a"),
                    ("SHRINCS FAST".into(), "548 Bytes".into(), "#ffffff"),
                    ("PROPOSALS".into(), "#3789 vs #3835".into(), "#8dc3e6"),
                    ("CITATIONS".into(), "25 Primary Links".into(), "#7ed4ab"),
                ],
                [
                    ("Address Exposure Checker".into(), "Inspect what the chain sees across bc1q, bc1p, bc1z (P2MR), 1..., 3..., and P2PK".into()),
                    ("Waystone vs. Hashstone".into(), "Side-by-side matrix and 5-scenario stress-test comparing Delving #3789 and #3835".into()),
                    ("SHRINCS & WOTS+C Sim".into(), "Interactive 32x16 WOTS+C key-reuse simulator and Merkle path anatomy".into()),
                    ("Block-Space Math".into(), "True-to-scale witness sizes and BIP-141 1/4 weight discount throughput impact".into()),
                ],
            ),
            "learn-protocols" => (
                "TECH GUIDE",
                "6 PROTOCOLS",
                "Bitcoin Embedding Protocols Guide",
                "Technical comparison of Omni, Counterparty, Ordinals, BRC-20, Stamps, and Runes since 2013",
                "observatory/learn/protocols",
                [
                    ("PROTOCOLS".into(), "6 Cataloged".into(), "#f7931a"),
                    ("SURFACES".into(), "3 Storage Layers".into(), "#ffffff"),
                    ("PRUNABLE".into(), "5 of 6 UTXO-Safe".into(), "#8dc3e6"),
                    ("DISCOUNT".into(), "2 of 6 Witness".into(), "#7ed4ab"),
                ],
                [
                    ("OP_RETURN Protocols".into(), "Runes (OP_13), Omni Layer, and cleartext / RC4 Counterparty encoding rules".into()),
                    ("Witness Envelopes".into(), "Taproot OP_FALSE OP_IF Ordinals inscriptions and BRC-20 JSON payloads".into()),
                    ("Bare Multisig Stamps".into(), "Why 1-of-3 bare multisig Stamps create permanent unprunable UTXO set entries".into()),
                    ("Chronological Timeline".into(), "Evolution of Bitcoin data embedding from 2012 Colored Coins to 2024 Runes".into()),
                ],
            ),
            "learn-methodology" => (
                "SPECIFICATION",
                "8 SECTIONS",
                "Observatory Data Methodology",
                "How The Bitcoin Observatory sources, parses, classifies, and aggregates Bitcoin Core data",
                "observatory/learn/methodology",
                [
                    ("SOURCE".into(), "Bitcoin Core".into(), "#f7931a"),
                    ("SYNC & REORG".into(), "15s + ZMQ".into(), "#ffffff"),
                    ("MINING POOLS".into(), "173 Pools".into(), "#8dc3e6"),
                    ("UTXO BASELINE".into(), "163.37M UTXOs".into(), "#7ed4ab"),
                ],
                [
                    ("Raw Block Pipeline".into(), "Direct verbosity 0 and 3 RPC parsing over WireGuard with 6-block reorg recovery".into()),
                    ("Fees & Scripts".into(), "Vbyte-weighted percentiles, standard scriptPubKey templates, and protocol heuristics".into()),
                    ("Lookout v3 Forensics".into(), "Self-change subtraction, 50K-outpoint FIFO peel tracker, and PQ/BitVM tagging".into()),
                    ("Rollups & Pricing".into(), "Atomic UTC daily rollups, 60s spot cache, and dumptxoutset + live UTXO deltas".into()),
                ],
            ),
            _ => return None,
        };

    Some(PageCardData {
        badge_left: badge_left.into(),
        badge_right: badge_right.into(),
        title: title.into(),
        subtitle: subtitle.into(),
        path: path.into(),
        tiles,
        highlights,
        tip_height,
        date_utc,
    })
}

/// Render a 1200x630 Observatory section or Learn guide Open Graph card.
pub fn render_page_card_svg(data: &PageCardData) -> String {
    let badge_left = xml_escape(&data.badge_left);
    let badge_right = xml_escape(&data.badge_right);
    let title = xml_escape(&truncate_words(&data.title, 44));
    let subtitle = xml_escape(&truncate_words(&data.subtitle, 102));
    let url_footer = xml_escape(&format!("wehodlbtc.com/{}", data.path));
    let provenance = match data.tip_height {
        Some(h) if h > 0 => xml_escape(&format!(
            "Archival Bitcoin Core Node  |  Tip #{}  |  {} UTC",
            fmt_int_commas(h),
            data.date_utc
        )),
        _ => xml_escape(&format!(
            "Archival Bitcoin Core Node  |  {} UTC",
            data.date_utc
        )),
    };

    let right_w = (data.badge_right.chars().count() as u32 * 10 + 30).max(108);
    let left_w = (data.badge_left.chars().count() as u32 * 10 + 30).max(96);
    let right_x = 1136u32.saturating_sub(right_w);
    let left_x = right_x.saturating_sub(left_w + 12);

    let tile_xs = [64u32, 336, 608, 880];
    let mut tiles_svg = String::new();
    for (idx, (lbl, val, color)) in data.tiles.iter().enumerate() {
        let tx = tile_xs[idx];
        let lbl_esc = xml_escape(lbl);
        let val_trim = truncate_words(val, 18);
        let val_size = if val_trim.chars().count() > 14 {
            24
        } else if val_trim.chars().count() > 11 {
            27
        } else {
            30
        };
        let val_esc = xml_escape(&val_trim);
        tiles_svg.push_str(&format!(
            r##"<rect x="{tx}" y="190" width="256" height="90" rx="14" fill="#091726" stroke="rgba(255,255,255,0.12)" stroke-width="1"/>
<text x="{}" y="216" fill="rgba(255,255,255,0.65)" font-size="13" font-family="Questrial" letter-spacing="0.8">{lbl_esc}</text>
<text x="{}" y="258" fill="{color}" font-size="{val_size}" font-family="Questrial">{val_esc}</text>"##,
            tx + 20,
            tx + 20,
        ));
    }

    let hl_positions = [(84u32, 326u32), (612, 326), (84, 426), (612, 426)];
    let hl_accents = ["#f7931a", "#8dc3e6", "#7ed4ab", "#e5b83b"];
    let mut highlights_svg = String::new();
    for (idx, (htitle, hdesc)) in data.highlights.iter().enumerate() {
        let (hx, hy) = hl_positions[idx];
        let accent = hl_accents[idx];
        let ht_esc = xml_escape(&truncate_words(htitle, 34));
        let hd_esc = xml_escape(&truncate_words(hdesc, 68));
        highlights_svg.push_str(&format!(
            r##"<rect x="{hx}" y="{hy}" width="504" height="82" rx="12" fill="rgba(255,255,255,0.03)" stroke="rgba(255,255,255,0.08)" stroke-width="1"/>
<rect x="{}" y="{}" width="4" height="48" rx="2" fill="{accent}"/>
<text x="{}" y="{}" fill="#ffffff" font-size="19" font-family="Questrial">{ht_esc}</text>
<text x="{}" y="{}" fill="rgba(255,255,255,0.70)" font-size="14" font-family="Questrial">{hd_esc}</text>"##,
            hx + 16,
            hy + 17,
            hx + 32,
            hy + 36,
            hx + 32,
            hy + 61,
        ));
    }

    format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="1200" height="630" viewBox="0 0 1200 630">
<defs>
  <linearGradient id="bgGrad" x1="0" y1="0" x2="1" y2="1">
    <stop offset="0%" stop-color="#071422"/>
    <stop offset="100%" stop-color="#0c243d"/>
  </linearGradient>
  <linearGradient id="topAccent" x1="0" y1="0" x2="1" y2="0">
    <stop offset="0%" stop-color="#f7931a"/>
    <stop offset="65%" stop-color="#f7931a" stop-opacity="0.55"/>
    <stop offset="100%" stop-color="#3b96c8" stop-opacity="0.35"/>
  </linearGradient>
  <clipPath id="cardClip">
    <rect x="28" y="24" width="1144" height="582" rx="22"/>
  </clipPath>
</defs>
<rect width="1200" height="630" fill="url(#bgGrad)"/>
<rect x="28" y="24" width="1144" height="582" rx="22" fill="#0d2137"/>
<rect x="28" y="24" width="1144" height="4" fill="url(#topAccent)" clip-path="url(#cardClip)"/>
<rect x="28" y="24" width="1144" height="582" rx="22" fill="none" stroke="rgba(255,255,255,0.12)" stroke-width="1.5"/>

<!-- Brand Header -->
<circle cx="72" cy="70" r="6" fill="#f7931a"/>
<text x="90" y="76" fill="#f7931a" font-size="18" font-family="Questrial" letter-spacing="2">WE HODL BTC</text>
<text x="235" y="76" fill="rgba(255,255,255,0.45)" font-size="18" font-family="Questrial">/</text>
<text x="255" y="76" fill="rgba(255,255,255,0.88)" font-size="18" font-family="Questrial" letter-spacing="1.2">THE OBSERVATORY</text>

<!-- Section Pills -->
<rect x="{left_x}" y="52" width="{left_w}" height="32" rx="16" fill="rgba(255,255,255,0.08)" stroke="rgba(255,255,255,0.18)" stroke-width="1"/>
<text x="{}" y="73" fill="rgba(255,255,255,0.90)" font-size="13" font-family="Questrial" text-anchor="middle">{badge_left}</text>
<rect x="{right_x}" y="52" width="{right_w}" height="32" rx="16" fill="rgba(247,147,26,0.16)" stroke="rgba(247,147,26,0.50)" stroke-width="1"/>
<text x="{}" y="73" fill="#f7931a" font-size="13" font-family="Questrial" text-anchor="middle">{badge_right}</text>

<!-- Title & Subtitle -->
<text x="64" y="134" fill="#ffffff" font-size="40" font-family="Questrial">{title}</text>
<text x="64" y="164" fill="rgba(255,255,255,0.74)" font-size="17" font-family="Questrial">{subtitle}</text>

<!-- 4 Metric / Spec Tiles -->
{tiles_svg}

<!-- 2x2 Highlights Panel -->
<rect x="64" y="304" width="1072" height="224" rx="14" fill="#091726" stroke="rgba(255,255,255,0.09)" stroke-width="1"/>
{highlights_svg}

<!-- Provenance Footer -->
<line x1="64" y1="548" x2="1136" y2="548" stroke="rgba(255,255,255,0.10)" stroke-width="1"/>
<text x="64" y="580" fill="#f7931a" font-size="16" font-family="Questrial">{url_footer}</text>
<text x="1136" y="580" fill="rgba(255,255,255,0.78)" font-size="15" font-family="Questrial" text-anchor="end">{provenance}</text>
</svg>"##,
        left_x + left_w / 2,
        right_x + right_w / 2,
    )
}

/// `GET /api/stats/og/page/{file}` where `file` is `<slug>.png` or `<slug>.svg`
/// for any slug in [`OBSERVATORY_PAGE_OG_SLUGS`].
pub async fn get_og_page_card(
    State(state): State<SharedStatsState>,
    Path(file): Path<String>,
) -> Result<Response, StatsError> {
    let Some((slug, fmt)) = split_slug_and_format(&file) else {
        return Err(StatsError::NotFound("Unknown page OG card format".into()));
    };
    if !OBSERVATORY_PAGE_OG_SLUGS.contains(&slug) {
        return Err(StatsError::NotFound(format!(
            "Unknown Observatory page OG card: {slug}"
        )));
    }

    let cache_key = format!("page:{slug}:{fmt:?}");
    if let Some(hit) = cache_get(&cache_key) {
        return Ok(respond_card(hit, fmt));
    }

    let slug_owned = slug.to_string();
    let db_pool = state.db.clone();
    let bytes =
        tokio::task::spawn_blocking(move || -> Result<Vec<u8>, String> {
            let tip_height = db_pool
                .get()
                .ok()
                .and_then(|conn| db::query_stats(&conn).ok().flatten())
                .map(|s| s.max_height);
            let date_utc = chrono::Utc::now().format("%Y-%m-%d").to_string();
            let card = build_page_card_data(&slug_owned, tip_height, date_utc)
                .ok_or_else(|| format!("Unknown page OG slug: {slug_owned}"))?;
            let svg = render_page_card_svg(&card);
            match fmt {
                CardFormat::Svg => Ok(svg.into_bytes()),
                CardFormat::Png => rasterize_svg_to_png(&svg),
            }
        })
        .await
        .map_err(|e| StatsError::Rpc(format!("OG page task failed: {e}")))?
        .map_err(StatsError::Rpc)?;

    cache_put(cache_key, bytes.clone());
    Ok(respond_card(bytes, fmt))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_observatory_page_og_card_rasterizes_to_1200x630_png() {
        for slug in OBSERVATORY_PAGE_OG_SLUGS {
            let card = build_page_card_data(
                slug,
                Some(979_731),
                "2026-12-22".to_string(),
            )
            .unwrap_or_else(|| panic!("missing page OG card for {slug}"));
            let svg = render_page_card_svg(&card);
            assert!(
                !svg.contains('\u{2014}'),
                "{slug}: emdash found in page OG card SVG"
            );
            let png = rasterize_svg_to_png(&svg).unwrap_or_else(|e| {
                panic!("{slug}: failed to rasterize page OG card: {e}")
            });
            assert!(
                png.len() >= 24 && png.starts_with(b"\x89PNG\r\n\x1a\n"),
                "{slug}: invalid PNG signature"
            );
            let w = u32::from_be_bytes([png[16], png[17], png[18], png[19]]);
            let h = u32::from_be_bytes([png[20], png[21], png[22], png[23]]);
            assert_eq!((w, h), (OG_WIDTH, OG_HEIGHT), "{slug}: wrong size");
        }
        assert!(build_page_card_data(
            "nonexistent-page",
            None,
            "2026-12-22".to_string()
        )
        .is_none());
    }

    #[test]
    fn xml_escape_neutralizes_special_chars_and_control_bytes() {
        assert_eq!(
            xml_escape("<script>\"A&B\" 'ok'\n</script>"),
            "&lt;script&gt;&quot;A&amp;B&quot; &#39;ok&#39; &lt;/script&gt;"
        );
    }

    #[test]
    fn split_slug_and_format_handles_png_svg_and_rejects_others() {
        assert_eq!(
            split_slug_and_format("txcount.png"),
            Some(("txcount", CardFormat::Png))
        );
        assert_eq!(
            split_slug_and_format("median-rate.svg"),
            Some(("median-rate", CardFormat::Svg))
        );
        assert_eq!(split_slug_and_format(".png"), None);
        assert_eq!(split_slug_and_format("txcount.jpg"), None);
    }

    #[test]
    fn rasterize_chart_card_produces_valid_1200x630_png() {
        let card = ChartCardData {
            slug: "txcount".into(),
            title: "Transaction Count".into(),
            subtitle: "Average number of transactions per block each day"
                .into(),
            category: "Network".into(),
            range_pill: "1Y | DAILY".into(),
            latest_text: "3,455".into(),
            badge: Some(("+16.9%".into(), BadgeTone::Positive)),
            chips: vec![
                ("PEAK".into(), "5,602".into()),
                ("LOW".into(), "2,364".into()),
            ],
            plot: ChartPlot::Sparkline {
                values: vec![2800.0, 3100.0, 4200.0, 5602.0, 3900.0, 3455.0],
                start_label: Some("2025-12-12".into()),
                end_label: Some("2026-12-11".into()),
            },
            tip_height: Some(979_731),
            date_utc: "2026-12-12".into(),
        };
        let svg = render_chart_card_svg(&card);
        let png = rasterize_svg_to_png(&svg).expect("PNG rasterization");
        // PNG magic bytes
        assert!(
            png.len() > 1000,
            "PNG unexpectedly tiny: {} bytes",
            png.len()
        );
        assert_eq!(&png[0..8], b"\x89PNG\r\n\x1a\n");
        // IHDR width & height at bytes 16..24 (big-endian u32)
        let width = u32::from_be_bytes([png[16], png[17], png[18], png[19]]);
        let height = u32::from_be_bytes([png[20], png[21], png[22], png[23]]);
        assert_eq!((width, height), (OG_WIDTH, OG_HEIGHT));
    }

    #[test]
    fn downsample_points_preserves_exact_min_max_and_endpoints() {
        let mut vals: Vec<f64> =
            (0..400).map(|i| 3000.0 + (i as f64)).collect();
        vals[73] = 2364.0; // exact global min
        vals[289] = 5602.0; // exact global max
        let sampled = downsample_points(&vals, 180);
        assert_eq!(sampled.len(), 180);
        assert_eq!(sampled.first().copied(), Some(vals[0]));
        assert_eq!(sampled.last().copied(), Some(vals[399]));
        let min_v = sampled.iter().copied().fold(f64::INFINITY, f64::min);
        let max_v = sampled.iter().copied().fold(f64::NEG_INFINITY, f64::max);
        assert_eq!(min_v, 2364.0);
        assert_eq!(max_v, 5602.0);
    }

    #[test]
    fn stacked_percent_extracts_dominant_band_instead_of_flat_100() {
        let opt = serde_json::json!({
            "xAxis": { "data": ["2026-01-01", "2026-01-02", "2026-01-03"] },
            "series": [
                { "name": "P2PKH", "stack": "s", "data": [30.0, 25.0, 20.0] },
                { "name": "P2WPKH", "stack": "s", "data": [40.0, 42.0, 45.0] },
                { "name": "P2TR", "stack": "s", "data": [30.0, 33.0, 35.0] }
            ]
        });
        let (vals, first, last, band) =
            extract_sparkline_series(&opt, Shape::StackedPercent);
        assert_eq!(vals, vec![40.0, 42.0, 45.0]);
        assert_eq!(first.as_deref(), Some("2026-01-01"));
        assert_eq!(last.as_deref(), Some("2026-01-03"));
        assert_eq!(band.as_deref(), Some("P2WPKH"));
    }

    #[test]
    fn parse_almanac_og_stem_validates_dates_and_rejects_bad_input() {
        assert_eq!(parse_almanac_og_stem("12-12-2010"), Some((12, 12, 2010)));
        assert_eq!(parse_almanac_og_stem("01-03-2009"), Some((1, 3, 2009)));
        assert_eq!(parse_almanac_og_stem("01-02-2009"), None);
        assert_eq!(parse_almanac_og_stem("02-29-2024"), Some((2, 29, 2024)));
        assert_eq!(parse_almanac_og_stem("02-29-2023"), None);
        assert_eq!(parse_almanac_og_stem("12-12-2008"), None);
        assert_eq!(parse_almanac_og_stem("01-01-2099"), None);
        assert_eq!(parse_almanac_og_stem("+1-03-2010"), None);
        assert_eq!(parse_almanac_og_stem("2010-12-12"), None);
        assert_eq!(parse_almanac_og_stem("bad"), None);
    }

    #[test]
    fn strip_html_tags_removes_anchor_markup_and_preserves_bare_lt() {
        let raw = "Under <a href='https://example.com' class='x'>BIP-148</a>, fees dropped < 1 sat/vB.";
        assert_eq!(
            strip_html_tags(raw),
            "Under BIP-148, fees dropped < 1 sat/vB."
        );
    }

    #[test]
    fn fmt_btc_commas_4_formats_small_and_large_amounts() {
        assert_eq!(fmt_btc_commas_4(0.1486), "0.1486 BTC");
        assert_eq!(fmt_btc_commas_4(1_234.567_8), "1,234.5678 BTC");
        assert_eq!(fmt_btc_commas_4(999.99999), "1,000.0000 BTC");
        assert_eq!(fmt_btc_commas_4(0.0), "0.0000 BTC");
    }

    #[test]
    fn rasterize_almanac_card_produces_valid_1200x630_png() {
        let card = AlmanacCardData {
            month: 12,
            day: 12,
            year: 2010,
            block_count: 171,
            total_tx: 643,
            total_fees: 14_860_000,
            avg_weight_util: 0.4,
            first_block: 97_098,
            last_block: 97_268,
            price_usd: 0.23,
            event_title: Some("Satoshi's Last Public Post".into()),
            event_context: Some(
                "Satoshi's final message on BitcoinTalk discussed DoS attack prevention. He was never heard from publicly again.".into(),
            ),
        };
        let svg = render_almanac_card_svg(&card);
        assert!(svg.contains("Satoshi&#39;s Last Public Post"));
        assert!(svg.contains(
            "wehodlbtc.com/observatory/almanac?date=12-12&amp;year=2010"
        ));
        let png = rasterize_svg_to_png(&svg).expect("PNG rasterization");
        assert_eq!(&png[0..8], b"\x89PNG\r\n\x1a\n");
        let w = u32::from_be_bytes([png[16], png[17], png[18], png[19]]);
        let h = u32::from_be_bytes([png[20], png[21], png[22], png[23]]);
        assert_eq!((w, h), (OG_WIDTH, OG_HEIGHT));
    }

    #[test]
    fn truncate_words_never_splits_mid_word() {
        let s = "Share of each block's weight in detected protocol data and witness scripts";
        let out = truncate_words(s, 40);
        assert!(out.chars().count() <= 40, "too long: {out}");
        assert!(out.ends_with("..."), "missing ellipsis: {out}");
        let stem = out.trim_end_matches("...");
        assert!(
            s.starts_with(stem),
            "truncated stem {stem:?} not a prefix of source"
        );
        // The character immediately after `stem` in `s` must be whitespace or punctuation.
        let next_ch = s[stem.len()..].chars().next().unwrap();
        assert!(
            next_ch.is_whitespace() || matches!(next_ch, ',' | ';' | ':'),
            "cut mid-word before {next_ch:?}: {out}"
        );
    }

    #[test]
    fn fmt_with_unit_compact_keeps_hashrate_and_time_short() {
        assert_eq!(
            fmt_with_unit_compact(850.2e18, Unit::HashesPerSecond),
            "850.2 EH/s"
        );
        assert_eq!(fmt_with_unit_compact(10.05, Unit::Minutes), "10.05 min");
        assert_eq!(fmt_with_unit_compact(420.0, Unit::Bytes), "420.0 B");
    }

    #[test]
    fn app_root_does_not_emit_duplicate_global_meta_description() {
        let app_src = include_str!("../app.rs");
        let app_fn = app_src
            .split("pub fn App()")
            .nth(1)
            .expect("App() component in app.rs");
        let before_router = app_fn
            .split("<Router>")
            .next()
            .expect("<Router> inside App()");
        assert!(
            !before_router.contains(r#"name="description""#),
            "Global <Meta name=\"description\"> inside App() causes duplicate \
             description tags on every route in SSR HTML"
        );
    }

    /// Seed an in-memory SQLite DB spanning multiple halving eras, retarget
    /// boundaries, mining pools, empty blocks, embedded protocols, and
    /// extended stats so every single chart in `registry::CHARTS` produces
    /// real plotted data.
    fn seed_full_og_test_db() -> rusqlite::Connection {
        use super::super::rpc::Block;

        let conn =
            rusqlite::Connection::open_in_memory().expect("in-memory DB");
        db::init_schema(&conn).expect("init_schema");

        let pools = [
            "Foundry USA",
            "AntPool",
            "ViaBTC",
            "F2Pool",
            "MARA Pool",
            "OCEAN / alice",
            "Unknown",
        ];

        let mut blocks: Vec<Block> = Vec::new();
        let make_block = |height: u64,
                          ts: u64,
                          diff: f64,
                          miner: &str,
                          empty: bool,
                          day_idx: u64|
         -> Block {
            let n_tx = if empty { 1 } else { 2_200 + (day_idx % 900) };
            let weight = if empty {
                1_200
            } else {
                3_200_000 + ((day_idx * 17_311) % 780_000)
            };
            let fees = if empty {
                0
            } else {
                18_000_000 + (day_idx % 25) * 1_500_000
            };
            let rate = if empty {
                0.0
            } else {
                3.5 + ((day_idx % 20) as f64) * 0.85
            };
            Block {
                hash: format!("{height:064x}"),
                height,
                time: ts,
                n_tx,
                size: weight / 2,
                weight,
                difficulty: diff,
                op_return_count: if empty { 0 } else { 180 + (day_idx % 60) },
                op_return_bytes: if empty {
                    0
                } else {
                    7_200 + (day_idx % 900)
                },
                runes_count: if empty { 0 } else { 120 + (day_idx % 40) },
                runes_bytes: if empty { 0 } else { 3_600 + (day_idx % 500) },
                omni_count: if empty { 0 } else { 4 },
                omni_bytes: if empty { 0 } else { 160 },
                counterparty_count: if empty { 0 } else { 12 },
                counterparty_bytes: if empty { 0 } else { 640 },
                data_carrier_count: if empty { 0 } else { 44 },
                data_carrier_bytes: if empty { 0 } else { 2_800 },
                version: 0x2000_0000,
                total_fees: fees,
                median_fee: if empty { 0 } else { 1_200 },
                median_fee_rate: rate,
                weighted_median_fee_rate: rate,
                miner: miner.to_string(),
                segwit_spend_count: if empty { 0 } else { 1_600 },
                taproot_spend_count: if empty { 0 } else { 520 },
                p2pk_count: if empty { 0 } else { 2 },
                p2pkh_count: if empty { 0 } else { 420 },
                p2sh_count: if empty { 0 } else { 310 },
                p2wpkh_count: if empty { 0 } else { 1_450 },
                p2wsh_count: if empty { 0 } else { 150 },
                p2tr_count: if empty { 0 } else { 520 + (day_idx % 90) },
                multisig_count: if empty { 0 } else { 15 },
                unknown_script_count: if empty { 0 } else { 8 },
                p2pk_value: if empty { 0 } else { 50_000_000 },
                p2tr_value: if empty { 0 } else { 8_000_000_000 },
                multisig_value: if empty { 0 } else { 120_000_000 },
                coinbase_output_count: 4,
                unspendable_output_count: if empty { 1 } else { 181 },
                taproot_keypath_count: if empty { 0 } else { 390 },
                taproot_scriptpath_count: if empty { 0 } else { 130 },
                input_count: if empty { 0 } else { 4_600 },
                output_count: if empty { 4 } else { 5_400 + (day_idx % 300) },
                rbf_count: if empty { 0 } else { 1_100 },
                witness_bytes: if empty { 0 } else { 780_000 },
                inscription_count: if empty { 0 } else { 45 + (day_idx % 20) },
                inscription_bytes: if empty { 0 } else { 140_000 },
                inscription_envelope_bytes: if empty { 0 } else { 165_000 },
                brc20_count: if empty { 0 } else { 12 },
                brc20_bytes: if empty { 0 } else { 1_800 },
                total_output_value: if empty { 0 } else { 140_000_000_000 },
                total_input_value: if empty { 0 } else { 140_018_000_000 },
                fee_rate_p10: rate * 0.4,
                fee_rate_p25: rate * 0.7,
                fee_rate_p75: rate * 1.4,
                fee_rate_p90: rate * 2.1,
                stamps_count: if empty { 0 } else { 6 },
                largest_tx_size: if empty { 220 } else { 48_000 },
                max_tx_fee: if empty { 0 } else { 450_000 },
                inscription_fees: if empty { 0 } else { 3_200_000 },
                runes_fees: if empty { 0 } else { 4_100_000 },
                legacy_tx_count: if empty { 0 } else { 400 },
                segwit_tx_count: if empty { 0 } else { 1_250 },
                taproot_tx_count: if empty { 0 } else { 550 },
                coinbase_op_return_tags: "RSKBLOCK,CORE".to_string(),
                ..Default::default()
            }
        };

        // Era 3 anchor block (2023-06-15 UTC) so halving-era sees >= 2 eras.
        blocks.push(make_block(
            0,
            1_686_830_400,
            50e12,
            "Foundry USA",
            false,
            0,
        ));

        // 160 consecutive daily blocks in Era 4 (2025-10-01 .. 2026-03-09 UTC),
        // with retarget multiples at 2016, 4032, 6048, 8064, 10080 so
        // `query_retargets_for_window` finds both positive and negative steps.
        let base_ts: u64 = 1_759_276_800; // 2025-10-01 00:00:00 UTC
        let retarget_specs: [(u64, u64, f64); 5] = [
            (2016, 10, 102e12),
            (4032, 30, 108e12),
            (6048, 50, 104e12),
            (8064, 70, 112e12),
            (10080, 90, 109e12),
        ];
        let mut cur_diff = 100e12;
        for day in 0u64..160 {
            let mut h = 20_000 + day * 2;
            for &(rh, rday, rdiff) in &retarget_specs {
                if day == rday {
                    cur_diff = rdiff;
                    h = rh;
                }
            }
            let ts = base_ts + day * 86_400 + 3_600;
            let miner = pools[(day as usize) % pools.len()];
            let is_empty = day % 25 == 5;
            blocks.push(make_block(h, ts, cur_diff, miner, is_empty, day));
            // Second block 8..14 minutes later on the same day so inter-block
            // intervals populate `time-dist` cleanly.
            let h2 = h + 1;
            let gap = 300 + ((day * 73) % 900);
            let miner2 = pools[((day + 2) as usize) % pools.len()];
            blocks.push(make_block(h2, ts + gap, cur_diff, miner2, false, day));
        }

        db::insert_blocks_in_conn(&conn, &blocks).expect("insert_blocks");

        // Populate `block_extended_stats` for every inserted block so all 8
        // Extended charts and MergedMining have rich daily & per-block rows.
        {
            let mut stmt = conn
                .prepare(
                    "INSERT INTO block_extended_stats (
                        height, same_tx_reuse_tx_count, same_tx_reuse_value,
                        uncompressed_pubkey_count,
                        net_p2pk_value, net_p2tr_value, net_multisig_value,
                        net_p2pkh_value, net_p2sh_value, net_p2wpkh_value,
                        net_p2wsh_value, net_p2a_value, net_other_value,
                        timelock_height_count, timelock_time_count,
                        csv_input_count, sighash_non_all_count,
                        coinjoin_tx_count, coinjoin_value, dust_output_count,
                        sub1_satvb_tx_count, zero_fee_tx_count,
                        unclaimed_reward_sats,
                        segwit_v0_witness_bytes, taproot_witness_bytes
                    ) VALUES (
                        ?1, 14, 250000000, 9,
                        50000000, 420000000, 15000000,
                        300000000, 180000000, 950000000,
                        210000000, 500000, 1000000,
                        120, 18, 45, 22,
                        11, 800000000, 35,
                        95, 4, 10000,
                        520000, 260000
                    )",
                )
                .expect("prepare ext insert");
            for b in &blocks {
                stmt.execute(rusqlite::params![b.height])
                    .expect("insert ext row");
            }
        }

        db::rebuild_daily_blocks_force(&conn).expect("rebuild_daily_blocks");
        db::rebuild_daily_extended_stats(&conn)
            .expect("rebuild_daily_extended_stats");
        conn
    }

    #[test]
    fn every_registered_chart_renders_real_og_card_without_fallback() {
        let conn = seed_full_og_test_db();
        let category_labels =
            ["Network", "Fees", "Mining", "Embedded Data", "Post-Quantum"];

        for meta in registry::CHARTS {
            let card = build_chart_card_from_db(
                &conn,
                meta,
                None,
                "2026-03-10".into(),
            )
            .unwrap_or_else(|e| panic!("{}: {e}", meta.slug));

            assert!(
                !matches!(card.plot, ChartPlot::Empty { .. }),
                "{} fell back to ChartPlot::Empty!",
                meta.slug
            );
            assert!(
                !card.latest_text.is_empty(),
                "{} has empty hero reading",
                meta.slug
            );
            assert!(
                !category_labels.contains(&card.latest_text.as_str()),
                "{} printed bare category name {:?} as hero reading",
                meta.slug,
                card.latest_text
            );
            if !meta.has_daily() {
                assert_eq!(
                    card.range_pill, "1M | PER-BLOCK",
                    "{} is per-block only and must not advertise 1Y",
                    meta.slug
                );
            }

            let svg = render_chart_card_svg(&card);
            for forbidden in [
                "Live Interactive Chart",
                "1970-01-01",
                "NaN",
                "Click legend",
                "Select ALL",
                "measured in ",
            ] {
                assert!(
                    !svg.contains(forbidden),
                    "{} SVG contains forbidden text {forbidden:?}",
                    meta.slug
                );
            }
            // Validate every single one of the 71 SVGs parses cleanly via usvg.
            let opts = resvg::usvg::Options {
                fontdb: Arc::clone(&FONT_DB),
                font_family: "Questrial".to_string(),
                ..Default::default()
            };
            resvg::usvg::Tree::from_str(&svg, &opts).unwrap_or_else(|e| {
                panic!("{} SVG parse failed: {e}", meta.slug)
            });
        }

        // Verify per-block stacked charts preserve real date bounds (not "Start"/"Latest"),
        // fee-heatmap includes p90, and diff-ribbon preserves leading-null x alignment.
        let tx_evo = build_chart_card_from_db(
            &conn,
            registry::find("tx-type-evolution").unwrap(),
            None,
            "2026-03-10".into(),
        )
        .unwrap();
        let tx_evo_svg = render_chart_card_svg(&tx_evo);
        assert!(
            !tx_evo_svg.contains(">Start<") && !tx_evo_svg.contains(">Latest<"),
            "tx-type-evolution lost date axis bounds"
        );

        let heatmap = build_chart_card_from_db(
            &conn,
            registry::find("fee-heatmap").unwrap(),
            None,
            "2026-03-10".into(),
        )
        .unwrap();
        let heatmap_svg = render_chart_card_svg(&heatmap);
        assert!(
            heatmap_svg.contains(">Median<") && heatmap_svg.contains(">p90<"),
            "fee-heatmap must render both Median and p90"
        );

        let ribbon = build_chart_card_from_db(
            &conn,
            registry::find("diff-ribbon").unwrap(),
            None,
            "2026-03-10".into(),
        )
        .unwrap();
        if let ChartPlot::MultiLine { ref series, .. } = ribbon.plot {
            let longest = series.last().expect("longest MA series");
            assert!(
                longest.values.first().is_some_and(Option::is_none),
                "diff-ribbon longest MA must preserve leading None warm-up slots"
            );
        } else {
            panic!("diff-ribbon should render as MultiLine");
        }

        // Verify explicit 1m and all ranges render cleanly without overflow or fallback.
        for &(slug, range) in &[
            ("txcount", "1m"),
            ("fees", "1m"),
            ("diff-adjustment", "all"),
            ("miner-dominance", "all"),
            ("fullness-dist", "all"),
        ] {
            let meta = registry::find(slug).unwrap();
            let card = build_chart_card_from_db(
                &conn,
                meta,
                Some(range),
                "2026-03-10".into(),
            )
            .unwrap();
            assert!(
                !matches!(card.plot, ChartPlot::Empty { .. }),
                "{slug}?range={range}"
            );
            let svg = render_chart_card_svg(&card);
            assert!(!svg.contains("NaN"), "{slug}?range={range}");
        }

        // Verify exact plot shapes and valid 1200x630 PNG rasterization for
        // every non-sparkline chart shape plus key multi-series & compact-unit charts.
        let shape_checks: &[(&str, &str)] = &[
            ("miner-dominance", "horizontal"),
            ("diversity", "gauge"),
            ("empty-by-pool", "horizontal"),
            ("diff-adjustment", "signed"),
            ("fullness-dist", "vertical"),
            ("time-dist", "vertical"),
            ("empty-blocks", "vertical"),
            ("weekday", "vertical"),
            ("halving-era", "vertical"),
            ("fee-pressure", "scatter"),
            ("fee-heatmap", "multiline"),
            ("diff-ribbon", "multiline"),
            ("hash-rate", "sparkline"),
        ];
        for &(slug, expected_kind) in shape_checks {
            let meta = registry::find(slug).expect(slug);
            let card = build_chart_card_from_db(
                &conn,
                meta,
                None,
                "2026-03-10".into(),
            )
            .expect(slug);
            let actual_kind = match card.plot {
                ChartPlot::Sparkline { .. } => "sparkline",
                ChartPlot::MultiLine { .. } => "multiline",
                ChartPlot::VerticalBars { .. } => "vertical",
                ChartPlot::SignedBars { .. } => "signed",
                ChartPlot::HorizontalBars { .. } => "horizontal",
                ChartPlot::Gauge { .. } => "gauge",
                ChartPlot::Scatter { .. } => "scatter",
                ChartPlot::Empty { .. } => "empty",
            };
            assert_eq!(
                actual_kind, expected_kind,
                "{slug}: expected {expected_kind} plot, got {actual_kind}"
            );
            let svg = render_chart_card_svg(&card);
            let png = rasterize_svg_to_png(&svg)
                .unwrap_or_else(|e| panic!("{slug} PNG failed: {e}"));
            assert_eq!(&png[0..8], b"\x89PNG\r\n\x1a\n", "{slug} PNG magic");
            let w = u32::from_be_bytes([png[16], png[17], png[18], png[19]]);
            let h = u32::from_be_bytes([png[20], png[21], png[22], png[23]]);
            assert_eq!((w, h), (OG_WIDTH, OG_HEIGHT), "{slug} PNG dimensions");
        }
    }
}
