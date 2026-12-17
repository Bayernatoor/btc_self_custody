//! Sweep 16 extended-stats charts, merged-mining commitments, and Horizon
//! soft-fork activation history charts.
//!
//! Every builder here takes a single unified payload (`ExtendedSeriesData` or
//! `MergedMiningSeriesData`) that carries `is_daily: bool`, so per-block and
//! daily resolutions stay guaranteed in sync on series names, units, and math.

use super::*;
use serde_json::{json, Value};

const SATS_PER_BTC: f64 = 100_000_000.0;

fn ext_x_axis(data: &ExtendedSeriesData) -> Value {
    if data.is_daily {
        let cats: Vec<String> =
            data.points.iter().map(|p| p.date.clone()).collect();
        x_axis_for(true, &cats)
    } else {
        x_axis_for(false, &[])
    }
}

fn mm_x_axis(data: &MergedMiningSeriesData) -> Value {
    if data.is_daily {
        let cats: Vec<String> =
            data.points.iter().map(|p| p.date.clone()).collect();
        x_axis_for(true, &cats)
    } else {
        x_axis_for(false, &[])
    }
}

/// Format a point slice as either `[ts_ms, val, height]` (per-block) or bare
/// `val` (daily category axis), matching the rest of `stats::charts`.
fn ext_series_data(data: &ExtendedSeriesData, vals: &[f64]) -> Value {
    if data.is_daily {
        json!(vals)
    } else {
        let pts: Vec<Value> = data
            .points
            .iter()
            .zip(vals.iter())
            .map(|(p, &v)| json!([ts_ms(p.timestamp), v, p.height]))
            .collect();
        Value::Array(pts)
    }
}

fn ext_opt_series_data(
    data: &ExtendedSeriesData,
    vals: &[Option<f64>],
) -> Value {
    if data.is_daily {
        json!(vals)
    } else {
        let pts: Vec<Value> = data
            .points
            .iter()
            .zip(vals.iter())
            .map(|(p, opt)| match opt {
                Some(v) => json!([ts_ms(p.timestamp), v, p.height]),
                None => json!([ts_ms(p.timestamp), Value::Null, p.height]),
            })
            .collect();
        Value::Array(pts)
    }
}

fn mm_series_data(data: &MergedMiningSeriesData, vals: &[f64]) -> Value {
    if data.is_daily {
        json!(vals)
    } else {
        let pts: Vec<Value> = data
            .points
            .iter()
            .zip(vals.iter())
            .map(|(p, &v)| json!([ts_ms(p.timestamp), v, p.height]))
            .collect();
        Value::Array(pts)
    }
}

fn stacked_band(name: &str, data: Value, colour: &str) -> Value {
    json!({
        "name": name,
        "type": "line",
        "data": data,
        "stack": "total",
        "areaStyle": { "opacity": 0.65 },
        "lineStyle": { "width": 1, "color": colour },
        "itemStyle": { "color": colour },
        "symbol": "none"
    })
}

fn line_series(name: &str, data: Value, colour: &str, width: f64) -> Value {
    json!({
        "name": name,
        "type": "line",
        "data": data,
        "lineStyle": { "width": width, "color": colour },
        "itemStyle": { "color": colour },
        "symbol": "none"
    })
}

// ---------------------------------------------------------------------------
// 1. Post-Quantum: Quantum-Exposed BTC Over Time (cumulative UTXO stock)
// ---------------------------------------------------------------------------

/// Cumulative BTC held in outputs whose public key is exposed by construction
/// (`P2PK`, `Taproot (P2TR)`, and `Bare multisig`), computed from `stock_before`
/// plus signed per-block/daily UTXO value deltas.
pub fn pq_exposed_stock_chart(data: &ExtendedSeriesData) -> Value {
    if data.points.is_empty() {
        return no_data_chart("Quantum-Exposed BTC Over Time");
    }

    let mut p2pk = data.stock_before.p2pk_value;
    let mut p2tr = data.stock_before.p2tr_value;
    let mut msig = data.stock_before.multisig_value;

    let mut s_p2pk = Vec::with_capacity(data.points.len());
    let mut s_p2tr = Vec::with_capacity(data.points.len());
    let mut s_msig = Vec::with_capacity(data.points.len());

    for pt in &data.points {
        p2pk += pt.net_p2pk_value;
        p2tr += pt.net_p2tr_value;
        msig += pt.net_multisig_value;
        s_p2pk.push(round((p2pk.max(0) as f64) / SATS_PER_BTC, 2));
        s_p2tr.push(round((p2tr.max(0) as f64) / SATS_PER_BTC, 2));
        s_msig.push(round((msig.max(0) as f64) / SATS_PER_BTC, 2));
    }

    build_option(json!({
        "xAxis": ext_x_axis(data),
        "yAxis": y_axis_si("BTC (unspent)"),
        "dataZoom": data_zoom(),
        "tooltip": tooltip_axis(),
        "legend": { "show": true },
        "series": [
            stacked_band("P2PK", ext_series_data(data, &s_p2pk), P2PK_COLOR),
            stacked_band("Taproot (P2TR)", ext_series_data(data, &s_p2tr), P2TR_COLOR),
            stacked_band("Bare multisig", ext_series_data(data, &s_msig), MULTISIG_COLOR),
        ]
    }))
}

// ---------------------------------------------------------------------------
// 2. Network: UTXO Set Value by Script Type (full supply stock)
// ---------------------------------------------------------------------------

/// Cumulative BTC held in the UTXO set across every script type, reconstructed
/// continuously from genesis via signed per-block value deltas and verified to
/// exact satoshi total parity against Bitcoin Core `dumptxoutset`.
pub fn utxo_value_by_type_chart(data: &ExtendedSeriesData) -> Value {
    if data.points.is_empty() {
        return no_data_chart("UTXO Set Value by Script Type");
    }

    let mut p2wpkh = data.stock_before.p2wpkh_value;
    let mut p2pkh = data.stock_before.p2pkh_value;
    let mut p2sh = data.stock_before.p2sh_value;
    let mut p2wsh = data.stock_before.p2wsh_value;
    let mut p2pk = data.stock_before.p2pk_value;
    let mut p2tr = data.stock_before.p2tr_value;
    let mut other = data.stock_before.multisig_value
        + data.stock_before.p2a_value
        + data.stock_before.other_value;

    let n = data.points.len();
    let mut s_p2wpkh = Vec::with_capacity(n);
    let mut s_p2pkh = Vec::with_capacity(n);
    let mut s_p2sh = Vec::with_capacity(n);
    let mut s_p2wsh = Vec::with_capacity(n);
    let mut s_p2pk = Vec::with_capacity(n);
    let mut s_p2tr = Vec::with_capacity(n);
    let mut s_other = Vec::with_capacity(n);

    for pt in &data.points {
        p2wpkh += pt.net_p2wpkh_value;
        p2pkh += pt.net_p2pkh_value;
        p2sh += pt.net_p2sh_value;
        p2wsh += pt.net_p2wsh_value;
        p2pk += pt.net_p2pk_value;
        p2tr += pt.net_p2tr_value;
        other += pt.net_multisig_value + pt.net_p2a_value + pt.net_other_value;

        s_p2wpkh.push(round((p2wpkh.max(0) as f64) / SATS_PER_BTC, 2));
        s_p2pkh.push(round((p2pkh.max(0) as f64) / SATS_PER_BTC, 2));
        s_p2sh.push(round((p2sh.max(0) as f64) / SATS_PER_BTC, 2));
        s_p2wsh.push(round((p2wsh.max(0) as f64) / SATS_PER_BTC, 2));
        s_p2pk.push(round((p2pk.max(0) as f64) / SATS_PER_BTC, 2));
        s_p2tr.push(round((p2tr.max(0) as f64) / SATS_PER_BTC, 2));
        s_other.push(round((other.max(0) as f64) / SATS_PER_BTC, 2));
    }

    build_option(json!({
        "xAxis": ext_x_axis(data),
        "yAxis": y_axis_si("BTC (unspent)"),
        "dataZoom": data_zoom(),
        "tooltip": tooltip_axis(),
        "legend": { "show": true },
        "series": [
            stacked_band("P2WPKH", ext_series_data(data, &s_p2wpkh), P2WPKH_COLOR),
            stacked_band("P2PKH", ext_series_data(data, &s_p2pkh), P2PKH_COLOR),
            stacked_band("P2SH", ext_series_data(data, &s_p2sh), P2SH_COLOR),
            stacked_band("P2WSH", ext_series_data(data, &s_p2wsh), P2WSH_COLOR),
            stacked_band("P2PK", ext_series_data(data, &s_p2pk), P2PK_COLOR),
            stacked_band("P2TR", ext_series_data(data, &s_p2tr), P2TR_COLOR),
            stacked_band("Multisig & Other", ext_series_data(data, &s_other), MULTISIG_COLOR),
        ]
    }))
}

// ---------------------------------------------------------------------------
// 3. Post-Quantum: Same-TX Address Reuse & Uncompressed Keys
// ---------------------------------------------------------------------------

/// Transactions that send change or payment back to an exact input scriptPubKey
/// within the same transaction, alongside inputs revealing legacy 65-byte
/// uncompressed public keys.
pub fn same_tx_reuse_chart(data: &ExtendedSeriesData) -> Value {
    if data.points.is_empty() {
        return no_data_chart("Same-TX Address Reuse & Uncompressed Keys");
    }

    let reuse: Vec<f64> = data
        .points
        .iter()
        .map(|p| p.same_tx_reuse_tx_count as f64)
        .collect();
    let uncomp: Vec<f64> = data
        .points
        .iter()
        .map(|p| p.uncompressed_pubkey_count as f64)
        .collect();

    let y_label = if data.is_daily {
        "Daily count"
    } else {
        "Count per block"
    };

    build_option(json!({
        "xAxis": ext_x_axis(data),
        "yAxis": y_axis_si(y_label),
        "dataZoom": data_zoom(),
        "tooltip": tooltip_axis(),
        "legend": { "show": true },
        "series": [
            line_series("Same-tx address reuse (txs)", ext_series_data(data, &reuse), DATA_COLOR, 1.8),
            line_series("Uncompressed pubkeys (P2PK + P2PKH)", ext_series_data(data, &uncomp), P2PKH_COLOR, 1.5),
        ]
    }))
}

// ---------------------------------------------------------------------------
// 4. Network: CoinJoin Activity
// ---------------------------------------------------------------------------

/// Detected equal-output CoinJoin transactions (bars) with trailing moving
/// average line.
pub fn coinjoin_activity_chart(data: &ExtendedSeriesData) -> Value {
    if data.points.is_empty() {
        return no_data_chart("CoinJoin Activity");
    }

    let counts: Vec<f64> = data
        .points
        .iter()
        .map(|p| p.coinjoin_tx_count as f64)
        .collect();
    let ma_win = if data.is_daily { 7 } else { 144 };
    let ma_label = if data.is_daily {
        "7d MA"
    } else {
        "144-block MA"
    };
    let ma_vals = moving_average(&counts, ma_win);

    let y_label = if data.is_daily {
        "CoinJoin txs / day"
    } else {
        "CoinJoin txs / block"
    };

    let mut series = vec![json!({
        "name": "CoinJoin txs",
        "type": "bar",
        "data": ext_series_data(data, &counts),
        "itemStyle": { "color": "rgba(6,182,212,0.55)" },
        "large": true
    })];
    if counts.len() >= ma_win {
        series.push(json!({
            "name": ma_label,
            "type": "line",
            "data": ext_opt_series_data(data, &ma_vals),
            "lineStyle": { "width": 2, "color": MA_COLOR },
            "itemStyle": { "color": MA_COLOR },
            "symbol": "none"
        }));
    }

    build_option(json!({
        "xAxis": ext_x_axis(data),
        "yAxis": y_axis_si(y_label),
        "dataZoom": data_zoom(),
        "tooltip": tooltip_axis(),
        "legend": { "show": true },
        "series": series
    }))
}

// ---------------------------------------------------------------------------
// 5. Network: Timelocks & Advanced Spending
// ---------------------------------------------------------------------------

/// Transactions using block-height `nLockTime`, timestamp `nLockTime`,
/// BIP-68/112 relative timelock (`CSV`) inputs, and non-`SIGHASH_ALL` inputs.
pub fn timelocks_spending_chart(data: &ExtendedSeriesData) -> Value {
    if data.points.is_empty() {
        return no_data_chart("Timelocks & Spending Features");
    }

    let lt_h: Vec<f64> = data
        .points
        .iter()
        .map(|p| p.timelock_height_count as f64)
        .collect();
    let lt_t: Vec<f64> = data
        .points
        .iter()
        .map(|p| p.timelock_time_count as f64)
        .collect();
    let csv: Vec<f64> = data
        .points
        .iter()
        .map(|p| p.csv_input_count as f64)
        .collect();
    let sighash: Vec<f64> = data
        .points
        .iter()
        .map(|p| p.sighash_non_all_count as f64)
        .collect();

    let y_label = if data.is_daily {
        "Daily count"
    } else {
        "Count per block"
    };

    build_option(json!({
        "xAxis": ext_x_axis(data),
        "yAxis": y_axis_si(y_label),
        "dataZoom": data_zoom(),
        "tooltip": tooltip_axis(),
        "legend": { "show": true },
        "series": [
            line_series("nLockTime (block height)", ext_series_data(data, &lt_h), P2WPKH_COLOR, 1.8),
            line_series("CSV relative timelock inputs", ext_series_data(data, &csv), P2TR_COLOR, 1.6),
            line_series("Non-SIGHASH_ALL inputs", ext_series_data(data, &sighash), DATA_COLOR, 1.6),
            line_series("nLockTime (Unix time)", ext_series_data(data, &lt_t), P2WSH_COLOR, 1.4),
        ]
    }))
}

// ---------------------------------------------------------------------------
// 6. Network: SegWit v0 vs Taproot Witness Data
// ---------------------------------------------------------------------------

/// Stacked witness byte volume split between SegWit v0 (P2WPKH / P2WSH) and
/// Taproot (SegWit v1 / P2TR, including Ordinals envelopes), in decimal MB.
pub fn witness_split_chart(data: &ExtendedSeriesData) -> Value {
    if data.points.is_empty() {
        return no_data_chart("SegWit v0 vs Taproot Witness Data");
    }

    let v0_mb: Vec<f64> = data
        .points
        .iter()
        .map(|p| round(p.segwit_v0_witness_bytes as f64 / 1_000_000.0, 3))
        .collect();
    let tr_mb: Vec<f64> = data
        .points
        .iter()
        .map(|p| round(p.taproot_witness_bytes as f64 / 1_000_000.0, 3))
        .collect();

    let y_label = if data.is_daily {
        "Witness MB / day"
    } else {
        "Witness MB / block"
    };

    build_option(json!({
        "xAxis": ext_x_axis(data),
        "yAxis": y_axis(y_label),
        "dataZoom": data_zoom(),
        "tooltip": tooltip_axis(),
        "legend": { "show": true },
        "series": [
            stacked_band("SegWit v0 witness", ext_series_data(data, &v0_mb), P2WPKH_COLOR),
            stacked_band("Taproot witness", ext_series_data(data, &tr_mb), P2TR_COLOR),
        ]
    }))
}

// ---------------------------------------------------------------------------
// 7. Fees: Sub-1 sat/vB & Zero-Fee Transactions
// ---------------------------------------------------------------------------

/// Non-coinbase transactions paying strictly under 1 sat/vB (excluding 0-fee)
/// and transactions paying exactly 0 sats in on-chain fees.
pub fn sub1_zerofee_txs_chart(data: &ExtendedSeriesData) -> Value {
    if data.points.is_empty() {
        return no_data_chart("Sub-1 sat/vB & Zero-Fee Transactions");
    }

    let sub1: Vec<f64> = data
        .points
        .iter()
        .map(|p| p.sub1_satvb_tx_count as f64)
        .collect();
    let zero: Vec<f64> = data
        .points
        .iter()
        .map(|p| p.zero_fee_tx_count as f64)
        .collect();

    let y_label = if data.is_daily {
        "Transactions / day"
    } else {
        "Transactions / block"
    };

    build_option(json!({
        "xAxis": ext_x_axis(data),
        "yAxis": y_axis_si(y_label),
        "dataZoom": data_zoom(),
        "tooltip": tooltip_axis(),
        "legend": { "show": true },
        "series": [
            line_series("Sub-1 sat/vB txs", ext_series_data(data, &sub1), RBF_COLOR, 1.8),
            line_series("Zero-fee txs", ext_series_data(data, &zero), DATA_COLOR, 1.5),
        ]
    }))
}

// ---------------------------------------------------------------------------
// 8. Fees: Cumulative Unclaimed Block Rewards
// ---------------------------------------------------------------------------

/// Running cumulative BTC permanently left unclaimed when miners under-paid
/// their own coinbase output below `subsidy + fees`.
pub fn unclaimed_rewards_chart(data: &ExtendedSeriesData) -> Value {
    if data.points.is_empty() {
        return no_data_chart("Cumulative Unclaimed Block Rewards");
    }

    let mut running = data.stock_before.unclaimed_reward_sats;
    let mut vals = Vec::with_capacity(data.points.len());
    for pt in &data.points {
        running = running.saturating_add(pt.unclaimed_reward_sats);
        vals.push(round(running as f64 / SATS_PER_BTC, 4));
    }

    let mut y = y_axis("Cumulative BTC unclaimed");
    if let Some(obj) = y.as_object_mut() {
        obj.insert("scale".to_string(), json!(true));
    }

    build_option(json!({
        "xAxis": ext_x_axis(data),
        "yAxis": y,
        "dataZoom": data_zoom(),
        "tooltip": tooltip_axis(),
        "legend": { "show": true },
        "series": [json!({
            "name": "Cumulative unclaimed BTC",
            "type": "line",
            "step": "end",
            "data": ext_series_data(data, &vals),
            "lineStyle": { "width": 2, "color": TARGET_COLOR },
            "itemStyle": { "color": TARGET_COLOR },
            "areaStyle": { "color": "rgba(231,76,60,0.12)" },
            "symbol": "none"
        })]
    }))
}

// ---------------------------------------------------------------------------
// 9. Mining: Merged Mining Commitments (Coinbase OP_RETURN tags)
// ---------------------------------------------------------------------------

/// Blocks carrying merged-mining commitments in coinbase `OP_RETURN` outputs
/// for Rootstock (RSK), CoreDAO, exSat, Hathor, and Syscoin.
///
/// Daily mode plots blocks per UTC day; per-block mode smooths binary 0/1 flags
/// into a trailing 12-block (~2h) rolling count so the five lines stay readable
/// rather than overlapping vertical spikes.
pub fn merged_mining_tags_chart(data: &MergedMiningSeriesData) -> Value {
    if data.points.is_empty() {
        return no_data_chart("Merged Mining Commitments");
    }

    let rolling_or_daily = |raw: &[u64]| -> Vec<f64> {
        if data.is_daily {
            return raw.iter().map(|&v| v as f64).collect();
        }
        const WIN: usize = 12;
        let mut out = Vec::with_capacity(raw.len());
        let mut sum = 0u64;
        for i in 0..raw.len() {
            sum += raw[i];
            if i >= WIN {
                sum -= raw[i - WIN];
            }
            // Scale the initial partial window (0..WIN-1) to a 12-block
            // equivalent rate so the left edge never fakes a 0-to-12 ramp (F8).
            let val = if i + 1 < WIN {
                round(sum as f64 * WIN as f64 / (i + 1) as f64, 1)
            } else {
                sum as f64
            };
            out.push(val);
        }
        out
    };

    let rsk_raw: Vec<u64> = data.points.iter().map(|p| p.rsk).collect();
    let core_raw: Vec<u64> = data.points.iter().map(|p| p.core_dao).collect();
    let exsat_raw: Vec<u64> = data.points.iter().map(|p| p.exsat).collect();
    let hathor_raw: Vec<u64> = data.points.iter().map(|p| p.hathor).collect();
    let syscoin_raw: Vec<u64> = data.points.iter().map(|p| p.syscoin).collect();

    let rsk = rolling_or_daily(&rsk_raw);
    let core = rolling_or_daily(&core_raw);
    let exsat = rolling_or_daily(&exsat_raw);
    let hathor = rolling_or_daily(&hathor_raw);
    let syscoin = rolling_or_daily(&syscoin_raw);

    let y_label = if data.is_daily {
        "Blocks / day"
    } else {
        "Blocks (12-block rolling)"
    };

    build_option(json!({
        "xAxis": mm_x_axis(data),
        "yAxis": y_axis(y_label),
        "dataZoom": data_zoom(),
        "tooltip": tooltip_axis(),
        "legend": { "show": true },
        "series": [
            line_series("Rootstock (RSK)", mm_series_data(data, &rsk), DATA_COLOR, 1.8),
            line_series("CoreDAO", mm_series_data(data, &core), P2WPKH_COLOR, 1.7),
            line_series("exSat", mm_series_data(data, &exsat), P2TR_COLOR, 1.6),
            line_series("Hathor", mm_series_data(data, &hathor), P2WSH_COLOR, 1.5),
            line_series("Syscoin", mm_series_data(data, &syscoin), MULTISIG_COLOR, 1.5),
        ]
    }))
}

// ---------------------------------------------------------------------------
// Horizon: Historical Soft-Fork Activation Curve
// ---------------------------------------------------------------------------

/// Bar chart of 2,016-block retarget periods for a historical soft fork or
/// failed proposal, with a horizontal threshold markLine.
pub fn horizon_activation_curve_chart(curve: &HorizonActivationCurve) -> Value {
    if curve.periods.is_empty() {
        return no_data_chart(&curve.name);
    }
    let cats: Vec<String> = curve
        .periods
        .iter()
        .map(|p| format!("#{}", format_num(p.start_height)))
        .collect();
    let bars: Vec<Value> = curve
        .periods
        .iter()
        .map(|p| {
            let (fill, border) = if p.signaled_pct >= curve.threshold_pct {
                ("rgba(52,179,122,0.46)", SIGNAL_YES)
            } else if curve.outcome == "Failed" || curve.outcome == "Cancelled"
            {
                ("rgba(217,99,99,0.46)", TARGET_COLOR)
            } else {
                ("rgba(247,147,26,0.50)", DATA_COLOR)
            };
            json!({
                "value": p.signaled_pct,
                "itemStyle": {
                    "color": fill,
                    "borderColor": border,
                    "borderWidth": 1,
                    "borderRadius": [3, 3, 0, 0]
                }
            })
        })
        .collect();

    build_option(json!({
        "legend": { "show": false },
        "grid": { "left": 54, "right": 28, "top": 28, "bottom": 48 },
        "xAxis": {
            "type": "category",
            "data": cats,
            "axisLabel": { "color": "#b8c7d9", "fontSize": 10, "rotate": 25 },
            "axisLine": { "lineStyle": { "color": "rgba(255,255,255,0.15)" } }
        },
        "yAxis": {
            "type": "value",
            "name": "% of period",
            "min": 0,
            "max": 100,
            "nameTextStyle": { "color": "#d4d4d4" },
            "axisLabel": { "color": "#d4d4d4", "formatter": "{value}%" },
            "splitLine": { "lineStyle": { "color": "rgba(255,255,255,0.06)", "type": "dashed" } }
        },
        "tooltip": {
            "trigger": "axis",
            "axisPointer": { "type": "shadow" },
            "backgroundColor": "#0a1a2e",
            "borderColor": "rgba(255,255,255,0.18)",
            "textStyle": { "color": "#ffffff", "fontSize": 12 }
        },
        "series": [{
            "name": format!("{} signaling", curve.bip),
            "type": "bar",
            "data": bars,
            "barMaxWidth": 36,
            "markLine": {
                "silent": true,
                "symbol": "none",
                "lineStyle": { "color": "#f7931a", "type": "dashed", "width": 1.5 },
                "label": {
                    "formatter": format!("{:.0}% threshold", curve.threshold_pct),
                    "color": "#f7931a",
                    "fontSize": 10
                },
                "data": [{ "yAxis": curve.threshold_pct }]
            }
        }]
    }))
}
