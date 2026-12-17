//! Embedded data chart builders: OP_RETURN count and volume by protocol (Runes,
//! Omni, Counterparty, other), OP_RETURN protocol share, OP_RETURN block share,
//! Ordinals inscriptions, inscription block share, combined embedded data overview
//! (share, count, volume), and Stamps.

use super::*;
use serde_json::json;
use std::fmt::Write;

const INSCRIPTION_COLOR: &str = "#2daea8"; // Deep teal for inscriptions (distinct from Omni cerulean)

/// OP_RETURN count bar chart (runes vs data carriers).
pub fn op_return_count_chart(blocks: &[BlockSummary]) -> serde_json::Value {
    if blocks.is_empty() {
        return no_data_chart("Embedded Data Count");
    }

    let runes_str = build_data_array_i64(blocks, |b| b.runes_count as i64);
    let runes = data_array_value(&runes_str);
    let omni_str = build_data_array_i64(blocks, |b| b.omni_count as i64);
    let omni = data_array_value(&omni_str);
    let xcp_str = build_data_array_i64(blocks, |b| b.counterparty_count as i64);
    let xcp = data_array_value(&xcp_str);
    let other_str =
        build_data_array_i64(blocks, |b| b.data_carrier_count as i64);
    let other = data_array_value(&other_str);

    build_option(json!({
        "xAxis": x_axis_for(false, &[]),
        "yAxis": y_axis("Count"),
        "dataZoom": data_zoom(),
        "tooltip": tooltip_axis(),
        "series": [
            { "name": "Runes", "type": "bar", "stack": "total", "data": runes, "itemStyle": { "color": RUNES_COLOR } },
            { "name": "Omni", "type": "bar", "stack": "total", "data": omni, "itemStyle": { "color": OMNI_COLOR } },
            { "name": "Counterparty", "type": "bar", "stack": "total", "data": xcp, "itemStyle": { "color": COUNTERPARTY_COLOR } },
            { "name": "Other", "type": "bar", "stack": "total", "data": other, "itemStyle": { "color": CARRIER_COLOR } }
        ]
    }))
}

/// OP_RETURN count chart from daily aggregates.
pub fn op_return_count_chart_daily(
    days: &[DailyAggregate],
) -> serde_json::Value {
    if days.is_empty() {
        return no_data_chart("Embedded Data Count (daily)");
    }
    let dates: Vec<String> = days.iter().map(|d| d.date.clone()).collect();
    let avg = |total: u64, bc: u64| -> f64 {
        if bc > 0 {
            (total as f64 / bc as f64 * 1000.0).round() / 1000.0
        } else {
            0.0
        }
    };
    let runes: Vec<f64> = days
        .iter()
        .map(|d| avg(d.total_runes_count, d.block_count))
        .collect();
    let omni: Vec<f64> = days
        .iter()
        .map(|d| avg(d.total_omni_count, d.block_count))
        .collect();
    let xcp: Vec<f64> = days
        .iter()
        .map(|d| avg(d.total_counterparty_count, d.block_count))
        .collect();
    let other: Vec<f64> = days
        .iter()
        .map(|d| avg(d.total_data_carrier_count, d.block_count))
        .collect();

    build_option(json!({
        "xAxis": x_axis_for(true, &dates),
        "yAxis": y_axis("Avg/Block"),
        "dataZoom": data_zoom(),
        "tooltip": tooltip_axis(),
        "series": [
            { "name": "Runes", "type": "bar", "stack": "total", "data": runes, "itemStyle": { "color": RUNES_COLOR } },
            { "name": "Omni", "type": "bar", "stack": "total", "data": omni, "itemStyle": { "color": OMNI_COLOR } },
            { "name": "Counterparty", "type": "bar", "stack": "total", "data": xcp, "itemStyle": { "color": COUNTERPARTY_COLOR } },
            { "name": "Other", "type": "bar", "stack": "total", "data": other, "itemStyle": { "color": CARRIER_COLOR } }
        ]
    }))
}

/// Serialised bytes an OP_RETURN output costs beyond its script: the 8-byte
/// `value` field plus the 1-byte CompactSize length prefix.
///
/// Counting script bytes alone understates the real cost by **about 46%** over
/// the last year, which is larger than it sounds because a typical OP_RETURN
/// script is only 20.5 bytes. Runes markers and protocol tags are short,
/// nowhere near the 83 bytes the retired relay default allowed, so a fixed
/// 9-byte frame is nearly half the output.
///
/// That default is retired, not current: Core's `-datacarriersize` capped the
/// whole scriptPubKey at 83 bytes until it was lifted, and more than half of
/// recent blocks now carry a script above it. The overhead this models is
/// unaffected, since 9 bytes is serialisation rather than policy, but do not
/// read 83 here as a live ceiling.
///
/// The prefix widens to 3 bytes once a script reaches 253. Measured
/// 2026-10-21: 3.5% of OP_RETURN outputs sit in blocks containing at least one
/// such script, which caps the shortfall at 0.76% of the correction. Not
/// modelled, because `blocks` stores no per-output script length.
///
/// That cap is a live figure, not a closed one: 3,507 of the 3,701 blocks ever
/// carrying a script of 253 bytes or more are above height 920,000. If large
/// OP_RETURNs keep growing, re-measure rather than assuming this stays small.
const OP_RETURN_OUTPUT_OVERHEAD: u64 = 9;

/// What an OP_RETURN output actually costs the block, not just its script.
fn op_return_output_bytes(script_bytes: u64, output_count: u64) -> f64 {
    (script_bytes + OP_RETURN_OUTPUT_OVERHEAD * output_count) as f64
}

/// Weight units an OP_RETURN output costs: its serialised bytes, times four.
///
/// **Share charts divide by weight, not size, and the difference reverses the
/// answer.** Block space is rationed by weight (4,000,000 units), and a
/// non-witness byte costs four units where a witness byte costs one. Dividing
/// by `size` prices them as the same good. Measured across the closed window
/// of heights 920,000 to 975,000:
///
/// ```text
///                   % of size    % of weight
/// OP_RETURN            3.94          6.64
/// inscriptions         8.09          3.41
/// ```
///
/// On size, inscriptions look twice OP_RETURN. On weight, OP_RETURN is nearly
/// twice inscriptions, and 20.1% of individual blocks flip ranking on the
/// choice. Inscriptions live in the witness and OP_RETURN outputs do not, so
/// this is not a rounding difference: it is the wrong good being measured.
fn op_return_weight(script_bytes: u64, output_count: u64) -> f64 {
    4.0 * op_return_output_bytes(script_bytes, output_count)
}

/// OP_RETURN bytes bar chart (per-block, in decimal kB).
pub fn op_return_bytes_chart(blocks: &[BlockSummary]) -> serde_json::Value {
    if blocks.is_empty() {
        return no_data_chart("Embedded Data Volume");
    }

    let kb = |bytes: u64| round(bytes as f64 / 1_000.0, 2);
    let runes_str = build_data_array_f64(blocks, |b| kb(b.runes_bytes));
    let runes = data_array_value(&runes_str);
    let omni_str = build_data_array_f64(blocks, |b| kb(b.omni_bytes));
    let omni = data_array_value(&omni_str);
    let xcp_str = build_data_array_f64(blocks, |b| kb(b.counterparty_bytes));
    let xcp = data_array_value(&xcp_str);
    let other_str = build_data_array_f64(blocks, |b| kb(b.data_carrier_bytes));
    let other = data_array_value(&other_str);

    build_option(json!({
        "xAxis": x_axis_for(false, &[]),
        "yAxis": y_axis("kB"),
        "dataZoom": data_zoom(),
        "tooltip": tooltip_axis(),
        "series": [
            { "name": "Runes", "type": "bar", "stack": "total", "data": runes, "itemStyle": { "color": RUNES_COLOR } },
            { "name": "Omni", "type": "bar", "stack": "total", "data": omni, "itemStyle": { "color": OMNI_COLOR } },
            { "name": "Counterparty", "type": "bar", "stack": "total", "data": xcp, "itemStyle": { "color": COUNTERPARTY_COLOR } },
            { "name": "Other", "type": "bar", "stack": "total", "data": other, "itemStyle": { "color": CARRIER_COLOR } }
        ]
    }))
}

/// OP_RETURN bytes chart from daily aggregates.
pub fn op_return_bytes_chart_daily(
    days: &[DailyAggregate],
) -> serde_json::Value {
    if days.is_empty() {
        return no_data_chart("Embedded Data Volume (daily)");
    }
    let dates: Vec<String> = days.iter().map(|d| d.date.clone()).collect();
    let avg_kb = |total: u64, bc: u64| -> f64 {
        if bc > 0 {
            ((total as f64 / bc as f64 / 1000.0) * 10.0).round() / 10.0
        } else {
            0.0
        }
    };
    let runes: Vec<f64> = days
        .iter()
        .map(|d| avg_kb(d.total_runes_bytes, d.block_count))
        .collect();
    let omni: Vec<f64> = days
        .iter()
        .map(|d| avg_kb(d.total_omni_bytes, d.block_count))
        .collect();
    let xcp: Vec<f64> = days
        .iter()
        .map(|d| avg_kb(d.total_counterparty_bytes, d.block_count))
        .collect();
    let other: Vec<f64> = days
        .iter()
        .map(|d| avg_kb(d.total_data_carrier_bytes, d.block_count))
        .collect();

    build_option(json!({
        "xAxis": x_axis_for(true, &dates),
        "yAxis": y_axis("KB/Block"),
        "dataZoom": data_zoom(),
        "tooltip": tooltip_axis(),
        "series": [
            { "name": "Runes", "type": "bar", "stack": "total", "data": runes, "itemStyle": { "color": RUNES_COLOR } },
            { "name": "Omni", "type": "bar", "stack": "total", "data": omni, "itemStyle": { "color": OMNI_COLOR } },
            { "name": "Counterparty", "type": "bar", "stack": "total", "data": xcp, "itemStyle": { "color": COUNTERPARTY_COLOR } },
            { "name": "Other", "type": "bar", "stack": "total", "data": other, "itemStyle": { "color": CARRIER_COLOR } }
        ]
    }))
}

/// Protocol dominance: 100% stacked area showing share of each protocol.
pub fn runes_pct_chart(blocks: &[BlockSummary]) -> serde_json::Value {
    if blocks.is_empty() {
        return no_data_chart("Protocol Dominance");
    }

    let pct = |count: u64, total: u64| -> f64 {
        if total > 0 {
            (count as f64 / total as f64 * 100.0 * 100.0).round() / 100.0
        } else {
            0.0
        }
    };

    // **The denominator is the sum of the bands, not `op_return_count`.**
    //
    // This is a 100%-stacked chart, so its bands must partition its
    // denominator. They do not partition `op_return_count`: that column is
    // stale in historical rows. Ingestion today classifies every nulldata
    // output into exactly one of the four band columns and then increments
    // `op_return_count` (`rpc.rs:964-985`), so the identity holds by
    // construction, and it does hold for all of the last 1,000 blocks. But
    // The historical divergence this guarded against is **gone**. It was
    // 291,016 blocks between heights 246,816 and 941,909 whose stored
    // `op_return_count` exceeded the sum of their bands, because
    // `db::update_block_extras` rewrote the bands and not the total. The
    // 2026-10 raw-block sweep rewrote every row from the parser, and the
    // identity now holds everywhere. Measured 2026-10-21 across all 972k
    // blocks: zero mismatches in either direction.
    //
    // The denominator below is kept anyway. It costs nothing, it is the
    // columns that are maintained together, and the defect it survived came
    // from exactly the kind of partial rewrite a future backfill could repeat.
    //
    // Dividing by the stale total made the stack stop short of 100% with no
    // residual band and nothing to explain the gap. Dividing by the sum of the
    // plotted series makes the chart self-consistent whatever the stored total
    // says, and uses the columns that are actually maintained together. The
    // gap is a bookkeeping artifact, not a category of OP_RETURN, so it is not
    // worth a fifth band. Reconciling the column itself needs a backfill and
    // is queued rather than done here.
    let classified = |b: &BlockSummary| {
        b.runes_count
            + b.omni_count
            + b.counterparty_count
            + b.data_carrier_count
    };
    let runes_str =
        build_data_array_f64(blocks, |b| pct(b.runes_count, classified(b)));
    let runes_data = data_array_value(&runes_str);
    let omni_str =
        build_data_array_f64(blocks, |b| pct(b.omni_count, classified(b)));
    let omni_data = data_array_value(&omni_str);
    let xcp_str = build_data_array_f64(blocks, |b| {
        pct(b.counterparty_count, classified(b))
    });
    let xcp_data = data_array_value(&xcp_str);
    let other_str = build_data_array_f64(blocks, |b| {
        pct(b.data_carrier_count, classified(b))
    });
    let other_data = data_array_value(&other_str);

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
            { "name": "Runes", "type": "line", "data": runes_data, "stack": "pct", "areaStyle": { "opacity": 0.6 }, "lineStyle": { "width": 0, "color": RUNES_COLOR }, "itemStyle": { "color": RUNES_COLOR }, "symbol": "none" },
            { "name": "Omni", "type": "line", "data": omni_data, "stack": "pct", "areaStyle": { "opacity": 0.6 }, "lineStyle": { "width": 0, "color": OMNI_COLOR }, "itemStyle": { "color": OMNI_COLOR }, "symbol": "none" },
            { "name": "Counterparty", "type": "line", "data": xcp_data, "stack": "pct", "areaStyle": { "opacity": 0.6 }, "lineStyle": { "width": 0, "color": COUNTERPARTY_COLOR }, "itemStyle": { "color": COUNTERPARTY_COLOR }, "symbol": "none" },
            { "name": "Other", "type": "line", "data": other_data, "stack": "pct", "areaStyle": { "opacity": 0.6 }, "lineStyle": { "width": 0, "color": CARRIER_COLOR }, "itemStyle": { "color": CARRIER_COLOR }, "symbol": "none" }
        ]
    }))
}

/// Protocol dominance % from daily aggregates: 100% stacked area.
pub fn runes_pct_chart_daily(days: &[DailyAggregate]) -> serde_json::Value {
    if days.is_empty() {
        return no_data_chart("Protocol Dominance (daily)");
    }
    let dates: Vec<String> = days.iter().map(|d| d.date.clone()).collect();
    let pct = |count: u64, total: u64| -> f64 {
        if total > 0 {
            (count as f64 / total as f64 * 100.0 * 100.0).round() / 100.0
        } else {
            0.0
        }
    };
    // Sum of the plotted bands, for the reason given on the per-block twin:
    // `total_op_return_count` rolls up a per-block column that historical
    // backfills left larger than its own parts, so 4,104 of 6,466 days do not
    // add up to 100%.
    let classified_daily = |d: &DailyAggregate| {
        d.total_runes_count
            + d.total_omni_count
            + d.total_counterparty_count
            + d.total_data_carrier_count
    };
    let runes: Vec<f64> = days
        .iter()
        .map(|d| pct(d.total_runes_count, classified_daily(d)))
        .collect();
    let omni: Vec<f64> = days
        .iter()
        .map(|d| pct(d.total_omni_count, classified_daily(d)))
        .collect();
    let xcp: Vec<f64> = days
        .iter()
        .map(|d| pct(d.total_counterparty_count, classified_daily(d)))
        .collect();
    let other: Vec<f64> = days
        .iter()
        .map(|d| pct(d.total_data_carrier_count, classified_daily(d)))
        .collect();

    build_option(json!({
        "xAxis": x_axis_for(true, &dates),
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
            { "name": "Runes", "type": "line", "data": runes, "stack": "pct", "areaStyle": { "opacity": 0.6 }, "lineStyle": { "width": 0, "color": RUNES_COLOR }, "itemStyle": { "color": RUNES_COLOR }, "symbol": "none" },
            { "name": "Omni", "type": "line", "data": omni, "stack": "pct", "areaStyle": { "opacity": 0.6 }, "lineStyle": { "width": 0, "color": OMNI_COLOR }, "itemStyle": { "color": OMNI_COLOR }, "symbol": "none" },
            { "name": "Counterparty", "type": "line", "data": xcp, "stack": "pct", "areaStyle": { "opacity": 0.6 }, "lineStyle": { "width": 0, "color": COUNTERPARTY_COLOR }, "itemStyle": { "color": COUNTERPARTY_COLOR }, "symbol": "none" },
            { "name": "Other", "type": "line", "data": other, "stack": "pct", "areaStyle": { "opacity": 0.6 }, "lineStyle": { "width": 0, "color": CARRIER_COLOR }, "itemStyle": { "color": CARRIER_COLOR }, "symbol": "none" }
        ]
    }))
}

/// OP_RETURN bytes as percentage of total block size (per-block).
pub fn op_return_block_share_chart(
    blocks: &[BlockSummary],
) -> serde_json::Value {
    if blocks.is_empty() {
        return no_data_chart("Embedded Data Block Share");
    }

    let share_fn = |b: &BlockSummary| {
        if b.weight > 0 {
            ((op_return_weight(b.op_return_bytes, b.op_return_count)
                / b.weight as f64
                * 100.0
                * 100.0)
                .round()
                / 100.0)
                .min(100.0)
        } else {
            0.0
        }
    };
    let raw_str = build_data_array_f64(blocks, share_fn);
    let raw = data_array_value(&raw_str);

    let vals: Vec<f64> = blocks.iter().map(share_fn).collect();
    let ma = moving_average(&vals, 144);
    let ma_str = build_ma_array(blocks, &ma);
    let ma_data = data_array_value(&ma_str);

    let has_ma = show_ma(blocks.len());

    let mut series = vec![json!({
        "name": "OP_RETURN %", "type": "line", "data": raw,
        "areaStyle": { "color": RUNES_COLOR, "opacity": 0.15 },
        "lineStyle": { "width": if has_ma { 1.0 } else { 1.5 }, "color": RUNES_COLOR },
        "itemStyle": { "color": RUNES_COLOR }, "symbol": "none",
        "opacity": if has_ma { 0.4 } else { 1.0 }
    })];
    if has_ma {
        series.push(json!({
            "name": "144-block MA", "type": "line", "data": ma_data,
            "lineStyle": { "width": 2, "color": MA_COLOR },
            "itemStyle": { "color": MA_COLOR }, "symbol": "none"
        }));
    }

    build_option(json!({
        "xAxis": x_axis_for(false, &[]),
        "yAxis": y_axis("% of Block"),
        "dataZoom": data_zoom(),
        "tooltip": tooltip_axis(),
        "legend": { "show": has_ma },
        "series": series
    }))
}

/// OP_RETURN bytes as percentage of total block size (daily).
pub fn op_return_block_share_chart_daily(
    days: &[DailyAggregate],
) -> serde_json::Value {
    if days.is_empty() {
        return no_data_chart("Embedded Data Block Share");
    }

    let cats: Vec<String> = days.iter().map(|d| d.date.clone()).collect();
    let vals: Vec<f64> = days
        .iter()
        .map(|d| {
            let total_weight = d.avg_weight * d.block_count as f64;
            if total_weight > 0.0 {
                ((op_return_weight(
                    d.total_op_return_bytes,
                    d.total_op_return_count,
                ) / total_weight
                    * 100.0
                    * 100.0)
                    .round()
                    / 100.0)
                    .min(100.0)
            } else {
                0.0
            }
        })
        .collect();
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
        "yAxis": y_axis("% of Block"),
        "dataZoom": data_zoom(),
        "tooltip": tooltip_axis(),
        "series": [
            {
                "name": "OP_RETURN %", "type": "line", "data": vals,
                "areaStyle": { "color": RUNES_COLOR, "opacity": 0.15 },
                "lineStyle": { "width": 1, "color": RUNES_COLOR },
                "itemStyle": { "color": RUNES_COLOR }, "symbol": "none", "opacity": 0.4
            },
            {
                "name": "7-day MA", "type": "line", "data": ma_vals,
                "lineStyle": { "width": 2, "color": MA_COLOR },
                "itemStyle": { "color": MA_COLOR }, "symbol": "none"
            }
        ]
    }))
}

/// Ordinals inscription count per block.
pub fn inscription_chart(blocks: &[BlockSummary]) -> serde_json::Value {
    if blocks.is_empty() {
        return no_data_chart("Inscriptions");
    }

    let raw_str = build_data_array_f64(blocks, |b| b.inscription_count as f64);
    let raw = data_array_value(&raw_str);
    let vals: Vec<f64> =
        blocks.iter().map(|b| b.inscription_count as f64).collect();
    let ma = moving_average(&vals, 144);
    let ma_str = build_ma_array(blocks, &ma);
    let ma_data = data_array_value(&ma_str);
    let has_ma = show_ma(blocks.len());

    let mut series = vec![json!({
        "name": "Inscriptions", "type": "line", "data": raw,
        "lineStyle": { "width": if has_ma { 1.0 } else { 1.5 }, "color": INSCRIPTION_COLOR },
        "itemStyle": { "color": INSCRIPTION_COLOR }, "symbol": "none",
        "opacity": if has_ma { 0.4 } else { 1.0 }
    })];
    if has_ma {
        series.push(json!({
            "name": "144-block MA", "type": "line", "data": ma_data,
            "lineStyle": { "width": 2, "color": MA_COLOR },
            "itemStyle": { "color": MA_COLOR }, "symbol": "none"
        }));
    }

    build_option(json!({
        "xAxis": x_axis_for(false, &[]),
        "yAxis": y_axis("Count"),
        "dataZoom": data_zoom(),
        "tooltip": tooltip_axis(),
        "legend": { "show": has_ma },
        "series": series
    }))
}

/// Ordinals inscription count (daily).
pub fn inscription_chart_daily(days: &[DailyAggregate]) -> serde_json::Value {
    if days.is_empty() {
        return no_data_chart("Inscriptions");
    }
    let cats: Vec<String> = days.iter().map(|d| d.date.clone()).collect();
    let vals: Vec<f64> = days
        .iter()
        .map(|d| round_plot(d.avg_inscription_count))
        .collect();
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
        "yAxis": y_axis("Avg/Block"),
        "dataZoom": data_zoom(),
        "tooltip": tooltip_axis(),
        "series": [
            { "name": "Inscriptions", "type": "line", "data": vals,
              "lineStyle": { "width": 1, "color": INSCRIPTION_COLOR },
              "itemStyle": { "color": INSCRIPTION_COLOR }, "symbol": "none", "opacity": 0.4 },
            { "name": "7-day MA", "type": "line", "data": ma_vals,
              "lineStyle": { "width": 2, "color": MA_COLOR },
              "itemStyle": { "color": MA_COLOR }, "symbol": "none" }
        ]
    }))
}

/// Inscription data as % of block size (per-block).
pub fn inscription_share_chart(blocks: &[BlockSummary]) -> serde_json::Value {
    if blocks.is_empty() {
        return no_data_chart("Inscription Block Share");
    }

    // Use envelope bytes (full witness item size) for accurate block share
    let insc_fn = |b: &BlockSummary| {
        if b.weight > 0 {
            let bytes = if b.inscription_envelope_bytes > 0 {
                b.inscription_envelope_bytes
            } else {
                b.inscription_bytes // fallback for pre-backfill blocks
            };
            // Witness bytes cost one weight unit each, so no factor of four
            // here, unlike the OP_RETURN side. That asymmetry IS the point.
            ((bytes as f64 / b.weight as f64 * 100.0 * 100.0).round() / 100.0)
                .min(100.0)
        } else {
            0.0
        }
    };
    let raw_str = build_data_array_f64(blocks, insc_fn);
    let raw = data_array_value(&raw_str);
    let vals: Vec<f64> = blocks.iter().map(insc_fn).collect();
    let ma = moving_average(&vals, 144);
    let ma_str = build_ma_array(blocks, &ma);
    let ma_data = data_array_value(&ma_str);
    let has_ma = show_ma(blocks.len());

    let mut series = vec![json!({
        "name": "Inscriptions %", "type": "line", "data": raw,
        "areaStyle": { "color": INSCRIPTION_COLOR, "opacity": 0.15 },
        "lineStyle": { "width": if has_ma { 1.0 } else { 1.5 }, "color": INSCRIPTION_COLOR },
        "itemStyle": { "color": INSCRIPTION_COLOR }, "symbol": "none",
        "opacity": if has_ma { 0.4 } else { 1.0 }
    })];
    if has_ma {
        series.push(json!({
            "name": "144-block MA", "type": "line", "data": ma_data,
            "lineStyle": { "width": 2, "color": MA_COLOR },
            "itemStyle": { "color": MA_COLOR }, "symbol": "none"
        }));
    }

    build_option(json!({
        "xAxis": x_axis_for(false, &[]),
        "yAxis": y_axis("% of Block"),
        "dataZoom": data_zoom(),
        "tooltip": tooltip_axis(),
        "legend": { "show": has_ma },
        "series": series
    }))
}

/// Inscription data as % of block size (daily).
pub fn inscription_share_chart_daily(
    days: &[DailyAggregate],
) -> serde_json::Value {
    if days.is_empty() {
        return no_data_chart("Inscription Block Share");
    }
    let cats: Vec<String> = days.iter().map(|d| d.date.clone()).collect();
    // Weight, matching the per-block arm and every other share chart here.
    // Both fields are per-block means over the same day, so their ratio is
    // the day's total envelope bytes over its total weight.
    let vals: Vec<f64> = days
        .iter()
        .map(|d| {
            if d.avg_weight > 0.0 {
                // Envelope bytes where stored, payload for blocks recorded
                // before envelope sizes were, which reads low rather than
                // absent.
                let bytes = if d.avg_inscription_envelope_bytes > 0.0 {
                    d.avg_inscription_envelope_bytes
                } else {
                    d.avg_inscription_bytes
                };
                ((bytes / d.avg_weight * 100.0 * 100.0).round() / 100.0)
                    .min(100.0)
            } else {
                0.0
            }
        })
        .collect();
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
        "yAxis": y_axis("% of Block"),
        "dataZoom": data_zoom(),
        "tooltip": tooltip_axis(),
        "series": [
            { "name": "Inscriptions %", "type": "line", "data": vals,
              "areaStyle": { "color": INSCRIPTION_COLOR, "opacity": 0.15 },
              "lineStyle": { "width": 1, "color": INSCRIPTION_COLOR },
              "itemStyle": { "color": INSCRIPTION_COLOR }, "symbol": "none", "opacity": 0.4 },
            { "name": "7-day MA", "type": "line", "data": ma_vals,
              "lineStyle": { "width": 2, "color": MA_COLOR },
              "itemStyle": { "color": MA_COLOR }, "symbol": "none" }
        ]
    }))
}

// ---------------------------------------------------------------------------
// Unified embedded data charts (OP_RETURN + Inscriptions combined)
// ---------------------------------------------------------------------------

const OPRETURN_COLOR: &str = "#e5b83b"; // Warm gold for OP_RETURN aggregate

/// All embedded data as % of block size: OP_RETURN + inscriptions stacked (per-block).
pub fn all_embedded_share_chart(blocks: &[BlockSummary]) -> serde_json::Value {
    if blocks.is_empty() {
        return no_data_chart("All Embedded Data Share");
    }

    let op_str = build_data_array_f64(blocks, |b| {
        if b.weight > 0 {
            round(
                op_return_weight(b.op_return_bytes, b.op_return_count)
                    / b.weight as f64
                    * 100.0,
                2,
            )
        } else {
            0.0
        }
    });
    let op_data = data_array_value(&op_str);
    // Absent before the data exists, which is a property of the block and not
    // of a remembered date.
    //
    // This gated on `height < 774_000`, described as "inscriptions launched
    // ~block 774,000 (Jan 2023)". The database disagrees: the first
    // inscription-bearing block is **767,430, on 2022-12-14**, and 116 blocks
    // below 774,000 carry 129 inscriptions totalling 5,140,776 payload bytes.
    // The gate nulled all of them, so the chart hid the opening weeks of
    // inscriptions, which include some of the largest block shares in the
    // whole series.
    //
    // Reading the block's own `inscription_count` needs no constant and
    // cannot go stale. The point of the null is only to stop ECharts drawing
    // a ghost area fill along the zero baseline across the years before
    // inscriptions existed, and a block with no detections satisfies that
    // whatever its height.
    // **The leading run only.** Nulling every block with no inscription was a
    // second defect wearing the first one's clothes: this is a stacked area
    // with `connectNulls: false`, so a modern block that simply carried no
    // inscription punctured the band, and its tooltip read "-" instead of 0%.
    // A block that carried none has a measured share of zero, which is a
    // value. Only the stretch before any inscription existed is genuinely
    // absent, and that is a prefix, so find where it ends and gate on the
    // index rather than on each block.
    let first_inscription = blocks
        .iter()
        .position(|b| b.inscription_count > 0 || b.inscription_bytes > 0)
        .unwrap_or(blocks.len());
    let mut insc_buf = String::with_capacity(blocks.len() * 30);
    insc_buf.push('[');
    for (i, b) in blocks.iter().enumerate() {
        if i > 0 {
            insc_buf.push(',');
        }
        if i < first_inscription {
            let _ =
                write!(insc_buf, "[{},null,{}]", ts_ms(b.timestamp), b.height);
        } else if b.weight > 0 {
            let _ = write!(
                insc_buf,
                "[{},{},{}]",
                ts_ms(b.timestamp),
                round(
                    b.inscription_envelope_bytes as f64 / b.weight as f64
                        * 100.0,
                    2
                ),
                b.height
            );
        } else {
            let _ = write!(insc_buf, "[{},0,{}]", ts_ms(b.timestamp), b.height);
        }
    }
    insc_buf.push(']');
    let insc_data = data_array_value(&insc_buf);

    build_option(json!({
        "xAxis": x_axis_for(false, &[]),
        "yAxis": y_axis("% of Block"),
        "dataZoom": data_zoom(),
        "tooltip": tooltip_axis(),
        "legend": { "show": true },
        "series": [
            {
                "name": "OP_RETURN", "type": "line", "data": op_data,
                "stack": "embed", "areaStyle": { "opacity": 0.5 },
                "lineStyle": { "width": 0, "color": OPRETURN_COLOR },
                "itemStyle": { "color": OPRETURN_COLOR }, "symbol": "none"
            },
            {
                "name": "Inscriptions", "type": "line", "data": insc_data,
                "stack": "embed", "areaStyle": { "opacity": 0.5 },
                "lineStyle": { "width": 0, "color": INSCRIPTION_COLOR },
                "itemStyle": { "color": INSCRIPTION_COLOR }, "symbol": "none",
                "connectNulls": false
            }
        ]
    }))
}

/// All embedded data as % of block size: stacked (daily).
pub fn all_embedded_share_chart_daily(
    days: &[DailyAggregate],
) -> serde_json::Value {
    if days.is_empty() {
        return no_data_chart("All Embedded Data Share");
    }

    let cats: Vec<String> = days.iter().map(|d| d.date.clone()).collect();
    let op_vals: Vec<f64> = days
        .iter()
        .map(|d| {
            let total_weight = d.avg_weight * d.block_count as f64;
            if total_weight > 0.0 {
                round(
                    op_return_weight(
                        d.total_op_return_bytes,
                        d.total_op_return_count,
                    ) / total_weight
                        * 100.0,
                    2,
                )
            } else {
                0.0
            }
        })
        .collect();
    // The leading run before any inscription existed, read off the days
    // themselves rather than a hardcoded date. The previous gate was
    // `date < "2023-01-01"`, and this is the arm that matters: any window over
    // 5,000 blocks resolves to daily, so ALL, the only range from which you
    // would look at the start of inscriptions, was served entirely by this
    // code. The first inscription is 2022-12-14, so the hardcoded date hid
    // two and a half weeks of it at the one resolution where it is visible.
    let first_insc_day = days
        .iter()
        .position(|d| d.avg_inscription_bytes > 0.0)
        .unwrap_or(days.len());
    let insc_vals: Vec<serde_json::Value> = days
        .iter()
        .enumerate()
        .map(|(i, d)| {
            if i < first_insc_day {
                json!(null)
            } else {
                let total_weight = d.avg_weight * d.block_count as f64;
                if total_weight > 0.0 {
                    json!(round(
                        d.avg_inscription_envelope_bytes * d.block_count as f64
                            / total_weight
                            * 100.0,
                        2,
                    ))
                } else {
                    json!(0.0)
                }
            }
        })
        .collect();

    build_option(json!({
        "xAxis": x_axis_for(true, &cats),
        "yAxis": y_axis("% of Block"),
        "dataZoom": data_zoom(),
        "tooltip": tooltip_axis(),
        "legend": { "show": true },
        "series": [
            {
                "name": "OP_RETURN", "type": "line", "data": op_vals,
                "stack": "embed", "areaStyle": { "opacity": 0.5 },
                "lineStyle": { "width": 0, "color": OPRETURN_COLOR },
                "itemStyle": { "color": OPRETURN_COLOR }, "symbol": "none"
            },
            {
                "name": "Inscriptions", "type": "line", "data": insc_vals,
                "stack": "embed", "areaStyle": { "opacity": 0.5 },
                "lineStyle": { "width": 0, "color": INSCRIPTION_COLOR },
                "itemStyle": { "color": INSCRIPTION_COLOR }, "symbol": "none",
                "connectNulls": false
            }
        ]
    }))
}

const STAMPS_COLOR: &str = "#94a3b8"; // Slate gray for Stamps/multisig
const BRC20_COLOR: &str = "#d16b9c"; // Berry-mauve for BRC-20 tokens

/// Unified embedded data count: all protocols + inscriptions + stamps (per-block).
pub fn unified_embedded_count_chart(
    blocks: &[BlockSummary],
) -> serde_json::Value {
    if blocks.is_empty() {
        return no_data_chart("All Embedded Data Count");
    }

    let runes_str = build_data_array_i64(blocks, |b| b.runes_count as i64);
    let runes = data_array_value(&runes_str);
    let omni_str = build_data_array_i64(blocks, |b| b.omni_count as i64);
    let omni = data_array_value(&omni_str);
    let xcp_str = build_data_array_i64(blocks, |b| b.counterparty_count as i64);
    let xcp = data_array_value(&xcp_str);
    let other_op_str =
        build_data_array_i64(blocks, |b| b.data_carrier_count as i64);
    let other_op = data_array_value(&other_op_str);
    // BRC-20 is a subset of inscriptions -- split them to avoid double-counting
    let inscriptions_str = build_data_array_i64(blocks, |b| {
        b.inscription_count.saturating_sub(b.brc20_count) as i64
    });
    let inscriptions = data_array_value(&inscriptions_str);
    let brc20_str = build_data_array_i64(blocks, |b| b.brc20_count as i64);
    let brc20 = data_array_value(&brc20_str);
    // Stamps removed: detection requires Counterparty protocol decoding (TODO)

    build_option(json!({
        "xAxis": x_axis_for(false, &[]),
        "yAxis": y_axis("Count"),
        "dataZoom": data_zoom(),
        "tooltip": tooltip_axis(),
        "legend": { "show": true },
        "series": [
            { "name": "Runes", "type": "bar", "stack": "total", "data": runes, "itemStyle": { "color": RUNES_COLOR } },
            { "name": "Omni", "type": "bar", "stack": "total", "data": omni, "itemStyle": { "color": OMNI_COLOR } },
            { "name": "Counterparty", "type": "bar", "stack": "total", "data": xcp, "itemStyle": { "color": COUNTERPARTY_COLOR } },
            { "name": "Other OP_RETURN", "type": "bar", "stack": "total", "data": other_op, "itemStyle": { "color": CARRIER_COLOR } },
            { "name": "Inscriptions", "type": "bar", "stack": "total", "data": inscriptions, "itemStyle": { "color": INSCRIPTION_COLOR } },
            { "name": "BRC-20", "type": "bar", "stack": "total", "data": brc20, "itemStyle": { "color": BRC20_COLOR } }
        ]
    }))
}

/// Unified embedded data count (daily).
pub fn unified_embedded_count_chart_daily(
    days: &[DailyAggregate],
) -> serde_json::Value {
    if days.is_empty() {
        return no_data_chart("All Embedded Data Count");
    }
    let cats: Vec<String> = days.iter().map(|d| d.date.clone()).collect();
    let avg = |total: u64, bc: u64| -> f64 {
        if bc > 0 {
            round(total as f64 / bc as f64, 1)
        } else {
            0.0
        }
    };
    let runes: Vec<f64> = days
        .iter()
        .map(|d| avg(d.total_runes_count, d.block_count))
        .collect();
    let omni: Vec<f64> = days
        .iter()
        .map(|d| avg(d.total_omni_count, d.block_count))
        .collect();
    let xcp: Vec<f64> = days
        .iter()
        .map(|d| avg(d.total_counterparty_count, d.block_count))
        .collect();
    let other_op: Vec<f64> = days
        .iter()
        .map(|d| avg(d.total_data_carrier_count, d.block_count))
        .collect();
    // BRC-20 is a subset of inscriptions: split them to avoid double-counting
    let inscriptions: Vec<f64> = days
        .iter()
        .map(|d| {
            round((d.avg_inscription_count - d.avg_brc20_count).max(0.0), 1)
        })
        .collect();
    let brc20: Vec<f64> =
        days.iter().map(|d| round(d.avg_brc20_count, 1)).collect();
    // Stamps removed: detection requires Counterparty protocol decoding (TODO)

    build_option(json!({
        "xAxis": x_axis_for(true, &cats),
        "yAxis": y_axis("Avg/Block"),
        "dataZoom": data_zoom(),
        "tooltip": tooltip_axis(),
        "legend": { "show": true },
        "series": [
            { "name": "Runes", "type": "bar", "stack": "total", "data": runes, "itemStyle": { "color": RUNES_COLOR } },
            { "name": "Omni", "type": "bar", "stack": "total", "data": omni, "itemStyle": { "color": OMNI_COLOR } },
            { "name": "Counterparty", "type": "bar", "stack": "total", "data": xcp, "itemStyle": { "color": COUNTERPARTY_COLOR } },
            { "name": "Other OP_RETURN", "type": "bar", "stack": "total", "data": other_op, "itemStyle": { "color": CARRIER_COLOR } },
            { "name": "Inscriptions", "type": "bar", "stack": "total", "data": inscriptions, "itemStyle": { "color": INSCRIPTION_COLOR } },
            { "name": "BRC-20", "type": "bar", "stack": "total", "data": brc20, "itemStyle": { "color": BRC20_COLOR } }
        ]
    }))
}

/// Unified embedded data volume: all protocols in decimal kB (per-block).
pub fn unified_embedded_volume_chart(
    blocks: &[BlockSummary],
) -> serde_json::Value {
    if blocks.is_empty() {
        return no_data_chart("All Embedded Data Volume");
    }

    let kb = |bytes: u64| round(bytes as f64 / 1_000.0, 2);
    let runes_str = build_data_array_f64(blocks, |b| kb(b.runes_bytes));
    let runes = data_array_value(&runes_str);
    let omni_str = build_data_array_f64(blocks, |b| kb(b.omni_bytes));
    let omni = data_array_value(&omni_str);
    let xcp_str = build_data_array_f64(blocks, |b| kb(b.counterparty_bytes));
    let xcp = data_array_value(&xcp_str);
    let other_op_str =
        build_data_array_f64(blocks, |b| kb(b.data_carrier_bytes));
    let other_op = data_array_value(&other_op_str);
    let inscriptions_str =
        // Envelope, not payload: the OP_RETURN bands beside it are script
        // bytes, which include each output's own OP_RETURN and push opcodes.
        // Stacking those against a payload with its envelope stripped put two
        // different levels in one bar.
        build_data_array_f64(blocks, |b| kb(b.inscription_envelope_bytes));
    let inscriptions = data_array_value(&inscriptions_str);

    build_option(json!({
        "xAxis": x_axis_for(false, &[]),
        "yAxis": y_axis("kB"),
        "dataZoom": data_zoom(),
        "tooltip": tooltip_axis(),
        "legend": { "show": true },
        "series": [
            { "name": "Runes", "type": "bar", "stack": "total", "data": runes, "itemStyle": { "color": RUNES_COLOR } },
            { "name": "Omni", "type": "bar", "stack": "total", "data": omni, "itemStyle": { "color": OMNI_COLOR } },
            { "name": "Counterparty", "type": "bar", "stack": "total", "data": xcp, "itemStyle": { "color": COUNTERPARTY_COLOR } },
            { "name": "Other OP_RETURN", "type": "bar", "stack": "total", "data": other_op, "itemStyle": { "color": CARRIER_COLOR } },
            { "name": "Inscriptions incl. BRC-20", "type": "bar", "stack": "total", "data": inscriptions, "itemStyle": { "color": INSCRIPTION_COLOR } }
        ]
    }))
}

/// Unified embedded data volume (daily).
pub fn unified_embedded_volume_chart_daily(
    days: &[DailyAggregate],
) -> serde_json::Value {
    if days.is_empty() {
        return no_data_chart("All Embedded Data Volume");
    }
    let cats: Vec<String> = days.iter().map(|d| d.date.clone()).collect();
    let avg_kb = |total: u64, bc: u64| -> f64 {
        if bc > 0 {
            round(total as f64 / bc as f64 / 1000.0, 1)
        } else {
            0.0
        }
    };
    let runes: Vec<f64> = days
        .iter()
        .map(|d| avg_kb(d.total_runes_bytes, d.block_count))
        .collect();
    let omni: Vec<f64> = days
        .iter()
        .map(|d| avg_kb(d.total_omni_bytes, d.block_count))
        .collect();
    let xcp: Vec<f64> = days
        .iter()
        .map(|d| avg_kb(d.total_counterparty_bytes, d.block_count))
        .collect();
    let other_op: Vec<f64> = days
        .iter()
        .map(|d| avg_kb(d.total_data_carrier_bytes, d.block_count))
        .collect();
    let inscriptions: Vec<f64> = days
        .iter()
        .map(|d| round(d.avg_inscription_envelope_bytes / 1000.0, 1))
        .collect();

    build_option(json!({
        "xAxis": x_axis_for(true, &cats),
        "yAxis": y_axis("KB/Block"),
        "dataZoom": data_zoom(),
        "tooltip": tooltip_axis(),
        "legend": { "show": true },
        "series": [
            { "name": "Runes", "type": "bar", "stack": "total", "data": runes, "itemStyle": { "color": RUNES_COLOR } },
            { "name": "Omni", "type": "bar", "stack": "total", "data": omni, "itemStyle": { "color": OMNI_COLOR } },
            { "name": "Counterparty", "type": "bar", "stack": "total", "data": xcp, "itemStyle": { "color": COUNTERPARTY_COLOR } },
            { "name": "Other OP_RETURN", "type": "bar", "stack": "total", "data": other_op, "itemStyle": { "color": CARRIER_COLOR } },
            { "name": "Inscriptions incl. BRC-20", "type": "bar", "stack": "total", "data": inscriptions, "itemStyle": { "color": INSCRIPTION_COLOR } }
        ]
    }))
}

/// Stamps output count over time (per-block).
/// Requires backfill v9 for historical data.
/// UNREACHABLE while the Stamps detector is broken: `stamps_count` is 0 for
/// every block, so this renders an empty chart. Wired to no page for that
/// reason. Kept rather than deleted because it is waiting on data, not
/// superseded: fixing the detector should not also mean rewriting its
/// renderers. If the detector is abandoned, delete this and its daily twin.
pub fn stamps_chart(blocks: &[BlockSummary]) -> serde_json::Value {
    if blocks.is_empty() {
        return no_data_chart("Stamps");
    }

    let has_data = blocks.iter().any(|b| b.stamps_count > 0);
    if !has_data {
        return no_data_chart("Stamps");
    }

    let raw_str = build_data_array_f64(blocks, |b| b.stamps_count as f64);
    let raw = data_array_value(&raw_str);

    let vals: Vec<f64> = blocks.iter().map(|b| b.stamps_count as f64).collect();
    let ma = moving_average(&vals, 144);
    let ma_str = build_ma_array(blocks, &ma);
    let ma_data = data_array_value(&ma_str);

    let has_ma = show_ma(blocks.len());

    let mut series = vec![json!({
        "name": "Stamps", "type": "line", "data": raw,
        "areaStyle": { "color": STAMPS_COLOR, "opacity": 0.15 },
        "lineStyle": { "width": if has_ma { 1.0 } else { 1.5 }, "color": STAMPS_COLOR },
        "itemStyle": { "color": STAMPS_COLOR }, "symbol": "none",
        "opacity": if has_ma { 0.4 } else { 1.0 }
    })];
    if has_ma {
        series.push(json!({
            "name": "144-block MA", "type": "line", "data": ma_data,
            "lineStyle": { "width": 2, "color": MA_COLOR },
            "itemStyle": { "color": MA_COLOR }, "symbol": "none"
        }));
    }

    build_option(json!({
        "xAxis": x_axis_for(false, &[]),
        "yAxis": y_axis("Count"),
        "dataZoom": data_zoom(),
        "tooltip": tooltip_axis(),
        "legend": { "show": has_ma },
        "series": series
    }))
}

/// Stamps count (daily).
pub fn stamps_chart_daily(days: &[DailyAggregate]) -> serde_json::Value {
    if days.is_empty() {
        return no_data_chart("Stamps");
    }
    let has_data = days.iter().any(|d| d.avg_stamps_count > 0.0);
    if !has_data {
        return no_data_chart("Stamps");
    }

    let cats: Vec<String> = days.iter().map(|d| d.date.clone()).collect();
    let vals: Vec<f64> =
        days.iter().map(|d| round(d.avg_stamps_count, 2)).collect();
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
        "yAxis": y_axis("Count/Block"),
        "dataZoom": data_zoom(),
        "tooltip": tooltip_axis(),
        "series": [
            { "name": "Stamps", "type": "line", "data": vals,
              "areaStyle": { "color": STAMPS_COLOR, "opacity": 0.15 },
              "lineStyle": { "width": 1, "color": STAMPS_COLOR },
              "itemStyle": { "color": STAMPS_COLOR }, "symbol": "none", "opacity": 0.4 },
            { "name": "7-day MA", "type": "line", "data": ma_vals,
              "lineStyle": { "width": 2, "color": MA_COLOR },
              "itemStyle": { "color": MA_COLOR }, "symbol": "none" }
        ]
    }))
}

// ---------------------------------------------------------------------------
// Inscription envelope vs payload charts (v11 backfill)
// ---------------------------------------------------------------------------

const ENVELOPE_COLOR: &str = "#e8643a"; // Vermilion for envelope overhead
const PAYLOAD_COLOR: &str = "#2daea8"; // Deep teal for payload (matches inscription)

/// Inscription payload vs envelope bytes per block, showing overhead from
/// witness envelope structure (opcodes, push data, ord marker).
pub fn inscription_envelope_chart(
    blocks: &[BlockSummary],
) -> serde_json::Value {
    if blocks.is_empty() {
        return no_data_chart("Inscription Payload vs Envelope");
    }
    let has_data = blocks.iter().any(|b| b.inscription_envelope_bytes > 0);
    if !has_data {
        return no_data_chart("Inscription Payload vs Envelope");
    }

    let payload_str =
        // 1,000, not 1,024. This divided by 1,024 and labelled the result
        // KB, which is 2.4% short of what that label claims, and it was the
        // only chart on the site doing so: block size, chain size, largest
        // transaction and the OP_RETURN volume helpers are all decimal.
        build_data_array_f64(blocks, |b| b.inscription_bytes as f64 / 1_000.0);
    let envelope_str = build_data_array_f64(blocks, |b| {
        b.inscription_envelope_bytes
            .saturating_sub(b.inscription_bytes) as f64
            / 1_000.0
    });

    build_option(json!({
        "xAxis": x_axis_for(false, &[]),
        "yAxis": y_axis("kB"),
        "dataZoom": data_zoom(),
        "tooltip": tooltip_axis(),
        "legend": { "show": true },
        "series": [
            { "name": "Payload", "type": "bar", "stack": "total",
              "data": data_array_value(&payload_str),
              "itemStyle": { "color": PAYLOAD_COLOR } },
            { "name": "Envelope Overhead", "type": "bar", "stack": "total",
              "data": data_array_value(&envelope_str),
              "itemStyle": { "color": ENVELOPE_COLOR } }
        ]
    }))
}

/// Inscription payload vs envelope bytes (daily averages).
pub fn inscription_envelope_chart_daily(
    days: &[DailyAggregate],
) -> serde_json::Value {
    if days.is_empty() {
        return no_data_chart("Inscription Payload vs Envelope");
    }
    let has_data = days.iter().any(|d| d.avg_inscription_envelope_bytes > 0.0);
    if !has_data {
        return no_data_chart("Inscription Payload vs Envelope");
    }

    let cats: Vec<String> = days.iter().map(|d| d.date.clone()).collect();
    let payload: Vec<f64> = days
        .iter()
        .map(|d| round(d.avg_inscription_bytes / 1_000.0, 2))
        .collect();
    let overhead: Vec<f64> = days
        .iter()
        .map(|d| {
            let oh = d.avg_inscription_envelope_bytes - d.avg_inscription_bytes;
            round(oh.max(0.0) / 1_000.0, 2)
        })
        .collect();

    build_option(json!({
        "xAxis": x_axis_for(true, &cats),
        "yAxis": y_axis("KB/Block"),
        "dataZoom": data_zoom(),
        "tooltip": tooltip_axis(),
        "legend": { "show": true },
        "series": [
            { "name": "Payload", "type": "bar", "stack": "total", "data": payload,
              "itemStyle": { "color": PAYLOAD_COLOR } },
            { "name": "Envelope Overhead", "type": "bar", "stack": "total", "data": overhead,
              "itemStyle": { "color": ENVELOPE_COLOR } }
        ]
    }))
}

// ---------------------------------------------------------------------------
// Inscription fee share chart
// ---------------------------------------------------------------------------

/// Inscription fees as a percentage of total block fees.
pub fn inscription_fee_share_chart(
    blocks: &[BlockSummary],
) -> serde_json::Value {
    if blocks.is_empty() {
        return no_data_chart("Inscription Fee Share");
    }
    let has_data = blocks.iter().any(|b| b.inscription_fees > 0);
    if !has_data {
        return no_data_chart("Inscription Fee Share");
    }

    let share_fn = |b: &BlockSummary| {
        if b.total_fees > 0 {
            round(b.inscription_fees as f64 / b.total_fees as f64 * 100.0, 2)
            // `NAN`, which `build_data_array_f64` writes as JSON null. A
            // block that collected no fees at all gives 0/0 here, since
            // inscription fees are a subset of total fees. 126,395 blocks
            // qualify and, unlike the rest of this family, they are not
            // confined to the early chain: 9,721 are after 2012.
        } else {
            f64::NAN
        }
    };
    let raw_str = build_data_array_f64(blocks, share_fn);
    let raw = data_array_value(&raw_str);
    let vals: Vec<Option<f64>> = blocks
        .iter()
        .map(|b| {
            let v = share_fn(b);
            v.is_finite().then_some(v)
        })
        .collect();
    let ma = moving_average_over_gaps(&vals, 144);
    let ma_str = build_ma_array(blocks, &ma);
    let ma_data = data_array_value(&ma_str);
    let has_ma = show_ma(blocks.len());

    let mut series = vec![json!({
        "name": "Inscription Fees %", "type": "line", "data": raw,
        "areaStyle": { "color": INSCRIPTION_COLOR, "opacity": 0.15 },
        "lineStyle": { "width": if has_ma { 1.0 } else { 1.5 }, "color": INSCRIPTION_COLOR },
        "itemStyle": { "color": INSCRIPTION_COLOR }, "symbol": "none",
        "opacity": if has_ma { 0.4 } else { 1.0 }
    })];
    if has_ma {
        series.push(json!({
            "name": "144-block MA", "type": "line", "data": ma_data,
            "lineStyle": { "width": 2, "color": MA_COLOR },
            "itemStyle": { "color": MA_COLOR }, "symbol": "none"
        }));
    }

    build_option(json!({
        "xAxis": x_axis_for(false, &[]),
        "yAxis": y_axis("% of Fees"),
        "dataZoom": data_zoom(),
        "tooltip": tooltip_axis(),
        "legend": { "show": has_ma },
        "series": series
    }))
}

/// Inscription fee share (daily).
pub fn inscription_fee_share_chart_daily(
    days: &[DailyAggregate],
) -> serde_json::Value {
    if days.is_empty() {
        return no_data_chart("Inscription Fee Share");
    }
    let has_data = days.iter().any(|d| d.total_inscription_fees > 0);
    if !has_data {
        return no_data_chart("Inscription Fee Share");
    }

    let cats: Vec<String> = days.iter().map(|d| d.date.clone()).collect();
    // 617 days collected no fees at all, every one before
    // 2010-11-29, so a share of them is 0/0 rather than zero.
    let vals: Vec<Option<f64>> = days
        .iter()
        .map(|d| {
            (d.total_fees > 0).then(|| {
                round(
                    d.total_inscription_fees as f64 / d.total_fees as f64
                        * 100.0,
                    2,
                )
            })
        })
        .collect();
    let ma = moving_average_over_gaps(&vals, 7);
    let ma_vals: Vec<serde_json::Value> = ma
        .iter()
        .map(|v| match v {
            Some(x) => json!(x),
            None => json!(null),
        })
        .collect();

    build_option(json!({
        "xAxis": x_axis_for(true, &cats),
        "yAxis": y_axis("% of Fees"),
        "dataZoom": data_zoom(),
        "tooltip": tooltip_axis(),
        "series": [
            { "name": "Inscription Fees %", "type": "line", "data": vals,
              "areaStyle": { "color": INSCRIPTION_COLOR, "opacity": 0.15 },
              "lineStyle": { "width": 1, "color": INSCRIPTION_COLOR },
              "itemStyle": { "color": INSCRIPTION_COLOR }, "symbol": "none", "opacity": 0.4 },
            { "name": "7-day MA", "type": "line", "data": ma_vals,
              "lineStyle": { "width": 2, "color": MA_COLOR },
              "itemStyle": { "color": MA_COLOR }, "symbol": "none" }
        ]
    }))
}

// ---------------------------------------------------------------------------
// Protocol fee competition chart
// ---------------------------------------------------------------------------

const RUNES_FEE_COLOR: &str = "#f7931a"; // Bitcoin orange for Runes fees

/// Fee revenue breakdown by protocol: Inscriptions, Runes, and standard transactions.
pub fn protocol_fee_competition_chart(
    blocks: &[BlockSummary],
) -> serde_json::Value {
    if blocks.is_empty() {
        return no_data_chart("Protocol Fee Competition");
    }
    let has_data = blocks
        .iter()
        .any(|b| b.inscription_fees > 0 || b.runes_fees > 0);
    if !has_data {
        return no_data_chart("Protocol Fee Competition");
    }

    let insc_str = build_data_array_f64(blocks, |b| {
        b.inscription_fees as f64 / 100_000_000.0
    });
    let runes_str =
        build_data_array_f64(blocks, |b| b.runes_fees as f64 / 100_000_000.0);
    build_option(json!({
        "xAxis": x_axis_for(false, &[]),
        "yAxis": y_axis("BTC"),
        "dataZoom": data_zoom(),
        "tooltip": tooltip_axis(),
        "legend": { "show": true },
        // Unstacked, and the residual is gone. See the note on
        // `protocol_fee_breakdown_chart`: a transaction matching both
        // detectors has its whole fee counted in both, so the sum was never a
        // quantity and the "Other" band was understated by exactly the
        // overlap.
        "series": [
            { "name": "Inscriptions", "type": "bar",
              "data": data_array_value(&insc_str),
              "itemStyle": { "color": INSCRIPTION_COLOR } },
            { "name": "Runes", "type": "bar",
              "data": data_array_value(&runes_str),
              "itemStyle": { "color": RUNES_FEE_COLOR } }
        ]
    }))
}

/// Protocol fee competition (daily totals).
pub fn protocol_fee_competition_chart_daily(
    days: &[DailyAggregate],
) -> serde_json::Value {
    if days.is_empty() {
        return no_data_chart("Protocol Fee Competition");
    }
    let has_data = days
        .iter()
        .any(|d| d.total_inscription_fees > 0 || d.total_runes_fees > 0);
    if !has_data {
        return no_data_chart("Protocol Fee Competition");
    }

    let cats: Vec<String> = days.iter().map(|d| d.date.clone()).collect();
    let insc: Vec<f64> = days
        .iter()
        .map(|d| round(d.total_inscription_fees as f64 / 100_000_000.0, 4))
        .collect();
    let runes: Vec<f64> = days
        .iter()
        .map(|d| round(d.total_runes_fees as f64 / 100_000_000.0, 4))
        .collect();

    build_option(json!({
        "xAxis": x_axis_for(true, &cats),
        "yAxis": y_axis("BTC"),
        "dataZoom": data_zoom(),
        "tooltip": tooltip_axis(),
        "legend": { "show": true },
        // Unstacked, no residual. Same reason as the per-block twin.
        "series": [
            { "name": "Inscriptions", "type": "bar", "data": insc,
              "itemStyle": { "color": INSCRIPTION_COLOR } },
            { "name": "Runes", "type": "bar", "data": runes,
              "itemStyle": { "color": RUNES_FEE_COLOR } }
        ]
    }))
}

// ---------------------------------------------------------------------------
// Coinbase message charts
// ---------------------------------------------------------------------------

/// Average coinbase message length per block (bytes of decoded ASCII text).
/// Longer messages often indicate pools encoding custom data, timestamps, or
/// signaling information in the coinbase.
/// How many outputs each block's coinbase transaction creates.
///
/// Almost every block pays the reward to one output. A few pay hundreds,
/// because some pools settle with their miners **in the coinbase itself**
/// rather than sending a separate payout transaction. That is the whole story
/// this chart tells, and it is visible nowhere else on the site.
///
/// Measured 2026-10-18: Eligius averaged 87.8 coinbase outputs across 9,378
/// blocks from 2011 to 2017 and holds the record at 919 (block 133,471);
/// CKPool averaged 150.9; Ocean averages 49.9 and is still doing it. Of
/// 89,940 coinbase-only blocks, 88,000 create exactly one output.
pub fn coinbase_payout_count_chart(
    blocks: &[BlockSummary],
) -> serde_json::Value {
    if blocks.is_empty() {
        return no_data_chart("Coinbase Payout Count");
    }

    let count_fn = |b: &BlockSummary| b.coinbase_output_count as f64;
    let raw_str = build_data_array_f64(blocks, count_fn);
    let raw = data_array_value(&raw_str);
    let vals: Vec<f64> = blocks.iter().map(count_fn).collect();
    let ma = moving_average(&vals, 144);
    let ma_str = build_ma_array(blocks, &ma);
    let ma_data = data_array_value(&ma_str);
    let has_ma = show_ma(blocks.len());

    let mut series = vec![json!({
        "name": "Coinbase outputs", "type": "line", "data": raw,
        "lineStyle": { "width": if has_ma { 1.0 } else { 1.5 }, "color": "#e5b83b" },
        "itemStyle": { "color": "#e5b83b" }, "symbol": "none",
        "opacity": if has_ma { 0.3 } else { 1.0 }
    })];
    if has_ma {
        series.push(json!({
            "name": "144-block MA", "type": "line", "data": ma_data,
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

/// Daily mean coinbase outputs per block.
///
/// A mean flattens the spikes this chart exists to show: one 919-output block
/// inside a day of 144 reads as 7.4. The per-block arm is where the record
/// lives, and the copy says so rather than leaving a reader to wonder why the
/// long range looks calm.
pub fn coinbase_payout_count_chart_daily(
    days: &[DailyAggregate],
) -> serde_json::Value {
    if days.is_empty() {
        return no_data_chart("Coinbase Payout Count (daily)");
    }
    let dates: Vec<String> = days.iter().map(|d| d.date.clone()).collect();
    let vals: Vec<f64> = days
        .iter()
        .map(|d| round(d.avg_coinbase_output_count, 2))
        .collect();
    let ma = moving_average(&vals, 7);

    build_option(json!({
        "xAxis": x_axis_for(true, &dates),
        "yAxis": y_axis("Avg outputs/block"),
        "dataZoom": data_zoom(),
        "tooltip": tooltip_axis(),
        "legend": { "show": true },
        "series": [
            { "name": "Coinbase outputs", "type": "line", "data": vals,
              "lineStyle": { "width": 1.0, "color": "#e5b83b" },
              "itemStyle": { "color": "#e5b83b" }, "symbol": "none", "opacity": 0.35 },
            { "name": "7-day MA", "type": "line", "data": ma,
              "lineStyle": { "width": 2, "color": MA_COLOR },
              "itemStyle": { "color": MA_COLOR }, "symbol": "none" }
        ]
    }))
}

pub fn coinbase_message_length_chart(
    blocks: &[BlockSummary],
) -> serde_json::Value {
    if blocks.is_empty() {
        return no_data_chart("Coinbase Message Length");
    }
    let has_data = blocks.iter().any(|b| !b.coinbase_text.is_empty());
    if !has_data {
        return no_data_chart("Coinbase Message Length");
    }

    let len_fn = |b: &BlockSummary| b.coinbase_text.len() as f64;
    let raw_str = build_data_array_f64(blocks, len_fn);
    let raw = data_array_value(&raw_str);
    let vals: Vec<f64> = blocks.iter().map(len_fn).collect();
    let ma = moving_average(&vals, 144);
    let ma_str = build_ma_array(blocks, &ma);
    let ma_data = data_array_value(&ma_str);
    let has_ma = show_ma(blocks.len());

    let mut series = vec![json!({
        "name": "Message Length", "type": "line", "data": raw,
        "lineStyle": { "width": if has_ma { 1.0 } else { 1.5 }, "color": "#9b6de0" },
        "itemStyle": { "color": "#9b6de0" }, "symbol": "none",
        "opacity": if has_ma { 0.3 } else { 1.0 }
    })];
    if has_ma {
        series.push(json!({
            "name": "144-block MA", "type": "line", "data": ma_data,
            "lineStyle": { "width": 2, "color": MA_COLOR },
            "itemStyle": { "color": MA_COLOR }, "symbol": "none"
        }));
    }

    build_option(json!({
        "xAxis": x_axis_for(false, &[]),
        "yAxis": y_axis("Characters"),
        "dataZoom": data_zoom(),
        "tooltip": tooltip_axis(),
        "legend": { "show": has_ma },
        "series": series
    }))
}

/// Coinbase message length chart (daily - no daily aggregate available,
/// so return no_data for daily ranges).
pub fn coinbase_message_length_chart_daily(
    _days: &[DailyAggregate],
) -> serde_json::Value {
    no_daily_builder_chart("Coinbase Message Length")
}

// ---------------------------------------------------------------------------
// Bitcoin Stamps & Counterparty (ARC4 + cleartext)
// ---------------------------------------------------------------------------

/// Per-block Bitcoin Stamps & Counterparty transactions (both cleartext and
/// ARC4-obfuscated Counterparty, plus classic bare-multisig and SRC-20 Stamps).
pub fn stamps_counterparty_chart(blocks: &[BlockSummary]) -> serde_json::Value {
    if blocks.is_empty() {
        return no_data_chart("Bitcoin Stamps & Counterparty");
    }

    let xcp_str = build_data_array_f64(blocks, |b| b.counterparty_count as f64);
    let stamps_str = build_data_array_f64(blocks, |b| b.stamps_count as f64);

    build_option(json!({
        "xAxis": x_axis_for(false, &[]),
        "yAxis": y_axis_si("Count / block"),
        "dataZoom": data_zoom(),
        "tooltip": tooltip_axis(),
        "legend": { "show": true },
        "series": [
            { "name": "Counterparty", "type": "line", "data": data_array_value(&xcp_str),
              "lineStyle": { "width": 1.8, "color": COUNTERPARTY_COLOR },
              "itemStyle": { "color": COUNTERPARTY_COLOR }, "symbol": "none" },
            { "name": "Bitcoin Stamps", "type": "line", "data": data_array_value(&stamps_str),
              "lineStyle": { "width": 1.8, "color": MULTISIG_COLOR },
              "itemStyle": { "color": MULTISIG_COLOR }, "symbol": "none" }
        ]
    }))
}

/// Daily total Bitcoin Stamps & Counterparty transactions.
pub fn stamps_counterparty_chart_daily(
    days: &[DailyAggregate],
) -> serde_json::Value {
    if days.is_empty() {
        return no_data_chart("Bitcoin Stamps & Counterparty");
    }
    let dates: Vec<String> = days.iter().map(|d| d.date.clone()).collect();
    let xcp: Vec<f64> = days
        .iter()
        .map(|d| d.total_counterparty_count as f64)
        .collect();
    let stamps: Vec<f64> = days
        .iter()
        .map(|d| (d.avg_stamps_count * d.block_count as f64).round())
        .collect();

    build_option(json!({
        "xAxis": x_axis_for(true, &dates),
        "yAxis": y_axis_si("Count / day"),
        "dataZoom": data_zoom(),
        "tooltip": tooltip_axis(),
        "legend": { "show": true },
        "series": [
            { "name": "Counterparty", "type": "line", "data": xcp,
              "lineStyle": { "width": 1.8, "color": COUNTERPARTY_COLOR },
              "itemStyle": { "color": COUNTERPARTY_COLOR }, "symbol": "none" },
            { "name": "Bitcoin Stamps", "type": "line", "data": stamps,
              "lineStyle": { "width": 1.8, "color": MULTISIG_COLOR },
              "itemStyle": { "color": MULTISIG_COLOR }, "symbol": "none" }
        ]
    }))
}
