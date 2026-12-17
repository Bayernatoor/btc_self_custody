//! Adoption chart builders: SegWit adoption %, Taproot outputs, witness version
//! comparison and share, output type breakdown (legacy vs witness vs Taproot),
//! and Taproot spend types (key-path vs script-path).

use super::*;
use serde_json::json;
use std::fmt::Write;

const SEGWIT_V0_COLOR: &str = "#3b96c8"; // Cerulean for SegWit v0
const SEGWIT_V1_COLOR: &str = "#34b37a"; // Viridian for Taproot v1

/// SegWit adoption % chart (per-block).
pub fn segwit_adoption_chart(blocks: &[BlockSummary]) -> serde_json::Value {
    if blocks.is_empty() {
        return no_data_chart("SegWit Adoption %");
    }

    // A block whose only transaction is the coinbase has no non-coinbase
    // transactions to take a share of, so there is no reading rather than a
    // reading of zero. Returned 0.0 until 2026-09-21, which put "0% of this
    // block used a witness" on the axis for all 89,929 coinbase-only blocks
    // and dragged the smoothed line down with them. The daily arm below has
    // always gapped these; this is the per-block arm catching up, and
    // `avg-fee-tx` is the chart that already documents the convention.
    let segwit_fn = |b: &BlockSummary| -> Option<f64> {
        (b.tx_count > 1).then(|| {
            let pct =
                b.segwit_spend_count as f64 / (b.tx_count - 1) as f64 * 100.0;
            round(pct, 2)
        })
    };
    let raw_str = build_data_array_opt_f64(blocks, segwit_fn);
    let raw = data_array_value(&raw_str);

    let vals: Vec<Option<f64>> = blocks.iter().map(segwit_fn).collect();
    let ma = moving_average_over_gaps(&vals, 144);
    let ma_str = build_ma_array(blocks, &ma);
    let ma_series = data_array_value(&ma_str);

    let has_ma = show_ma(blocks.len());

    let mut series = vec![json!({
        "name": "SegWit %", "type": "line", "data": raw,
        "lineStyle": { "width": if has_ma { 1.0 } else { 1.5 }, "color": DATA_COLOR },
        "itemStyle": { "color": DATA_COLOR }, "symbol": "none",
        "opacity": if has_ma { 0.4 } else { 1.0 }
    })];
    if has_ma {
        series.push(json!({
            "name": "144-block MA", "type": "line", "data": ma_series,
            "lineStyle": { "width": 2, "color": MA_COLOR },
            "itemStyle": { "color": MA_COLOR }, "symbol": "none"
        }));
    }

    build_option(json!({
        "xAxis": x_axis_for(false, &[]),
        "yAxis": y_axis("%"),
        "dataZoom": data_zoom(),
        "tooltip": tooltip_axis(),
        "legend": { "show": has_ma },
        "series": series
    }))
}

/// SegWit adoption % from daily aggregates.
pub fn segwit_adoption_chart_daily(
    days: &[DailyAggregate],
) -> serde_json::Value {
    if days.is_empty() {
        return no_data_chart("SegWit Adoption %");
    }

    let cats: Vec<String> = days.iter().map(|d| d.date.clone()).collect();
    // `None`, not zero, for a day with no transaction to take a share of.
    //
    // A day whose blocks are all coinbase-only has no denominator. "0% of
    // transactions used a witness input" is a measurement; "there were no
    // transactions" is its absence, and writing the first put a real zero on
    // the axis for the early chain and pulled the smoothed line down with it.
    let readings: Vec<Option<f64>> = days
        .iter()
        .map(|d| {
            (d.avg_tx_count > 1.0).then(|| {
                let pct =
                    d.avg_segwit_spend_count / (d.avg_tx_count - 1.0) * 100.0;
                (pct * 100.0).round() / 100.0
            })
        })
        .collect();
    let vals: Vec<serde_json::Value> = readings
        .iter()
        .map(|v| match v {
            Some(x) => json!(x),
            None => json!(null),
        })
        .collect();
    // Seven *days*, not seven readings. Filtering the gaps out before
    // averaging made the window reach past its own name; see
    // `moving_average_over_gaps`.
    let ma = moving_average_over_gaps(&readings, 7);
    let ma_vals: Vec<serde_json::Value> = ma
        .iter()
        .map(|v| match v {
            Some(x) => json!(x),
            None => json!(null),
        })
        .collect();

    build_option(json!({
        "xAxis": x_axis_for(true, &cats),
        "yAxis": y_axis("%"),
        "dataZoom": data_zoom(),
        "tooltip": tooltip_axis(),
        "series": [
            {
                "name": "SegWit %", "type": "line", "data": vals,
                "lineStyle": { "width": 1, "color": DATA_COLOR },
                "itemStyle": { "color": DATA_COLOR }, "symbol": "none", "opacity": 0.4
            },
            {
                "name": "7-day MA", "type": "line", "data": ma_vals,
                "lineStyle": { "width": 2, "color": MA_COLOR },
                "itemStyle": { "color": MA_COLOR }, "symbol": "none"
            }
        ]
    }))
}

/// Taproot outputs per block chart.
pub fn taproot_chart(blocks: &[BlockSummary]) -> serde_json::Value {
    if blocks.is_empty() {
        return no_data_chart("Taproot Outputs");
    }

    let raw_str = build_data_array_f64(blocks, |b| b.p2tr_count as f64);
    let raw = data_array_value(&raw_str);

    let vals: Vec<f64> = blocks.iter().map(|b| b.p2tr_count as f64).collect();
    let ma = moving_average(&vals, 144);
    let ma_str = build_ma_array(blocks, &ma);
    let ma_series = data_array_value(&ma_str);

    let has_ma = show_ma(blocks.len());

    let mut series = vec![json!({
        "name": "Taproot Outputs", "type": "line", "data": raw,
        "lineStyle": { "width": if has_ma { 1.0 } else { 1.5 }, "color": TAPROOT_COLOR },
        "itemStyle": { "color": TAPROOT_COLOR }, "symbol": "none",
        "opacity": if has_ma { 0.4 } else { 1.0 }
    })];
    if has_ma {
        series.push(json!({
            "name": "144-block MA", "type": "line", "data": ma_series,
            "lineStyle": { "width": 2, "color": MA_COLOR },
            "itemStyle": { "color": MA_COLOR }, "symbol": "none"
        }));
    }

    build_option(json!({
        "xAxis": x_axis_for(false, &[]),
        "yAxis": y_axis("Outputs"),
        "dataZoom": data_zoom(),
        "tooltip": tooltip_axis(),
        "legend": { "show": has_ma },
        "series": series
    }))
}

/// Taproot outputs from daily aggregates.
pub fn taproot_chart_daily(days: &[DailyAggregate]) -> serde_json::Value {
    if days.is_empty() {
        return no_data_chart("Taproot Outputs");
    }

    let cats: Vec<String> = days.iter().map(|d| d.date.clone()).collect();
    let vals: Vec<f64> =
        days.iter().map(|d| round_plot(d.avg_p2tr_count)).collect();
    let ma = moving_average(&vals, 7);
    let ma_vals: Vec<serde_json::Value> = ma
        .iter()
        .map(|v| match v {
            Some(x) => json!(x),
            None => json!(null),
        })
        .collect();

    build_option(json!({
        "xAxis": x_axis_for(true, &cats),
        "yAxis": y_axis("Outputs"),
        "dataZoom": data_zoom(),
        "tooltip": tooltip_axis(),
        "series": [
            {
                "name": "Taproot Outputs", "type": "line", "data": vals,
                "lineStyle": { "width": 1, "color": TAPROOT_COLOR },
                "itemStyle": { "color": TAPROOT_COLOR }, "symbol": "none", "opacity": 0.4
            },
            {
                "name": "7-day MA", "type": "line", "data": ma_vals,
                "lineStyle": { "width": 2, "color": MA_COLOR },
                "itemStyle": { "color": MA_COLOR }, "symbol": "none"
            }
        ]
    }))
}

/// SegWit v0 vs Taproot v1 stacked area chart (per-block).
pub fn witness_version_chart(blocks: &[BlockSummary]) -> serde_json::Value {
    if blocks.is_empty() {
        return no_data_chart("Witness Versions");
    }

    // v0 outputs = P2WPKH + P2WSH, v1 outputs = P2TR
    let v0_str = build_data_array_f64(blocks, |b| {
        (b.p2wpkh_count + b.p2wsh_count) as f64
    });
    let v0_data = data_array_value(&v0_str);
    let v1_str = build_data_array_f64(blocks, |b| b.p2tr_count as f64);
    let v1_data = data_array_value(&v1_str);

    build_option(json!({
        "xAxis": x_axis_for(false, &[]),
        "yAxis": y_axis("Outputs"),
        "dataZoom": data_zoom(),
        "tooltip": tooltip_axis(),
        "legend": { "show": true },
        "series": [
            {
                "name": "SegWit v0", "type": "line", "data": v0_data,
                "stack": "witness", "areaStyle": { "opacity": 0.5 },
                "lineStyle": { "width": 0, "color": SEGWIT_V0_COLOR },
                "itemStyle": { "color": SEGWIT_V0_COLOR }, "symbol": "none"
            },
            {
                "name": "Taproot", "type": "line", "data": v1_data,
                "stack": "witness", "areaStyle": { "opacity": 0.5 },
                "lineStyle": { "width": 0, "color": SEGWIT_V1_COLOR },
                "itemStyle": { "color": SEGWIT_V1_COLOR }, "symbol": "none"
            }
        ]
    }))
}

/// SegWit v0 vs Taproot v1 stacked area chart (daily).
pub fn witness_version_chart_daily(
    days: &[DailyAggregate],
) -> serde_json::Value {
    if days.is_empty() {
        return no_data_chart("Witness Versions");
    }

    let cats: Vec<String> = days.iter().map(|d| d.date.clone()).collect();
    let v0_vals: Vec<f64> = days
        .iter()
        .map(|d| round_plot(d.avg_p2wpkh_count + d.avg_p2wsh_count))
        .collect();
    let v1_vals: Vec<f64> =
        days.iter().map(|d| round_plot(d.avg_p2tr_count)).collect();

    build_option(json!({
        "xAxis": x_axis_for(true, &cats),
        "yAxis": y_axis("Avg Outputs"),
        "dataZoom": data_zoom(),
        "tooltip": tooltip_axis(),
        "legend": { "show": true },
        "series": [
            {
                "name": "SegWit v0", "type": "line", "data": v0_vals,
                "stack": "witness", "areaStyle": { "opacity": 0.5 },
                "lineStyle": { "width": 0, "color": SEGWIT_V0_COLOR },
                "itemStyle": { "color": SEGWIT_V0_COLOR }, "symbol": "none"
            },
            {
                "name": "Taproot", "type": "line", "data": v1_vals,
                "stack": "witness", "areaStyle": { "opacity": 0.5 },
                "lineStyle": { "width": 0, "color": SEGWIT_V1_COLOR },
                "itemStyle": { "color": SEGWIT_V1_COLOR }, "symbol": "none"
            }
        ]
    }))
}

/// Witness version percentage share: v0% vs v1% of total witness spends (per-block).
pub fn witness_version_pct_chart(blocks: &[BlockSummary]) -> serde_json::Value {
    if blocks.is_empty() {
        return no_data_chart("Witness Version Share");
    }

    let v0_str = build_data_array_f64(blocks, |b| {
        let v0 = b.p2wpkh_count + b.p2wsh_count;
        let total = v0 + b.p2tr_count;
        if total > 0 {
            (v0 as f64 / total as f64 * 100.0 * 100.0).round() / 100.0
        } else {
            // 489,600 blocks have no witness output at all, which is every
            // block before SegWit. A zero claimed v0 held none of them.
            f64::NAN
        }
    });
    let v0_data = data_array_value(&v0_str);
    let v1_str = build_data_array_f64(blocks, |b| {
        let v0 = b.p2wpkh_count + b.p2wsh_count;
        let total = v0 + b.p2tr_count;
        if total > 0 {
            (b.p2tr_count as f64 / total as f64 * 100.0 * 100.0).round() / 100.0
        } else {
            f64::NAN
        }
    });
    let v1_data = data_array_value(&v1_str);

    build_option(json!({
        "xAxis": x_axis_for(false, &[]),
        "yAxis": { "type": "value", "name": "%", "max": 100,
            "nameTextStyle": { "color": "#d4d4d4" },
            "axisLabel": { "color": "#d4d4d4" },
            "axisLine": { "lineStyle": { "color": "#7a7a7a" } },
            "splitLine": { "lineStyle": { "color": "rgba(255,255,255,0.20)", "type": "dashed" } }
        },
        "dataZoom": data_zoom(),
        "tooltip": tooltip_axis(),
        "legend": { "show": true },
        "series": [
            {
                "name": "SegWit v0", "type": "line", "data": v0_data,
                "stack": "pct", "areaStyle": { "opacity": 0.6 },
                "lineStyle": { "width": 0, "color": SEGWIT_V0_COLOR },
                "itemStyle": { "color": SEGWIT_V0_COLOR }, "symbol": "none"
            },
            {
                "name": "Taproot", "type": "line", "data": v1_data,
                "stack": "pct", "areaStyle": { "opacity": 0.6 },
                "lineStyle": { "width": 0, "color": SEGWIT_V1_COLOR },
                "itemStyle": { "color": SEGWIT_V1_COLOR }, "symbol": "none"
            }
        ]
    }))
}

/// Witness version percentage share (daily).
pub fn witness_version_pct_chart_daily(
    days: &[DailyAggregate],
) -> serde_json::Value {
    if days.is_empty() {
        return no_data_chart("Witness Version Share");
    }

    let cats: Vec<String> = days.iter().map(|d| d.date.clone()).collect();
    // `None` serialises as JSON null. 3,150 days have no witness output at
    // all, which is every day before SegWit, and a zero there claimed v0 held
    // none of them rather than that there were none to hold.
    let v0_pct: Vec<Option<f64>> = days
        .iter()
        .map(|d| {
            let v0 = d.avg_p2wpkh_count + d.avg_p2wsh_count;
            let total = v0 + d.avg_p2tr_count;
            (total > 0.0).then(|| (v0 / total * 100.0 * 100.0).round() / 100.0)
        })
        .collect();
    let v1_pct: Vec<Option<f64>> = days
        .iter()
        .map(|d| {
            let v0 = d.avg_p2wpkh_count + d.avg_p2wsh_count;
            let total = v0 + d.avg_p2tr_count;
            (total > 0.0).then(|| {
                (d.avg_p2tr_count / total * 100.0 * 100.0).round() / 100.0
            })
        })
        .collect();

    build_option(json!({
        "xAxis": x_axis_for(true, &cats),
        "yAxis": { "type": "value", "name": "%", "max": 100,
            "nameTextStyle": { "color": "#d4d4d4" },
            "axisLabel": { "color": "#d4d4d4" },
            "axisLine": { "lineStyle": { "color": "#7a7a7a" } },
            "splitLine": { "lineStyle": { "color": "rgba(255,255,255,0.20)", "type": "dashed" } }
        },
        "dataZoom": data_zoom(),
        "tooltip": tooltip_axis(),
        "legend": { "show": true },
        "series": [
            {
                "name": "SegWit v0", "type": "line", "data": v0_pct,
                "stack": "pct", "areaStyle": { "opacity": 0.6 },
                "lineStyle": { "width": 0, "color": SEGWIT_V0_COLOR },
                "itemStyle": { "color": SEGWIT_V0_COLOR }, "symbol": "none"
            },
            {
                "name": "Taproot", "type": "line", "data": v1_pct,
                "stack": "pct", "areaStyle": { "opacity": 0.6 },
                "lineStyle": { "width": 0, "color": SEGWIT_V1_COLOR },
                "itemStyle": { "color": SEGWIT_V1_COLOR }, "symbol": "none"
            }
        ]
    }))
}

/// Witness version as percentage of all transactions (per-block).
pub fn witness_version_tx_pct_chart(
    blocks: &[BlockSummary],
) -> serde_json::Value {
    if blocks.is_empty() {
        return no_data_chart("Witness Tx Share");
    }

    let pct_fn = |count: u64, total: u64| -> f64 {
        if total > 0 {
            (count as f64 / total as f64 * 100.0 * 100.0).round() / 100.0
        } else {
            0.0
        }
    };
    let mut v0_buf = String::with_capacity(blocks.len() * 30);
    let mut v1_buf = String::with_capacity(blocks.len() * 30);
    let mut leg_buf = String::with_capacity(blocks.len() * 30);
    v0_buf.push('[');
    v1_buf.push('[');
    leg_buf.push('[');
    for (i, b) in blocks.iter().enumerate() {
        if i > 0 {
            v0_buf.push(',');
            v1_buf.push(',');
            leg_buf.push(',');
        }
        // A block with no outputs has no share of anything, and crucially
        // no residual either. `pct_fn` returned 0 for both bands, so the
        // residual computed 100 - 0 - 0 and the chart drew "Other outputs,
        // 100%" for the 89,929 coinbase-only blocks, which have no outputs
        // at all. Found by review on 2026-09-16; the same class as the
        // zero-for-absent defects fixed earlier on this branch.
        if b.output_count == 0 {
            let _ =
                write!(v0_buf, "[{},null,{}]", ts_ms(b.timestamp), b.height);
            let _ =
                write!(v1_buf, "[{},null,{}]", ts_ms(b.timestamp), b.height);
            let _ =
                write!(leg_buf, "[{},null,{}]", ts_ms(b.timestamp), b.height);
            continue;
        }
        let v0 = pct_fn(b.p2wpkh_count + b.p2wsh_count, b.output_count);
        let v1 = pct_fn(b.p2tr_count, b.output_count);
        let leg = (100.0 - v0 - v1).max(0.0);
        let _ = write!(v0_buf, "[{},{},{}]", ts_ms(b.timestamp), v0, b.height);
        let _ = write!(v1_buf, "[{},{},{}]", ts_ms(b.timestamp), v1, b.height);
        let _ =
            write!(leg_buf, "[{},{},{}]", ts_ms(b.timestamp), leg, b.height);
    }
    v0_buf.push(']');
    v1_buf.push(']');
    leg_buf.push(']');
    let v0_data = data_array_value(&v0_buf);
    let v1_data = data_array_value(&v1_buf);
    let legacy_data = data_array_value(&leg_buf);

    build_option(json!({
        "xAxis": x_axis_for(false, &[]),
        "yAxis": { "type": "value", "name": "% of Outputs", "max": 100,
            "nameTextStyle": { "color": "#d4d4d4" },
            "axisLabel": { "color": "#d4d4d4" },
            "axisLine": { "lineStyle": { "color": "#7a7a7a" } },
            "splitLine": { "lineStyle": { "color": "rgba(255,255,255,0.20)", "type": "dashed" } }
        },
        "dataZoom": data_zoom(),
        "tooltip": tooltip_axis(),
        "legend": { "show": true },
        "series": [
            {
                "name": "Other outputs", "type": "line", "data": legacy_data,
                "stack": "txpct", "areaStyle": { "opacity": 0.4 },
                "lineStyle": { "width": 0, "color": "#888" },
                "itemStyle": { "color": "#888" }, "symbol": "none"
            },
            {
                "name": "SegWit v0", "type": "line", "data": v0_data,
                "stack": "txpct", "areaStyle": { "opacity": 0.6 },
                "lineStyle": { "width": 0, "color": SEGWIT_V0_COLOR },
                "itemStyle": { "color": SEGWIT_V0_COLOR }, "symbol": "none"
            },
            {
                "name": "Taproot", "type": "line", "data": v1_data,
                "stack": "txpct", "areaStyle": { "opacity": 0.6 },
                "lineStyle": { "width": 0, "color": SEGWIT_V1_COLOR },
                "itemStyle": { "color": SEGWIT_V1_COLOR }, "symbol": "none"
            }
        ]
    }))
}

/// Witness version as percentage of all transactions (daily).
pub fn witness_version_tx_pct_chart_daily(
    days: &[DailyAggregate],
) -> serde_json::Value {
    if days.is_empty() {
        return no_data_chart("Witness Tx Share");
    }

    let cats: Vec<String> = days.iter().map(|d| d.date.clone()).collect();
    // `None` where the day has no outputs, so the residual is absent too
    // rather than reading 100. See the per-block arm.
    let v0_pct: Vec<Option<f64>> = days
        .iter()
        .map(|d| {
            (d.avg_output_count > 0.0).then(|| {
                let v0 = d.avg_p2wpkh_count + d.avg_p2wsh_count;
                round(v0 / d.avg_output_count * 100.0, 2)
            })
        })
        .collect();
    let v1_pct: Vec<Option<f64>> = days
        .iter()
        .map(|d| {
            (d.avg_output_count > 0.0).then(|| {
                round(d.avg_p2tr_count / d.avg_output_count * 100.0, 2)
            })
        })
        .collect();
    let legacy_pct: Vec<Option<f64>> = v0_pct
        .iter()
        .zip(v1_pct.iter())
        .map(|(v0, v1)| match (v0, v1) {
            (Some(v0), Some(v1)) => Some((100.0 - v0 - v1).max(0.0)),
            _ => None,
        })
        .collect();

    build_option(json!({
        "xAxis": x_axis_for(true, &cats),
        "yAxis": { "type": "value", "name": "% of Outputs", "max": 100,
            "nameTextStyle": { "color": "#d4d4d4" },
            "axisLabel": { "color": "#d4d4d4" },
            "axisLine": { "lineStyle": { "color": "#7a7a7a" } },
            "splitLine": { "lineStyle": { "color": "rgba(255,255,255,0.20)", "type": "dashed" } }
        },
        "dataZoom": data_zoom(),
        "tooltip": tooltip_axis(),
        "legend": { "show": true },
        "series": [
            {
                "name": "Other outputs", "type": "line", "data": legacy_pct,
                "stack": "txpct", "areaStyle": { "opacity": 0.4 },
                "lineStyle": { "width": 0, "color": "#888" },
                "itemStyle": { "color": "#888" }, "symbol": "none"
            },
            {
                "name": "SegWit v0", "type": "line", "data": v0_pct,
                "stack": "txpct", "areaStyle": { "opacity": 0.6 },
                "lineStyle": { "width": 0, "color": SEGWIT_V0_COLOR },
                "itemStyle": { "color": SEGWIT_V0_COLOR }, "symbol": "none"
            },
            {
                "name": "Taproot", "type": "line", "data": v1_pct,
                "stack": "txpct", "areaStyle": { "opacity": 0.6 },
                "lineStyle": { "width": 0, "color": SEGWIT_V1_COLOR },
                "itemStyle": { "color": SEGWIT_V1_COLOR }, "symbol": "none"
            }
        ]
    }))
}

const KEYPATH_COLOR: &str = "#34b37a"; // Viridian — privacy (indistinguishable from any spend)
const SCRIPTPATH_COLOR: &str = "#e5b83b"; // Warm gold — programmability (inscriptions, scripts)

/// Taproot key-path vs script-path spends (per-block).
pub fn taproot_spend_type_chart(blocks: &[BlockSummary]) -> serde_json::Value {
    if blocks.is_empty() {
        return no_data_chart("Taproot Spend Types");
    }

    let keypath_str =
        build_data_array_i64(blocks, |b| b.taproot_keypath_count as i64);
    let keypath = data_array_value(&keypath_str);
    let scriptpath_str =
        build_data_array_i64(blocks, |b| b.taproot_scriptpath_count as i64);
    let scriptpath = data_array_value(&scriptpath_str);

    build_option(json!({
        "xAxis": x_axis_for(false, &[]),
        "yAxis": y_axis("Spends"),
        "dataZoom": data_zoom(),
        "tooltip": tooltip_axis(),
        "legend": { "show": true },
        "series": [
            { "name": "Key-path", "type": "line", "data": keypath, "stack": "tr", "areaStyle": { "opacity": 0.5 }, "lineStyle": { "width": 0, "color": KEYPATH_COLOR }, "itemStyle": { "color": KEYPATH_COLOR }, "symbol": "none" },
            { "name": "Script-path", "type": "line", "data": scriptpath, "stack": "tr", "areaStyle": { "opacity": 0.5 }, "lineStyle": { "width": 0, "color": SCRIPTPATH_COLOR }, "itemStyle": { "color": SCRIPTPATH_COLOR }, "symbol": "none" }
        ]
    }))
}

/// Taproot key-path vs script-path spends (daily).
pub fn taproot_spend_type_chart_daily(
    days: &[DailyAggregate],
) -> serde_json::Value {
    if days.is_empty() {
        return no_data_chart("Taproot Spend Types");
    }
    let cats: Vec<String> = days.iter().map(|d| d.date.clone()).collect();
    let keypath: Vec<f64> = days
        .iter()
        .map(|d| round_plot(d.avg_taproot_keypath_count))
        .collect();
    let scriptpath: Vec<f64> = days
        .iter()
        .map(|d| round_plot(d.avg_taproot_scriptpath_count))
        .collect();

    build_option(json!({
        "xAxis": x_axis_for(true, &cats),
        "yAxis": y_axis("Avg/Block"),
        "dataZoom": data_zoom(),
        "tooltip": tooltip_axis(),
        "legend": { "show": true },
        "series": [
            { "name": "Key-path", "type": "line", "data": keypath, "stack": "tr", "areaStyle": { "opacity": 0.5 }, "lineStyle": { "width": 0, "color": KEYPATH_COLOR }, "itemStyle": { "color": KEYPATH_COLOR }, "symbol": "none" },
            { "name": "Script-path", "type": "line", "data": scriptpath, "stack": "tr", "areaStyle": { "opacity": 0.5 }, "lineStyle": { "width": 0, "color": SCRIPTPATH_COLOR }, "itemStyle": { "color": SCRIPTPATH_COLOR }, "symbol": "none" }
        ]
    }))
}

/// Cumulative SegWit and Taproot transaction count over time.
pub fn cumulative_adoption_chart(blocks: &[BlockSummary]) -> serde_json::Value {
    if blocks.is_empty() {
        return no_data_chart("Cumulative Adoption");
    }

    let mut segwit_total: u64 = 0;
    let mut taproot_total: u64 = 0;

    let mut segwit_buf = String::with_capacity(blocks.len() * 30);
    let mut taproot_buf = String::with_capacity(blocks.len() * 30);
    segwit_buf.push('[');
    taproot_buf.push('[');
    for (i, b) in blocks.iter().enumerate() {
        if i > 0 {
            segwit_buf.push(',');
            taproot_buf.push(',');
        }
        segwit_total += b.p2wpkh_count + b.p2wsh_count;
        taproot_total += b.p2tr_count;
        let _ = write!(
            segwit_buf,
            "[{},{},{}]",
            ts_ms(b.timestamp),
            segwit_total,
            b.height
        );
        let _ = write!(
            taproot_buf,
            "[{},{},{}]",
            ts_ms(b.timestamp),
            taproot_total,
            b.height
        );
    }
    segwit_buf.push(']');
    taproot_buf.push(']');
    let segwit_data = data_array_value(&segwit_buf);
    let taproot_data = data_array_value(&taproot_buf);

    build_option(json!({
        "xAxis": x_axis_for(false, &[]),
        "yAxis": y_axis("Cumulative Count"),
        "dataZoom": data_zoom(),
        "tooltip": tooltip_axis(),
        "legend": { "show": true },
        "series": [
            {
                "name": "SegWit v0 Outputs", "type": "line", "data": segwit_data,
                "lineStyle": { "width": 1.5, "color": P2WPKH_COLOR },
                "itemStyle": { "color": P2WPKH_COLOR }, "symbol": "none",
                "areaStyle": { "color": "rgba(59,150,200,0.10)" }
            },
            {
                "name": "Taproot Outputs", "type": "line", "data": taproot_data,
                "lineStyle": { "width": 1.5, "color": P2TR_COLOR },
                "itemStyle": { "color": P2TR_COLOR }, "symbol": "none",
                "areaStyle": { "color": "rgba(52,179,122,0.10)" }
            }
        ]
    }))
}

/// Cumulative adoption from daily aggregates.
pub fn cumulative_adoption_chart_daily(
    days: &[DailyAggregate],
) -> serde_json::Value {
    if days.is_empty() {
        return no_data_chart("Cumulative Adoption");
    }

    let cats: Vec<String> = days.iter().map(|d| d.date.clone()).collect();

    let mut segwit_total: f64 = 0.0;
    let segwit_data: Vec<f64> = days
        .iter()
        .map(|d| {
            segwit_total +=
                (d.avg_p2wpkh_count + d.avg_p2wsh_count) * d.block_count as f64;
            round(segwit_total, 0)
        })
        .collect();

    let mut taproot_total: f64 = 0.0;
    let taproot_data: Vec<f64> = days
        .iter()
        .map(|d| {
            taproot_total += d.avg_p2tr_count * d.block_count as f64;
            round(taproot_total, 0)
        })
        .collect();

    build_option(json!({
        "xAxis": x_axis_for(true, &cats),
        "yAxis": y_axis("Cumulative Count"),
        "dataZoom": data_zoom(),
        "tooltip": tooltip_axis(),
        "legend": { "show": true },
        "series": [
            {
                "name": "SegWit v0 Outputs", "type": "line", "data": segwit_data,
                "lineStyle": { "width": 1.5, "color": P2WPKH_COLOR },
                "itemStyle": { "color": P2WPKH_COLOR }, "symbol": "none",
                "areaStyle": { "color": "rgba(59,150,200,0.10)" }
            },
            {
                "name": "Taproot Outputs", "type": "line", "data": taproot_data,
                "lineStyle": { "width": 1.5, "color": P2TR_COLOR },
                "itemStyle": { "color": P2TR_COLOR }, "symbol": "none",
                "areaStyle": { "color": "rgba(52,179,122,0.10)" }
            }
        ]
    }))
}

/// P2PKH address type sunset tracker (daily). Shows the declining share of
/// legacy P2PKH outputs with a 90-day MA and threshold markers at 10% and 5%.
pub fn address_sunset_chart_daily(
    days: &[DailyAggregate],
) -> serde_json::Value {
    if days.is_empty() {
        return no_data_chart("Address Type Sunset");
    }

    let cats: Vec<String> = days.iter().map(|d| d.date.clone()).collect();
    // `None`, not `0.0`, where the day classified no outputs at all.
    //
    // A zero here claims P2PKH was absent from the outputs; the truth is that
    // there were no outputs to take a share of. 255 days qualify, all in the
    // early chain, the first being 2009-01-03: one block, the genesis
    // coinbase, which ingestion excludes.
    //
    // **This does not make the rail's `change` tile read as a decline, and it
    // was not meant to.** After the fix the first plotted point is 2009-01-12,
    // where 12 outputs were classified and every one was P2PK, so P2PKH really
    // was 0% that day. `last - first` over ALL is therefore a genuine +6.9 on
    // a chart whose story is 0 to 100 to 6. That is a property of summarising
    // a non-monotonic series by its endpoints, not of this data, and it was
    // left alone deliberately: the same tile reads a correct -3.08 on 1Y.
    // Reviewed and accepted 2026-09-24; see the rail audit in the phase 2
    // reconciliation.
    let vals: Vec<Option<f64>> = days
        .iter()
        .map(|d| {
            let total = d.avg_p2pkh_count
                + d.avg_p2sh_count
                + d.avg_p2wpkh_count
                + d.avg_p2wsh_count
                + d.avg_p2tr_count
                + d.avg_p2pk_count
                + d.avg_multisig_count
                + d.avg_unknown_script_count;
            (total > 0.0).then(|| round(d.avg_p2pkh_count / total * 100.0, 2))
        })
        .collect();
    let plotted: Vec<serde_json::Value> = vals
        .iter()
        .map(|v| match v {
            Some(x) => json!(x),
            None => json!(null),
        })
        .collect();

    // Gap-aware, so the average is over the days that exist rather than over
    // the zeros that did not. Feeding it the fabricated zeros dragged the
    // early line down for the same reason.
    let ma = moving_average_over_gaps(&vals, 90);
    let ma_vals: Vec<serde_json::Value> = ma
        .iter()
        .map(|v| match v {
            Some(x) => json!(x),
            None => json!(null),
        })
        .collect();

    build_option(json!({
        "xAxis": x_axis_for(true, &cats),
        "yAxis": y_axis("P2PKH Share (%)"),
        "dataZoom": data_zoom(),
        "tooltip": tooltip_axis(),
        "legend": { "show": true },
        "series": [
            {
                "name": "P2PKH %", "type": "line", "data": plotted,
                "lineStyle": { "width": 0.5, "color": P2PKH_COLOR },
                "itemStyle": { "color": P2PKH_COLOR }, "symbol": "none",
                "opacity": 0.15
            },
            {
                "name": "90-day MA", "type": "line", "data": ma_vals,
                "lineStyle": { "width": 2, "color": MA_COLOR },
                "itemStyle": { "color": MA_COLOR }, "symbol": "none"
            },
            {
                "name": "Thresholds", "type": "line", "data": [],
                "markLine": {
                    "silent": true, "symbol": "none",
                    "lineStyle": { "type": "dashed", "color": TARGET_COLOR, "width": 1 },
                    "data": [
                        { "yAxis": 10, "label": { "formatter": "10%", "color": TARGET_COLOR } },
                        { "yAxis": 5, "label": { "formatter": "5%", "color": TARGET_COLOR } }
                    ]
                }
            }
        ]
    }))
}

/// Multi-type adoption velocity from daily aggregates. Shows rate of change
/// for all major address types: P2PKH (declining), P2SH, P2WPKH, P2TR (growing).
pub fn multi_velocity_chart_daily(
    days: &[DailyAggregate],
) -> serde_json::Value {
    if days.is_empty() {
        return no_data_chart("Adoption Velocity");
    }
    if days.len() < 60 {
        return no_data_chart_with_hint(
            "Adoption Velocity",
            "Select a longer range (3M+) for meaningful velocity data",
        );
    }

    let cats: Vec<String> = days.iter().map(|d| d.date.clone()).collect();

    // `None` where the day classified nothing, not `0.0`.
    //
    // **This is what makes the lines sum to zero.** The eight shares add to
    // 100 on a day with outputs and to 0 on a day without, so a plain mean
    // over the window averages to 100 times the fraction of days that had
    // data. The velocity is then that fraction now minus that fraction a
    // window ago, which is not zero whenever an empty day enters or leaves
    // the window. Found on the live chart at 2010-03-19, where the tooltip
    // summed to 6.67: the current window held no empty days and the one 30
    // days earlier held two, and 100 * 2 / 30 is 6.67 exactly.
    //
    // With gaps the average is taken over present days only. All eight series
    // share one denominator, so they are present and absent together, and
    // their averages therefore still add to 100 at every point.
    let compute_pct = |days: &[DailyAggregate],
                       extract: fn(&DailyAggregate) -> f64|
     -> Vec<Option<f64>> {
        days.iter()
            .map(|d| {
                let total = d.avg_p2pkh_count
                    + d.avg_p2sh_count
                    + d.avg_p2wpkh_count
                    + d.avg_p2wsh_count
                    + d.avg_p2tr_count
                    + d.avg_p2pk_count
                    + d.avg_multisig_count
                    + d.avg_unknown_script_count;
                (total > 0.0).then(|| extract(d) / total * 100.0)
            })
            .collect()
    };

    // All eight classified types, not four. The denominator has always been
    // eight, so drawing four left the lines unable to account for each other:
    // a reader could not reconcile P2WPKH at +13.29 against the three visible
    // falls, because the missing 0.60 had no line. Drawn in full, the eight
    // velocities sum to zero at every point by construction.
    let p2pkh_pct = compute_pct(days, |d| d.avg_p2pkh_count);
    let p2sh_pct = compute_pct(days, |d| d.avg_p2sh_count);
    let p2wpkh_pct = compute_pct(days, |d| d.avg_p2wpkh_count);
    let p2tr_pct = compute_pct(days, |d| d.avg_p2tr_count);
    let p2wsh_pct = compute_pct(days, |d| d.avg_p2wsh_count);
    let p2pk_pct = compute_pct(days, |d| d.avg_p2pk_count);
    let multisig_pct = compute_pct(days, |d| d.avg_multisig_count);
    // Anchors are counted inside `unknown_script_count`, so the denominator
    // above still sums eight terms and already totals all nine types. Adding
    // `avg_p2a_count` beside it would count anchors twice and inflate the
    // denominator by about 1.6% of outputs, silently deflating every other
    // share. The promotion is a split of this series, not a wider total.
    let unclassified_pct =
        compute_pct(days, |d| d.avg_unknown_script_count - d.avg_p2a_count);
    let p2a_pct = compute_pct(days, |d| d.avg_p2a_count);

    // 30-day MA then velocity (diff from 30 days ago)
    let make_velocity = |pct: &[Option<f64>]| -> Vec<serde_json::Value> {
        let ma = moving_average_over_gaps(pct, 30);
        (0..ma.len())
            .map(|i| {
                if i >= 30 {
                    match (ma[i], ma[i - 30]) {
                        (Some(cur), Some(prev)) => json!(round(cur - prev, 3)),
                        _ => json!(null),
                    }
                } else {
                    json!(null)
                }
            })
            .collect()
    };

    let v_p2pkh = make_velocity(&p2pkh_pct);
    let v_p2sh = make_velocity(&p2sh_pct);
    let v_p2wpkh = make_velocity(&p2wpkh_pct);
    let v_p2tr = make_velocity(&p2tr_pct);
    let v_p2wsh = make_velocity(&p2wsh_pct);
    let v_p2pk = make_velocity(&p2pk_pct);
    let v_multisig = make_velocity(&multisig_pct);
    let v_unclassified = make_velocity(&unclassified_pct);
    let v_p2a = make_velocity(&p2a_pct);

    build_option(json!({
        "xAxis": x_axis_for(true, &cats),
        "yAxis": y_axis("pp change (30-day)"),
        "dataZoom": data_zoom(),
        "tooltip": tooltip_axis_fixed3(),
        "legend": { "show": true },
        "series": [
            {
                "name": "P2PKH", "type": "line", "data": v_p2pkh,
                "lineStyle": { "width": 1.5, "color": P2PKH_COLOR },
                "itemStyle": { "color": P2PKH_COLOR }, "symbol": "none"
            },
            {
                "name": "P2SH", "type": "line", "data": v_p2sh,
                "lineStyle": { "width": 1.5, "color": P2SH_COLOR },
                "itemStyle": { "color": P2SH_COLOR }, "symbol": "none"
            },
            {
                "name": "P2WPKH", "type": "line", "data": v_p2wpkh,
                "lineStyle": { "width": 1.5, "color": P2WPKH_COLOR },
                "itemStyle": { "color": P2WPKH_COLOR }, "symbol": "none"
            },
            {
                "name": "P2TR", "type": "line", "data": v_p2tr,
                "lineStyle": { "width": 1.5, "color": P2TR_COLOR },
                "itemStyle": { "color": P2TR_COLOR }, "symbol": "none"
            },
            {
                "name": "P2WSH", "type": "line", "data": v_p2wsh,
                "lineStyle": { "width": 1.5, "color": P2WSH_COLOR },
                "itemStyle": { "color": P2WSH_COLOR }, "symbol": "none"
            },
            {
                "name": "P2PK", "type": "line", "data": v_p2pk,
                "lineStyle": { "width": 1.5, "color": P2PK_COLOR },
                "itemStyle": { "color": P2PK_COLOR }, "symbol": "none"
            },
            {
                "name": "Bare multisig", "type": "line", "data": v_multisig,
                "lineStyle": { "width": 1.5, "color": MULTISIG_COLOR },
                "itemStyle": { "color": MULTISIG_COLOR }, "symbol": "none"
            },
            {
                "name": "P2A", "type": "line", "data": v_p2a,
                "lineStyle": { "width": 1.5, "color": P2A_COLOR },
                "itemStyle": { "color": P2A_COLOR }, "symbol": "none"
            },
            {
                "name": "Unclassified", "type": "line", "data": v_unclassified,
                "lineStyle": { "width": 1.5, "color": UNCLASSIFIED_COLOR },
                "itemStyle": { "color": UNCLASSIFIED_COLOR }, "symbol": "none"
            }
        ]
    }))
}

/// P2PKH sunset tracker (per-block). Shows P2PKH share % with a moving average.
pub fn address_sunset_chart(blocks: &[BlockSummary]) -> serde_json::Value {
    if blocks.is_empty() {
        return no_data_chart("P2PKH Sunset Tracker");
    }

    let data = build_data_array_f64(blocks, |b| {
        // Eight classified types, matching the daily arm.
        //
        // This divided by six and the daily builder by eight, so the same
        // chart plotted a different share depending on the range: with bare
        // multisig and unrecognised scripts out of the denominator, P2PKH read
        // 12.2% per block where it read 11.11% daily on identical data. A
        // reader switching range saw the line step.
        let total = b.p2pkh_count
            + b.p2sh_count
            + b.p2wpkh_count
            + b.p2wsh_count
            + b.p2tr_count
            + b.p2pk_count
            + b.multisig_count
            + b.unknown_script_count;
        if total > 0 {
            round(b.p2pkh_count as f64 / total as f64 * 100.0, 2)
        } else {
            // `build_data_array_f64` writes a non-finite value as JSON null,
            // which is the documented way to say "no reading" here. 89,939
            // blocks classify no outputs, nearly all of them the empty blocks
            // of 2009 and 2010, and a share of nothing is not zero.
            f64::NAN
        }
    });

    build_option(json!({
        "xAxis": x_axis_for(false, &[]),
        "yAxis": y_axis("P2PKH Share (%)"),
        "dataZoom": data_zoom(),
        "tooltip": tooltip_axis(),
        "legend": { "show": true },
        "series": [
            {
                "name": "P2PKH %", "type": "line", "data": data_array_value(&data),
                "lineStyle": { "width": 0.5, "color": P2PKH_COLOR },
                "itemStyle": { "color": P2PKH_COLOR }, "symbol": "none",
                "opacity": 0.15
            },
            {
                "name": "Thresholds", "type": "line", "data": [],
                "markLine": {
                    "silent": true, "symbol": "none",
                    "lineStyle": { "type": "dashed", "color": TARGET_COLOR, "width": 1 },
                    "data": [
                        { "yAxis": 10, "label": { "formatter": "10%", "color": TARGET_COLOR } },
                        { "yAxis": 5, "label": { "formatter": "5%", "color": TARGET_COLOR } }
                    ]
                }
            }
        ]
    }))
}

/// Multi-type adoption velocity (per-block). Requires 500+ blocks for meaningful data.
pub fn multi_velocity_chart(blocks: &[BlockSummary]) -> serde_json::Value {
    if blocks.len() < 500 {
        return no_data_chart_with_hint(
            "Adoption Velocity",
            "Select a longer range (3M+) for velocity data",
        );
    }

    // `None`, not `0.0`, for the same reason as the daily twin above.
    let compute_pct = |blocks: &[BlockSummary],
                       extract: fn(&BlockSummary) -> u64|
     -> Vec<Option<f64>> {
        blocks
            .iter()
            .map(|b| {
                // Eight classified types, matching the daily arm; see the
                // note on `address_sunset_chart`.
                let total = b.p2pkh_count
                    + b.p2sh_count
                    + b.p2wpkh_count
                    + b.p2wsh_count
                    + b.p2tr_count
                    + b.p2pk_count
                    + b.multisig_count
                    + b.unknown_script_count;
                (total > 0).then(|| extract(b) as f64 / total as f64 * 100.0)
            })
            .collect()
    };

    let p2pkh_pct = compute_pct(blocks, |b| b.p2pkh_count);
    let p2sh_pct = compute_pct(blocks, |b| b.p2sh_count);
    let p2wpkh_pct = compute_pct(blocks, |b| b.p2wpkh_count);
    let p2tr_pct = compute_pct(blocks, |b| b.p2tr_count);
    // The other four of the eight in the denominator, so the lines account
    // for each other. See the daily twin for why.
    let p2wsh_pct = compute_pct(blocks, |b| b.p2wsh_count);
    let p2pk_pct = compute_pct(blocks, |b| b.p2pk_count);
    let multisig_pct = compute_pct(blocks, |b| b.multisig_count);
    // See the daily twin: anchors live inside `unknown_script_count`, so this
    // is a split rather than an addition to the denominator.
    let unclassified_pct =
        compute_pct(blocks, |b| b.unknown_script_count - b.p2a_count);
    let p2a_pct = compute_pct(blocks, |b| b.p2a_count);

    // 144-block MA (~1 day) then velocity (diff from 144 blocks ago)
    let make_velocity =
        |pct: &[Option<f64>], blocks: &[BlockSummary]| -> String {
            let ma = moving_average_over_gaps(pct, 144);
            let mut buf = String::with_capacity(blocks.len() * 20);
            buf.push('[');
            for (i, b) in blocks.iter().enumerate() {
                if i > 0 {
                    buf.push(',');
                }
                if i >= 144 {
                    if let (Some(cur), Some(prev)) =
                        (ma[i], ma[i.saturating_sub(144)])
                    {
                        let _ = write!(
                            buf,
                            "[{},{}]",
                            ts_ms(b.timestamp),
                            round(cur - prev, 3)
                        );
                    } else {
                        let _ = write!(buf, "[{},null]", ts_ms(b.timestamp));
                    }
                } else {
                    let _ = write!(buf, "[{},null]", ts_ms(b.timestamp));
                }
            }
            buf.push(']');
            buf
        };

    let v_p2pkh = make_velocity(&p2pkh_pct, blocks);
    let v_p2sh = make_velocity(&p2sh_pct, blocks);
    let v_p2wpkh = make_velocity(&p2wpkh_pct, blocks);
    let v_p2tr = make_velocity(&p2tr_pct, blocks);
    let v_p2wsh = make_velocity(&p2wsh_pct, blocks);
    let v_p2pk = make_velocity(&p2pk_pct, blocks);
    let v_multisig = make_velocity(&multisig_pct, blocks);
    let v_unclassified = make_velocity(&unclassified_pct, blocks);
    let v_p2a = make_velocity(&p2a_pct, blocks);

    build_option(json!({
        "xAxis": x_axis_for(false, &[]),
        "yAxis": y_axis("pp change (144-block)"),
        "dataZoom": data_zoom(),
        "tooltip": tooltip_axis_fixed3(),
        "legend": { "show": true },
        "series": [
            {
                "name": "P2PKH", "type": "line", "data": data_array_value(&v_p2pkh),
                "lineStyle": { "width": 1.5, "color": P2PKH_COLOR },
                "itemStyle": { "color": P2PKH_COLOR }, "symbol": "none"
            },
            {
                "name": "P2SH", "type": "line", "data": data_array_value(&v_p2sh),
                "lineStyle": { "width": 1.5, "color": P2SH_COLOR },
                "itemStyle": { "color": P2SH_COLOR }, "symbol": "none"
            },
            {
                "name": "P2WPKH", "type": "line", "data": data_array_value(&v_p2wpkh),
                "lineStyle": { "width": 1.5, "color": P2WPKH_COLOR },
                "itemStyle": { "color": P2WPKH_COLOR }, "symbol": "none"
            },
            {
                "name": "P2TR", "type": "line", "data": data_array_value(&v_p2tr),
                "lineStyle": { "width": 1.5, "color": P2TR_COLOR },
                "itemStyle": { "color": P2TR_COLOR }, "symbol": "none"
            },
            {
                "name": "P2WSH", "type": "line", "data": data_array_value(&v_p2wsh),
                "lineStyle": { "width": 1.5, "color": P2WSH_COLOR },
                "itemStyle": { "color": P2WSH_COLOR }, "symbol": "none"
            },
            {
                "name": "P2PK", "type": "line", "data": data_array_value(&v_p2pk),
                "lineStyle": { "width": 1.5, "color": P2PK_COLOR },
                "itemStyle": { "color": P2PK_COLOR }, "symbol": "none"
            },
            {
                "name": "Bare multisig", "type": "line", "data": data_array_value(&v_multisig),
                "lineStyle": { "width": 1.5, "color": MULTISIG_COLOR },
                "itemStyle": { "color": MULTISIG_COLOR }, "symbol": "none"
            },
            {
                "name": "P2A", "type": "line", "data": data_array_value(&v_p2a),
                "lineStyle": { "width": 1.5, "color": P2A_COLOR },
                "itemStyle": { "color": P2A_COLOR }, "symbol": "none"
            },
            {
                "name": "Unclassified", "type": "line", "data": data_array_value(&v_unclassified),
                "lineStyle": { "width": 1.5, "color": UNCLASSIFIED_COLOR },
                "itemStyle": { "color": UNCLASSIFIED_COLOR }, "symbol": "none"
            }
        ]
    }))
}
