//! The Logbook: range-filtered Bitcoin network observations and block records.
//!
//! Structured in three calm, balanced bands matching the Observatory visual
//! language (`#0d2137` cards, `#0a1a2e` recessed wells, `#f7931a` primary
//! accent):
//! 1. **Headline KPI Strip (6 cards):** Blocks, Transactions, Total Fees,
//!    Avg Fee Rate, Output Volume, and BTC Price (with directional % change).
//! 2. **Notable Records (8-card spotlight + expand toggle):** Clickable
//!    single-block extremes and an on-demand Empty Blocks inspector.
//! 3. **Balanced Breakdown Sections (4 or 8 cards each, zero trailing orphans):**
//!    Block Space & Fees, Adoption & UTXO Flow, Privacy & Script Features,
//!    Embedded Data (led by Total Embedded Data % of chain growth), and
//!    Mining & Market.

use leptos::prelude::*;
use leptos_meta::*;

use super::components::{show_block_detail, show_tx_detail, DataLoadError};
use super::helpers::*;
use super::shared::ObservatoryState;
use crate::stats::server_fns::*;
use crate::stats::types::{
    ExtremesData, MiningPriceSummary, OldestDormantRecord, RangeSummary,
};

// ---------------------------------------------------------------------------
// Period-over-period delta badges
// ---------------------------------------------------------------------------

/// Period-over-period delta badge payload (`text`, `direction`: `Some(true)` up,
/// `Some(false)` down, `None` flat, plus tooltip explaining `%` vs `pp`).
#[derive(Clone, Debug, PartialEq)]
struct DeltaBadge {
    text: String,
    direction: Option<bool>,
    tooltip: &'static str,
}

/// Relative percentage change vs. the immediately preceding equal window.
fn compute_delta(cur: f64, prev: f64) -> Option<DeltaBadge> {
    if !cur.is_finite() || !prev.is_finite() || prev <= 0.0 {
        return None;
    }
    let pct = (cur - prev) / prev * 100.0;
    if !pct.is_finite() || pct.abs() > 9999.0 {
        return None;
    }
    let direction = if pct > 0.05 {
        Some(true)
    } else if pct < -0.05 {
        Some(false)
    } else {
        None
    };
    let text = if pct >= 0.05 {
        format!("+{pct:.1}%")
    } else if pct <= -0.05 {
        format!("{pct:.1}%")
    } else {
        "0.0%".to_string()
    };
    Some(DeltaBadge {
        text,
        direction,
        tooltip: "Relative change vs. immediately preceding equal window",
    })
}

/// Percentage-point (`pp`) change for metrics that are already percentages
/// (SegWit %, RBF %, Weight Utilization %), avoiding ambiguous "% of a %".
fn compute_pp_delta(cur_pct: f64, prev_pct: f64) -> Option<DeltaBadge> {
    if !cur_pct.is_finite() || !prev_pct.is_finite() {
        return None;
    }
    // Suppress when the prior window had zero adoption (e.g. pre-SegWit era).
    if prev_pct <= 0.0 && cur_pct <= 0.0 {
        return None;
    }
    let diff = cur_pct - prev_pct;
    if !diff.is_finite() || diff.abs() > 100.0 {
        return None;
    }
    let direction = if diff > 0.05 {
        Some(true)
    } else if diff < -0.05 {
        Some(false)
    } else {
        None
    };
    let text = if diff >= 0.05 {
        format!("+{diff:.1} pp")
    } else if diff <= -0.05 {
        format!("{diff:.1} pp")
    } else {
        "0.0 pp".to_string()
    };
    Some(DeltaBadge {
        text,
        direction,
        tooltip:
            "Percentage-point change vs. immediately preceding equal window",
    })
}

fn format_price_change_badge(
    price_start: f64,
    price_end: f64,
    price_change_pct: f64,
) -> Option<DeltaBadge> {
    if price_start <= 0.0 || price_end <= 0.0 || !price_change_pct.is_finite() {
        return None;
    }
    let pct = price_change_pct;
    let direction = if pct > 0.05 {
        Some(true)
    } else if pct < -0.05 {
        Some(false)
    } else {
        None
    };
    let sign = if pct >= 0.0 { "+" } else { "-" };
    let abs_pct = pct.abs();
    // Above +10,000% (>=100x, e.g. ALL from $0.07), a compact `+68.42M%` badge
    // is too easy to misread as `+68.42%`. Show an unmistakable multiplier
    // (`684,214×`) instead.
    let text = if pct >= 10_000.0 {
        let mult = price_end / price_start;
        format!("{}\u{00d7}", format_number(mult.round() as u64))
    } else if abs_pct >= 1000.0 {
        format!("{sign}{}%", format_number(abs_pct.round() as u64))
    } else if abs_pct >= 0.05 {
        format!("{sign}{abs_pct:.1}%")
    } else {
        "0.0%".to_string()
    };
    Some(DeltaBadge {
        text,
        direction,
        tooltip: "Price change from start to end of range",
    })
}

/// Compute the immediately preceding equal-length comparison window for
/// period-over-period delta badges, or `None` when no valid/bounded prior
/// window exists (`ALL`, pre-genesis `10Y`, or custom spans beyond 5 years).
fn prev_window_bounds(from: u64, to: u64) -> Option<(u64, u64)> {
    const GENESIS_TS: u64 = 1_231_006_505;
    const MAX_DELTA_SPAN_SECS: u64 = 5 * 366 * 86_400;
    if from == 0 || to <= from || to == u64::MAX {
        return None;
    }
    let span = to - from;
    if span > MAX_DELTA_SPAN_SECS {
        return None;
    }
    let prev_to = from.saturating_sub(1);
    let prev_from = prev_to.saturating_sub(span);
    if prev_from < GENESIS_TS || prev_from >= prev_to {
        return None;
    }
    Some((prev_from, prev_to))
}

fn delta_badge_class(direction: Option<bool>) -> &'static str {
    match direction {
        Some(true) => "text-[10px] font-mono tabular-nums px-1.5 py-0.5 rounded bg-safe-tint/10 text-safe-text border border-safe-tint/25 shrink-0",
        Some(false) => "text-[10px] font-mono tabular-nums px-1.5 py-0.5 rounded bg-alert-tint/10 text-alert-text border border-alert-tint/25 shrink-0",
        None => "text-[10px] font-mono tabular-nums px-1.5 py-0.5 rounded bg-white/[0.06] text-white/65 border border-white/10 shrink-0",
    }
}

// ---------------------------------------------------------------------------
// Stat card & section header components
// ---------------------------------------------------------------------------

/// Single stat card displaying a label, primary value, optional delta badge,
/// optional subtitle, and optional hover/focus tooltip.
#[component]
fn StatCard(
    #[prop(into)] label: &'static str,
    #[prop(into)] value: Signal<String>,
    #[prop(optional, into)] sub: Option<Signal<String>>,
    #[prop(optional, into)] delta: Option<Signal<Option<DeltaBadge>>>,
    #[prop(optional, into)] tooltip: Option<&'static str>,
    #[prop(optional)] accent: bool,
) -> impl IntoView {
    let card_cls = if accent {
        "min-w-0 overflow-hidden bg-[#0d2137] border border-[#f7931a]/25 rounded-xl p-3 sm:p-4 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70"
    } else {
        "min-w-0 overflow-hidden bg-[#0d2137] border border-white/10 rounded-xl p-3 sm:p-4 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70"
    };
    let val_cls = if accent {
        "text-lg sm:text-xl font-bold text-[#f7931a] font-mono tabular-nums truncate"
    } else {
        "text-base sm:text-lg font-semibold text-[#f7931a] font-mono tabular-nums truncate"
    };

    view! {
        <div
            class=card_cls
            data-tip=tooltip.unwrap_or("")
            tabindex=if tooltip.is_some() { "0" } else { "-1" }
        >
            <div class="flex items-start justify-between gap-1.5 mb-1">
                <p class="text-[10px] sm:text-xs text-white/70 uppercase tracking-wider min-w-0">{label}</p>
                {delta.map(|ds| view! {
                    {move || ds.get().map(|d| {
                        let cls = delta_badge_class(d.direction);
                        view! {
                            <span class=cls data-tip=d.tooltip>{d.text}</span>
                        }
                    })}
                })}
            </div>
            <p class=val_cls>
                {move || value.get()}
            </p>
            {sub.map(|s| view! {
                <p class="text-[10px] sm:text-xs text-white/60 mt-0.5 truncate">
                    {move || s.get()}
                </p>
            })}
        </div>
    }
}

/// Section header spanning all columns in the 4-column breakdown grid.
#[component]
fn SectionHeader(
    #[prop(into)] title: &'static str,
    #[prop(optional, into)] subtitle: Option<&'static str>,
) -> impl IntoView {
    view! {
        <div class="col-span-2 lg:col-span-4 mt-6 first:mt-0">
            <h2 class="text-sm font-semibold text-white/90 uppercase tracking-wider">{title}</h2>
            {subtitle.map(|s| view! {
                <p class="text-xs text-white/65 mt-0.5">{s}</p>
            })}
            <div class="border-b border-white/15 mt-2"></div>
        </div>
    }
}

// ---------------------------------------------------------------------------
// Formatting helpers
// ---------------------------------------------------------------------------

/// Format bytes as human-readable size.
fn fmt_size(bytes: u64) -> String {
    if bytes >= 1_000_000 {
        format!("{:.2} MB", bytes as f64 / 1_000_000.0)
    } else if bytes >= 1_000 {
        format!("{:.1} KB", bytes as f64 / 1_000.0)
    } else {
        format!("{} B", bytes)
    }
}

/// Format satoshis as BTC (or sats below 1 BTC).
fn fmt_btc(sats: u64) -> String {
    let btc = sats as f64 / 100_000_000.0;
    if btc >= 1.0 {
        format!("{:.4} BTC", btc)
    } else {
        format!("{} sats", format_number(sats))
    }
}

/// Format a UNIX timestamp as a short UTC date.
fn fmt_date(ts: u64) -> String {
    if ts == 0 {
        return String::new();
    }
    chrono::DateTime::from_timestamp(ts as i64, 0)
        .map(|dt| dt.format("%b %d, %Y").to_string())
        .unwrap_or_default()
}

/// Format a BTC volume concisely: compact `₿3.54B` at >= 10M BTC, rounded
/// whole-BTC commas at >= 1,000 BTC (no dangling `.0`), and 1 decimal below.
fn fmt_btc_volume(sats: u64) -> String {
    let btc = sats as f64 / 1e8;
    if btc >= 10_000_000.0 {
        format!("\u{20bf}{}", format_compact(btc.round() as u64))
    } else if btc >= 1_000.0 {
        format!("\u{20bf}{}", format_number(btc.round() as u64))
    } else {
        format!("\u{20bf}{}", format_number_f64(btc, 1))
    }
}

/// Format a fee rate in `sat/vB` with thousands separators: 1 decimal below
/// 1,000 sat/vB (`53.0 sat/vB`) and rounded comma-formatted integers at
/// >= 1,000 sat/vB (`1,029,503 sat/vB`).
fn fmt_fee_rate(rate: f64) -> String {
    if rate >= 1_000.0 {
        format!("{} sat/vB", format_number(rate.round() as u64))
    } else {
        format!("{:.1} sat/vB", rate)
    }
}

/// Format a USD boundary price concisely.
fn fmt_usd(price: f64) -> String {
    if price >= 1.0 {
        format!("${}", format_number_f64(price, 0))
    } else if price > 0.0 {
        format!("${price:.2}")
    } else {
        "\u{2014}".to_string()
    }
}

/// Format a historical USD output volume concisely (`$179.39T`, `$48.09B`,
/// `$12.45M`, `$450.2K`, `$8,420`). Returns an empty string for non-positive,
/// sub-cent, or non-finite values so pre-market ranges can fall back cleanly.
fn fmt_usd_volume(usd: f64) -> String {
    if !usd.is_finite() || usd < 0.005 {
        return String::new();
    }
    if usd >= 999.995e9 {
        format!("${:.2}T", usd / 1e12)
    } else if usd >= 999.995e6 {
        format!("${:.2}B", usd / 1e9)
    } else if usd >= 999.95e3 {
        format!("${:.2}M", usd / 1e6)
    } else if usd >= 9_999.5 {
        format!("${:.1}K", usd / 1e3)
    } else if usd >= 0.995 {
        format!("${}", format_number(usd.round() as u64))
    } else {
        format!("${usd:.2}")
    }
}

// ---------------------------------------------------------------------------
// Clickable Record cards (semantic buttons, Readings-aligned recessed wells)
// ---------------------------------------------------------------------------

/// Clickable extreme/record card that opens the block detail modal.
#[component]
fn ExtremeCard(
    #[prop(into)] label: &'static str,
    #[prop(into)] value: String,
    height: u64,
    #[prop(into)] miner: String,
    #[prop(into)] date: String,
    #[prop(optional, into)] tooltip: Option<&'static str>,
) -> impl IntoView {
    let height_str = format_number(height);
    let miner_display = if miner.is_empty() {
        "Unknown".to_string()
    } else {
        miner
    };
    view! {
        <button
            type="button"
            class="w-full text-left bg-[#0a1a2e] border border-white/10 rounded-xl p-3 sm:p-4 hover:border-[#f7931a]/50 hover:bg-[#112d4a] focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 transition-all cursor-pointer"
            data-tip=tooltip.unwrap_or("")
            on:click=move |_| show_block_detail(height)
        >
            <div class="flex items-center justify-between mb-1.5">
                <p class="text-[10px] sm:text-xs text-white/65 uppercase tracking-wider font-medium">{label}</p>
            </div>
            <p class="text-base sm:text-lg font-bold text-[#f7931a] font-mono tabular-nums truncate mb-2">{value}</p>
            <div class="flex items-center justify-between gap-2">
                <span class="text-[11px] text-white/80 font-mono tabular-nums truncate">"Block #"{height_str}</span>
                <span class="text-[11px] text-[#f7931a]/85 truncate text-right font-medium">{miner_display}</span>
            </div>
            <div class="text-[10px] text-white/55 mt-0.5">{date}</div>
        </button>
    }
}

/// Clickable full-width featured strip for the oldest dormant coin moved in the
/// selected range. Rendering it as a horizontal strip below the 4-col Records
/// grid keeps it immediately visible without expanding AND leaves the expanded
/// 20-card Records grid completely orphan-free (5x4 on desktop, 10x2 on mobile).
#[component]
fn OldestDormantCard(rec: OldestDormantRecord) -> impl IntoView {
    let years = rec.coin_age_blocks as f64 / 52_596.0;
    let age_str = if years >= 1.0 {
        format!("{years:.1}y dormant")
    } else {
        format!("{} blocks", format_number(rec.coin_age_blocks))
    };
    let val_str = fmt_btc(rec.value_sats);
    let date_str = fmt_date(rec.timestamp);
    let txid = rec.txid.clone();
    let origin_str = if rec.origin_height > 0 {
        format!("From block #{}", format_number(rec.origin_height))
    } else if rec.height > 0 {
        format!("Confirmed in #{}", format_number(rec.height))
    } else {
        "Confirmed tx".to_string()
    };

    view! {
        <button
            type="button"
            class="mt-3 sm:mt-4 w-full text-left bg-[#0a1a2e] border border-caution-tint/25 rounded-xl px-3.5 py-3 sm:px-4 sm:py-3.5 hover:border-caution-tint/55 hover:bg-[#112d4a] focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 transition-all cursor-pointer flex flex-wrap items-center justify-between gap-x-4 gap-y-1.5"
            data-tip="Oldest 10y+ dormant coin wake observed in this range (click to inspect transaction)"
            on:click=move |_| show_tx_detail(&txid)
        >
            <div class="flex flex-wrap items-center gap-x-3 gap-y-1">
                <span class="text-[10px] sm:text-xs text-caution-text/85 uppercase tracking-wider font-semibold">"Oldest Dormant Coin"</span>
                <span class="text-base sm:text-lg font-bold text-caution-text font-mono tabular-nums">{age_str}</span>
            </div>
            <div class="flex flex-wrap items-center gap-x-4 gap-y-1 text-xs font-mono tabular-nums">
                <span class="text-caution-text font-semibold">{val_str}</span>
                <span class="text-white/75">{origin_str}</span>
                <span class="text-white/55">{date_str}</span>
                <span class="text-[11px] text-[#f7931a] font-sans font-medium">"Inspect tx \u{2192}"</span>
            </div>
        </button>
    }
}

/// Spotlight + expandable grid of clickable record-breaking blocks plus an
/// interactive Empty Blocks drawer.
#[component]
fn ExtremesSection(
    data: ExtremesData,
    from_ts: u64,
    to_ts: u64,
    expanded: ReadSignal<bool>,
    set_expanded: WriteSignal<bool>,
) -> impl IntoView {
    let d = data;
    let (empty_open, set_empty_open) = signal(false);

    let empty_blocks_res = LocalResource::new(move || {
        let open = empty_open.get();
        async move {
            if !open {
                return Ok(Vec::new());
            }
            fetch_empty_blocks(from_ts, to_ts, 50)
                .await
                .map_err(|e| e.to_string())
        }
    });

    #[derive(Clone)]
    struct Card {
        label: &'static str,
        value: String,
        positive: bool,
        height: u64,
        miner: String,
        date: String,
        tooltip: &'static str,
    }

    // Ordered with the 7 headline single-block records first so the collapsed
    // 8-card spotlight (+ Empty Blocks card) shows the strongest extremes in
    // two clean 4-column rows on desktop (4 rows of 2 on mobile).
    let mut cards = vec![
        Card {
            label: "Largest Block",
            value: fmt_size(d.largest_block.value),
            positive: d.largest_block.value > 0,
            height: d.largest_block.height,
            miner: d.largest_block.miner.clone(),
            date: fmt_date(d.largest_block.timestamp),
            tooltip: "Largest single block by serialized byte size (including SegWit witness data)",
        },
        Card {
            label: "Most Transactions",
            value: format_number(d.most_txs.value),
            positive: d.most_txs.value > 0,
            height: d.most_txs.height,
            miner: d.most_txs.miner.clone(),
            date: fmt_date(d.most_txs.timestamp),
            tooltip: "Block with the most transactions",
        },
        Card {
            label: "Highest Fee Block",
            value: fmt_btc(d.highest_fee_block.value),
            positive: d.highest_fee_block.value > 0,
            height: d.highest_fee_block.height,
            miner: d.highest_fee_block.miner.clone(),
            date: fmt_date(d.highest_fee_block.timestamp),
            tooltip: "Block that collected the most total transaction fees",
        },
        Card {
            label: "Peak Median Fee Rate",
            value: fmt_fee_rate(d.peak_fee_rate.value),
            positive: d.peak_fee_rate.value.is_finite() && d.peak_fee_rate.value > 0.0,
            height: d.peak_fee_rate.height,
            miner: d.peak_fee_rate.miner.clone(),
            date: fmt_date(d.peak_fee_rate.timestamp),
            tooltip: "Highest Core vbyte-weighted median fee rate in any single block",
        },
        Card {
            label: "Largest Transaction",
            value: fmt_size(d.largest_tx.value),
            positive: d.largest_tx.value > 0,
            height: d.largest_tx.height,
            miner: d.largest_tx.miner.clone(),
            date: fmt_date(d.largest_tx.timestamp),
            tooltip: "Single largest transaction by raw byte size",
        },
        Card {
            label: "Most Outputs",
            value: format_number(d.most_outputs.value),
            positive: d.most_outputs.value > 0,
            height: d.most_outputs.height,
            miner: d.most_outputs.miner.clone(),
            date: fmt_date(d.most_outputs.timestamp),
            tooltip: "Block that created the most new UTXOs (outputs)",
        },
        Card {
            label: "Highest Value Block",
            value: format!(
                "{} BTC",
                format_number(d.highest_value.value / 100_000_000)
            ),
            positive: d.highest_value.value >= 100_000_000,
            height: d.highest_value.height,
            miner: d.highest_value.miner.clone(),
            date: fmt_date(d.highest_value.timestamp),
            tooltip: "Block with the highest total output value (settlement volume)",
        },
        // Extended / secondary records revealed on expand
        Card {
            label: "Highest Fee Rate (P90)",
            value: fmt_fee_rate(d.peak_p90_fee_rate.value),
            positive: d.peak_p90_fee_rate.value.is_finite() && d.peak_p90_fee_rate.value > 0.0,
            height: d.peak_p90_fee_rate.height,
            miner: d.peak_p90_fee_rate.miner.clone(),
            date: fmt_date(d.peak_p90_fee_rate.timestamp),
            tooltip: "Highest Core vbyte-weighted 90th-percentile fee rate in any single block",
        },
        Card {
            label: "Most Inputs",
            value: format_number(d.most_inputs.value),
            positive: d.most_inputs.value > 0,
            height: d.most_inputs.height,
            miner: d.most_inputs.miner.clone(),
            date: fmt_date(d.most_inputs.timestamp),
            tooltip: "Block that consumed the most UTXOs (inputs)",
        },
        Card {
            label: "Most RBF",
            value: format_number(d.most_rbf.value),
            positive: d.most_rbf.value > 0,
            height: d.most_rbf.height,
            miner: d.most_rbf.miner.clone(),
            date: fmt_date(d.most_rbf.timestamp),
            tooltip: "Block with the most Replace-By-Fee signaling transactions",
        },
        Card {
            label: "Most Taproot Outputs",
            value: format_number(d.most_taproot.value),
            positive: d.most_taproot.value > 0,
            height: d.most_taproot.height,
            miner: d.most_taproot.miner.clone(),
            date: fmt_date(d.most_taproot.timestamp),
            tooltip: "Block that created the most P2TR (Taproot) outputs. Counts outputs created, not inputs spending them",
        },
        Card {
            label: "Most OP_RETURNs",
            value: format_number(d.most_op_returns.value),
            positive: d.most_op_returns.value > 0,
            height: d.most_op_returns.height,
            miner: d.most_op_returns.miner.clone(),
            date: fmt_date(d.most_op_returns.timestamp),
            tooltip: "Block with the most OP_RETURN data outputs",
        },
        Card {
            label: "Most Inscriptions",
            value: format_number(d.most_inscriptions.value),
            positive: d.most_inscriptions.value > 0,
            height: d.most_inscriptions.height,
            miner: d.most_inscriptions.miner.clone(),
            date: fmt_date(d.most_inscriptions.timestamp),
            tooltip: "Block with the most Ordinals inscriptions",
        },
        Card {
            label: "Most Runes",
            value: format_number(d.most_runes.value),
            positive: d.most_runes.value > 0,
            height: d.most_runes.height,
            miner: d.most_runes.miner.clone(),
            date: fmt_date(d.most_runes.timestamp),
            tooltip: "Block with the most Runes protocol outputs",
        },
        Card {
            label: "Highest Unclaimed Reward",
            value: fmt_btc(d.highest_unclaimed_reward.value),
            positive: d.highest_unclaimed_reward.value > 0,
            height: d.highest_unclaimed_reward.height,
            miner: d.highest_unclaimed_reward.miner.clone(),
            date: fmt_date(d.highest_unclaimed_reward.timestamp),
            tooltip: "Block where the miner claimed less than the allowed subsidy plus fees, permanently burning the difference",
        },
        Card {
            label: "Most Sub-1 sat/vB Txs",
            value: format_number(d.most_sub1_satvb.value),
            positive: d.most_sub1_satvb.value > 0,
            height: d.most_sub1_satvb.height,
            miner: d.most_sub1_satvb.miner.clone(),
            date: fmt_date(d.most_sub1_satvb.timestamp),
            tooltip: "Block containing the most non-zero-fee transactions paying strictly under 1 sat/vB",
        },
        Card {
            label: "Most Zero-Fee Txs",
            value: format_number(d.most_zero_fee.value),
            positive: d.most_zero_fee.value > 0,
            height: d.most_zero_fee.height,
            miner: d.most_zero_fee.miner.clone(),
            date: fmt_date(d.most_zero_fee.timestamp),
            tooltip: "Block containing the most non-coinbase transactions paying 0 sats in fees",
        },
        Card {
            label: "Highest CoinJoin Block",
            value: format_number(d.most_coinjoins.value),
            positive: d.most_coinjoins.value > 0,
            height: d.most_coinjoins.height,
            miner: d.most_coinjoins.miner.clone(),
            date: fmt_date(d.most_coinjoins.timestamp),
            tooltip: "Block containing the most heuristic-detected equal-output CoinJoin transactions",
        },
        Card {
            label: "Most Dust Outputs",
            value: format_number(d.most_dust_outputs.value),
            positive: d.most_dust_outputs.value > 0,
            height: d.most_dust_outputs.height,
            miner: d.most_dust_outputs.miner.clone(),
            date: fmt_date(d.most_dust_outputs.timestamp),
            tooltip: "Block creating the most spendable sub-dust outputs (<= 546 sats, excluding OP_RETURN)",
        },
    ];

    cards.retain(|c| c.positive);

    let empty_count = d.empty_block_count;
    let total_blocks = d.block_count;
    let has_empty = empty_count > 0;
    let total_record_cards = cards.len() + usize::from(has_empty);

    // Reserve slot 8 for the Empty Blocks interactive card when present, so
    // the collapsed spotlight shows 8 cards (2x4) and the expanded view shows
    // up to 20 cards (5x4) with zero trailing orphans.
    let spotlight_block_cards = if has_empty { 7 } else { 8 };
    let split_at = cards.len().min(spotlight_block_cards);
    let extra_cards = cards.split_off(split_at);
    let spotlight_cards = cards;
    let spotlight_count = spotlight_cards.len() + usize::from(has_empty);
    let has_more = !extra_cards.is_empty();
    let oldest_dormant = d.oldest_dormant;

    view! {
        <div class="flex flex-wrap items-end justify-between gap-2 mb-3 pb-2.5 border-b border-[#f7931a]/20">
            <div>
                <h2 class="text-sm font-bold text-[#f7931a] uppercase tracking-widest">"Notable Records"</h2>
                <p class="text-xs text-white/65 mt-0.5">"Single-block extremes in the selected range (click any card to inspect the block)"</p>
            </div>
            {has_more.then(|| view! {
                <button
                    type="button"
                    class="inline-flex items-center gap-1.5 px-3 py-1.5 rounded-lg text-xs font-medium bg-[#0a1a2e] text-white/80 hover:text-[#f7931a] border border-white/15 hover:border-[#f7931a]/50 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 transition-colors cursor-pointer"
                    aria-expanded=move || if expanded.get() { "true" } else { "false" }
                    on:click=move |_| set_expanded.update(|v| *v = !*v)
                >
                    {move || if expanded.get() {
                        format!("Show top {spotlight_count} \u{25b4}")
                    } else {
                        format!("Show all {total_record_cards} records \u{25be}")
                    }}
                </button>
            })}
        </div>

        <div class="grid grid-cols-2 lg:grid-cols-4 gap-3 sm:gap-4">
            {spotlight_cards.into_iter().map(|c| {
                view! {
                    <ExtremeCard
                        label=c.label
                        value=c.value
                        height=c.height
                        miner=c.miner
                        date=c.date
                        tooltip=c.tooltip
                    />
                }
            }).collect::<Vec<_>>()}

            // Empty blocks card sits in spotlight slot 8 when present
            {has_empty.then(|| {
                let pct = format!(
                    "{:.2}% of {} blocks",
                    empty_count as f64 / total_blocks.max(1) as f64 * 100.0,
                    format_number(total_blocks),
                );
                view! {
                    <button
                        type="button"
                        class="w-full text-left bg-[#0a1a2e] border border-white/10 rounded-xl p-3 sm:p-4 hover:border-[#f7931a]/50 hover:bg-[#112d4a] focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 transition-all cursor-pointer"
                        data-tip="Blocks with only a coinbase transaction (click to browse recent empty blocks in this range)"
                        aria-expanded=move || if empty_open.get() { "true" } else { "false" }
                        on:click=move |_| set_empty_open.update(|v| *v = !*v)
                    >
                        <div class="flex items-center justify-between gap-2 mb-1.5">
                            <p class="text-[10px] sm:text-xs text-white/65 uppercase tracking-wider font-medium">"Empty Blocks"</p>
                            <span class="text-[10px] text-[#f7931a]/90 font-medium">
                                {move || if empty_open.get() { "Hide \u{25b4}" } else { "List \u{25be}" }}
                            </span>
                        </div>
                        <p class="text-base sm:text-lg font-bold text-[#f7931a] font-mono tabular-nums mb-2">{format_number(empty_count)}</p>
                        <p class="text-[11px] text-white/65 truncate">{pct}</p>
                        <div class="text-[10px] text-white/50 mt-0.5">"Click to browse recent"</div>
                    </button>
                }
            })}

            // Secondary records revealed when expanded
            {move || expanded.get().then(|| {
                let extras = extra_cards.clone();
                view! {
                    {extras.into_iter().map(|c| {
                        view! {
                            <ExtremeCard
                                label=c.label
                                value=c.value
                                height=c.height
                                miner=c.miner
                                date=c.date
                                tooltip=c.tooltip
                            />
                        }
                    }).collect::<Vec<_>>()}
                }
            })}
        </div>

        // Featured full-width Oldest Dormant Coin strip (always visible when present)
        {oldest_dormant.map(|rec| view! { <OldestDormantCard rec=rec/> })}

        // Expandable Empty Blocks list (lazy-loaded on click)
        {move || empty_open.get().then(|| view! {
            <div class="mt-4 bg-[#0a1a2e] border border-white/10 rounded-xl p-3 sm:p-4">
                <div class="flex items-center justify-between gap-2 mb-2.5">
                    <p class="text-xs font-semibold text-white/90 uppercase tracking-wider">
                        {format!("Recent Empty Blocks in Range (showing up to 50 of {})", format_number(empty_count))}
                    </p>
                    <button
                        type="button"
                        class="text-xs text-white/65 hover:text-white cursor-pointer px-2 py-0.5 rounded hover:bg-white/10 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 transition-colors"
                        on:click=move |_| set_empty_open.set(false)
                    >
                        "Close"
                    </button>
                </div>
                {move || match empty_blocks_res.get() {
                    None => view! {
                        <p class="text-xs text-white/60 py-4 text-center animate-pulse">"Loading empty blocks..."</p>
                    }.into_any(),
                    Some(Err(_)) => view! {
                        <p class="text-xs text-alert-text py-3 text-center">"Failed to load empty blocks."</p>
                    }.into_any(),
                    Some(Ok(rows)) if rows.is_empty() => view! {
                        <p class="text-xs text-white/60 py-3 text-center">"No empty blocks found in this range."</p>
                    }.into_any(),
                    Some(Ok(rows)) => view! {
                        <div class="grid grid-cols-1 sm:grid-cols-2 lg:grid-cols-3 gap-1.5 max-h-64 overflow-y-auto pr-1">
                            {rows.into_iter().map(|b| {
                                let h = b.height;
                                let date = fmt_date(b.timestamp);
                                let miner = if b.miner.is_empty() { "Unknown".to_string() } else { b.miner };
                                view! {
                                    <button
                                        type="button"
                                        class="flex items-center justify-between gap-2 px-2.5 py-1.5 rounded-lg bg-white/[0.03] hover:bg-white/[0.08] border border-white/[0.07] hover:border-[#f7931a]/45 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 text-left transition-colors cursor-pointer"
                                        on:click=move |_| show_block_detail(h)
                                    >
                                        <span class="text-xs font-mono tabular-nums text-[#f7931a] font-medium">
                                            {format!("#{}", format_number(h))}
                                        </span>
                                        <span class="text-[11px] text-white/75 truncate flex-1 text-center">{miner}</span>
                                        <span class="text-[10px] font-mono text-white/55 shrink-0">{date}</span>
                                    </button>
                                }
                            }).collect::<Vec<_>>()}
                        </div>
                    }.into_any(),
                }}
            </div>
        })}
    }
}

// ---------------------------------------------------------------------------
// The Logbook page
// ---------------------------------------------------------------------------

/// Range-filtered Bitcoin network observations and clickable block records.
#[component]
pub fn StatsSummaryPage() -> impl IntoView {
    let state = expect_context::<ObservatoryState>();
    let range = state.range;
    let custom_from = state.custom_from;
    let custom_to = state.custom_to;
    let (records_expanded, set_records_expanded) = signal(false);

    // Compute timestamp range from the selected preset or custom dates.
    // For ALL, emit `(0, u64::MAX)` directly so future-stamped blocks or client
    // clock skew can never miss `ALL_RANGE_CACHE_KEY` or truncate the tip.
    // For bounded presets, snap `now` UP to the next hour so cache keys stay
    // stable across range switches without clipping the newest blocks.
    let ts_range = Signal::derive(move || {
        let r = range.get();
        if is_all_range(&r) {
            return (0, u64::MAX);
        }
        let now = chrono::Utc::now().timestamp() as u64;
        let now_rounded = now.div_ceil(3600) * 3600;
        if r == "custom" {
            let from = custom_from
                .get()
                .and_then(|s| super::shared::date_to_ts(&s))
                .unwrap_or(0);
            let to = custom_to
                .get()
                .and_then(|s| super::shared::date_to_ts(&s))
                .map(|t| t + 86_399)
                .unwrap_or(now_rounded);
            return (from, to);
        }
        let seconds = range_to_blocks(&r).saturating_mul(600);
        let from = now_rounded.saturating_sub(seconds);
        (from, now_rounded)
    });

    // Tag each resource result with its requested `(from, to)` so we can tell
    // cleanly when a range switch is actively loading while retaining the
    // previous range's values dimmed rather than flashing blank dashes.
    let summary = LocalResource::new(move || {
        let key = ts_range.get();
        async move {
            (
                key,
                fetch_range_summary(key.0, key.1)
                    .await
                    .map_err(|e| e.to_string()),
            )
        }
    });
    let data = Signal::derive(move || summary.get().and_then(|(_, r)| r.ok()));

    // Preceding equal-length window for period-over-period delta badges.
    // Tagged with `key` so stale prior-window rows never produce bogus
    // cross-range deltas during a range transition. Supports spans up to 5Y
    // (cached 1h server-side); 10Y naturally skips via `GENESIS_TS` and wider
    // custom spans stay skipped to bound multi-year SQLite scans.
    let prev_summary = LocalResource::new(move || {
        let key = ts_range.get();
        let (from, to) = key;
        async move {
            let Some((prev_from, prev_to)) = prev_window_bounds(from, to)
            else {
                return (key, None);
            };
            let prev = fetch_range_summary(prev_from, prev_to)
                .await
                .ok()
                .filter(|s| s.block_count > 0);
            (key, prev)
        }
    });
    let prev_data = Signal::derive(move || {
        let cur = ts_range.get();
        prev_summary
            .get()
            .and_then(|(k, v)| (k == cur).then_some(v))
            .flatten()
    });

    let mining_price = LocalResource::new(move || {
        let key = ts_range.get();
        async move {
            (
                key,
                fetch_mining_price_summary(key.0, key.1)
                    .await
                    .map_err(|e| e.to_string()),
            )
        }
    });
    let mp_data =
        Signal::derive(move || mining_price.get().and_then(|(_, r)| r.ok()));

    let extremes_res = LocalResource::new(move || {
        let key = ts_range.get();
        async move {
            (
                key,
                fetch_extremes(key.0, key.1)
                    .await
                    .map_err(|e| e.to_string()),
            )
        }
    });

    // Active range-switch loading state. Gated on `has_any_data` so SSR static
    // HTML never renders dimmed at `opacity-65` with a pulsing "Updating..."
    // badge before WASM hydrates.
    let is_updating = Signal::derive(move || {
        let cur = ts_range.get();
        let sum = summary.get();
        let mp = mining_price.get();
        let ext = extremes_res.get();
        let has_any_data = sum.is_some() || mp.is_some() || ext.is_some();
        if !has_any_data {
            return false;
        }
        let sum_busy = sum.map(|(k, _)| k != cur).unwrap_or(true);
        let mp_busy = mp.map(|(k, _)| k != cur).unwrap_or(true);
        let ext_busy = ext.map(|(k, _)| k != cur).unwrap_or(true);
        sum_busy || mp_busy || ext_busy
    });

    let any_error = Signal::derive(move || {
        let s_err = summary.get().map(|(_, r)| r.is_err()).unwrap_or(false);
        let m_err =
            mining_price.get().map(|(_, r)| r.is_err()).unwrap_or(false);
        let e_err =
            extremes_res.get().map(|(_, r)| r.is_err()).unwrap_or(false);
        s_err || m_err || e_err
    });

    // Signal derivation helpers
    let stat = move |f: fn(&RangeSummary) -> String| -> Signal<String> {
        let d = data;
        Signal::derive(move || {
            d.get()
                .map(|s| f(&s))
                .unwrap_or_else(|| "\u{2014}".to_string())
        })
    };
    let delta_stat =
        move |f: fn(&RangeSummary) -> f64| -> Signal<Option<DeltaBadge>> {
            let cur = data;
            let prev = prev_data;
            Signal::derive(move || {
                let c = cur.get()?;
                let p = prev.get()?;
                compute_delta(f(&c), f(&p))
            })
        };
    let pp_delta_stat =
        move |f: fn(&RangeSummary) -> f64| -> Signal<Option<DeltaBadge>> {
            let cur = data;
            let prev = prev_data;
            Signal::derive(move || {
                let c = cur.get()?;
                let p = prev.get()?;
                compute_pp_delta(f(&c), f(&p))
            })
        };
    let mp_stat =
        move |f: fn(&MiningPriceSummary) -> String| -> Signal<String> {
            let d = mp_data;
            Signal::derive(move || {
                d.get()
                    .map(|s| f(&s))
                    .unwrap_or_else(|| "\u{2014}".to_string())
            })
        };

    // === Band 1: Headline KPIs ===
    let blocks = stat(|s| format_number(s.block_count));
    let blocks_sub = stat(|s| {
        if s.block_count > 1 && s.avg_block_time > 0.0 {
            let total_secs = (s.avg_block_time * 60.0).round() as u64;
            format!("Avg {}:{:02} / block", total_secs / 60, total_secs % 60)
        } else {
            String::new()
        }
    });
    let txs = stat(|s| format_compact(s.total_tx));
    let txs_sub = stat(|s| {
        if s.block_count > 1 && s.avg_block_time > 0.0 {
            let avg_per_blk = s.total_tx as f64 / s.block_count as f64;
            let tps = avg_per_blk / (s.avg_block_time * 60.0);
            format!(
                "{tps:.1} tx/s \u{00b7} {}/blk",
                format_number_f64(avg_per_blk, 0)
            )
        } else {
            format!("{} total", format_number(s.total_tx))
        }
    });
    let total_fees_btc = stat(|s| {
        format!(
            "\u{20bf}{}",
            format_number_f64(s.total_fees as f64 / 100_000_000.0, 2)
        )
    });
    let total_fees_sub =
        stat(|s| format!("{} sats", format_number(s.total_fees)));
    let avg_fee_rate = stat(|s| format!("{:.1} sat/vB", s.avg_fee_rate));
    let avg_fee_rate_sub = stat(|s| {
        let utx = s.total_tx.saturating_sub(s.block_count);
        if utx > 0 {
            format!(
                "Avg {} sats/tx",
                format_number((s.total_fees as f64 / utx as f64).round() as u64)
            )
        } else {
            String::new()
        }
    });
    let total_btc_transferred = stat(|s| {
        if s.total_output_value > 0 {
            format!(
                "\u{20bf}{}",
                format_compact(s.total_output_value / 100_000_000)
            )
        } else {
            "\u{2014}".to_string()
        }
    });
    let total_btc_transferred_sub = Signal::derive(move || {
        let Some(mp) = mp_data.get() else {
            return String::new();
        };
        let usd_str = fmt_usd_volume(mp.total_output_value_usd);
        if !usd_str.is_empty() {
            return format!("~{usd_str} historical");
        }
        data.get()
            .filter(|s| s.total_output_value > 0)
            .map(|s| {
                format!(
                    "\u{20bf}{} non-coinbase",
                    format_number_f64(
                        s.total_output_value as f64 / 100_000_000.0,
                        0
                    )
                )
            })
            .unwrap_or_default()
    });

    // Earliest recorded daily market close (`2010-08-18T00:00:00Z`).
    const FIRST_MARKET_PRICE_TS: u64 = 1_282_089_600;

    // Headline BTC Price card: end price + directional % / multiplier badge + start -> end
    let price_end = mp_stat(|s| fmt_usd(s.price_end));
    let price_delta = Signal::derive(move || {
        let s = mp_data.get()?;
        format_price_change_badge(
            s.price_start,
            s.price_end,
            s.price_change_pct,
        )
    });
    let price_headline_sub = Signal::derive(move || {
        let Some(s) = mp_data.get() else {
            return String::new();
        };
        let (from, _) = ts_range.get();
        if s.price_start > 0.0 {
            if from < FIRST_MARKET_PRICE_TS {
                format!("From {} (Aug 2010)", fmt_usd(s.price_start))
            } else {
                format!("From {}", fmt_usd(s.price_start))
            }
        } else if s.price_end > 0.0 {
            "Pre-market start".to_string()
        } else {
            "No market price in range".to_string()
        }
    });

    // === Band 3.1: Block Space & Fees (4 cards) ===
    let avg_size = stat(|s| {
        if s.block_count > 0 {
            format!(
                "{:.2} MB",
                s.total_size as f64 / s.block_count as f64 / 1_000_000.0
            )
        } else {
            "\u{2014}".to_string()
        }
    });
    let avg_size_sub = stat(|s| {
        if s.block_count > 0 {
            format!(
                "{} avg txs/block",
                format_number_f64(s.total_tx as f64 / s.block_count as f64, 1)
            )
        } else {
            String::new()
        }
    });
    let weight_util = stat(|s| {
        if s.block_count > 0 {
            format!(
                "{:.1}%",
                s.total_weight as f64 / s.block_count as f64 / 4_000_000.0
                    * 100.0
            )
        } else {
            "\u{2014}".to_string()
        }
    });
    let weight_util_sub =
        Signal::derive(|| "of 4 MWU consensus limit".to_string());
    let chain_growth = stat(|s| format_data_size(s.total_size));
    let chain_growth_sub =
        Signal::derive(|| "Raw block data added".to_string());
    let avg_fees_per_block_btc = stat(|s| {
        if s.block_count > 0 {
            let sats = s.total_fees as f64 / s.block_count as f64;
            format!("\u{20bf}{}", format_number_f64(sats / 100_000_000.0, 4))
        } else {
            "\u{2014}".to_string()
        }
    });
    let avg_fees_per_block_sub = stat(|s| {
        if s.block_count > 0 {
            format!(
                "Avg median tx fee: {} sats",
                format_number(s.avg_median_fee.round() as u64)
            )
        } else {
            String::new()
        }
    });

    // === Band 3.2: Adoption & UTXO Flow (8 cards) ===
    let segwit_pct = stat(|s| {
        let utx = s.total_tx.saturating_sub(s.block_count);
        if utx > 0 {
            format!("{:.1}%", s.total_segwit_txs as f64 / utx as f64 * 100.0)
        } else {
            "\u{2014}".to_string()
        }
    });
    let taproot_outputs = stat(|s| format_compact(s.total_taproot_outputs));
    let taproot_sub = stat(|s| {
        format!(
            "Key: {} \u{00b7} Script: {}",
            format_compact(s.total_taproot_keypath),
            format_compact(s.total_taproot_scriptpath)
        )
    });
    let witness_pct = stat(|s| format!("{:.1}%", s.witness_pct));
    let witness_sub = stat(|s| {
        let total = s
            .total_taproot_witness_bytes
            .saturating_add(s.total_segwit_v0_witness_bytes);
        if total > 0 {
            let tr_pct =
                s.total_taproot_witness_bytes as f64 / total as f64 * 100.0;
            let v0_pct = 100.0 - tr_pct;
            format!("TR {tr_pct:.1}% \u{00b7} v0 {v0_pct:.1}%")
        } else {
            "of total block data".to_string()
        }
    });
    let rbf_pct = stat(|s| {
        let utx = s.total_tx.saturating_sub(s.block_count);
        if utx > 0 {
            format!("{:.1}%", s.total_rbf as f64 / utx as f64 * 100.0)
        } else {
            "\u{2014}".to_string()
        }
    });
    let total_inputs = stat(|s| format_compact(s.total_inputs));
    let total_outputs = stat(|s| format_compact(s.total_outputs));
    let net_utxo_change = stat(|s| {
        let n = s.net_utxo_change;
        if n > 0 {
            format!("+{}", format_compact(n as u64))
        } else if n < 0 {
            format!("-{}", format_compact(n.unsigned_abs()))
        } else {
            "0".to_string()
        }
    });
    let net_utxo_sub = stat(|s| {
        let n = s.net_utxo_change;
        let sign = if n > 0 {
            "+"
        } else if n < 0 {
            "-"
        } else {
            ""
        };
        format!("{sign}{} UTXOs", format_number(n.unsigned_abs()))
    });
    let timelocks = stat(|s| format_compact(s.total_timelock_txs));
    let timelocks_sub =
        stat(|s| format!("{} CSV inputs", format_compact(s.total_csv_inputs)));

    // === Band 3.3: Privacy & Script Features (4 cards) ===
    let same_tx_reuse = stat(|s| format_compact(s.total_same_tx_reuse_txs));
    let same_tx_reuse_sub = stat(|s| {
        format!("{} volume", fmt_btc_volume(s.total_same_tx_reuse_value))
    });
    let coinjoin_vol = stat(|s| fmt_btc_volume(s.total_coinjoin_value));
    let coinjoin_sub =
        stat(|s| format!("{} txs", format_compact(s.total_coinjoin_txs)));
    let uncompressed_pubkeys =
        stat(|s| format_compact(s.total_uncompressed_pubkeys));
    let p2a_spends = stat(|s| format_compact(s.total_p2a_spends));

    // === Band 3.4: Embedded Data (8 cards) ===
    let total_embedded_data = stat(|s| {
        let ins_bytes = if s.total_inscription_envelope_bytes > 0 {
            s.total_inscription_envelope_bytes
        } else {
            s.total_inscription_bytes
        };
        format_data_size(ins_bytes.saturating_add(s.total_op_return_bytes))
    });
    let total_embedded_sub = stat(|s| {
        let ins_bytes = if s.total_inscription_envelope_bytes > 0 {
            s.total_inscription_envelope_bytes
        } else {
            s.total_inscription_bytes
        };
        let total = ins_bytes.saturating_add(s.total_op_return_bytes);
        if s.total_size > 0 {
            format!(
                "{:.2}% of chain growth",
                total as f64 / s.total_size as f64 * 100.0
            )
        } else {
            String::new()
        }
    });
    let inscriptions = stat(|s| format_compact(s.total_inscriptions));
    let inscriptions_sub = stat(|s| {
        let bytes = if s.total_inscription_envelope_bytes > 0 {
            s.total_inscription_envelope_bytes
        } else {
            s.total_inscription_bytes
        };
        format!("{} data", format_data_size(bytes))
    });
    let brc20 = stat(|s| format_compact(s.total_brc20));
    let brc20_sub = stat(|s| {
        if s.total_inscriptions > 0 {
            format!(
                "{:.1}% of inscriptions",
                s.total_brc20 as f64 / s.total_inscriptions as f64 * 100.0
            )
        } else {
            String::new()
        }
    });
    let runes = stat(|s| format_compact(s.total_runes));
    let runes_sub =
        stat(|s| format!("{} data", format_data_size(s.total_runes_bytes)));
    let op_return = stat(|s| format_compact(s.total_op_return_count));
    let op_return_sub =
        stat(|s| format!("{} data", format_data_size(s.total_op_return_bytes)));
    let omni = stat(|s| format_compact(s.total_omni));
    let counterparty = stat(|s| format_compact(s.total_counterparty));
    let stamps = stat(|s| format_compact(s.total_stamps));

    // === Band 3.5: Mining & Market (4 cards) ===
    let top_pool = mp_stat(|s| s.top_pool_name.clone());
    let top_pool_sub = mp_stat(|s| {
        format!(
            "{} blocks ({:.1}%)",
            format_number(s.top_pool_blocks),
            s.top_pool_pct
        )
    });
    let pool_count = mp_stat(|s| format_number(s.pool_count));
    let merged_mining_share = stat(|s| {
        if s.block_count > 0 {
            format!(
                "{:.1}%",
                s.merged_mining_blocks as f64 / s.block_count as f64 * 100.0
            )
        } else {
            "\u{2014}".to_string()
        }
    });
    let merged_mining_sub = stat(|s| {
        format!("{} blocks tagged", format_number(s.merged_mining_blocks))
    });
    let boundary_prices = mp_stat(|s| {
        if s.price_start > 0.0 && s.price_end > 0.0 {
            format!(
                "{} \u{2192} {}",
                fmt_usd(s.price_start),
                fmt_usd(s.price_end)
            )
        } else if s.price_end > 0.0 {
            format!("$0 \u{2192} {}", fmt_usd(s.price_end))
        } else {
            "\u{2014}".to_string()
        }
    });
    let boundary_prices_sub = Signal::derive(move || {
        let (from, _) = ts_range.get();
        if mp_data.get().map(|s| s.price_end <= 0.0).unwrap_or(false) {
            "No market price data in range".to_string()
        } else if from < FIRST_MARKET_PRICE_TS {
            "First market close (Aug 2010) to end of range".to_string()
        } else {
            "Daily UTC close at range boundaries".to_string()
        }
    });

    // === Period-over-Period Deltas ===
    let d_blocks = delta_stat(|s| s.block_count as f64);
    let d_txs = delta_stat(|s| s.total_tx as f64);
    let d_total_fees = delta_stat(|s| s.total_fees as f64);
    let d_avg_fee_rate = delta_stat(|s| s.avg_fee_rate);
    let d_volume = delta_stat(|s| s.total_output_value as f64);
    let d_avg_size = delta_stat(|s| {
        if s.block_count > 0 {
            s.total_size as f64 / s.block_count as f64
        } else {
            0.0
        }
    });
    let d_weight_util = pp_delta_stat(|s| {
        if s.block_count > 0 {
            s.total_weight as f64 / s.block_count as f64 / 4_000_000.0 * 100.0
        } else {
            0.0
        }
    });
    let d_segwit = pp_delta_stat(|s| {
        let utx = s.total_tx.saturating_sub(s.block_count);
        if utx > 0 {
            s.total_segwit_txs as f64 / utx as f64 * 100.0
        } else {
            0.0
        }
    });
    let d_taproot = delta_stat(|s| s.total_taproot_outputs as f64);
    let d_rbf = pp_delta_stat(|s| {
        let utx = s.total_tx.saturating_sub(s.block_count);
        if utx > 0 {
            s.total_rbf as f64 / utx as f64 * 100.0
        } else {
            0.0
        }
    });
    let d_inscriptions = delta_stat(|s| s.total_inscriptions as f64);
    let d_runes = delta_stat(|s| s.total_runes as f64);
    let d_coinjoin = delta_stat(|s| s.total_coinjoin_value as f64);
    let d_reuse = delta_stat(|s| s.total_same_tx_reuse_txs as f64);

    view! {
        <Title text="The Logbook: Bitcoin Network Statistics by Range | We Hodl BTC"/>
        <Meta name="description" content="Range-filtered Bitcoin statistics and block records from 2009 to present: transactions, fees, SegWit, Taproot, inscriptions, Runes, and mining pools."/>
        <crate::extras::schema::SocialMeta
            title="The Logbook: Bitcoin Network Statistics by Range | We Hodl BTC"
            description="Range-filtered Bitcoin statistics and block records from 2009 to present: transactions, fees, SegWit, Taproot, inscriptions, Runes, and mining pools."
            url="https://www.wehodlbtc.com/observatory/logbook"
            image="https://www.wehodlbtc.com/api/stats/og/page/logbook.png"
        />
        <Link rel="canonical" href="https://www.wehodlbtc.com/observatory/logbook"/>
        <crate::extras::schema::StaticJsonLd doc=crate::extras::schema::static_docs::DATASET_LOGBOOK/>
        <crate::extras::schema::JsonLd data=crate::extras::schema::observatory_breadcrumbs(&[("The Logbook", "")])/>
        <p class="sr-only">"The Logbook aggregates Bitcoin blockchain statistics and single-block records across any selectable time range from 2009 to present, sourced from an archival Bitcoin Core node. Includes period-over-period delta badges across block space, vbyte-weighted fees, SegWit and Taproot adoption, net UTXO set change, CoinJoin volume, same-tx address reuse, uncompressed public keys, P2A spends, timelocks, embedded protocols, mining pools, and record-breaking block extremes."</p>

        <crate::routes::observatory::shared::ObservatoryPageHeader
            title="The Logbook"
            description="Network observations and block records across any selected time range"
        />

        // Range bar + active block timestamps + live updating indicator.
        // `items-start` keeps the timestamp strip pinned to the preset row
        // when `RangeSelector` opens its second-row Custom date picker.
        <div class="flex flex-wrap items-start justify-between gap-2.5 mb-5">
            <div class="flex flex-wrap items-center gap-2 min-h-[34px]">
                <p class="text-xs text-white/75 font-mono sm:hidden">
                    {move || {
                        data.get()
                            .filter(|s| s.block_count > 0)
                            .map(|s| {
                                let fmt = |ts: u64| {
                                    chrono::DateTime::from_timestamp(ts as i64, 0)
                                        .map(|dt| dt.format("%b %d, %Y").to_string())
                                        .unwrap_or_default()
                                };
                                format!("{} \u{2192} {}", fmt(s.min_timestamp), fmt(s.max_timestamp))
                            })
                            .unwrap_or_default()
                    }}
                </p>
                <p class="hidden sm:block text-xs xl:text-sm text-white/75 font-mono">
                    {move || {
                        data.get()
                            .filter(|s| s.block_count > 0)
                            .map(|s| {
                                let fmt = |ts: u64| {
                                    chrono::DateTime::from_timestamp(ts as i64, 0)
                                        .map(|dt| dt.format("%Y-%m-%d %H:%M UTC").to_string())
                                        .unwrap_or_default()
                                };
                                format!("{} \u{2192} {}", fmt(s.min_timestamp), fmt(s.max_timestamp))
                            })
                            .unwrap_or_default()
                    }}
                </p>
                <span
                    class="inline-flex items-center gap-1 px-2 py-0.5 rounded-full border border-[#f7931a]/40 text-[#f7931a]/90 hover:text-[#f7931a] hover:border-[#f7931a]/70 hover:bg-[#f7931a]/10 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 transition-colors cursor-help"
                    data-tip="Timestamps reflect the actual first and last block mined in this range, not the query boundaries. Bitcoin blocks are mined at irregular intervals so times won\u{2019}t align exactly with midnight."
                    tabindex="0"
                >
                    <span class="text-[11px] font-bold leading-none">"\u{20bf}"</span>
                    <span class="hidden sm:inline text-[10px] font-medium uppercase tracking-wider">"About dates"</span>
                </span>
                <Show when=move || is_updating.get()>
                    <span
                        role="status"
                        aria-live="polite"
                        class="inline-flex items-center gap-1.5 px-2 py-0.5 rounded-full bg-[#f7931a]/15 border border-[#f7931a]/35 text-[10px] font-mono text-[#f7931a] animate-pulse"
                    >
                        <span class="w-1.5 h-1.5 rounded-full bg-[#f7931a]"></span>
                        "Updating..."
                    </span>
                </Show>
            </div>
            <super::shared::RangeSelector hide_cadence=true/>
        </div>

        // Unified error banner covering all 3 Logbook data sources
        <Show when=move || any_error.get()>
            <div class="mb-6">
                <DataLoadError on_retry=Callback::new(move |_| {
                    if summary.get_untracked().map(|(_, r)| r.is_err()).unwrap_or(false) {
                        summary.refetch();
                    }
                    if mining_price.get_untracked().map(|(_, r)| r.is_err()).unwrap_or(false) {
                        mining_price.refetch();
                    }
                    if extremes_res.get_untracked().map(|(_, r)| r.is_err()).unwrap_or(false) {
                        extremes_res.refetch();
                    }
                })/>
            </div>
        </Show>

        // ===================================================================
        // BAND 1: Headline KPI Strip (6 balanced cards: 2x3 mobile, 3x2 md/lg, 6x1 xl+)
        // ===================================================================
        <div
            class=move || {
                if is_updating.get() {
                    "grid grid-cols-2 sm:grid-cols-3 xl:grid-cols-6 gap-3 sm:gap-3.5 mb-6 opacity-65 transition-opacity duration-150"
                } else {
                    "grid grid-cols-2 sm:grid-cols-3 xl:grid-cols-6 gap-3 sm:gap-3.5 mb-6 opacity-100 transition-opacity duration-150"
                }
            }
        >
            <StatCard
                label="Blocks"
                value=blocks
                sub=blocks_sub
                delta=d_blocks
                accent=true
                tooltip="Total number of blocks mined in this range and average inter-block interval (target: 10:00)"
            />
            <StatCard
                label="Transactions"
                value=txs
                sub=txs_sub
                delta=d_txs
                accent=true
                tooltip="Total confirmed transactions (including one coinbase per block) with average throughput"
            />
            <StatCard
                label="Total Fees"
                value=total_fees_btc
                sub=total_fees_sub
                delta=d_total_fees
                accent=true
                tooltip="Sum of all transaction fees paid to miners in this range"
            />
            <StatCard
                label="Avg Fee Rate"
                value=avg_fee_rate
                sub=avg_fee_rate_sub
                delta=d_avg_fee_rate
                accent=true
                tooltip="Average of per-block Core vbyte-weighted median fee rates (excluding empty blocks) in sat/vB"
            />
            <StatCard
                label="Output Volume"
                value=total_btc_transferred
                sub=total_btc_transferred_sub
                delta=d_volume
                accent=true
                tooltip="Sum of all non-coinbase output values (includes change outputs, so the same BTC can be counted multiple times). Historical USD values each block's volume at that UTC day's BTC/USD close (from Aug 2010)."
            />
            <StatCard
                label="BTC Price"
                value=price_end
                sub=price_headline_sub
                delta=price_delta
                accent=true
                tooltip="BTC/USD daily UTC close at the end of the range and percentage change since range start"
            />
        </div>

        // ===================================================================
        // BAND 2: Notable Records (8-card spotlight + expandable full set)
        // ===================================================================
        <div
            class=move || {
                if is_updating.get() {
                    "bg-[#0d2137] border border-[#f7931a]/25 rounded-2xl p-4 sm:p-5 mb-6 opacity-65 transition-opacity duration-150"
                } else {
                    "bg-[#0d2137] border border-[#f7931a]/25 rounded-2xl p-4 sm:p-5 mb-6 opacity-100 transition-opacity duration-150"
                }
            }
        >
            {move || match extremes_res.get() {
                None => view! {
                    <div class="mb-3 pb-2.5 border-b border-[#f7931a]/20">
                        <h2 class="text-sm font-bold text-[#f7931a] uppercase tracking-widest">"Notable Records"</h2>
                        <p class="text-xs text-white/65 mt-0.5">"Single-block extremes in the selected range (click any card to inspect the block)"</p>
                    </div>
                    <div class="grid grid-cols-2 lg:grid-cols-4 gap-3 sm:gap-4">
                        {(0..8).map(|_| view! {
                            <div class="bg-[#0a1a2e] border border-white/5 rounded-xl p-4 h-[112px] animate-pulse"></div>
                        }).collect::<Vec<_>>()}
                    </div>
                }.into_any(),
                Some((_, Err(_))) => view! {
                    <div class="mb-3 pb-2.5 border-b border-[#f7931a]/20">
                        <h2 class="text-sm font-bold text-[#f7931a] uppercase tracking-widest">"Notable Records"</h2>
                        <p class="text-xs text-alert-text mt-1">"Failed to load block records for this range."</p>
                    </div>
                }.into_any(),
                Some(((ext_from, ext_to), Ok(d))) => view! {
                    <ExtremesSection
                        data=d
                        from_ts=ext_from
                        to_ts=ext_to
                        expanded=records_expanded
                        set_expanded=set_records_expanded
                    />
                }.into_any(),
            }}
        </div>

        // ===================================================================
        // BAND 3: Balanced Breakdown Sections (4 or 8 cards each, 0 orphans)
        // ===================================================================
        <div
            class=move || {
                if is_updating.get() {
                    "grid grid-cols-2 lg:grid-cols-4 gap-3 sm:gap-4 opacity-65 transition-opacity duration-150"
                } else {
                    "grid grid-cols-2 lg:grid-cols-4 gap-3 sm:gap-4 opacity-100 transition-opacity duration-150"
                }
            }
        >
            <SectionHeader title="Block Space & Fees" subtitle="Block fullness, raw chain growth, and per-block fee economics"/>
            <StatCard label="Avg Block Size" value=avg_size sub=avg_size_sub delta=d_avg_size
                tooltip="Average raw block size in megabytes (not weight-adjusted)"/>
            <StatCard label="Weight Utilization" value=weight_util sub=weight_util_sub delta=d_weight_util
                tooltip="How full blocks are on average, as % of the 4 MWU consensus limit"/>
            <StatCard label="Chain Growth" value=chain_growth sub=chain_growth_sub
                tooltip="Total raw block data added to the chain in this range"/>
            <StatCard label="Avg Fees / Block" value=avg_fees_per_block_btc sub=avg_fees_per_block_sub
                tooltip="Total fees divided by block count, paired with the average per-block median absolute tx fee"/>

            <SectionHeader title="Adoption & UTXO Flow" subtitle="SegWit, Taproot, witness share, RBF signaling, UTXO set changes, and timelocks"/>
            <StatCard label="SegWit Transactions" value=segwit_pct delta=d_segwit
                tooltip="Percentage of non-coinbase transactions with at least one SegWit input"/>
            <StatCard label="Taproot Outputs" value=taproot_outputs sub=taproot_sub delta=d_taproot
                tooltip="Total P2TR outputs created, with key-path vs. script-path spend counts"/>
            <StatCard label="Witness Data" value=witness_pct sub=witness_sub
                tooltip="Witness bytes as percentage of total block size, split between Taproot (v1) and SegWit v0"/>
            <StatCard label="RBF Usage" value=rbf_pct delta=d_rbf
                tooltip="Percentage of non-coinbase transactions signaling Replace-By-Fee (nSequence < 0xFFFFFFFE)"/>
            <StatCard label="Total Inputs" value=total_inputs
                tooltip="Total transaction inputs consumed (UTXOs spent)"/>
            <StatCard label="Total Outputs" value=total_outputs
                tooltip="Total transaction outputs created (new UTXOs)"/>
            <StatCard label="Net UTXO Change" value=net_utxo_change sub=net_utxo_sub
                tooltip="Net change in unspent transaction outputs across all spendable script types (outputs created minus inputs spent)"/>
            <StatCard label="Timelocks & CSV" value=timelocks sub=timelocks_sub
                tooltip="Transactions with non-zero nLockTime (block height or timestamp) plus inputs using BIP-68 CSV relative timelocks"/>

            <SectionHeader title="Privacy & Script Features" subtitle="Address reuse, CoinJoin heuristics, legacy keys, and ephemeral anchors"/>
            <StatCard label="Same-TX Address Reuse" value=same_tx_reuse sub=same_tx_reuse_sub delta=d_reuse
                tooltip="Transactions sending change or funds back to a scriptPubKey already spent in an input of the same transaction"/>
            <StatCard label="CoinJoin Volume" value=coinjoin_vol sub=coinjoin_sub delta=d_coinjoin
                tooltip="Heuristic-detected equal-output CoinJoin transactions and their equal-output volume"/>
            <StatCard label="Uncompressed Pubkeys" value=uncompressed_pubkeys
                tooltip="Inputs revealing legacy 65-byte uncompressed public keys instead of modern 33-byte compressed keys"/>
            <StatCard label="P2A Spends" value=p2a_spends
                tooltip="Inputs spending Pay-to-Anchor (BIP-431 / Core 28+ ephemeral anchor) outputs"/>

            <SectionHeader title="Embedded Data" subtitle="Non-financial protocols and their share of raw block space"/>
            <StatCard label="Total Embedded Data" value=total_embedded_data sub=total_embedded_sub
                tooltip="Combined inscription witness envelopes plus non-coinbase OP_RETURN payload bytes, and their share of raw block data added in this range"/>
            <StatCard label="Inscriptions" value=inscriptions sub=inscriptions_sub delta=d_inscriptions
                tooltip="Ordinals inscriptions parsed from Taproot witness script envelopes (OP_FALSE OP_IF 'ord' ... OP_ENDIF), including multi-envelope witnesses"/>
            <StatCard label="BRC-20" value=brc20 sub=brc20_sub
                tooltip="BRC-20 token operations (a subset of inscriptions with JSON payload)"/>
            <StatCard label="Runes" value=runes sub=runes_sub delta=d_runes
                tooltip="Runes protocol outputs (OP_RETURN OP_13 runestones, active since block 840,000)"/>
            <StatCard label="OP_RETURN Outputs" value=op_return sub=op_return_sub
                tooltip="All non-coinbase OP_RETURN outputs across all protocols (Runes + Omni + Counterparty + other data carriers)"/>
            <StatCard label="Omni Layer" value=omni
                tooltip="Omni Layer protocol transactions (includes early Tether USDT on Bitcoin)"/>
            <StatCard label="Counterparty" value=counterparty
                tooltip="Counterparty protocol transactions (XCP, detected via both cleartext and ARC4-obfuscated CNTRPRTY markers across OP_RETURN and multisig)"/>
            <StatCard label="Bitcoin Stamps" value=stamps
                tooltip="Bitcoin Stamps and SRC-20 transactions (bare-multisig STAMP: images and SRC-20 token payloads)"/>

            <SectionHeader title="Mining & Market" subtitle="Pool distribution, merged mining commitments, and range boundary prices"/>
            <StatCard label="Top Pool" value=top_pool sub=top_pool_sub
                tooltip="Named mining pool that found the most blocks in this range (OCEAN sub-miners grouped under OCEAN)"/>
            <StatCard label="Unique Pools" value=pool_count
                tooltip="Distinct named mining pools identified via payout addresses and coinbase signatures"/>
            <StatCard label="Merged Mining Share" value=merged_mining_share sub=merged_mining_sub
                tooltip="Percentage of blocks carrying a coinbase OP_RETURN merged-mining commitment (Rootstock, CoreDAO, exSat, Hathor, or Syscoin)"/>
            <StatCard label="Boundary Prices" value=boundary_prices sub=boundary_prices_sub
                tooltip="BTC/USD daily UTC close at the beginning and end of the selected range"/>
        </div>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compute_delta_handles_growth_decline_flat_and_zero_prev() {
        let up = compute_delta(120.0, 100.0).unwrap();
        assert_eq!(up.text, "+20.0%");
        assert_eq!(up.direction, Some(true));

        let down = compute_delta(75.0, 100.0).unwrap();
        assert_eq!(down.text, "-25.0%");
        assert_eq!(down.direction, Some(false));

        let flat = compute_delta(100.02, 100.0).unwrap();
        assert_eq!(flat.text, "0.0%");
        assert_eq!(flat.direction, None);

        assert!(compute_delta(10.0, 0.0).is_none());
        assert!(compute_delta(10.0, -5.0).is_none());
        assert!(compute_delta(f64::NAN, 10.0).is_none());
        assert!(compute_delta(200_000.0, 1.0).is_none());
    }

    #[test]
    fn compute_pp_delta_formats_percentage_points_cleanly() {
        let up = compute_pp_delta(84.6, 82.1).unwrap();
        assert_eq!(up.text, "+2.5 pp");
        assert_eq!(up.direction, Some(true));

        let down = compute_pp_delta(61.0, 62.4).unwrap();
        assert_eq!(down.text, "-1.4 pp");
        assert_eq!(down.direction, Some(false));

        let flat = compute_pp_delta(50.02, 50.0).unwrap();
        assert_eq!(flat.text, "0.0 pp");
        assert_eq!(flat.direction, None);

        assert!(compute_pp_delta(0.0, 0.0).is_none());
        assert!(compute_pp_delta(f64::NAN, 10.0).is_none());
    }

    #[test]
    fn format_price_change_badge_switches_to_multiplier_at_100x() {
        let all =
            format_price_change_badge(0.07, 47_895.0, 68_421_328.57).unwrap();
        assert_eq!(all.text, "684,214\u{00d7}");
        assert_eq!(all.direction, Some(true));

        let mid = format_price_change_badge(1000.0, 48_000.0, 4700.0).unwrap();
        assert_eq!(mid.text, "+4,700%");
        assert_eq!(mid.direction, Some(true));

        let down =
            format_price_change_badge(60_000.0, 48_000.0, -20.0).unwrap();
        assert_eq!(down.text, "-20.0%");
        assert_eq!(down.direction, Some(false));
    }

    #[test]
    fn prev_window_bounds_allows_5y_and_skips_10y_and_all() {
        let now: u64 = 1_797_113_200; // 2026-12-12
        let span_2y = 2 * 365 * 86_400;
        let span_5y = 262_800 * 600; // exact range_to_blocks("5y") * 600
        let span_10y = 525_600 * 600;

        assert!(prev_window_bounds(now - span_2y, now).is_some());
        let (p_from, p_to) = prev_window_bounds(now - span_5y, now).unwrap();
        assert_eq!(p_to, now - span_5y - 1);
        assert_eq!(p_to - p_from, span_5y);

        assert!(prev_window_bounds(now - span_10y, now).is_none());
        assert!(prev_window_bounds(0, u64::MAX).is_none());
    }

    #[test]
    fn fmt_usd_volume_formats_all_magnitudes_cleanly() {
        assert_eq!(fmt_usd_volume(179_390_000_000_000.0), "$179.39T");
        assert_eq!(fmt_usd_volume(999_999_000_000.0), "$1.00T");
        assert_eq!(fmt_usd_volume(48_090_000_000.0), "$48.09B");
        assert_eq!(fmt_usd_volume(999_999_000.0), "$1.00B");
        assert_eq!(fmt_usd_volume(12_450_000.0), "$12.45M");
        assert_eq!(fmt_usd_volume(999_999.0), "$1.00M");
        assert_eq!(fmt_usd_volume(450_200.0), "$450.2K");
        assert_eq!(fmt_usd_volume(9_999.6), "$10.0K");
        assert_eq!(fmt_usd_volume(8_420.4), "$8,420");
        assert_eq!(fmt_usd_volume(0.996), "$1");
        assert_eq!(fmt_usd_volume(0.5), "$0.50");
        assert_eq!(fmt_usd_volume(0.001), "");
        assert_eq!(fmt_usd_volume(0.0), "");
        assert_eq!(fmt_usd_volume(-5.0), "");
        assert_eq!(fmt_usd_volume(f64::NAN), "");
        assert_eq!(fmt_usd_volume(f64::INFINITY), "");
    }
}
