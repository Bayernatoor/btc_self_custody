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
use super::charts::kpi::{self, Kpis};
use super::charts::registry::{
    self, ChartMeta, Daily, ExtendedChart, MiningChart, Shape, Source, Unit,
};
use super::charts::{self};
use super::db;
use super::error::StatsError;
use super::types::{BlockSummary, DailyAggregate, HistogramBucket};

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

/// Truncate a string gracefully to at most `max_chars` characters.
fn truncate_chars(s: &str, max_chars: usize) -> String {
    if s.chars().count() <= max_chars {
        return s.to_string();
    }
    let keep = max_chars.saturating_sub(3);
    let mut out: String = s.chars().take(keep).collect();
    out.push_str("...");
    out
}

fn fmt_int_commas(n: u64) -> String {
    let s = n.to_string();
    let bytes = s.as_bytes();
    bytes
        .rchunks(3)
        .rev()
        .map(|c| std::str::from_utf8(c).unwrap_or(""))
        .collect::<Vec<_>>()
        .join(",")
}

fn fmt_metric_num(v: f64) -> String {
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

fn fmt_with_unit(v: f64, unit: Unit) -> String {
    unit.qualify(&fmt_metric_num(v))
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
fn extract_sparkline_series(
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
            if x_cats.is_none() {
                // Time axis [ms, y, ...]
                let ts_to_date = |pt: &serde_json::Value| -> Option<String> {
                    let ms = pt.as_array()?.first()?.as_f64()? as i64;
                    chrono::DateTime::from_timestamp_millis(ms)
                        .map(|d| d.format("%Y-%m-%d").to_string())
                };
                first_label = arr.first().and_then(ts_to_date);
                last_label = arr.last().and_then(ts_to_date);
            }
        }
    }

    if let Some(cats) = x_cats {
        first_label =
            cats.first().and_then(|v| v.as_str()).map(|s| s.to_string());
        last_label =
            cats.last().and_then(|v| v.as_str()).map(|s| s.to_string());
    }

    (raw_vals, first_label, last_label, dominant_band)
}

/// Downsample a numeric series to at most `max_pts` buckets while preserving
/// exact first/last endpoints and exact global min/max indices so sparkline
/// extremes always match the PEAK and LOW cards.
fn downsample_points(vals: &[f64], max_pts: usize) -> Vec<f64> {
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
struct SparklinePaths {
    line_path: String,
    area_path: String,
    last_x: f64,
    last_y: f64,
    peak_x: f64,
    peak_y: f64,
}

fn build_sparkline_paths(
    vals: &[f64],
    x0: f64,
    y0: f64,
    w: f64,
    h: f64,
) -> Option<SparklinePaths> {
    if vals.len() < 2 {
        return None;
    }
    let sampled = downsample_points(vals, 180);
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
    pub delta_text: Option<(String, bool)>,
    pub peak_text: Option<String>,
    pub low_text: Option<String>,
    pub values: Vec<f64>,
    pub start_label: Option<String>,
    pub end_label: Option<String>,
    pub tip_height: Option<u64>,
    pub date_utc: String,
}

/// Render a 1200x630 dark Observatory SVG social proof card for a chart.
pub fn render_chart_card_svg(data: &ChartCardData) -> String {
    let title = xml_escape(&truncate_chars(&data.title, 44));
    let subtitle = xml_escape(&truncate_chars(&data.subtitle, 82));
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

    // Delta pill geometry (positioned neatly right of latest reading)
    let delta_svg = match &data.delta_text {
        Some((txt, positive)) => {
            let escaped = xml_escape(txt);
            let approx_w = (txt.chars().count() as u32 * 11 + 32).max(96);
            let latest_x_offset =
                74 + (data.latest_text.chars().count() as u32 * 31).min(420);
            let (bg, stroke, fg) = if *positive {
                ("rgba(16,185,129,0.20)", "rgba(52,211,153,0.55)", "#6ee7b7")
            } else {
                ("rgba(244,63,94,0.20)", "rgba(251,113,133,0.55)", "#fda4af")
            };
            format!(
                r##"<rect x="{latest_x_offset}" y="206" width="{approx_w}" height="34" rx="17" fill="{bg}" stroke="{stroke}" stroke-width="1.2"/>
<text x="{}" y="229" fill="{fg}" font-size="18" font-family="Questrial" text-anchor="middle">{escaped}</text>"##,
                latest_x_offset + approx_w / 2
            )
        }
        None => String::new(),
    };

    // Peak & Low right-aligned chips
    let peak_low_svg = match (&data.peak_text, &data.low_text) {
        (Some(pk), Some(lw)) => format!(
            r##"<rect x="820" y="176" width="150" height="66" rx="12" fill="#091726" stroke="rgba(255,255,255,0.12)" stroke-width="1"/>
<text x="836" y="198" fill="rgba(255,255,255,0.65)" font-size="13" font-family="Questrial">PEAK</text>
<text x="836" y="228" fill="#ffffff" font-size="22" font-family="Questrial">{}</text>
<rect x="984" y="176" width="150" height="66" rx="12" fill="#091726" stroke="rgba(255,255,255,0.12)" stroke-width="1"/>
<text x="1000" y="198" fill="rgba(255,255,255,0.65)" font-size="13" font-family="Questrial">LOW</text>
<text x="1000" y="228" fill="#ffffff" font-size="22" font-family="Questrial">{}</text>"##,
            xml_escape(&truncate_chars(pk, 12)),
            xml_escape(&truncate_chars(lw, 12))
        ),
        _ => String::new(),
    };

    // Sparkline plot area (x: 64..1136, y: 268..526)
    let plot_svg = if let Some(sp) =
        build_sparkline_paths(&data.values, 78.0, 286.0, 1044.0, 204.0)
    {
        let start_lbl =
            xml_escape(data.start_label.as_deref().unwrap_or("Start"));
        let end_lbl = xml_escape(data.end_label.as_deref().unwrap_or("Latest"));
        format!(
            r##"<rect x="64" y="268" width="1072" height="258" rx="14" fill="#091726" stroke="rgba(255,255,255,0.09)" stroke-width="1"/>
<line x1="78" y1="322" x2="1122" y2="322" stroke="rgba(255,255,255,0.07)" stroke-dasharray="4 6"/>
<line x1="78" y1="388" x2="1122" y2="388" stroke="rgba(255,255,255,0.07)" stroke-dasharray="4 6"/>
<line x1="78" y1="454" x2="1122" y2="454" stroke="rgba(255,255,255,0.07)" stroke-dasharray="4 6"/>
<path d="{area}" fill="url(#amberFill)"/>
<path d="{line}" fill="none" stroke="#f7931a" stroke-width="3.2" stroke-linejoin="round" stroke-linecap="round"/>
<circle cx="{px:.1}" cy="{py:.1}" r="5" fill="#38bdf8" stroke="#091726" stroke-width="2"/>
<circle cx="{lx:.1}" cy="{ly:.1}" r="11" fill="rgba(247,147,26,0.28)"/>
<circle cx="{lx:.1}" cy="{ly:.1}" r="5.5" fill="#f7931a" stroke="#ffffff" stroke-width="2"/>
<text x="78" y="514" fill="rgba(255,255,255,0.62)" font-size="13" font-family="Questrial">{start_lbl}</text>
<text x="1122" y="514" fill="rgba(255,255,255,0.78)" font-size="13" font-family="Questrial" text-anchor="end">{end_lbl}</text>"##,
            area = sp.area_path,
            line = sp.line_path,
            px = sp.peak_x,
            py = sp.peak_y,
            lx = sp.last_x,
            ly = sp.last_y,
        )
    } else {
        // Fallback panel for non-sparkline shapes (donuts, gauges, histograms)
        format!(
            r##"<rect x="64" y="268" width="1072" height="258" rx="14" fill="#091726" stroke="rgba(255,255,255,0.09)" stroke-width="1"/>
<text x="600" y="390" fill="#f7931a" font-size="28" font-family="Questrial" text-anchor="middle">Live Interactive Chart on We Hodl BTC</text>
<text x="600" y="430" fill="rgba(255,255,255,0.75)" font-size="18" font-family="Questrial" text-anchor="middle">{subtitle}</text>"##
        )
    };

    let cat_w = (data.category.chars().count() as u32 * 10 + 30).max(96);
    let range_w = (data.range_pill.chars().count() as u32 * 10 + 28).max(88);
    let range_x = 1136 - range_w;
    let cat_x = range_x - cat_w - 12;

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
    <stop offset="100%" stop-color="#38bdf8" stop-opacity="0.35"/>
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
<text x="64" y="164" fill="rgba(255,255,255,0.72)" font-size="18" font-family="Questrial">{subtitle}</text>
<text x="64" y="238" fill="#ffffff" font-size="56" font-family="Questrial">{latest}</text>
{delta_svg}
{peak_low_svg}

<!-- Sparkline -->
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
    <stop offset="100%" stop-color="#38bdf8" stop-opacity="0.35"/>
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
<text x="628" y="252" fill="#38bdf8" font-size="32" font-family="Questrial">{fee_str}</text>

<rect x="880" y="184" width="256" height="88" rx="14" fill="#091726" stroke="rgba(255,255,255,0.12)" stroke-width="1"/>
<text x="900" y="210" fill="rgba(255,255,255,0.65)" font-size="13" font-family="Questrial">INDEXED BLOCKS</text>
<text x="900" y="252" fill="#6ee7b7" font-size="32" font-family="Questrial">{blocks_str}</text>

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
        truncate_chars(b.miner.trim(), 28)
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
    <stop offset="100%" stop-color="#38bdf8" stop-opacity="0.35"/>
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
<text x="88" y="436" fill="#38bdf8" font-size="38" font-family="Questrial">{rate_val}</text>

<rect x="612" y="354" width="524" height="106" rx="14" fill="#091726" stroke="rgba(255,255,255,0.12)" stroke-width="1"/>
<text x="636" y="386" fill="rgba(255,255,255,0.65)" font-size="14" font-family="Questrial">BLOCK SIZE &amp; WEIGHT UTILIZATION</text>
<text x="636" y="436" fill="#6ee7b7" font-size="34" font-family="Questrial">{size_val}</text>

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
    let date_x = 1136 - date_w;
    let age_x = date_x - age_w - 12;

    // Event banner when this date/year has a curated Archives milestone.
    let (event_svg, row1_y, row2_y, tile_h) = if let Some(ref ev_title) =
        d.event_title
    {
        let ev_t = xml_escape(&truncate_chars(ev_title, 62));
        let ev_c = d
            .event_context
            .as_deref()
            .map(strip_html_tags)
            .unwrap_or_default();
        let ev_c_esc = xml_escape(&truncate_chars(&ev_c, 108));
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
    <stop offset="100%" stop-color="#38bdf8" stop-opacity="0.35"/>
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
<text x="814" y="{val1_y}" fill="#38bdf8" font-size="34" font-family="Questrial">{fees_val}</text>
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
<text x="814" y="{val2_y}" fill="#6ee7b7" font-size="34" font-family="Questrial">{subsidy_val}</text>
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

fn build_chart_option_from_db(
    conn: &rusqlite::Connection,
    meta: &'static ChartMeta,
    days_back: i64,
    tip_height: u64,
    latest_ts: u64,
) -> (Option<serde_json::Value>, bool) {
    let to_ts = latest_ts.max(1);
    let from_ts = to_ts.saturating_sub((days_back.max(1) as u64) * 86_400);
    let use_daily = meta.has_daily() && days_back > 30;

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
                            return (Some(f(&aggs)), true);
                        }
                    }
                }
            }
            let block_span = (days_back.clamp(1, 30) as u64) * 144;
            let from_h = tip_height.saturating_sub(block_span);
            if let Ok(rows) = db::query_blocks(conn, from_h, tip_height) {
                let blocks: Vec<BlockSummary> =
                    rows.into_iter().map(BlockSummary::from).collect();
                if !blocks.is_empty() {
                    return (Some(per_block(&blocks)), false);
                }
            }
            (None, use_daily)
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
                        );
                    }
                }
            }
            let from_h = tip_height.saturating_sub(144 * 7);
            if let Ok(rows) = db::query_blocks(conn, from_h, tip_height) {
                let blocks: Vec<BlockSummary> =
                    rows.into_iter().map(BlockSummary::from).collect();
                if !blocks.is_empty() {
                    return (
                        Some(charts::fees_chart_unit(&blocks, "btc")),
                        false,
                    );
                }
            }
            (None, use_daily)
        }
        Source::ChainSize => {
            if let Ok(rows) =
                db::query_daily_aggregates_fast(conn, from_ts, to_ts)
            {
                let aggs: Vec<DailyAggregate> =
                    rows.into_iter().map(DailyAggregate::from).collect();
                if !aggs.is_empty() {
                    let offset =
                        db::query_cumulative_size_before_ts(conn, from_ts)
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
                    );
                }
            }
            (None, true)
        }
        Source::Mining(MiningChart::EmptyBlocks) => {
            if let Ok(rows) =
                db::query_empty_blocks_monthly(conn, from_ts, to_ts)
            {
                let buckets: Vec<HistogramBucket> = rows
                    .into_iter()
                    .map(|(label, count)| HistogramBucket { label, count })
                    .collect();
                if !buckets.is_empty() {
                    return (Some(charts::empty_blocks_chart(&buckets)), true);
                }
            }
            (None, true)
        }
        Source::Extended(which) => {
            if let Ok(ext) =
                db::query_extended_series_daily(conn, from_ts, to_ts)
            {
                if !ext.points.is_empty() {
                    let v = match which {
                        ExtendedChart::PqExposedStock => {
                            charts::pq_exposed_stock_chart(&ext)
                        }
                        ExtendedChart::UtxoValueByType => {
                            charts::utxo_value_by_type_chart(&ext)
                        }
                        ExtendedChart::SameTxReuse => {
                            charts::same_tx_reuse_chart(&ext)
                        }
                        ExtendedChart::CoinjoinActivity => {
                            charts::coinjoin_activity_chart(&ext)
                        }
                        ExtendedChart::TimelocksSpending => {
                            charts::timelocks_spending_chart(&ext)
                        }
                        ExtendedChart::WitnessSplit => {
                            charts::witness_split_chart(&ext)
                        }
                        ExtendedChart::Sub1ZeroFeeTxs => {
                            charts::sub1_zerofee_txs_chart(&ext)
                        }
                        ExtendedChart::UnclaimedRewards => {
                            charts::unclaimed_rewards_chart(&ext)
                        }
                    };
                    return (Some(v), true);
                }
            }
            (None, true)
        }
        Source::MergedMining => {
            if let Ok(mm) =
                db::query_merged_mining_series_daily(conn, from_ts, to_ts)
            {
                if !mm.points.is_empty() {
                    return (Some(charts::merged_mining_tags_chart(&mm)), true);
                }
            }
            (None, true)
        }
        _ => (None, use_daily),
    }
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

    let (range_key, days_back, range_label) =
        normalize_range(query.range.as_deref());
    let cache_key = format!("chart:{slug}:{range_key}:{fmt:?}");
    if let Some(hit) = cache_get(&cache_key) {
        return Ok(respond_card(hit, fmt));
    }

    let db_pool = state.db.clone();
    let bytes =
        tokio::task::spawn_blocking(move || -> Result<Vec<u8>, String> {
            let conn = db_pool.get().map_err(|e| format!("DB pool: {e}"))?;
            let stats =
                db::query_stats(&conn).map_err(|e| format!("DB stats: {e}"))?;
            let (tip_height, latest_ts) = stats
                .map(|s| (Some(s.max_height), s.latest_timestamp))
                .unwrap_or((None, chrono::Utc::now().timestamp() as u64));

            let (opt, is_daily) = build_chart_option_from_db(
                &conn,
                meta,
                days_back,
                tip_height.unwrap_or(0),
                latest_ts,
            );

            let (values, start_label, end_label, dominant_band) = opt
                .as_ref()
                .map(|o| extract_sparkline_series(o, meta.shape))
                .unwrap_or_default();

            let (latest_text, delta_text, peak_text, low_text) =
                if let Some(ref o) = opt {
                    let json_str = serde_json::to_string(o).unwrap_or_default();
                    let kpis = if meta.is_cumulative_stock() {
                        kpi::compute_stock_windowed(
                            &json_str, meta.shape, meta.unit, None,
                        )
                    } else {
                        kpi::compute_windowed(
                            &json_str,
                            meta.shape,
                            meta.unit,
                            meta.plots_interval_totals(is_daily),
                            None,
                        )
                    };
                    match kpis {
                        Kpis::Series {
                            first,
                            last,
                            peak,
                            low,
                            ..
                        } => {
                            let latest_s = fmt_with_unit(last, meta.unit);
                            let delta = if meta.reports_change()
                                && first.abs() > 1e-12
                                && (last / first).abs() < 10_000.0
                            {
                                let pct = (last - first) / first.abs() * 100.0;
                                Some((format!("{pct:+.1}%"), pct >= 0.0))
                            } else {
                                None
                            };
                            (
                                latest_s,
                                delta,
                                Some(fmt_with_unit(peak.y, meta.unit)),
                                Some(fmt_with_unit(low.y, meta.unit)),
                            )
                        }
                        Kpis::Bands {
                            total_latest,
                            dominant,
                            dominant_share_pct,
                            ..
                        } => {
                            let is_pct =
                                matches!(meta.shape, Shape::StackedPercent);
                            let hero = if is_pct {
                                fmt_with_unit(dominant_share_pct, meta.unit)
                            } else {
                                fmt_with_unit(total_latest, meta.unit)
                            };
                            let band_badge = if is_pct {
                                let name =
                                    dominant_band.clone().unwrap_or(dominant);
                                Some((truncate_chars(&name, 16), true))
                            } else {
                                None
                            };
                            (
                                hero,
                                band_badge,
                                values
                                    .iter()
                                    .copied()
                                    .reduce(f64::max)
                                    .map(|v| fmt_with_unit(v, meta.unit)),
                                values
                                    .iter()
                                    .copied()
                                    .reduce(f64::min)
                                    .map(|v| fmt_with_unit(v, meta.unit)),
                            )
                        }
                        _ => (
                            values
                                .last()
                                .map(|&v| fmt_with_unit(v, meta.unit))
                                .unwrap_or_else(|| {
                                    meta.category.label().to_string()
                                }),
                            None,
                            None,
                            None,
                        ),
                    }
                } else {
                    (meta.category.label().to_string(), None, None, None)
                };

            let card = ChartCardData {
                slug: meta.slug.to_string(),
                title: meta.title.to_string(),
                subtitle: if is_daily {
                    meta.desc_daily.to_string()
                } else {
                    meta.desc_per_block.to_string()
                },
                category: meta.category.label().to_string(),
                range_pill: format!(
                    "{range_label} | {}",
                    if is_daily { "DAILY" } else { "PER-BLOCK" }
                ),
                latest_text,
                delta_text,
                peak_text,
                low_text,
                values,
                start_label,
                end_label,
                tip_height,
                date_utc: chrono::Utc::now().format("%Y-%m-%d").to_string(),
            };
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

#[cfg(test)]
mod tests {
    use super::*;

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
            delta_text: Some(("+16.9%".into(), true)),
            peak_text: Some("5,602".into()),
            low_text: Some("2,364".into()),
            values: vec![2800.0, 3100.0, 4200.0, 5602.0, 3900.0, 3455.0],
            start_label: Some("2025-12-12".into()),
            end_label: Some("2026-12-11".into()),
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
}
