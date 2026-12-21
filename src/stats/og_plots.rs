//! Pure SVG plot renderers and ECharts-option extractors for dynamic OG cards.
//!
//! Translates built ECharts option JSON into shape-appropriate dark Observatory
//! SVG plots (sparklines, multi-series lines, vertical histograms, signed
//! retarget bars, ranked horizontal pool bars, HHI semicircular gauges, and 2D
//! scatter plots) so every chart slug renders real visual data without falling
//! back to a generic placeholder.

use super::charts::kpi::{self, Kpis};
use super::charts::registry::{ChartMeta, MiningChart, Shape, Source};
use super::og::{
    build_sparkline_paths, extract_sparkline_series, fmt_int_commas,
    fmt_metric_num, fmt_with_unit_compact, truncate_words, xml_escape,
    ChartCardData,
};

/// Curated 6-series editorial instrument palette (matches `AGENTS.md`).
pub const OG_SERIES_PALETTE: [&str; 6] = [
    "#f7931a", "#3b96c8", "#34b37a", "#e5b83b", "#d96363", "#9b6de0",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BadgeTone {
    Positive,
    Negative,
    Caution,
    Neutral,
}

#[derive(Clone, Debug)]
pub struct NamedSeries {
    pub name: String,
    pub color: String,
    pub values: Vec<f64>,
}

/// Index-aligned series for multi-line plots where leading or interior `None`
/// values (e.g. Difficulty Ribbon 128-day MA warm-up) must preserve exact x
/// coordinates rather than stretching across the full plot width.
#[derive(Clone, Debug)]
pub struct AlignedSeries {
    pub name: String,
    pub color: String,
    pub values: Vec<Option<f64>>,
}

#[derive(Clone, Debug)]
pub struct RankedBarItem {
    pub label: String,
    pub value: f64,
    pub display_value: String,
    pub color: String,
}

#[derive(Clone, Debug)]
pub enum ChartPlot {
    Sparkline {
        values: Vec<f64>,
        start_label: Option<String>,
        end_label: Option<String>,
    },
    MultiLine {
        series: Vec<AlignedSeries>,
        start_label: Option<String>,
        end_label: Option<String>,
    },
    VerticalBars {
        labels: Vec<String>,
        series: Vec<NamedSeries>,
        normalize_each_series: bool,
        target_label: Option<String>,
    },
    SignedBars {
        values: Vec<f64>,
        start_label: Option<String>,
        end_label: Option<String>,
    },
    HorizontalBars {
        items: Vec<RankedBarItem>,
    },
    Gauge {
        value: f64,
        max_value: f64,
        status_label: String,
        status_color: String,
        detail_note: String,
    },
    Scatter {
        points: Vec<(f64, f64)>,
        x_max: f64,
        y_unit: String,
        caption: String,
    },
    Empty {
        message: String,
    },
}

pub fn render_plot_svg(plot: &ChartPlot) -> String {
    match plot {
        ChartPlot::Sparkline {
            values,
            start_label,
            end_label,
        } => render_sparkline_plot(
            values,
            start_label.as_deref(),
            end_label.as_deref(),
        ),
        ChartPlot::MultiLine {
            series,
            start_label,
            end_label,
        } => render_multiline_plot(
            series,
            start_label.as_deref(),
            end_label.as_deref(),
        ),
        ChartPlot::VerticalBars {
            labels,
            series,
            normalize_each_series,
            target_label,
        } => render_vertical_bars_plot(
            labels,
            series,
            *normalize_each_series,
            target_label.as_deref(),
        ),
        ChartPlot::SignedBars {
            values,
            start_label,
            end_label,
        } => render_signed_bars_plot(
            values,
            start_label.as_deref(),
            end_label.as_deref(),
        ),
        ChartPlot::HorizontalBars { items } => {
            render_horizontal_bars_plot(items)
        }
        ChartPlot::Gauge {
            value,
            max_value,
            status_label,
            status_color,
            detail_note,
        } => render_gauge_plot(
            *value,
            *max_value,
            status_label,
            status_color,
            detail_note,
        ),
        ChartPlot::Scatter {
            points,
            x_max,
            y_unit,
            caption,
        } => render_scatter_plot(points, *x_max, y_unit, caption),
        ChartPlot::Empty { message } => render_empty_plot(message),
    }
}

fn render_sparkline_plot(
    values: &[f64],
    start_label: Option<&str>,
    end_label: Option<&str>,
) -> String {
    if let Some(sp) = build_sparkline_paths(values, 78.0, 286.0, 1044.0, 204.0)
    {
        let start_lbl = xml_escape(start_label.unwrap_or("Start"));
        let end_lbl = xml_escape(end_label.unwrap_or("Latest"));
        format!(
            r##"<rect x="64" y="268" width="1072" height="258" rx="14" fill="#091726" stroke="rgba(255,255,255,0.09)" stroke-width="1"/>
<line x1="78" y1="322" x2="1122" y2="322" stroke="rgba(255,255,255,0.07)" stroke-dasharray="4 6"/>
<line x1="78" y1="388" x2="1122" y2="388" stroke="rgba(255,255,255,0.07)" stroke-dasharray="4 6"/>
<line x1="78" y1="454" x2="1122" y2="454" stroke="rgba(255,255,255,0.07)" stroke-dasharray="4 6"/>
<path d="{area}" fill="url(#amberFill)"/>
<path d="{line}" fill="none" stroke="#f7931a" stroke-width="3.2" stroke-linejoin="round" stroke-linecap="round"/>
<circle cx="{px:.1}" cy="{py:.1}" r="5" fill="#3b96c8" stroke="#091726" stroke-width="2"/>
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
        render_empty_plot("Interactive Bitcoin chart from an archival node")
    }
}

fn render_multiline_plot(
    series: &[AlignedSeries],
    start_label: Option<&str>,
    end_label: Option<&str>,
) -> String {
    let valid: Vec<&AlignedSeries> = series
        .iter()
        .filter(|s| {
            s.values
                .iter()
                .filter(|v| v.is_some_and(f64::is_finite))
                .count()
                >= 2
        })
        .collect();
    if valid.is_empty() {
        return render_empty_plot(
            "Interactive Bitcoin chart from an archival node",
        );
    }

    let max_len = valid.iter().map(|s| s.values.len()).max().unwrap_or(0);
    if max_len < 2 {
        return render_empty_plot(
            "Interactive Bitcoin chart from an archival node",
        );
    }

    let mut min_v = f64::INFINITY;
    let mut max_v = f64::NEG_INFINITY;
    for s in &valid {
        for v in s.values.iter().flatten().copied().filter(|v| v.is_finite()) {
            if v < min_v {
                min_v = v;
            }
            if v > max_v {
                max_v = v;
            }
        }
    }
    if !min_v.is_finite() || !max_v.is_finite() {
        return render_empty_plot(
            "Interactive Bitcoin chart from an archival node",
        );
    }
    let span = (max_v - min_v).abs();
    let pad = if span < 1e-12 { 1.0 } else { span * 0.08 };
    let lo = min_v - pad;
    let hi = max_v + pad;
    let denom = (hi - lo).max(1e-12);

    let x0 = 78.0;
    let y0 = 314.0;
    let w = 1044.0;
    let h = 176.0;

    // Sample shared x indices so every series aligns on the exact same timeline.
    let sample_indices: Vec<usize> = if max_len <= 160 {
        (0..max_len).collect()
    } else {
        let last = max_len - 1;
        let step = last as f64 / 159.0;
        let mut idxs: Vec<usize> = (0..160)
            .map(|i| (((i as f64) * step).round() as usize).min(last))
            .collect();
        idxs.sort_unstable();
        idxs.dedup();
        idxs
    };
    let last_slot = (max_len - 1) as f64;

    let mut legend_svg = String::new();
    let mut lx_cur = 82.0;
    let mut lines_svg = String::new();

    for (idx, s) in valid.iter().enumerate() {
        let color = xml_escape(&s.color);
        let mut path = String::with_capacity(sample_indices.len() * 16);
        let mut in_segment = false;
        let mut last_pt: Option<(f64, f64)> = None;
        for &si in &sample_indices {
            if let Some(v) = s
                .values
                .get(si)
                .copied()
                .flatten()
                .filter(|v| v.is_finite())
            {
                let px = x0 + (si as f64 / last_slot) * w;
                let py = y0 + h - ((v - lo) / denom) * h;
                if !in_segment {
                    if !path.is_empty() {
                        path.push(' ');
                    }
                    path.push_str(&format!("M {px:.1} {py:.1}"));
                    in_segment = true;
                } else {
                    path.push_str(&format!(" L {px:.1} {py:.1}"));
                }
                last_pt = Some((px, py));
            } else {
                in_segment = false;
            }
        }
        if !path.is_empty() {
            let stroke_w = if idx == 0 { "3.0" } else { "2.2" };
            let opacity = if idx == 0 { "1.0" } else { "0.86" };
            lines_svg.push_str(&format!(
                r##"<path d="{path}" fill="none" stroke="{color}" stroke-width="{stroke_w}" stroke-opacity="{opacity}" stroke-linejoin="round" stroke-linecap="round"/>"##,
            ));
            if let Some((last_x, last_y)) = last_pt {
                lines_svg.push_str(&format!(
                    r##"<circle cx="{last_x:.1}" cy="{last_y:.1}" r="4.5" fill="{color}" stroke="#091726" stroke-width="1.5"/>"##
                ));
            }
        }

        let lbl = truncate_words(&s.name, 22);
        let approx_w = (lbl.chars().count() as f64 * 8.2) + 34.0;
        if lx_cur + approx_w <= 1122.0 {
            let escaped = xml_escape(&lbl);
            legend_svg.push_str(&format!(
                r##"<circle cx="{:.1}" cy="292" r="4.5" fill="{color}"/>
<text x="{:.1}" y="297" fill="rgba(255,255,255,0.84)" font-size="14" font-family="Questrial">{escaped}</text>"##,
                lx_cur + 4.5,
                lx_cur + 15.0
            ));
            lx_cur += approx_w;
        }
    }

    let start_lbl = xml_escape(start_label.unwrap_or("Start"));
    let end_lbl = xml_escape(end_label.unwrap_or("Latest"));

    format!(
        r##"<rect x="64" y="268" width="1072" height="258" rx="14" fill="#091726" stroke="rgba(255,255,255,0.09)" stroke-width="1"/>
{legend_svg}
<line x1="78" y1="340" x2="1122" y2="340" stroke="rgba(255,255,255,0.07)" stroke-dasharray="4 6"/>
<line x1="78" y1="402" x2="1122" y2="402" stroke="rgba(255,255,255,0.07)" stroke-dasharray="4 6"/>
<line x1="78" y1="464" x2="1122" y2="464" stroke="rgba(255,255,255,0.07)" stroke-dasharray="4 6"/>
{lines_svg}
<text x="78" y="514" fill="rgba(255,255,255,0.62)" font-size="13" font-family="Questrial">{start_lbl}</text>
<text x="1122" y="514" fill="rgba(255,255,255,0.78)" font-size="13" font-family="Questrial" text-anchor="end">{end_lbl}</text>"##
    )
}

fn render_vertical_bars_plot(
    labels: &[String],
    series: &[NamedSeries],
    normalize_each_series: bool,
    target_label: Option<&str>,
) -> String {
    let n_cats = labels.len();
    if n_cats == 0 || series.is_empty() {
        return render_empty_plot(
            "Interactive Bitcoin chart from an archival node",
        );
    }

    let has_legend = series.len() > 1;
    let x0 = 80.0;
    let w = 1040.0;
    let y_top = if has_legend { 318.0 } else { 290.0 };
    let y_bot = 488.0;
    let h = y_bot - y_top;

    let mut legend_svg = String::new();
    if has_legend {
        let mut lx_cur = 82.0;
        for s in series {
            let lbl = truncate_words(&s.name, 20);
            let approx_w = (lbl.chars().count() as f64 * 8.0) + 30.0;
            if lx_cur + approx_w <= 1122.0 {
                let escaped = xml_escape(&lbl);
                let color = xml_escape(&s.color);
                legend_svg.push_str(&format!(
                    r##"<rect x="{lx_cur:.1}" y="286" width="10" height="10" rx="2.5" fill="{color}"/>
<text x="{:.1}" y="296" fill="rgba(255,255,255,0.84)" font-size="13" font-family="Questrial">{escaped}</text>"##,
                    lx_cur + 15.0
                ));
                lx_cur += approx_w;
            }
        }
    }

    let global_max = series
        .iter()
        .flat_map(|s| s.values.iter().copied())
        .filter(|v| v.is_finite())
        .fold(0.0f64, f64::max)
        .max(1e-9);
    let series_maxes: Vec<f64> = series
        .iter()
        .map(|s| {
            s.values
                .iter()
                .copied()
                .filter(|v| v.is_finite())
                .fold(0.0f64, f64::max)
                .max(1e-9)
        })
        .collect();

    let group_w = w / n_cats as f64;
    let pad_ratio = if n_cats > 30 { 0.16 } else { 0.24 };
    let inner_w = (group_w * (1.0 - pad_ratio)).max(2.0);
    let s_count = series.len() as f64;
    let sub_gap = if series.len() > 1 { 3.0 } else { 0.0 };
    let bar_w =
        ((inner_w - sub_gap * (s_count - 1.0)) / s_count).clamp(2.0, 52.0);
    let total_bars_w = bar_w * s_count + sub_gap * (s_count - 1.0);

    let mut bars_svg = String::new();
    let mut target_svg = String::new();

    for (ci, cat_label) in labels.iter().enumerate() {
        let gx = x0 + ci as f64 * group_w + (group_w - total_bars_w) / 2.0;
        let center_x = x0 + (ci as f64 + 0.5) * group_w;

        if target_label.is_some_and(|t| t == cat_label) {
            target_svg = format!(
                r##"<line x1="{center_x:.1}" y1="{y_top:.1}" x2="{center_x:.1}" y2="{y_bot:.1}" stroke="#e5b83b" stroke-width="1.8" stroke-dasharray="5 4"/>
<text x="{:.1}" y="{:.1}" fill="#e5b83b" font-size="12" font-family="Questrial">Target 10m</text>"##,
                center_x + 7.0,
                y_top + 14.0
            );
        }

        for (si, s) in series.iter().enumerate() {
            let v = s
                .values
                .get(ci)
                .copied()
                .filter(|v| v.is_finite())
                .unwrap_or(0.0)
                .max(0.0);
            let denom = if normalize_each_series {
                series_maxes[si]
            } else {
                global_max
            };
            let bh = if v > 0.0 {
                ((v / denom) * h).max(3.0)
            } else {
                0.0
            };
            if bh > 0.0 {
                let bx = gx + si as f64 * (bar_w + sub_gap);
                let by = y_bot - bh;
                let rx = if bar_w >= 8.0 { "3" } else { "1" };
                let color = xml_escape(&s.color);
                bars_svg.push_str(&format!(
                    r##"<rect x="{bx:.1}" y="{by:.1}" width="{bar_w:.1}" height="{bh:.1}" rx="{rx}" fill="{color}"/>"##,
                ));
            }
        }
    }

    let mut ticks_svg = String::new();
    let step = if n_cats <= 12 {
        1
    } else {
        ((n_cats - 1) as f64 / 6.0).ceil().max(1.0) as usize
    };
    let mut shown_indices: Vec<usize> = (0..n_cats).step_by(step).collect();
    if shown_indices.last().copied() != Some(n_cats - 1) {
        if let Some(&prev) = shown_indices.last() {
            if n_cats - 1 - prev >= (step / 2).max(1) {
                shown_indices.push(n_cats - 1);
            }
        }
    }
    let max_lbl_chars = if n_cats <= 5 { 20 } else { 10 };
    for idx in shown_indices {
        let cx = x0 + (idx as f64 + 0.5) * group_w;
        let lbl = xml_escape(&truncate_words(&labels[idx], max_lbl_chars));
        ticks_svg.push_str(&format!(
            r##"<text x="{cx:.1}" y="512" fill="rgba(255,255,255,0.72)" font-size="13" font-family="Questrial" text-anchor="middle">{lbl}</text>"##
        ));
    }

    format!(
        r##"<rect x="64" y="268" width="1072" height="258" rx="14" fill="#091726" stroke="rgba(255,255,255,0.09)" stroke-width="1"/>
{legend_svg}
<line x1="80" y1="{:.1}" x2="1120" y2="{:.1}" stroke="rgba(255,255,255,0.07)" stroke-dasharray="4 6"/>
<line x1="80" y1="{:.1}" x2="1120" y2="{:.1}" stroke="rgba(255,255,255,0.07)" stroke-dasharray="4 6"/>
<line x1="80" y1="{y_bot:.1}" x2="1120" y2="{y_bot:.1}" stroke="rgba(255,255,255,0.16)" stroke-width="1"/>
{bars_svg}
{target_svg}
{ticks_svg}"##,
        y_top + h * 0.25,
        y_top + h * 0.25,
        y_top + h * 0.62,
        y_top + h * 0.62,
    )
}

fn render_signed_bars_plot(
    values: &[f64],
    start_label: Option<&str>,
    end_label: Option<&str>,
) -> String {
    let finite: Vec<f64> =
        values.iter().copied().filter(|v| v.is_finite()).collect();
    if finite.is_empty() {
        return render_empty_plot(
            "No difficulty retarget recorded in this range",
        );
    }

    let x0 = 80.0;
    let w = 1040.0;
    let y_top = 316.0;
    let y_bot = 488.0;
    let h = y_bot - y_top;

    let max_pos = finite.iter().copied().fold(0.0f64, f64::max);
    let min_neg = finite.iter().copied().fold(0.0f64, f64::min);
    let abs_max = max_pos.max(min_neg.abs()).max(1.0);
    let pos_span = max_pos.max(abs_max * 0.2);
    let neg_span = min_neg.abs().max(abs_max * 0.2);
    let total_span = (pos_span + neg_span).max(1e-9);
    let zero_y = y_top + (pos_span / total_span) * h;

    let n = finite.len();
    let slot_w = w / n as f64;
    let bar_w = (slot_w * 0.72).clamp(1.0, 28.0).min(slot_w);
    let rx = if bar_w >= 6.0 { "3" } else { "1" };

    let mut bars_svg = String::new();
    for (i, &v) in finite.iter().enumerate() {
        let bx = x0 + i as f64 * slot_w + (slot_w - bar_w) / 2.0;
        let bh = ((v.abs() / total_span) * h).max(3.0);
        if v >= 0.0 {
            let by = (zero_y - bh).max(y_top);
            bars_svg.push_str(&format!(
                r##"<rect x="{bx:.1}" y="{by:.1}" width="{bar_w:.1}" height="{:.1}" rx="{rx}" fill="#34b37a"/>"##,
                zero_y - by
            ));
        } else {
            let capped_h = bh.min(y_bot - zero_y);
            bars_svg.push_str(&format!(
                r##"<rect x="{bx:.1}" y="{zero_y:.1}" width="{bar_w:.1}" height="{capped_h:.1}" rx="{rx}" fill="#d96363"/>"##
            ));
        }
    }

    let start_lbl = xml_escape(start_label.unwrap_or("Start"));
    let end_lbl = xml_escape(end_label.unwrap_or("Latest"));

    format!(
        r##"<rect x="64" y="268" width="1072" height="258" rx="14" fill="#091726" stroke="rgba(255,255,255,0.09)" stroke-width="1"/>
<rect x="82" y="286" width="10" height="10" rx="2.5" fill="#34b37a"/>
<text x="98" y="296" fill="rgba(255,255,255,0.85)" font-size="13" font-family="Questrial">Harder (+%)</text>
<rect x="192" y="286" width="10" height="10" rx="2.5" fill="#d96363"/>
<text x="208" y="296" fill="rgba(255,255,255,0.85)" font-size="13" font-family="Questrial">Easier (-%)</text>
<line x1="80" y1="{zero_y:.1}" x2="1120" y2="{zero_y:.1}" stroke="rgba(255,255,255,0.28)" stroke-width="1.2"/>
{bars_svg}
<text x="80" y="514" fill="rgba(255,255,255,0.62)" font-size="13" font-family="Questrial">{start_lbl}</text>
<text x="1120" y="514" fill="rgba(255,255,255,0.78)" font-size="13" font-family="Questrial" text-anchor="end">{end_lbl}</text>"##
    )
}

fn render_horizontal_bars_plot(items: &[RankedBarItem]) -> String {
    if items.is_empty() {
        return render_empty_plot(
            "Interactive Bitcoin chart from an archival node",
        );
    }

    let max_val = items
        .iter()
        .map(|it| it.value)
        .filter(|v| v.is_finite())
        .fold(0.0f64, f64::max)
        .max(1e-9);
    let shown = items.len().min(7);
    let top_y = 286.0;
    let avail_h = 224.0;
    let pitch = avail_h / shown.max(1) as f64;
    let bar_h = (pitch * 0.50).clamp(12.0, 20.0);
    let bar_x = 296.0;
    let track_w = 650.0;

    let mut rows_svg = String::new();
    for (i, item) in items.iter().take(shown).enumerate() {
        let cy = top_y + (i as f64 + 0.5) * pitch;
        let by = cy - bar_h / 2.0;
        let ty = cy + 5.5;
        let safe_val = if item.value.is_finite() {
            item.value.max(0.0)
        } else {
            0.0
        };
        let fill_w = ((safe_val / max_val) * track_w).clamp(6.0, track_w);
        let lbl = xml_escape(&truncate_words(&item.label, 22));
        let val = xml_escape(&item.display_value);
        let color = xml_escape(&item.color);
        rows_svg.push_str(&format!(
            r##"<text x="84" y="{ty:.1}" fill="rgba(255,255,255,0.90)" font-size="16" font-family="Questrial">{lbl}</text>
<rect x="{bar_x:.1}" y="{by:.1}" width="{track_w:.1}" height="{bar_h:.1}" rx="6" fill="rgba(255,255,255,0.06)"/>
<rect x="{bar_x:.1}" y="{by:.1}" width="{fill_w:.1}" height="{bar_h:.1}" rx="6" fill="{color}"/>
<text x="1116" y="{ty:.1}" fill="#ffffff" font-size="16" font-family="Questrial" text-anchor="end">{val}</text>"##,
        ));
    }

    format!(
        r##"<rect x="64" y="268" width="1072" height="258" rx="14" fill="#091726" stroke="rgba(255,255,255,0.09)" stroke-width="1"/>
{rows_svg}"##
    )
}

fn render_gauge_plot(
    value: f64,
    max_value: f64,
    status_label: &str,
    status_color: &str,
    detail_note: &str,
) -> String {
    let cx = 600.0;
    let cy = 468.0;
    let r = 152.0;
    let max_v = if max_value.is_finite() {
        max_value.max(1.0)
    } else {
        5000.0
    };
    let safe_v = if value.is_finite() { value } else { 0.0 };
    let frac = (safe_v / max_v).clamp(0.0, 1.0);
    let color_esc = xml_escape(status_color);

    let pt = |t: f64| -> (f64, f64) {
        let angle = std::f64::consts::PI * (1.0 - t.clamp(0.0, 1.0));
        (cx + r * angle.cos(), cy - r * angle.sin())
    };
    let arc = |t0: f64, t1: f64| -> String {
        let (x0, y0) = pt(t0);
        let (x1, y1) = pt(t1);
        format!("M {x0:.1} {y0:.1} A {r:.1} {r:.1} 0 0 1 {x1:.1} {y1:.1}")
    };

    let seg1 = arc(0.0, 0.20);
    let seg2 = arc(0.20, 0.36);
    let seg3 = arc(0.36, 1.0);
    let active = if frac > 0.005 {
        format!(
            r##"<path d="{}" fill="none" stroke="{color_esc}" stroke-width="22" stroke-linecap="round"/>"##,
            arc(0.0, frac)
        )
    } else {
        String::new()
    };
    let (mx, my) = pt(frac);
    let status_esc = xml_escape(status_label);
    let detail_esc = xml_escape(detail_note);

    format!(
        r##"<rect x="64" y="268" width="1072" height="258" rx="14" fill="#091726" stroke="rgba(255,255,255,0.09)" stroke-width="1"/>
<path d="{seg1}" fill="none" stroke="#34b37a" stroke-opacity="0.28" stroke-width="22" stroke-linecap="round"/>
<path d="{seg2}" fill="none" stroke="#e5b83b" stroke-opacity="0.28" stroke-width="22"/>
<path d="{seg3}" fill="none" stroke="#d96363" stroke-opacity="0.28" stroke-width="22" stroke-linecap="round"/>
{active}
<circle cx="{mx:.1}" cy="{my:.1}" r="14" fill="{color_esc}" fill-opacity="0.30"/>
<circle cx="{mx:.1}" cy="{my:.1}" r="7" fill="#ffffff" stroke="{color_esc}" stroke-width="3"/>
<text x="424" y="474" fill="rgba(255,255,255,0.60)" font-size="14" font-family="Questrial" text-anchor="end">0</text>
<text x="454" y="362" fill="#7ed4ab" font-size="13" font-family="Questrial" text-anchor="end">1,000</text>
<text x="530" y="302" fill="#edc474" font-size="13" font-family="Questrial" text-anchor="end">1,800</text>
<text x="776" y="474" fill="rgba(255,255,255,0.60)" font-size="14" font-family="Questrial">5,000+</text>
<text x="600" y="424" fill="{color_esc}" font-size="28" font-family="Questrial" text-anchor="middle">{status_esc}</text>
<text x="600" y="456" fill="rgba(255,255,255,0.78)" font-size="15" font-family="Questrial" text-anchor="middle">{detail_esc}</text>
<text x="600" y="508" fill="rgba(255,255,255,0.55)" font-size="13" font-family="Questrial" text-anchor="middle">&lt; 1,000 Competitive   |   1,000 - 1,800 Moderate   |   &gt; 1,800 Concentrated</text>"##
    )
}

fn render_scatter_plot(
    points: &[(f64, f64)],
    x_max: f64,
    y_unit: &str,
    caption: &str,
) -> String {
    let finite: Vec<(f64, f64)> = points
        .iter()
        .copied()
        .filter(|(x, y)| x.is_finite() && y.is_finite())
        .collect();
    if finite.is_empty() {
        return render_empty_plot(
            "Interactive Bitcoin chart from an archival node",
        );
    }

    let x0 = 132.0;
    let x1 = 1114.0;
    let y_top = 290.0;
    let y_bot = 480.0;
    let w = x1 - x0;
    let h = y_bot - y_top;

    let xmax = if x_max.is_finite() {
        x_max.max(1.0)
    } else {
        100.0
    };
    let ymax = finite
        .iter()
        .map(|(_, y)| *y)
        .fold(0.0f64, f64::max)
        .max(1.0);

    let sampled: Vec<(f64, f64)> = if finite.len() <= 240 {
        finite
    } else {
        let mut out = Vec::with_capacity(240);
        let step = (finite.len() - 1) as f64 / 231.0;
        for i in 0..232 {
            let idx = ((i as f64) * step).round() as usize;
            out.push(finite[idx.min(finite.len() - 1)]);
        }
        let mut by_y = finite;
        by_y.sort_by(|a, b| {
            b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal)
        });
        out.extend(by_y.into_iter().take(8));
        out
    };

    let mut dots_svg = String::with_capacity(sampled.len() * 64);
    for (x, y) in sampled {
        let px = x0 + (x / xmax).clamp(0.0, 1.0) * w;
        let py = y_bot - (y / ymax).clamp(0.0, 1.0) * h;
        dots_svg.push_str(&format!(
            r##"<circle cx="{px:.1}" cy="{py:.1}" r="3.8" fill="#f7931a" fill-opacity="0.65"/>"##
        ));
    }

    let y_top_lbl = xml_escape(&format!("{} {y_unit}", fmt_metric_num(ymax)));
    let y_mid_lbl =
        xml_escape(&format!("{} {y_unit}", fmt_metric_num(ymax * 0.5)));
    let cap_esc = xml_escape(caption);

    format!(
        r##"<rect x="64" y="268" width="1072" height="258" rx="14" fill="#091726" stroke="rgba(255,255,255,0.09)" stroke-width="1"/>
<line x1="{x0:.0}" y1="{y_top:.0}" x2="{x1:.0}" y2="{y_top:.0}" stroke="rgba(255,255,255,0.07)" stroke-dasharray="4 6"/>
<line x1="{x0:.0}" y1="385" x2="{x1:.0}" y2="385" stroke="rgba(255,255,255,0.07)" stroke-dasharray="4 6"/>
<line x1="{x0:.0}" y1="{y_bot:.0}" x2="{x1:.0}" y2="{y_bot:.0}" stroke="rgba(255,255,255,0.16)" stroke-width="1"/>
<line x1="{:.1}" y1="{y_top:.0}" x2="{:.1}" y2="{y_bot:.0}" stroke="rgba(255,255,255,0.07)" stroke-dasharray="4 6"/>
{dots_svg}
<text x="122" y="295" fill="rgba(255,255,255,0.65)" font-size="12" font-family="Questrial" text-anchor="end">{y_top_lbl}</text>
<text x="122" y="390" fill="rgba(255,255,255,0.58)" font-size="12" font-family="Questrial" text-anchor="end">{y_mid_lbl}</text>
<text x="122" y="484" fill="rgba(255,255,255,0.58)" font-size="12" font-family="Questrial" text-anchor="end">0</text>
<text x="{x0:.0}" y="512" fill="rgba(255,255,255,0.62)" font-size="13" font-family="Questrial">0%</text>
<text x="{:.1}" y="512" fill="rgba(255,255,255,0.68)" font-size="13" font-family="Questrial" text-anchor="middle">{cap_esc}</text>
<text x="{x1:.0}" y="512" fill="rgba(255,255,255,0.75)" font-size="13" font-family="Questrial" text-anchor="end">100%</text>"##,
        x0 + w * 0.5,
        x0 + w * 0.5,
        x0 + w * 0.5,
    )
}

fn render_empty_plot(message: &str) -> String {
    let msg = xml_escape(message);
    format!(
        r##"<rect x="64" y="268" width="1072" height="258" rx="14" fill="#091726" stroke="rgba(255,255,255,0.09)" stroke-width="1"/>
<line x1="96" y1="354" x2="1104" y2="354" stroke="rgba(255,255,255,0.05)" stroke-dasharray="4 6"/>
<line x1="96" y1="438" x2="1104" y2="438" stroke="rgba(255,255,255,0.05)" stroke-dasharray="4 6"/>
<text x="600" y="404" fill="rgba(255,255,255,0.78)" font-size="22" font-family="Questrial" text-anchor="middle">{msg}</text>"##
    )
}

fn extract_point_y(pt: &serde_json::Value) -> Option<f64> {
    let v = match pt {
        serde_json::Value::Number(n) => n.as_f64(),
        serde_json::Value::Array(a) => a.get(1).and_then(|v| v.as_f64()),
        serde_json::Value::Object(m) => m.get("value").and_then(|v| v.as_f64()),
        _ => None,
    };
    v.filter(|f| f.is_finite())
}

fn extract_time_axis_bounds(
    opt: &serde_json::Value,
    series: &[serde_json::Value],
) -> (Option<String>, Option<String>) {
    if let Some(cats) = opt
        .get("xAxis")
        .and_then(|x| x.get("data"))
        .and_then(|d| d.as_array())
    {
        let first = cats.first().and_then(|v| v.as_str()).map(str::to_string);
        let last = cats.last().and_then(|v| v.as_str()).map(str::to_string);
        if first.is_some() || last.is_some() {
            return (first, last);
        }
    }
    let ts_to_date = |pt: &serde_json::Value| -> Option<String> {
        let ms = pt.as_array()?.first()?.as_f64()? as i64;
        if ms < 1_230_768_000_000 {
            return None;
        }
        chrono::DateTime::from_timestamp_millis(ms)
            .map(|d| d.format("%Y-%m-%d").to_string())
    };
    if let Some(arr) = series
        .first()
        .and_then(|s| s.get("data"))
        .and_then(|d| d.as_array())
    {
        return (
            arr.first().and_then(ts_to_date),
            arr.last().and_then(ts_to_date),
        );
    }
    (None, None)
}

fn is_overlay_or_ma_series(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.contains(" ma")
        || lower.ends_with("ma")
        || lower.contains("average")
        || lower.contains("target")
        || lower.contains("threshold")
        || lower.contains("limit")
}

/// Assemble a complete [`ChartCardData`] (hero KPIs, badge, chips, and bespoke
/// plot geometry) from a chart's metadata and built ECharts option JSON.
pub(crate) fn build_chart_card_data(
    meta: &'static ChartMeta,
    opt: Option<&serde_json::Value>,
    is_daily: bool,
    range_label: &'static str,
    tip_height: Option<u64>,
    date_utc: String,
) -> ChartCardData {
    let subtitle = if is_daily && meta.has_daily() {
        meta.desc_daily.to_string()
    } else {
        meta.desc_per_block.to_string()
    };

    let range_pill = match meta.shape {
        Shape::Donut => format!("{range_label} | POOLS"),
        Shape::Gauge => format!("{range_label} | HHI"),
        Shape::Histogram => format!("{range_label} | DISTRIBUTION"),
        Shape::Bar if meta.slug == "halving-era" => {
            format!("{range_label} | ERAS")
        }
        Shape::Bar if meta.slug == "weekday" => {
            format!("{range_label} | WEEKLY")
        }
        _ => format!(
            "{range_label} | {}",
            if is_daily { "DAILY" } else { "PER-BLOCK" }
        ),
    };

    let empty_card = |msg: &str| ChartCardData {
        slug: meta.slug.to_string(),
        title: meta.title.to_string(),
        subtitle: subtitle.clone(),
        category: meta.category.label().to_string(),
        range_pill: range_pill.clone(),
        latest_text: String::new(),
        badge: None,
        chips: Vec::new(),
        plot: ChartPlot::Empty {
            message: msg.to_string(),
        },
        tip_height,
        date_utc: date_utc.clone(),
    };

    let Some(opt) = opt else {
        return empty_card("Interactive Bitcoin chart from an archival node");
    };
    let Some(series) = opt.get("series").and_then(|s| s.as_array()) else {
        return empty_card("Interactive Bitcoin chart from an archival node");
    };
    if series.is_empty() {
        return empty_card("Interactive Bitcoin chart from an archival node");
    }

    // 1. Donut (`miner-dominance`) -> ranked horizontal percentage bars
    if matches!(meta.shape, Shape::Donut) {
        if let Some(data_arr) = series[0].get("data").and_then(|d| d.as_array())
        {
            let colors = opt.get("color").and_then(|c| c.as_array());
            let mut entries: Vec<(String, f64, String)> = Vec::new();
            for (idx, item) in data_arr.iter().enumerate() {
                let Some(name) = item.get("name").and_then(|n| n.as_str())
                else {
                    continue;
                };
                let Some(val) = item.get("value").and_then(|v| v.as_f64())
                else {
                    continue;
                };
                if val <= 0.0 || !val.is_finite() {
                    continue;
                }
                let color = colors
                    .and_then(|arr| arr.get(idx))
                    .and_then(|c| c.as_str())
                    .map(str::to_string)
                    .unwrap_or_else(|| {
                        OG_SERIES_PALETTE[idx % OG_SERIES_PALETTE.len()]
                            .to_string()
                    });
                entries.push((name.to_string(), val, color));
            }
            let total: f64 = entries.iter().map(|(_, v, _)| *v).sum();
            if total > 0.0 && !entries.is_empty() {
                let items: Vec<RankedBarItem> = entries
                    .iter()
                    .take(7)
                    .map(|(name, val, color)| {
                        let pct = val / total * 100.0;
                        RankedBarItem {
                            label: name.clone(),
                            value: pct,
                            display_value: format!("{pct:.1}%"),
                            color: color.clone(),
                        }
                    })
                    .collect();
                let top = &items[0];
                let has_other = entries.iter().any(|(n, _, _)| n == "Other");
                let named_pools = entries
                    .iter()
                    .filter(|(n, _, _)| n != "Unknown" && n != "Other")
                    .count();
                let pools_chip = if has_other {
                    format!("{}+", fmt_int_commas(named_pools as u64))
                } else {
                    fmt_int_commas(named_pools as u64)
                };
                return ChartCardData {
                    slug: meta.slug.to_string(),
                    title: meta.title.to_string(),
                    subtitle,
                    category: meta.category.label().to_string(),
                    range_pill,
                    latest_text: format!("{:.1}%", top.value),
                    badge: Some((top.label.clone(), BadgeTone::Neutral)),
                    chips: vec![
                        ("POOLS".into(), pools_chip),
                        ("BLOCKS".into(), fmt_metric_num(total)),
                    ],
                    plot: ChartPlot::HorizontalBars { items },
                    tip_height,
                    date_utc,
                };
            }
        }
        return empty_card("No pool attribution recorded in this range");
    }

    // 2. Gauge (`diversity`) -> semicircular HHI gauge
    if matches!(meta.shape, Shape::Gauge) {
        if let Some(pt) = series[0]
            .get("data")
            .and_then(|d| d.as_array())
            .and_then(|a| a.first())
        {
            if let Some(hhi) = pt.get("value").and_then(|v| v.as_f64()) {
                let status_label = pt
                    .get("name")
                    .and_then(|n| n.as_str())
                    .unwrap_or("Moderate")
                    .to_string();
                let (status_color, tone) = if hhi < 1000.0 {
                    ("#34b37a".to_string(), BadgeTone::Positive)
                } else if hhi < 1800.0 {
                    ("#e5b83b".to_string(), BadgeTone::Caution)
                } else {
                    ("#d96363".to_string(), BadgeTone::Negative)
                };
                let pool_line = series[0]
                    .get("detail")
                    .and_then(|d| d.get("formatter"))
                    .and_then(|f| f.as_str())
                    .and_then(|s| s.lines().nth(1))
                    .unwrap_or("Active mining pools")
                    .to_string();
                let pool_num = pool_line
                    .split_whitespace()
                    .next()
                    .unwrap_or("-")
                    .to_string();
                let tenths = (hhi.max(0.0) * 10.0).round() as u64;
                let hero = if tenths >= 10_000 {
                    format!("{}.{}", fmt_int_commas(tenths / 10), tenths % 10)
                } else {
                    format!("{}.{}", tenths / 10, tenths % 10)
                };
                return ChartCardData {
                    slug: meta.slug.to_string(),
                    title: meta.title.to_string(),
                    subtitle,
                    category: meta.category.label().to_string(),
                    range_pill,
                    latest_text: hero,
                    badge: Some((status_label.clone(), tone)),
                    chips: vec![
                        ("POOLS".into(), pool_num),
                        ("SCALE".into(), "0 - 10k HHI".into()),
                    ],
                    plot: ChartPlot::Gauge {
                        value: hhi,
                        max_value: 5000.0,
                        status_label,
                        status_color,
                        detail_note: format!("{pool_line} in window"),
                    },
                    tip_height,
                    date_utc,
                };
            }
        }
        return empty_card("No pool attribution recorded in this range");
    }

    // 3. Horizontal pool bar chart (`empty-by-pool`)
    if matches!(
        meta.source,
        super::charts::registry::Source::Mining(MiningChart::EmptyByPool)
    ) {
        let pools = opt
            .get("yAxis")
            .and_then(|y| y.get("data"))
            .and_then(|d| d.as_array());
        let counts = series[0].get("data").and_then(|d| d.as_array());
        if let (Some(pools), Some(counts)) = (pools, counts) {
            let mut items: Vec<RankedBarItem> = Vec::new();
            let mut total = 0u64;
            for (idx, (p, c)) in pools.iter().zip(counts.iter()).enumerate() {
                let Some(name) = p.as_str() else { continue };
                let Some(val) = c.as_f64() else { continue };
                if val <= 0.0 || !val.is_finite() {
                    continue;
                }
                let cnt = val.round() as u64;
                total += cnt;
                if items.len() < 7 {
                    let color = if name == "Unknown" {
                        "#64748b".to_string()
                    } else if idx == 0 {
                        "#f7931a".to_string()
                    } else {
                        OG_SERIES_PALETTE[idx % OG_SERIES_PALETTE.len()]
                            .to_string()
                    };
                    items.push(RankedBarItem {
                        label: name.to_string(),
                        value: val,
                        display_value: fmt_int_commas(cnt),
                        color,
                    });
                }
            }
            if !items.is_empty() {
                let top = &items[0];
                return ChartCardData {
                    slug: meta.slug.to_string(),
                    title: meta.title.to_string(),
                    subtitle,
                    category: meta.category.label().to_string(),
                    range_pill,
                    latest_text: top.display_value.clone(),
                    badge: Some((top.label.clone(), BadgeTone::Neutral)),
                    chips: vec![
                        ("TOTAL".into(), fmt_int_commas(total)),
                        ("POOLS".into(), fmt_int_commas(pools.len() as u64)),
                    ],
                    plot: ChartPlot::HorizontalBars { items },
                    tip_height,
                    date_utc,
                };
            }
        }
        return empty_card("No empty blocks recorded in this range");
    }

    // 4. Signed retarget bar chart (`diff-adjustment`)
    if matches!(meta.source, Source::DiffAdjustment) {
        let mut points: Vec<(Option<String>, f64)> = Vec::new();
        if let Some(cats) = opt
            .get("xAxis")
            .and_then(|x| x.get("data"))
            .and_then(|d| d.as_array())
        {
            let s0 = series
                .first()
                .and_then(|s| s.get("data"))
                .and_then(|d| d.as_array());
            let s1 = series
                .get(1)
                .and_then(|s| s.get("data"))
                .and_then(|d| d.as_array());
            for (i, cat) in cats.iter().enumerate() {
                let v0 = s0.and_then(|a| a.get(i)).and_then(extract_point_y);
                let v1 = s1.and_then(|a| a.get(i)).and_then(extract_point_y);
                if let Some(v) = v0.or(v1) {
                    points.push((cat.as_str().map(str::to_string), v));
                }
            }
        } else {
            let mut timed: Vec<(i64, f64)> = Vec::new();
            for s in series {
                if let Some(arr) = s.get("data").and_then(|d| d.as_array()) {
                    for pt in arr {
                        if let Some(a) = pt.as_array() {
                            if let (Some(ts), Some(v)) = (
                                a.first().and_then(|x| x.as_f64()),
                                a.get(1).and_then(|y| y.as_f64()),
                            ) {
                                timed.push((ts as i64, v));
                            }
                        }
                    }
                }
            }
            timed.sort_by_key(|(ts, _)| *ts);
            for (ts, v) in timed {
                let lbl = chrono::DateTime::from_timestamp_millis(ts)
                    .map(|d| d.format("%Y-%m-%d").to_string());
                points.push((lbl, v));
            }
        }
        if !points.is_empty() {
            let vals: Vec<f64> = points.iter().map(|(_, v)| *v).collect();
            let start_label = points.first().and_then(|(d, _)| d.clone());
            let end_label = points.last().and_then(|(d, _)| d.clone());
            let last = *vals.last().unwrap_or(&0.0);
            let max_rise =
                vals.iter().copied().fold(f64::NEG_INFINITY, f64::max);
            let max_drop = vals.iter().copied().fold(f64::INFINITY, f64::min);
            let badge = if last >= 0.0 {
                ("Harder".to_string(), BadgeTone::Positive)
            } else {
                ("Easier".to_string(), BadgeTone::Negative)
            };
            let mut chips = Vec::new();
            if max_rise.is_finite() {
                chips.push(("MAX RISE".into(), format!("{max_rise:+.2}%")));
            }
            if max_drop.is_finite() {
                chips.push(("MAX DROP".into(), format!("{max_drop:+.2}%")));
            }
            return ChartCardData {
                slug: meta.slug.to_string(),
                title: meta.title.to_string(),
                subtitle,
                category: meta.category.label().to_string(),
                range_pill,
                latest_text: format!("{last:+.2}%"),
                badge: Some(badge),
                chips,
                plot: ChartPlot::SignedBars {
                    values: vals,
                    start_label,
                    end_label,
                },
                tip_height,
                date_utc,
            };
        }
        return empty_card("No difficulty retarget recorded in this range");
    }

    // 5. Scatter (`fee-pressure`) -> true 2D scatter plot
    if matches!(meta.shape, Shape::Scatter) {
        if let Some(arr) = series[0].get("data").and_then(|d| d.as_array()) {
            let mut pts: Vec<(f64, f64)> = Vec::with_capacity(arr.len());
            for pt in arr {
                if let Some(a) = pt.as_array() {
                    if let (Some(x), Some(y)) = (
                        a.first().and_then(|v| v.as_f64()),
                        a.get(1).and_then(|v| v.as_f64()),
                    ) {
                        if x.is_finite() && y.is_finite() {
                            pts.push((x, y));
                        }
                    }
                }
            }
            if !pts.is_empty() {
                let mut ys: Vec<f64> = pts.iter().map(|(_, y)| *y).collect();
                ys.sort_by(|a, b| {
                    a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal)
                });
                let median_y = ys[ys.len() / 2];
                let min_y = ys[0];
                let max_y = *ys.last().unwrap_or(&median_y);
                return ChartCardData {
                    slug: meta.slug.to_string(),
                    title: meta.title.to_string(),
                    subtitle,
                    category: meta.category.label().to_string(),
                    range_pill,
                    latest_text: fmt_with_unit_compact(median_y, meta.unit),
                    badge: Some(("Median".into(), BadgeTone::Neutral)),
                    chips: vec![
                        (
                            "PEAK".into(),
                            fmt_with_unit_compact(max_y, meta.unit),
                        ),
                        ("LOW".into(), fmt_with_unit_compact(min_y, meta.unit)),
                    ],
                    plot: ChartPlot::Scatter {
                        points: pts,
                        x_max: 100.0,
                        y_unit: meta.unit.label().to_string(),
                        caption: "Weight Utilization (%) vs Median Fee Rate"
                            .to_string(),
                    },
                    tip_height,
                    date_utc,
                };
            }
        }
        return empty_card("Interactive Bitcoin chart from an archival node");
    }

    // 6. Vertical Histograms & Categorical Bars (`fullness-dist`, `time-dist`,
    //    `empty-blocks`, `weekday`, `halving-era`)
    if matches!(meta.shape, Shape::Histogram | Shape::Bar) {
        let labels: Vec<String> = opt
            .get("xAxis")
            .and_then(|x| x.get("data"))
            .and_then(|d| d.as_array())
            .map(|a| {
                a.iter()
                    .filter_map(|v| v.as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default();

        let mut bar_series: Vec<NamedSeries> = Vec::new();
        for (si, s) in series.iter().enumerate() {
            let Some(arr) = s.get("data").and_then(|d| d.as_array()) else {
                continue;
            };
            let vals: Vec<f64> = arr
                .iter()
                .map(|pt| extract_point_y(pt).unwrap_or(0.0))
                .collect();
            if vals.is_empty() {
                continue;
            }
            let name = s
                .get("name")
                .and_then(|n| n.as_str())
                .unwrap_or("Value")
                .to_string();
            let color = s
                .get("itemStyle")
                .and_then(|st| st.get("color"))
                .and_then(|c| c.as_str())
                .map(str::to_string)
                .unwrap_or_else(|| {
                    OG_SERIES_PALETTE[si % OG_SERIES_PALETTE.len()].to_string()
                });
            bar_series.push(NamedSeries {
                name,
                color,
                values: vals,
            });
        }

        if !labels.is_empty() && !bar_series.is_empty() {
            if meta.slug == "weekday" {
                let tx_vals = &bar_series[0].values;
                let (peak_i, peak_v) = tx_vals
                    .iter()
                    .copied()
                    .enumerate()
                    .max_by(|a, b| {
                        a.1.partial_cmp(&b.1)
                            .unwrap_or(std::cmp::Ordering::Equal)
                    })
                    .unwrap_or((0, 0.0));
                let (low_i, _) = tx_vals
                    .iter()
                    .copied()
                    .enumerate()
                    .min_by(|a, b| {
                        a.1.partial_cmp(&b.1)
                            .unwrap_or(std::cmp::Ordering::Equal)
                    })
                    .unwrap_or((0, 0.0));
                let peak_day =
                    labels.get(peak_i).cloned().unwrap_or_else(|| "Mon".into());
                let low_day =
                    labels.get(low_i).cloned().unwrap_or_else(|| "Sun".into());
                return ChartCardData {
                    slug: meta.slug.to_string(),
                    title: meta.title.to_string(),
                    subtitle,
                    category: meta.category.label().to_string(),
                    range_pill,
                    latest_text: format!("{} txs", fmt_metric_num(peak_v)),
                    badge: Some((
                        format!("Peak: {peak_day}"),
                        BadgeTone::Neutral,
                    )),
                    chips: vec![
                        ("BUSIEST".into(), peak_day),
                        ("QUIETEST".into(), low_day),
                    ],
                    plot: ChartPlot::VerticalBars {
                        labels,
                        series: bar_series,
                        normalize_each_series: true,
                        target_label: None,
                    },
                    tip_height,
                    date_utc,
                };
            }

            if meta.slug == "halving-era" {
                let n_eras = bar_series.len();
                let latest_era = bar_series
                    .last()
                    .map(|s| s.name.clone())
                    .unwrap_or_else(|| "Current Era".into());
                return ChartCardData {
                    slug: meta.slug.to_string(),
                    title: meta.title.to_string(),
                    subtitle,
                    category: meta.category.label().to_string(),
                    range_pill,
                    latest_text: format!("{n_eras} Halving Eras"),
                    badge: Some((latest_era, BadgeTone::Neutral)),
                    chips: vec![
                        ("ERAS".into(), n_eras.to_string()),
                        ("METRICS".into(), labels.len().to_string()),
                    ],
                    plot: ChartPlot::VerticalBars {
                        labels,
                        series: bar_series,
                        normalize_each_series: false,
                        target_label: None,
                    },
                    tip_height,
                    date_utc,
                };
            }

            let vals = &bar_series[0].values;
            let total: f64 = vals.iter().copied().sum();
            let (peak_i, peak_v) = vals
                .iter()
                .copied()
                .enumerate()
                .max_by(|a, b| {
                    a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal)
                })
                .unwrap_or((0, 0.0));
            let peak_lbl =
                labels.get(peak_i).cloned().unwrap_or_else(|| "-".into());

            if meta.slug == "empty-blocks" {
                return ChartCardData {
                    slug: meta.slug.to_string(),
                    title: meta.title.to_string(),
                    subtitle,
                    category: meta.category.label().to_string(),
                    range_pill,
                    latest_text: fmt_int_commas(total.round() as u64),
                    badge: Some(("Empty blocks".into(), BadgeTone::Neutral)),
                    chips: vec![
                        (
                            "PEAK MO".into(),
                            fmt_int_commas(peak_v.round() as u64),
                        ),
                        ("MONTHS".into(), fmt_int_commas(labels.len() as u64)),
                    ],
                    plot: ChartPlot::VerticalBars {
                        labels,
                        series: bar_series,
                        normalize_each_series: false,
                        target_label: None,
                    },
                    tip_height,
                    date_utc,
                };
            }

            let share_pct = if total > 0.0 {
                peak_v / total * 100.0
            } else {
                0.0
            };
            let badge_lbl = if meta.slug == "time-dist" {
                format!("{peak_lbl} min peak")
            } else {
                format!("{peak_lbl} full")
            };
            let target_label = if meta.slug == "time-dist" {
                Some("9-10".to_string())
            } else {
                None
            };
            return ChartCardData {
                slug: meta.slug.to_string(),
                title: meta.title.to_string(),
                subtitle,
                category: meta.category.label().to_string(),
                range_pill,
                latest_text: format!("{share_pct:.1}%"),
                badge: Some((badge_lbl, BadgeTone::Neutral)),
                chips: vec![
                    ("PEAK BIN".into(), fmt_metric_num(peak_v)),
                    ("BLOCKS".into(), fmt_metric_num(total)),
                ],
                plot: ChartPlot::VerticalBars {
                    labels,
                    series: bar_series,
                    normalize_each_series: false,
                    target_label,
                },
                tip_height,
                date_utc,
            };
        }
        return empty_card("Interactive Bitcoin chart from an archival node");
    }

    // 7. Multi-series non-stacked `Shape::Line` charts
    if matches!(meta.shape, Shape::Line) && series.len() >= 2 {
        let mut extracted: Vec<(String, Vec<Option<f64>>)> = Vec::new();
        for s in series {
            if s.get("stack").is_some() {
                continue;
            }
            let Some(arr) = s.get("data").and_then(|d| d.as_array()) else {
                continue;
            };
            let vals: Vec<Option<f64>> =
                arr.iter().map(extract_point_y).collect();
            let finite_count = vals.iter().filter(|v| v.is_some()).count();
            if finite_count < 2 {
                continue;
            }
            let name = s
                .get("name")
                .and_then(|n| n.as_str())
                .unwrap_or("Series")
                .to_string();
            extracted.push((name, vals));
        }

        let non_overlay_count = extracted
            .iter()
            .filter(|(n, _)| !is_overlay_or_ma_series(n))
            .count();
        let all_ma_ribbon = meta.slug == "diff-ribbon" && extracted.len() >= 2;

        if non_overlay_count >= 2 || all_ma_ribbon {
            let candidates: Vec<(String, Vec<Option<f64>>)> = if all_ma_ribbon {
                let n = extracted.len();
                let picks: Vec<usize> = if n <= 4 {
                    (0..n).collect()
                } else {
                    vec![0, n / 3, (2 * n) / 3, n - 1]
                };
                picks.into_iter().map(|i| extracted[i].clone()).collect()
            } else {
                extracted
                    .into_iter()
                    .filter(|(n, _)| !is_overlay_or_ma_series(n))
                    .collect()
            };

            let headline_idx = if let Some(mi) = candidates
                .iter()
                .position(|(n, _)| n.eq_ignore_ascii_case("median"))
            {
                mi
            } else if all_ma_ribbon {
                0
            } else {
                candidates
                    .iter()
                    .enumerate()
                    .max_by(|a, b| {
                        let la =
                            a.1 .1
                                .iter()
                                .rev()
                                .flatten()
                                .copied()
                                .next()
                                .unwrap_or(f64::NEG_INFINITY)
                                .abs();
                        let lb =
                            b.1 .1
                                .iter()
                                .rev()
                                .flatten()
                                .copied()
                                .next()
                                .unwrap_or(f64::NEG_INFINITY)
                                .abs();
                        la.partial_cmp(&lb).unwrap_or(std::cmp::Ordering::Equal)
                    })
                    .map(|(i, _)| i)
                    .unwrap_or(0)
            };

            let max_extra = if meta.slug == "fee-heatmap" { 4 } else { 3 };
            let mut ordered: Vec<(String, Vec<Option<f64>>)> =
                Vec::with_capacity(max_extra + 1);
            ordered.push(candidates[headline_idx].clone());
            let mut rest: Vec<(String, Vec<Option<f64>>)> = candidates
                .into_iter()
                .enumerate()
                .filter(|(i, _)| *i != headline_idx)
                .map(|(_, x)| x)
                .collect();
            if !all_ma_ribbon && meta.slug != "fee-heatmap" {
                rest.sort_by(|a, b| {
                    let sa: f64 = a.1.iter().flatten().map(|v| v.abs()).sum();
                    let sb: f64 = b.1.iter().flatten().map(|v| v.abs()).sum();
                    sb.partial_cmp(&sa).unwrap_or(std::cmp::Ordering::Equal)
                });
            }
            ordered.extend(rest.into_iter().take(max_extra));

            let headline_name = ordered[0].0.clone();
            let headline_vals = &ordered[0].1;
            let last = headline_vals
                .iter()
                .rev()
                .flatten()
                .copied()
                .next()
                .unwrap_or(0.0);
            let peak = headline_vals
                .iter()
                .flatten()
                .copied()
                .fold(f64::NEG_INFINITY, f64::max);
            let low = headline_vals
                .iter()
                .flatten()
                .copied()
                .fold(f64::INFINITY, f64::min);

            let multi: Vec<AlignedSeries> = ordered
                .into_iter()
                .enumerate()
                .map(|(i, (name, values))| AlignedSeries {
                    name,
                    color: OG_SERIES_PALETTE[i % OG_SERIES_PALETTE.len()]
                        .to_string(),
                    values,
                })
                .collect();

            let (start_label, end_label) =
                extract_time_axis_bounds(opt, series);

            return ChartCardData {
                slug: meta.slug.to_string(),
                title: meta.title.to_string(),
                subtitle,
                category: meta.category.label().to_string(),
                range_pill,
                latest_text: fmt_with_unit_compact(last, meta.unit),
                badge: Some((headline_name, BadgeTone::Neutral)),
                chips: vec![
                    ("PEAK".into(), fmt_with_unit_compact(peak, meta.unit)),
                    ("LOW".into(), fmt_with_unit_compact(low, meta.unit)),
                ],
                plot: ChartPlot::MultiLine {
                    series: multi,
                    start_label,
                    end_label,
                },
                tip_height,
                date_utc,
            };
        }
    }

    // 8. Standard single-series & stacked time-series -> Sparkline
    let (values, start_label, end_label, dominant_band) =
        extract_sparkline_series(opt, meta.shape);

    if values.len() < 2 {
        return empty_card("Interactive Bitcoin chart from an archival node");
    }

    let json_str = serde_json::to_string(opt).unwrap_or_default();
    let kpis = if meta.is_cumulative_stock() {
        kpi::compute_stock_windowed(&json_str, meta.shape, meta.unit, None)
    } else {
        kpi::compute_windowed(
            &json_str,
            meta.shape,
            meta.unit,
            meta.plots_interval_totals(is_daily),
            None,
        )
    };

    let (latest_text, badge, chips) = match kpis {
        Kpis::Series {
            first,
            last,
            peak,
            low,
            ..
        } => {
            let latest_s = fmt_with_unit_compact(last, meta.unit);
            let delta = if meta.reports_change()
                && first.abs() > 1e-12
                && (last / first).abs() < 10_000.0
            {
                let pct = (last - first) / first.abs() * 100.0;
                Some((
                    format!("{pct:+.1}%"),
                    if pct >= 0.0 {
                        BadgeTone::Positive
                    } else {
                        BadgeTone::Negative
                    },
                ))
            } else {
                None
            };
            (
                latest_s,
                delta,
                vec![
                    ("PEAK".into(), fmt_with_unit_compact(peak.y, meta.unit)),
                    ("LOW".into(), fmt_with_unit_compact(low.y, meta.unit)),
                ],
            )
        }
        Kpis::Bands {
            total_latest,
            dominant,
            dominant_share_pct,
            ..
        } => {
            let is_pct = matches!(meta.shape, Shape::StackedPercent);
            let hero = if is_pct {
                fmt_with_unit_compact(dominant_share_pct, meta.unit)
            } else {
                fmt_with_unit_compact(total_latest, meta.unit)
            };
            let band_badge = if is_pct {
                let name = dominant_band.unwrap_or(dominant);
                Some((name, BadgeTone::Neutral))
            } else {
                None
            };
            let mut c = Vec::new();
            if let Some(pk) = values.iter().copied().reduce(f64::max) {
                c.push(("PEAK".into(), fmt_with_unit_compact(pk, meta.unit)));
            }
            if let Some(lw) = values.iter().copied().reduce(f64::min) {
                c.push(("LOW".into(), fmt_with_unit_compact(lw, meta.unit)));
            }
            (hero, band_badge, c)
        }
        _ => {
            let last = *values.last().unwrap_or(&0.0);
            let mut c = Vec::new();
            if let Some(pk) = values.iter().copied().reduce(f64::max) {
                c.push(("PEAK".into(), fmt_with_unit_compact(pk, meta.unit)));
            }
            if let Some(lw) = values.iter().copied().reduce(f64::min) {
                c.push(("LOW".into(), fmt_with_unit_compact(lw, meta.unit)));
            }
            (fmt_with_unit_compact(last, meta.unit), None, c)
        }
    };

    ChartCardData {
        slug: meta.slug.to_string(),
        title: meta.title.to_string(),
        subtitle,
        category: meta.category.label().to_string(),
        range_pill,
        latest_text,
        badge,
        chips,
        plot: ChartPlot::Sparkline {
            values,
            start_label,
            end_label,
        },
        tip_height,
        date_utc,
    }
}
