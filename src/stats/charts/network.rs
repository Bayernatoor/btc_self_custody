//! Network chart builders: block size, tx count, TPS, difficulty, block interval,
//! weight utilization, avg tx size, chain size growth, and largest transaction.

use super::*;
use chrono::Datelike;
use serde_json::json;
use std::fmt::Write;

/// Block size line chart with moving average.
pub fn block_size_chart(blocks: &[BlockSummary]) -> serde_json::Value {
    if blocks.is_empty() {
        return no_data_chart("Block Size");
    }

    let size_fn = |b: &BlockSummary| round_plot(b.size as f64 / 1_000_000.0);
    let raw_str = build_data_array_f64(blocks, size_fn);
    let raw_data = data_array_value(&raw_str);

    let vals: Vec<f64> = blocks.iter().map(size_fn).collect();
    let ma = moving_average(&vals, 144);
    let ma_str = build_ma_array(blocks, &ma);
    let ma_data = data_array_value(&ma_str);

    let has_ma = show_ma(blocks.len());

    let mut series = vec![json!({
        "name": "Size", "type": "line", "data": raw_data,
        "lineStyle": { "width": if has_ma { 1.0 } else { 1.5 }, "color": DATA_COLOR },
        "itemStyle": { "color": DATA_COLOR }, "symbol": "none",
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
        "yAxis": y_axis("MB"),
        "dataZoom": data_zoom(),
        "tooltip": tooltip_axis(),
        "legend": { "show": has_ma },
        "series": series
    }))
}

/// Block size chart from daily aggregates.
pub fn block_size_chart_daily(days: &[DailyAggregate]) -> serde_json::Value {
    if days.is_empty() {
        return no_data_chart("Block Size");
    }

    let cats: Vec<String> = days.iter().map(|d| d.date.clone()).collect();
    let sizes: Vec<f64> = days
        .iter()
        .map(|d| round_plot(d.avg_size / 1_000_000.0))
        .collect();
    let ma = moving_average(&sizes, 7);
    let ma_vals: Vec<serde_json::Value> = ma
        .iter()
        .map(|v| match v {
            Some(x) => json!(x),
            None => json!(null),
        })
        .collect();

    build_option(json!({
        "xAxis": x_axis_for(true, &cats),
        "yAxis": y_axis("MB"),
        "dataZoom": data_zoom(),
        "tooltip": tooltip_axis(),
        "series": [
            {
                "name": "Avg Size", "type": "line", "data": sizes,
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

/// Transaction count line chart with moving average.
pub fn tx_count_chart(blocks: &[BlockSummary]) -> serde_json::Value {
    if blocks.is_empty() {
        return no_data_chart("Transaction Count");
    }

    let raw_str = build_data_array_i64(blocks, |b| b.tx_count as i64);
    let raw = data_array_value(&raw_str);
    let vals: Vec<f64> = blocks.iter().map(|b| b.tx_count as f64).collect();
    let ma = moving_average(&vals, 144);
    let ma_str = build_ma_array(blocks, &ma);
    let ma_series = data_array_value(&ma_str);

    let has_ma = show_ma(blocks.len());

    let mut series = vec![json!({
        "name": "Tx Count", "type": "line", "data": raw,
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
        "yAxis": y_axis("Txs"),
        "dataZoom": data_zoom(),
        "tooltip": tooltip_axis(),
        "legend": { "show": has_ma },
        "series": series
    }))
}

/// Transaction count from daily aggregates.
pub fn tx_count_chart_daily(days: &[DailyAggregate]) -> serde_json::Value {
    if days.is_empty() {
        return no_data_chart("Transaction Count");
    }

    let cats: Vec<String> = days.iter().map(|d| d.date.clone()).collect();
    let vals: Vec<f64> =
        days.iter().map(|d| round(d.avg_tx_count, 1)).collect();
    let ma = moving_average(&vals, 7);
    let ma_vals: Vec<serde_json::Value> = ma
        .iter()
        .map(|v| match v {
            Some(x) => json!(round(*x, 1)),
            None => json!(null),
        })
        .collect();

    build_option(json!({
        "xAxis": x_axis_for(true, &cats),
        "yAxis": y_axis("Txs"),
        "dataZoom": data_zoom(),
        "tooltip": tooltip_axis(),
        "series": [
            {
                "name": "Avg Tx Count", "type": "line", "data": vals,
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

/// Average transactions per second (per-block).
/// Computed as tx_count / seconds_since_previous_block.
pub fn tps_chart(blocks: &[BlockSummary]) -> serde_json::Value {
    if blocks.len() < 2 {
        return no_data_chart("Transactions per Second");
    }

    // `None` where there is no interval to divide by, rather than zero.
    //
    // Two cases, and both were written as a measurement of zero throughput.
    // The first block in the range has no predecessor, so it has no interval
    // at all. And a miner can stamp a block at or before its parent's time,
    // which gives a non-positive interval that is not a rate of zero
    // transactions per second; the chain kept moving, the clock did not.
    // Together those put fabricated zeros on the axis and dragged the moving
    // average toward them.
    let vals: Vec<Option<f64>> = blocks
        .windows(2)
        .map(|w| {
            let interval = w[1].timestamp as i64 - w[0].timestamp as i64;
            (interval > 0)
                .then(|| round(w[1].tx_count as f64 / interval as f64, 2))
        })
        .collect();

    // The first block has no predecessor, so no reading.
    let mut all_vals = vec![None];
    all_vals.extend_from_slice(&vals);

    let mut raw_buf = String::with_capacity(blocks.len() * 30);
    raw_buf.push('[');
    for (i, (b, v)) in blocks.iter().zip(all_vals.iter()).enumerate() {
        if i > 0 {
            raw_buf.push(',');
        }
        // The timestamp and height stay so the tooltip still identifies the
        // block; only the rate is absent.
        match v {
            Some(v) => {
                let _ = write!(
                    raw_buf,
                    "[{},{},{}]",
                    ts_ms(b.timestamp),
                    v,
                    b.height
                );
            }
            None => {
                let _ = write!(
                    raw_buf,
                    "[{},null,{}]",
                    ts_ms(b.timestamp),
                    b.height
                );
            }
        }
    }
    raw_buf.push(']');
    let raw = data_array_value(&raw_buf);

    // 144 *blocks*, not 144 readings; see `moving_average_over_gaps`.
    let ma = moving_average_over_gaps(&all_vals, 144);
    let ma_str = build_ma_array(blocks, &ma);
    let ma_data = data_array_value(&ma_str);

    let has_ma = show_ma(blocks.len());

    let mut series = vec![json!({
        "name": "TPS", "type": "line", "data": raw,
        "lineStyle": { "width": if has_ma { 1.0 } else { 1.5 }, "color": DATA_COLOR },
        "itemStyle": { "color": DATA_COLOR }, "symbol": "none",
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
        "yAxis": y_axis("tx/s"),
        "dataZoom": data_zoom(),
        "tooltip": tooltip_axis(),
        "legend": { "show": has_ma },
        "series": series
    }))
}

/// Average transactions per second (daily).
/// Computed as (avg_tx_count * block_count) / 86400 seconds.
pub fn tps_chart_daily(days: &[DailyAggregate]) -> serde_json::Value {
    if days.is_empty() {
        return no_data_chart("Transactions per Second");
    }

    let cats: Vec<String> = days.iter().map(|d| d.date.clone()).collect();
    // The day's transactions over a whole day in seconds, so a day still
    // in progress is withheld rather than divided by an elapsed time it
    // does not have. See `withhold_final_day`.
    let vals = withhold_final_day(
        days.iter()
            .map(|d| {
                let total_tx = d.avg_tx_count * d.block_count as f64;
                // `round_plot`, not `round(_, 2)`. Two decimals quantise every
                // rate below 0.005 tx/s to exactly 0.0, which is a different
                // number rather than a small one: 631 of 6,467 days, the whole
                // of 2009 and 2010, flatlined at zero. 2010-12-10 really ran
                // 147 blocks averaging 2.537 transactions, so 0.004317 tx/s,
                // and read as nothing. On a log axis those 631 points were
                // then counted as non-plottable and the notice blamed the
                // data for a rounding choice. Same defect `round_plot` was
                // written for, and this builder was missed when the others
                // were converted.
                round_plot(total_tx / 86_400.0)
            })
            .collect(),
    );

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
        "yAxis": y_axis("tx/s"),
        "dataZoom": data_zoom(),
        "tooltip": tooltip_axis(),
        "series": [
            { "name": "Avg TPS", "type": "line", "data": vals,
              "lineStyle": { "width": 1, "color": DATA_COLOR },
              "itemStyle": { "color": DATA_COLOR }, "symbol": "none", "opacity": 0.4 },
            { "name": "7-day MA", "type": "line", "data": ma_vals,
              "lineStyle": { "width": 2, "color": MA_COLOR },
              "itemStyle": { "color": MA_COLOR }, "symbol": "none" }
        ]
    }))
}

/// Difficulty line chart.
pub fn difficulty_chart(blocks: &[BlockSummary]) -> serde_json::Value {
    if blocks.is_empty() {
        return no_data_chart("Difficulty");
    }

    let raw_str = build_data_array_f64(blocks, |b| b.difficulty);
    let raw = data_array_value(&raw_str);

    build_option(json!({
        "xAxis": x_axis_for(false, &[]),
        "yAxis": y_axis_si("Difficulty"),
        "dataZoom": data_zoom(),
        "tooltip": tooltip_axis(),
        "series": [
            {
                "name": "Difficulty", "type": "line", "data": raw,
                "lineStyle": { "width": 2, "color": DATA_COLOR },
                "itemStyle": { "color": DATA_COLOR }, "symbol": "none",
                "areaStyle": { "color": DATA_COLOR_FADED }
            }
        ]
    }))
}

/// Difficulty from daily aggregates.
pub fn difficulty_chart_daily(days: &[DailyAggregate]) -> serde_json::Value {
    if days.is_empty() {
        return no_data_chart("Difficulty");
    }

    let cats: Vec<String> = days.iter().map(|d| d.date.clone()).collect();
    let vals: Vec<f64> = days.iter().map(|d| d.avg_difficulty).collect();

    build_option(json!({
        "xAxis": x_axis_for(true, &cats),
        "yAxis": y_axis_si("Difficulty"),
        "dataZoom": data_zoom(),
        "tooltip": tooltip_axis(),
        "series": [
            {
                "name": "Difficulty", "type": "line", "data": vals,
                "lineStyle": { "width": 2, "color": DATA_COLOR },
                "itemStyle": { "color": DATA_COLOR }, "symbol": "none",
                "areaStyle": { "color": DATA_COLOR_FADED }
            }
        ]
    }))
}

/// Block interval dot plot (per-block only, not daily).
/// Data format: [timestamp_ms, interval_minutes, block_height], third value enables click-to-detail.
pub fn block_interval_chart(blocks: &[BlockSummary]) -> serde_json::Value {
    if blocks.len() < 2 {
        return no_data_chart("Block Interval");
    }

    let mut interval_vals: Vec<f64> = Vec::with_capacity(blocks.len() - 1);
    let mut dots_buf = String::with_capacity((blocks.len() - 1) * 30);
    dots_buf.push('[');
    for i in 1..blocks.len() {
        let mins = ((blocks[i].timestamp as f64
            - blocks[i - 1].timestamp as f64)
            / 60.0
            * 100.0)
            .round()
            / 100.0;
        if i > 1 {
            dots_buf.push(',');
        }
        let _ = write!(
            dots_buf,
            "[{},{},{}]",
            ts_ms(blocks[i].timestamp),
            mins,
            blocks[i].height
        );
        interval_vals.push(mins);
    }
    dots_buf.push(']');
    let dots = data_array_value(&dots_buf);

    let ma = moving_average(&interval_vals, 144);
    let ma_str = build_ma_array(&blocks[1..], &ma);
    let ma_series = data_array_value(&ma_str);

    let has_ma = show_ma(interval_vals.len());

    let mut series = vec![json!({
        "name": "Interval", "type": "scatter", "data": dots,
        "symbolSize": 5,
        "itemStyle": {
            "color": DATA_COLOR
        }
    })];
    if has_ma {
        series.push(json!({
            "name": "144-block MA", "type": "line", "data": ma_series,
            "lineStyle": { "width": 2, "color": MA_COLOR },
            "itemStyle": { "color": MA_COLOR }, "symbol": "none"
        }));
    }
    series.push(json!({
        "name": "Target", "type": "line",
        "markLine": {
            "silent": true, "symbol": "none",
            "lineStyle": { "type": "dashed", "color": TARGET_COLOR, "width": 1 },
            "data": [{ "yAxis": 10, "label": { "formatter": "10 min", "color": TARGET_COLOR } }]
        },
        "data": []
    }));

    build_option(json!({
        "xAxis": x_axis_for(false, &[]),
        "yAxis": y_axis("min"),
        "dataZoom": data_zoom(),
        "tooltip": {
            "trigger": "item",
            "backgroundColor": "rgba(13,33,55,0.95)",
            "borderColor": "rgba(255,255,255,0.1)",
            "textStyle": { "color": "rgba(255,255,255,0.85)", "fontSize": 12 }
        },
        "legend": { "show": has_ma },
        "series": series
    }))
}

/// Block interval from daily aggregates: `1440 / block_count` minutes.
///
/// Not the mean of consecutive timestamps, which the daily table cannot give:
/// it stores a count per day and no block times. For a day the window holds
/// whole the two agree closely, and the declaration says which one this is.
///
/// Every day stays on the category axis. The previous version filtered days
/// with fewer than 50 blocks out of the axis entirely; see
/// [`withhold_final_day`] for why that was worse than a gap and what it
/// hid.
pub fn block_interval_chart_daily(
    days: &[DailyAggregate],
) -> serde_json::Value {
    if days.is_empty() {
        return no_data_chart("Block Interval (daily)");
    }

    let dates: Vec<String> = days.iter().map(|d| d.date.clone()).collect();
    let vals = withhold_final_day(
        days.iter()
            .map(|d| {
                if d.block_count == 0 {
                    return 0.0;
                }
                round(1440.0 / d.block_count as f64, 2)
            })
            .collect(),
    );
    // A day with no blocks has no interval, rather than an interval of zero.
    let vals: Vec<Option<f64>> = days
        .iter()
        .zip(vals)
        .map(|(d, v)| if d.block_count == 0 { None } else { v })
        .collect();
    let ma = moving_average_over_gaps(&vals, 7);

    build_option(json!({
        "xAxis": x_axis_for(true, &dates),
        "yAxis": y_axis("min"),
        "dataZoom": data_zoom(),
        "tooltip": tooltip_axis(),
        "series": [
            {
                "name": "Avg Interval", "type": "line", "data": vals,
                "lineStyle": { "width": 1, "color": DATA_COLOR },
                "itemStyle": { "color": DATA_COLOR }, "symbol": "none", "opacity": 0.4
            },
            {
                "name": "7-day MA", "type": "line", "data": ma,
                "lineStyle": { "width": 2, "color": MA_COLOR },
                "itemStyle": { "color": MA_COLOR }, "symbol": "none"
            },
            {
                "name": "Target", "type": "line",
                "markLine": {
                    "silent": true, "symbol": "none",
                    "lineStyle": { "type": "dashed", "color": TARGET_COLOR, "width": 1 },
                    "data": [{ "yAxis": 10, "label": { "formatter": "10 min", "color": TARGET_COLOR } }]
                },
                "data": []
            }
        ]
    }))
}

/// Block weight utilization as % of max (4,000,000 WU).
pub fn weight_utilization_chart(blocks: &[BlockSummary]) -> serde_json::Value {
    if blocks.is_empty() {
        return no_data_chart("Weight Utilization");
    }

    let weight_fn = |b: &BlockSummary| {
        (b.weight as f64 / 4_000_000.0 * 100.0 * 1000.0).round() / 1000.0
    };
    let raw_str = build_data_array_f64(blocks, weight_fn);
    let raw = data_array_value(&raw_str);

    let vals: Vec<f64> = blocks.iter().map(weight_fn).collect();
    let ma = moving_average(&vals, 144);
    let ma_str = build_ma_array(blocks, &ma);
    let ma_series = data_array_value(&ma_str);

    let has_ma = show_ma(blocks.len());

    let mut series = vec![json!({
        "name": "Utilization %", "type": "line", "data": raw,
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

/// Block weight utilization from daily aggregates.
pub fn weight_utilization_chart_daily(
    days: &[DailyAggregate],
) -> serde_json::Value {
    if days.is_empty() {
        return no_data_chart("Weight Utilization");
    }

    let cats: Vec<String> = days.iter().map(|d| d.date.clone()).collect();
    let vals: Vec<f64> = days
        .iter()
        .map(|d| (d.avg_weight / 4_000_000.0 * 100.0 * 1000.0).round() / 1000.0)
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
        "yAxis": y_axis("%"),
        "dataZoom": data_zoom(),
        "tooltip": tooltip_axis(),
        "series": [
            {
                "name": "Utilization %", "type": "line", "data": vals,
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

/// Average transaction size in bytes.
pub fn avg_tx_size_chart(blocks: &[BlockSummary]) -> serde_json::Value {
    if blocks.is_empty() {
        return no_data_chart("Avg Transaction Size");
    }

    let avg_fn = |b: &BlockSummary| {
        if b.tx_count > 0 {
            (b.size as f64 / b.tx_count as f64 * 1000.0).round() / 1000.0
        } else {
            0.0
        }
    };
    let raw_str = build_data_array_f64(blocks, avg_fn);
    let raw = data_array_value(&raw_str);

    let vals: Vec<f64> = blocks.iter().map(avg_fn).collect();
    let ma = moving_average(&vals, 144);
    let ma_str = build_ma_array(blocks, &ma);
    let ma_series = data_array_value(&ma_str);

    let has_ma = show_ma(blocks.len());

    let mut series = vec![json!({
        "name": "Avg Tx Size", "type": "line", "data": raw,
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
        "yAxis": y_axis("bytes"),
        "dataZoom": data_zoom(),
        "tooltip": tooltip_axis(),
        "legend": { "show": has_ma },
        "series": series
    }))
}

/// Avg transaction size from daily aggregates.
pub fn avg_tx_size_chart_daily(days: &[DailyAggregate]) -> serde_json::Value {
    if days.is_empty() {
        return no_data_chart("Avg Transaction Size");
    }

    let cats: Vec<String> = days.iter().map(|d| d.date.clone()).collect();
    let vals: Vec<f64> = days
        .iter()
        .map(|d| {
            if d.avg_tx_count > 0.0 {
                (d.avg_size / d.avg_tx_count * 1000.0).round() / 1000.0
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
        "yAxis": y_axis("bytes"),
        "dataZoom": data_zoom(),
        "tooltip": tooltip_axis(),
        "series": [
            {
                "name": "Avg Tx Size", "type": "line", "data": vals,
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

/// Cumulative chain size over time (per-block).
///
/// `disk_size_gb` is the current size_on_disk from getblockchaininfo and
/// `offset_bytes` the total block data before the first block in this window.
///
/// `chain_total_bytes` is the block data of the **whole chain today**, and it
/// is what calibrates the disk estimate. Dividing today's disk size by the
/// selected window's ending cumulative instead forced every historical window
/// to end at today's number: January to March 2020 drew 270 GB of block data
/// against an 876 GB disk line, which is the node's size now and was nowhere
/// near its size then. A ratio taken from the window makes the window's last
/// point the answer, whatever the window is.
///
/// What the series claims, now that the ratio is fixed: block data scaled by
/// the storage overhead a node carries today, which is a present-day
/// measurement applied backwards rather than a reconstruction of historical
/// disk usage. Chainstate and index overhead have changed over the years, so a
/// true history of disk size is not derivable from block sizes and this does
/// not pretend to be one.
pub fn chain_size_chart(
    blocks: &[BlockSummary],
    disk_size_gb: f64,
    offset_bytes: u64,
    chain_total_bytes: u64,
) -> serde_json::Value {
    if blocks.is_empty() {
        return no_data_chart("Chain Size");
    }

    let mut cumulative: f64 = offset_bytes as f64 / 1_000_000_000.0;
    let block_data: Vec<serde_json::Value> = blocks
        .iter()
        .map(|b| {
            cumulative += b.size as f64 / 1_000_000_000.0;
            dp(b, round_plot(cumulative))
        })
        .collect();

    // Calibrated against the whole chain, not against this window.
    let chain_total_gb = chain_total_bytes as f64 / 1_000_000_000.0;
    let show_disk = chain_total_gb > 0.0 && disk_size_gb > 0.0;

    let mut series = vec![json!({
        "name": "Block Data", "type": "line", "data": block_data,
        "areaStyle": { "color": DATA_COLOR, "opacity": 0.1 },
        "lineStyle": { "width": 2, "color": DATA_COLOR },
        "itemStyle": { "color": DATA_COLOR }, "symbol": "none"
    })];

    if show_disk {
        let ratio = disk_size_gb / chain_total_gb;
        let offset_disk = offset_bytes as f64 / 1_000_000_000.0 * ratio;
        let mut cumulative2 = offset_disk;
        let disk_data: Vec<serde_json::Value> = blocks
            .iter()
            .map(|b| {
                cumulative2 += b.size as f64 / 1_000_000_000.0 * ratio;
                dp(b, round_plot(cumulative2))
            })
            .collect();
        series.push(json!({
            "name": "Disk Size (est.)", "type": "line", "data": disk_data,
            // Block data times today's overhead, not a second measurement.
            "__companion": true,
            "lineStyle": { "width": 1.5, "color": DISK_COLOR, "type": "dashed" },
            "itemStyle": { "color": DISK_COLOR }, "symbol": "none"
        }));
    }

    build_option(json!({
        "xAxis": x_axis_for(false, &[]),
        "yAxis": y_axis("GB"),
        "dataZoom": data_zoom(),
        "tooltip": tooltip_axis(),
        "legend": { "show": show_disk },
        "series": series
    }))
}

/// Cumulative chain size over time (daily).
/// Daily twin of [`chain_size_chart`], including its calibration.
pub fn chain_size_chart_daily(
    days: &[DailyAggregate],
    disk_size_gb: f64,
    offset_bytes: u64,
    chain_total_bytes: u64,
) -> serde_json::Value {
    if days.is_empty() {
        return no_data_chart("Chain Size");
    }

    let cats: Vec<String> = days.iter().map(|d| d.date.clone()).collect();
    let mut cumulative: f64 = offset_bytes as f64 / 1_000_000_000.0;
    let block_data: Vec<f64> = days
        .iter()
        .map(|d| {
            cumulative += d.avg_size * d.block_count as f64 / 1_000_000_000.0;
            round_plot(cumulative)
        })
        .collect();

    let chain_total_gb = chain_total_bytes as f64 / 1_000_000_000.0;
    let show_disk = chain_total_gb > 0.0 && disk_size_gb > 0.0;

    let mut series = vec![json!({
        "name": "Block Data", "type": "line", "data": block_data,
        "areaStyle": { "color": DATA_COLOR, "opacity": 0.1 },
        "lineStyle": { "width": 2, "color": DATA_COLOR },
        "itemStyle": { "color": DATA_COLOR }, "symbol": "none"
    })];

    if show_disk {
        let ratio = disk_size_gb / chain_total_gb;
        let offset_disk = offset_bytes as f64 / 1_000_000_000.0 * ratio;
        let mut cumulative2 = offset_disk;
        let disk_data: Vec<f64> = days
            .iter()
            .map(|d| {
                cumulative2 +=
                    d.avg_size * d.block_count as f64 / 1_000_000_000.0 * ratio;
                round_plot(cumulative2)
            })
            .collect();
        series.push(json!({
            "name": "Disk Size (est.)", "type": "line", "data": disk_data,
            // Block data times today's overhead, not a second measurement.
            "__companion": true,
            "lineStyle": { "width": 1.5, "color": DISK_COLOR, "type": "dashed" },
            "itemStyle": { "color": DISK_COLOR }, "symbol": "none"
        }));
    }

    build_option(json!({
        "xAxis": x_axis_for(true, &cats),
        "yAxis": y_axis("GB"),
        "dataZoom": data_zoom(),
        "tooltip": tooltip_axis(),
        "legend": { "show": show_disk },
        "series": series
    }))
}

/// Largest transaction size per block (per-block).
/// Requires backfill v9 for historical data.
pub fn largest_tx_chart(blocks: &[BlockSummary]) -> serde_json::Value {
    if blocks.is_empty() {
        return no_data_chart("Largest Transaction");
    }

    let has_data = blocks.iter().any(|b| b.largest_tx_size > 0);
    if !has_data {
        return no_data_chart("Largest Transaction");
    }

    let size_fn = |b: &BlockSummary| b.largest_tx_size as f64 / 1_000.0;
    let raw_str = build_data_array_f64(blocks, size_fn);
    let raw = data_array_value(&raw_str);

    let vals: Vec<f64> = blocks.iter().map(size_fn).collect();
    let ma = moving_average(&vals, 144);
    let ma_str = build_ma_array(blocks, &ma);
    let ma_data = data_array_value(&ma_str);

    let has_ma = show_ma(blocks.len());

    let mut series = vec![json!({
        "name": "Largest Tx", "type": "line", "data": raw,
        "lineStyle": { "width": if has_ma { 1.0 } else { 1.5 }, "color": DATA_COLOR },
        "itemStyle": { "color": DATA_COLOR }, "symbol": "none",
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
        "yAxis": y_axis("kB"),
        "dataZoom": data_zoom(),
        "tooltip": tooltip_axis(),
        "legend": { "show": has_ma },
        "series": series
    }))
}

/// Largest transaction size per block (daily: not available).
pub fn largest_tx_chart_daily(_days: &[DailyAggregate]) -> serde_json::Value {
    no_daily_builder_chart("Largest Transaction")
}

/// Histogram of block weight utilization in 10% buckets.
pub fn block_fullness_distribution_chart(
    blocks: &[BlockSummary],
) -> serde_json::Value {
    if blocks.is_empty() {
        return no_data_chart("Block Fullness Distribution");
    }

    let labels: Vec<&str> = vec![
        "0-10%", "10-20%", "20-30%", "30-40%", "40-50%", "50-60%", "60-70%",
        "70-80%", "80-90%", "90-100%",
    ];
    let mut counts = [0u64; 10];

    for b in blocks {
        let pct = b.weight as f64 / 4_000_000.0 * 100.0;
        let idx = if pct >= 100.0 {
            9
        } else {
            (pct / 10.0) as usize
        };
        counts[idx] += 1;
    }

    let data: Vec<u64> = counts.to_vec();

    build_option(json!({
        "xAxis": {
            "type": "category",
            "data": labels,
            "axisLabel": { "color": "rgba(255,255,255,0.6)" },
            "axisLine": { "lineStyle": { "color": "rgba(255,255,255,0.15)" } }
        },
        "yAxis": y_axis("Block Count"),
        "tooltip": {
            "trigger": "axis",
            "backgroundColor": "rgba(13,33,55,0.95)",
            "borderColor": "rgba(255,255,255,0.1)",
            "textStyle": { "color": "rgba(255,255,255,0.85)", "fontSize": 12 }
        },
        "series": [{
            "name": "Block Count", "type": "bar", "data": data,
            "itemStyle": { "color": DATA_COLOR }
        }]
    }))
}

/// Histogram of inter-block times in 1-minute buckets (0-60+ min).
pub fn block_time_distribution_chart(
    blocks: &[BlockSummary],
) -> serde_json::Value {
    if blocks.is_empty() {
        return no_data_chart("Block Time Distribution");
    }

    // 61 buckets: 0-1, 1-2, ..., 59-60, 60+
    let mut counts = vec![0u64; 61];
    let mut labels: Vec<String> =
        (0..60).map(|i| format!("{}-{}", i, i + 1)).collect();
    labels.push("60+".to_string());

    for i in 1..blocks.len() {
        // Backward pairs are **excluded**, not clamped. `saturating_sub` on
        // unsigned timestamps turned every one into an interval of zero, so
        // 16,022 of the chain's 967,327 consecutive pairs were counted in
        // the shortest bucket as though they had arrived within a minute.
        // The histogram path this chart switches to at long ranges filters
        // `gap >= 0` in SQL (`db.rs`), so the same range gave two different
        // shortest buckets depending only on which arm served it. Found by
        // review on 2026-09-16; `propagation` documents the same correction.
        if blocks[i].timestamp < blocks[i - 1].timestamp {
            continue;
        }
        let interval = blocks[i].timestamp - blocks[i - 1].timestamp;
        let mins = interval as f64 / 60.0;
        let idx = if mins >= 60.0 { 60 } else { mins as usize };
        counts[idx] += 1;
    }

    build_option(json!({
        "xAxis": {
            "type": "category",
            "data": labels,
            "axisLabel": { "color": "rgba(255,255,255,0.6)" },
            "axisLine": { "lineStyle": { "color": "rgba(255,255,255,0.15)" } }
        },
        "yAxis": y_axis("Block Count"),
        "tooltip": {
            "trigger": "axis",
            "backgroundColor": "rgba(13,33,55,0.95)",
            "borderColor": "rgba(255,255,255,0.1)",
            "textStyle": { "color": "rgba(255,255,255,0.85)", "fontSize": 12 }
        },
        "series": [{
            "name": "Block Count", "type": "bar", "data": counts,
            "itemStyle": { "color": DATA_COLOR },
            "markLine": {
                "silent": true, "symbol": "none",
                "lineStyle": { "type": "dashed", "color": TARGET_COLOR, "width": 2 },
                "data": [{ "xAxis": "9-10", "label": { "formatter": "Target", "color": TARGET_COLOR } }]
            }
        }]
    }))
}

/// Block fullness distribution as percentage of total blocks.
pub fn block_fullness_distribution_pct_chart(
    blocks: &[BlockSummary],
) -> serde_json::Value {
    if blocks.is_empty() {
        return no_data_chart("Block Fullness Distribution (%)");
    }

    let labels: Vec<&str> = vec![
        "0-10%", "10-20%", "20-30%", "30-40%", "40-50%", "50-60%", "60-70%",
        "70-80%", "80-90%", "90-100%",
    ];
    let mut counts = [0u64; 10];
    for b in blocks {
        let pct = b.weight as f64 / 4_000_000.0 * 100.0;
        let idx = if pct >= 100.0 {
            9
        } else {
            (pct / 10.0) as usize
        };
        counts[idx] += 1;
    }
    let total = blocks.len() as f64;
    let data: Vec<f64> = counts
        .iter()
        .map(|&c| round(c as f64 / total * 100.0, 2))
        .collect();

    build_option(json!({
        "xAxis": {
            "type": "category",
            "data": labels,
            "axisLabel": { "color": "rgba(255,255,255,0.6)" },
            "axisLine": { "lineStyle": { "color": "rgba(255,255,255,0.15)" } }
        },
        "yAxis": y_axis("% of Blocks"),
        "tooltip": {
            "trigger": "axis",
            "backgroundColor": "rgba(13,33,55,0.95)",
            "borderColor": "rgba(255,255,255,0.1)",
            "textStyle": { "color": "rgba(255,255,255,0.85)", "fontSize": 12 }
        },
        "series": [{
            "name": "% of Blocks", "type": "bar", "data": data,
            "itemStyle": { "color": DATA_COLOR }
        }]
    }))
}

/// Block time distribution as percentage of total blocks.
pub fn block_time_distribution_pct_chart(
    blocks: &[BlockSummary],
) -> serde_json::Value {
    if blocks.is_empty() {
        return no_data_chart("Block Time Distribution (%)");
    }

    let mut counts = vec![0u64; 61];
    let mut labels: Vec<String> =
        (0..60).map(|i| format!("{}-{}", i, i + 1)).collect();
    labels.push("60+".to_string());

    for i in 1..blocks.len() {
        // Backward pairs are **excluded**, not clamped. `saturating_sub` on
        // unsigned timestamps turned every one into an interval of zero, so
        // 16,022 of the chain's 967,327 consecutive pairs were counted in
        // the shortest bucket as though they had arrived within a minute.
        // The histogram path this chart switches to at long ranges filters
        // `gap >= 0` in SQL (`db.rs`), so the same range gave two different
        // shortest buckets depending only on which arm served it. Found by
        // review on 2026-09-16; `propagation` documents the same correction.
        if blocks[i].timestamp < blocks[i - 1].timestamp {
            continue;
        }
        let interval = blocks[i].timestamp - blocks[i - 1].timestamp;
        let mins = interval as f64 / 60.0;
        let idx = if mins >= 60.0 { 60 } else { mins as usize };
        counts[idx] += 1;
    }

    // The denominator is the intervals that were **counted**, not the pairs
    // that existed. Excluding a backward pair from the buckets while leaving it
    // in `blocks.len() - 1` makes the bars sum to less than 100% by exactly the
    // share that was dropped, and silently disagrees with the SQL-backed arm,
    // which filters `gap >= 0` in the query and divides by the sum of the
    // buckets it kept (`block_time_histogram_from_buckets_pct`). Same range,
    // two different answers, decided only by which arm served it.
    let total: u64 = counts.iter().sum();
    let data: Vec<f64> = counts
        .iter()
        .map(|&c| {
            if total > 0 {
                round(c as f64 / total as f64 * 100.0, 2)
            } else {
                0.0
            }
        })
        .collect();

    build_option(json!({
        "xAxis": {
            "type": "category",
            "data": labels,
            "axisLabel": { "color": "rgba(255,255,255,0.6)" },
            "axisLine": { "lineStyle": { "color": "rgba(255,255,255,0.15)" } }
        },
        "yAxis": y_axis("% of Blocks"),
        "tooltip": {
            "trigger": "axis",
            "backgroundColor": "rgba(13,33,55,0.95)",
            "borderColor": "rgba(255,255,255,0.1)",
            "textStyle": { "color": "rgba(255,255,255,0.85)", "fontSize": 12 }
        },
        "series": [{
            "name": "% of Blocks", "type": "bar", "data": data,
            "itemStyle": { "color": DATA_COLOR },
            "markLine": {
                "silent": true, "symbol": "none",
                "lineStyle": { "type": "dashed", "color": TARGET_COLOR, "width": 2 },
                "data": [{ "xAxis": "9-10", "label": { "formatter": "Target", "color": TARGET_COLOR } }]
            }
        }]
    }))
}

/// Scatter plot of rapid consecutive blocks (interval < 60 seconds).
pub fn block_propagation_chart(blocks: &[BlockSummary]) -> serde_json::Value {
    if blocks.is_empty() {
        return no_data_chart("Rapid Blocks");
    }

    let mut dots: Vec<serde_json::Value> = Vec::new();

    for i in 1..blocks.len() {
        // Signed, and backward pairs are skipped rather than clamped.
        //
        // A block's timestamp is chosen by whoever mined it and only has to
        // fall inside a consensus window, so it can be earlier than its
        // parent's. `saturating_sub` on unsigned turned every one of those
        // into an interval of exactly 0, which then passed the under-a-minute
        // filter: 139 fabricated zero-second arrivals over 1M, a fifth of the
        // chart, all of them at heights where the interval is really
        // negative. Log mode then dropped the same points as unplottable,
        // which is how the count came to depend on the axis.
        //
        // Zero itself is kept. Two blocks sharing a timestamp is a real
        // zero-second interval and the fastest arrival there is; it is the
        // backward pairs that are not intervals at all. They are visible as
        // negatives on Block Interval, which computes this signed.
        let interval =
            blocks[i].timestamp as i64 - blocks[i - 1].timestamp as i64;
        if (0..60).contains(&interval) {
            dots.push(dp(&blocks[i], interval as u64));
        }
    }

    if dots.is_empty() {
        return no_data_chart_with_hint(
            "No rapid consecutive blocks found",
            "No blocks arrived within 60 seconds of each other in this range",
        );
    }

    let count = dots.len();

    build_option(json!({
        "title": {
            "text": format!("Rapid Blocks ({} found)", count),
            "textStyle": { "color": "rgba(255,255,255,0.85)", "fontSize": 14 },
            "left": "center"
        },
        "xAxis": x_axis_for(false, &[]),
        "yAxis": y_axis("Seconds"),
        "dataZoom": data_zoom(),
        "tooltip": {
            "trigger": "item",
            "backgroundColor": "rgba(13,33,55,0.95)",
            "borderColor": "rgba(255,255,255,0.1)",
            "textStyle": { "color": "rgba(255,255,255,0.85)", "fontSize": 12 }
        },
        "series": [{
            "name": "Interval", "type": "scatter", "data": dots,
            "symbolSize": 5,
            "itemStyle": { "color": TARGET_COLOR }
        }]
    }))
}

/// Block fullness histogram from pre-computed server-side buckets.
/// Works on any range including ALL (data is already aggregated).
pub fn block_fullness_histogram_from_buckets(
    buckets: &[super::HistogramBucket],
) -> serde_json::Value {
    if buckets.is_empty() {
        return no_data_chart("Block Fullness Distribution");
    }
    let labels: Vec<&str> = buckets.iter().map(|b| b.label.as_str()).collect();
    let counts: Vec<u64> = buckets.iter().map(|b| b.count).collect();

    build_option(json!({
        "xAxis": {
            "type": "category", "data": labels,
            "axisLabel": { "color": "rgba(255,255,255,0.6)" },
            "axisLine": { "lineStyle": { "color": "rgba(255,255,255,0.15)" } }
        },
        "yAxis": y_axis("Block Count"),
        "tooltip": {
            "trigger": "axis",
            "backgroundColor": "rgba(13,33,55,0.95)",
            "borderColor": "rgba(255,255,255,0.1)",
            "textStyle": { "color": "rgba(255,255,255,0.85)", "fontSize": 12 }
        },
        "series": [{
            "name": "Block Count", "type": "bar", "data": counts,
            "itemStyle": { "color": DATA_COLOR }
        }]
    }))
}

/// Block fullness histogram from buckets as percentage.
pub fn block_fullness_histogram_from_buckets_pct(
    buckets: &[super::HistogramBucket],
) -> serde_json::Value {
    if buckets.is_empty() {
        return no_data_chart("Block Fullness Distribution (%)");
    }
    let labels: Vec<&str> = buckets.iter().map(|b| b.label.as_str()).collect();
    let total: u64 = buckets.iter().map(|b| b.count).sum();
    if total == 0 {
        return no_data_chart("Block Fullness Distribution (%)");
    }
    let data: Vec<f64> = buckets
        .iter()
        .map(|b| round(b.count as f64 / total as f64 * 100.0, 2))
        .collect();

    build_option(json!({
        "xAxis": {
            "type": "category", "data": labels,
            "axisLabel": { "color": "rgba(255,255,255,0.6)" },
            "axisLine": { "lineStyle": { "color": "rgba(255,255,255,0.15)" } }
        },
        "yAxis": y_axis("% of Blocks"),
        "tooltip": {
            "trigger": "axis",
            "backgroundColor": "rgba(13,33,55,0.95)",
            "borderColor": "rgba(255,255,255,0.1)",
            "textStyle": { "color": "rgba(255,255,255,0.85)", "fontSize": 12 }
        },
        "series": [{
            "name": "% of Blocks", "type": "bar", "data": data,
            "itemStyle": { "color": DATA_COLOR }
        }]
    }))
}

/// Block time histogram from pre-computed server-side buckets.
pub fn block_time_histogram_from_buckets(
    buckets: &[super::HistogramBucket],
) -> serde_json::Value {
    if buckets.is_empty() {
        return no_data_chart("Block Time Distribution");
    }
    let labels: Vec<&str> = buckets.iter().map(|b| b.label.as_str()).collect();
    let counts: Vec<u64> = buckets.iter().map(|b| b.count).collect();

    build_option(json!({
        "xAxis": {
            "type": "category", "data": labels,
            "axisLabel": { "color": "rgba(255,255,255,0.6)" },
            "axisLine": { "lineStyle": { "color": "rgba(255,255,255,0.15)" } }
        },
        "yAxis": y_axis("Block Count"),
        "tooltip": {
            "trigger": "axis",
            "backgroundColor": "rgba(13,33,55,0.95)",
            "borderColor": "rgba(255,255,255,0.1)",
            "textStyle": { "color": "rgba(255,255,255,0.85)", "fontSize": 12 }
        },
        "series": [{
            "name": "Block Count", "type": "bar", "data": counts,
            "itemStyle": { "color": DATA_COLOR },
            "markLine": {
                "silent": true, "symbol": "none",
                "lineStyle": { "type": "dashed", "color": TARGET_COLOR, "width": 2 },
                "data": [{ "xAxis": "9-10", "label": { "formatter": "Target", "color": TARGET_COLOR } }]
            }
        }]
    }))
}

/// Difficulty ribbon chart: 7 moving averages of difficulty at different windows.
/// When short MAs cross below long MAs, it signals miner capitulation.
/// The ribbon's smoothing spans, which the About copy states and a
/// conformance test reads back out of it.
///
/// The two arms differ only in the shortest span, which is easy to describe
/// wrongly and was: the copy claimed daily used "the same counts" as per-block
/// while the builder used 7 rather than 9. Naming them here means the sentence
/// and the arithmetic cannot drift apart silently.
pub const RIBBON_WINDOWS_PER_BLOCK: [usize; 7] = [9, 14, 25, 40, 60, 90, 128];
pub const RIBBON_WINDOWS_DAILY: [usize; 7] = [7, 14, 25, 40, 60, 90, 128];

pub fn difficulty_ribbon_chart(blocks: &[BlockSummary]) -> serde_json::Value {
    if blocks.is_empty() {
        return no_data_chart("Difficulty Ribbon");
    }
    // Need enough blocks for the longest MA (128) to produce meaningful spread
    if blocks.len() < 500 {
        return no_data_chart_with_hint("Difficulty Ribbon", "Select a longer range (3M+) to see the ribbon spread across difficulty adjustments");
    }

    let windows = RIBBON_WINDOWS_PER_BLOCK;
    let colors = [
        "rgba(173,216,255,0.7)", // lightest blue
        "rgba(135,190,255,0.7)",
        "rgba(100,165,255,0.7)",
        "rgba(70,140,240,0.7)",
        "rgba(45,115,220,0.7)",
        "rgba(25,90,200,0.7)",
        "rgba(10,60,170,0.7)", // darkest blue
    ];

    let diff_vals: Vec<f64> = blocks.iter().map(|b| b.difficulty).collect();

    let mut series = Vec::with_capacity(windows.len());
    for (i, &w) in windows.iter().enumerate() {
        let ma = moving_average(&diff_vals, w);
        let ma_str = build_ma_array(blocks, &ma);
        let ma_data = data_array_value(&ma_str);
        series.push(json!({
            "name": format!("{}-block MA", w),
            "type": "line",
            "data": ma_data,
            "lineStyle": { "width": 1.5, "color": colors[i] },
            "itemStyle": { "color": colors[i] },
            "symbol": "none"
        }));
    }

    build_option(json!({
        "xAxis": x_axis_for(false, &[]),
        "yAxis": y_axis_si("Difficulty"),
        "dataZoom": data_zoom(),
        "tooltip": tooltip_axis(),
        "legend": { "show": true },
        "series": series
    }))
}

/// Difficulty ribbon chart from daily aggregates.
pub fn difficulty_ribbon_chart_daily(
    days: &[DailyAggregate],
) -> serde_json::Value {
    if days.is_empty() {
        return no_data_chart("Difficulty Ribbon");
    }

    let windows = RIBBON_WINDOWS_DAILY;
    let colors = [
        "rgba(173,216,255,0.7)",
        "rgba(135,190,255,0.7)",
        "rgba(100,165,255,0.7)",
        "rgba(70,140,240,0.7)",
        "rgba(45,115,220,0.7)",
        "rgba(25,90,200,0.7)",
        "rgba(10,60,170,0.7)",
    ];

    let cats: Vec<String> = days.iter().map(|d| d.date.clone()).collect();
    let diff_vals: Vec<f64> = days.iter().map(|d| d.avg_difficulty).collect();

    let mut series = Vec::with_capacity(windows.len());
    for (i, &w) in windows.iter().enumerate() {
        let ma = moving_average(&diff_vals, w);
        let ma_vals: Vec<serde_json::Value> = ma
            .iter()
            .map(|v| match v {
                Some(x) => json!(x),
                None => json!(null),
            })
            .collect();
        series.push(json!({
            "name": format!("{}-day MA", w),
            "type": "line",
            "data": ma_vals,
            "lineStyle": { "width": 1.5, "color": colors[i] },
            "itemStyle": { "color": colors[i] },
            "symbol": "none"
        }));
    }

    build_option(json!({
        "xAxis": x_axis_for(true, &cats),
        "yAxis": y_axis_si("Difficulty"),
        "dataZoom": data_zoom(),
        "tooltip": tooltip_axis(),
        "legend": { "show": true },
        "series": series
    }))
}

/// Weekend vs weekday activity: grouped bar chart showing average tx count
/// and average fees (BTC) by day of week.
pub fn weekday_activity_chart(blocks: &[BlockSummary]) -> serde_json::Value {
    if blocks.is_empty() {
        return no_data_chart("Weekday Activity");
    }

    // **+3, not +4.** Unix day 0 is 1970-01-01, a Thursday, so `+4` puts
    // Thursday at index 4, which is the 0=Sunday convention. Indexed into
    // `day_names` below, which starts at Monday, that drew every bar one slot
    // to the right: Sunday's blocks under "Mon", Saturday's under "Sun". The
    // daily arm uses chrono's `num_days_from_monday`, which really is
    // Monday-first, so the two arms of one chart disagreed and the answer
    // changed at the 5,000-block resolution switch. `+3` puts Thursday at 3
    // and Monday at 0.
    //
    // Verified against the database, whose `%w` is 0=Sunday:
    // `GROUP BY ((timestamp/86400+3)%7), strftime('%w',...)` pairs index 0
    // with Monday and index 6 with Sunday across all 968,041 rows.
    let mut tx_sums = [0.0f64; 7];
    let mut fee_sums = [0.0f64; 7];
    let mut counts = [0u64; 7];

    for b in blocks {
        let dow = ((b.timestamp / 86400 + 3) % 7) as usize;
        tx_sums[dow] += b.tx_count as f64;
        fee_sums[dow] += b.total_fees as f64 / 100_000_000.0;
        counts[dow] += 1;
    }

    let day_names = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];
    let avg_tx: Vec<f64> = (0..7)
        .map(|i| {
            if counts[i] > 0 {
                round(tx_sums[i] / counts[i] as f64, 1)
            } else {
                0.0
            }
        })
        .collect();
    let avg_fees: Vec<f64> = (0..7)
        .map(|i| {
            if counts[i] > 0 {
                round(fee_sums[i] / counts[i] as f64, 4)
            } else {
                0.0
            }
        })
        .collect();

    build_option(json!({
        "xAxis": {
            "type": "category",
            "data": day_names,
            "axisLabel": { "color": "#d4d4d4" },
            "axisLine": { "lineStyle": { "color": "#7a7a7a" } }
        },
        "yAxis": [
            {
                "type": "value", "name": "Avg Tx Count",
                "nameTextStyle": { "color": "#d4d4d4" },
                "axisLabel": { "color": "#d4d4d4" },
                "axisLine": { "lineStyle": { "color": "#7a7a7a" } },
                "splitLine": { "lineStyle": { "color": "rgba(255,255,255,0.10)", "type": "dashed" } }
            },
            {
                "type": "value", "name": "Avg Fees (BTC)",
                "nameTextStyle": { "color": "#d4d4d4" },
                "axisLabel": { "color": "#d4d4d4" },
                "axisLine": { "lineStyle": { "color": "#7a7a7a" } },
                "splitLine": { "show": false }
            }
        ],
        "tooltip": tooltip_axis(),
        "legend": { "show": true },
        "series": [
            {
                "name": "Avg Tx Count", "type": "bar", "data": avg_tx,
                "yAxisIndex": 0,
                "itemStyle": { "color": DATA_COLOR }
            },
            {
                "name": "Avg Fees (BTC)", "type": "bar", "data": avg_fees,
                "yAxisIndex": 1,
                "itemStyle": { "color": "#3b82f6" }
            }
        ]
    }))
}

/// Weekday activity from daily aggregates. Groups by day-of-week using the date string.
pub fn weekday_activity_chart_daily(
    days: &[DailyAggregate],
) -> serde_json::Value {
    if days.is_empty() {
        return no_data_chart("Weekday Activity");
    }

    let mut tx_sums = [0.0f64; 7];
    let mut fee_sums = [0.0f64; 7];
    let mut counts = [0u64; 7];

    for d in days {
        // Parse date to get day of week
        if let Ok(date) = chrono::NaiveDate::parse_from_str(&d.date, "%Y-%m-%d")
        {
            let dow = date.weekday().num_days_from_monday() as usize;
            tx_sums[dow] += d.avg_tx_count * d.block_count as f64;
            fee_sums[dow] += d.total_fees as f64 / 100_000_000.0;
            counts[dow] += d.block_count;
        }
    }

    let day_names = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];
    let avg_tx: Vec<f64> = (0..7)
        .map(|i| {
            if counts[i] > 0 {
                round(tx_sums[i] / counts[i] as f64, 1)
            } else {
                0.0
            }
        })
        .collect();
    let avg_fees: Vec<f64> = (0..7)
        .map(|i| {
            if counts[i] > 0 {
                round(fee_sums[i] / counts[i] as f64, 4)
            } else {
                0.0
            }
        })
        .collect();

    build_option(json!({
        "xAxis": {
            "type": "category",
            "data": day_names,
            "axisLabel": { "color": "#d4d4d4" },
            "axisLine": { "lineStyle": { "color": "#7a7a7a" } }
        },
        "yAxis": [
            {
                "type": "value", "name": "Avg Tx Count",
                "nameTextStyle": { "color": "#d4d4d4" },
                "axisLabel": { "color": "#d4d4d4" },
                "axisLine": { "lineStyle": { "color": "#7a7a7a" } },
                "splitLine": { "lineStyle": { "color": "rgba(255,255,255,0.10)", "type": "dashed" } }
            },
            {
                "type": "value", "name": "Avg Fees (BTC)",
                "nameTextStyle": { "color": "#d4d4d4" },
                "axisLabel": { "color": "#d4d4d4" },
                "axisLine": { "lineStyle": { "color": "#7a7a7a" } },
                "splitLine": { "show": false }
            }
        ],
        "tooltip": tooltip_axis(),
        "legend": { "show": true },
        "series": [
            {
                "name": "Avg Tx Count", "type": "bar", "data": avg_tx,
                "yAxisIndex": 0,
                "itemStyle": { "color": DATA_COLOR }
            },
            {
                "name": "Avg Fees (BTC)", "type": "bar", "data": avg_fees,
                "yAxisIndex": 1,
                "itemStyle": { "color": "#3b82f6" }
            }
        ]
    }))
}

/// Block time histogram from buckets as percentage.
pub fn block_time_histogram_from_buckets_pct(
    buckets: &[super::HistogramBucket],
) -> serde_json::Value {
    if buckets.is_empty() {
        return no_data_chart("Block Time Distribution (%)");
    }
    let labels: Vec<&str> = buckets.iter().map(|b| b.label.as_str()).collect();
    let total: u64 = buckets.iter().map(|b| b.count).sum();
    if total == 0 {
        return no_data_chart("Block Time Distribution (%)");
    }
    let data: Vec<f64> = buckets
        .iter()
        .map(|b| round(b.count as f64 / total as f64 * 100.0, 2))
        .collect();

    build_option(json!({
        "xAxis": {
            "type": "category", "data": labels,
            "axisLabel": { "color": "rgba(255,255,255,0.6)" },
            "axisLine": { "lineStyle": { "color": "rgba(255,255,255,0.15)" } }
        },
        "yAxis": y_axis("% of Blocks"),
        "tooltip": {
            "trigger": "axis",
            "backgroundColor": "rgba(13,33,55,0.95)",
            "borderColor": "rgba(255,255,255,0.1)",
            "textStyle": { "color": "rgba(255,255,255,0.85)", "fontSize": 12 }
        },
        "series": [{
            "name": "% of Blocks", "type": "bar", "data": data,
            "itemStyle": { "color": DATA_COLOR },
            "markLine": {
                "silent": true, "symbol": "none",
                "lineStyle": { "type": "dashed", "color": TARGET_COLOR, "width": 2 },
                "data": [{ "xAxis": "9-10", "label": { "formatter": "Target", "color": TARGET_COLOR } }]
            }
        }]
    }))
}
