//! Stats Summary Dashboard - at-a-glance counters for any time range.
//!
//! Displays aggregate statistics for the selected range, organized into sections:
//! Network (blocks, txs, avg size, block time, TPS, weight utilization, chain growth),
//! Fees (total fees, avg rate, avg per tx, median fee),
//! Adoption (SegWit %, Taproot outputs, witness data %, RBF usage),
//! Embedded Data (inscriptions, BRC-20, Runes, OP_RETURN, Omni, Counterparty),
//! Mining (top pool, unique pool count), and Price (start, end, change).
//!
//! An "Extremes" hero section at the top shows record-breaking blocks (largest
//! block, most transactions, highest fees, etc.) as clickable cards that open
//! the block detail modal.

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
// Stat card component
// ---------------------------------------------------------------------------

/// Period-over-period delta badge payload (`text`, `positive` = `Some(true)` up,
/// `Some(false)` down, `None` flat).
#[derive(Clone, Debug, PartialEq)]
struct DeltaBadge {
    text: String,
    direction: Option<bool>,
}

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
    Some(DeltaBadge { text, direction })
}

/// Single stat card displaying a label, value, optional period-over-period
/// delta badge, optional subtitle, and optional tooltip.
#[component]
fn StatCard(
    #[prop(into)] label: &'static str,
    #[prop(into)] value: Signal<String>,
    #[prop(optional, into)] sub: Option<Signal<String>>,
    #[prop(optional, into)] delta: Option<Signal<Option<DeltaBadge>>>,
    #[prop(optional, into)] tooltip: Option<&'static str>,
) -> impl IntoView {
    view! {
        <div
            class="bg-[#0d2137] border border-white/10 rounded-xl p-3 sm:p-4"
            data-tip=tooltip.unwrap_or("")
            tabindex=if tooltip.is_some() { "0" } else { "-1" }
        >
            <div class="flex items-start justify-between gap-1.5 mb-1">
                <p class="text-[10px] sm:text-xs text-white/70 uppercase tracking-wider">{label}</p>
                {delta.map(|ds| view! {
                    {move || ds.get().map(|d| {
                        let cls = match d.direction {
                            Some(true) => "text-[10px] font-mono tabular-nums px-1.5 py-0.5 rounded bg-emerald-500/15 text-emerald-300 border border-emerald-400/25 shrink-0",
                            Some(false) => "text-[10px] font-mono tabular-nums px-1.5 py-0.5 rounded bg-rose-500/15 text-rose-300 border border-rose-400/25 shrink-0",
                            None => "text-[10px] font-mono tabular-nums px-1.5 py-0.5 rounded bg-white/[0.06] text-white/65 border border-white/10 shrink-0",
                        };
                        view! {
                            <span class=cls data-tip="Change vs. immediately preceding equal window">{d.text}</span>
                        }
                    })}
                })}
            </div>
            <p class="text-base sm:text-lg font-semibold text-[#f7931a] font-mono tabular-nums truncate" title=move || value.get()>
                {move || value.get()}
            </p>
            {sub.map(|s| view! {
                <p class="text-[10px] sm:text-xs text-white/60 mt-0.5 truncate">{move || s.get()}</p>
            })}
        </div>
    }
}

/// Section header within the stats grid.
#[component]
fn SectionHeader(
    #[prop(into)] title: &'static str,
    #[prop(optional, into)] subtitle: Option<&'static str>,
) -> impl IntoView {
    view! {
        <div class="col-span-2 sm:col-span-3 lg:col-span-4 mt-6 first:mt-0">
            <h2 class="text-sm font-semibold text-white/90 uppercase tracking-wider">{title}</h2>
            {subtitle.map(|s| view! {
                <p class="text-xs text-white/65 mt-0.5">{s}</p>
            })}
            <div class="border-b border-white/15 mt-2"></div>
        </div>
    }
}

// ---------------------------------------------------------------------------
// Extreme card: clickable, links to mempool.space block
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

/// Format satoshis as BTC.
fn fmt_btc(sats: u64) -> String {
    let btc = sats as f64 / 100_000_000.0;
    if btc >= 1.0 {
        format!("{:.4} BTC", btc)
    } else {
        format!("{} sats", format_number(sats))
    }
}

/// Format a UNIX timestamp as a short date.
fn fmt_date(ts: u64) -> String {
    if ts == 0 {
        return String::new();
    }
    chrono::DateTime::from_timestamp(ts as i64, 0)
        .map(|dt| dt.format("%b %d, %Y").to_string())
        .unwrap_or_default()
}

/// Clickable extreme/record card that opens the block detail modal on click.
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
    view! {
        <div
            class="bg-[#112d4a] border border-[#f7931a]/15 rounded-xl p-3 sm:p-4 hover:border-[#f7931a]/50 hover:bg-[#153556] transition-all cursor-pointer"
            data-tip=tooltip.unwrap_or("")
            tabindex=if tooltip.is_some() { "0" } else { "-1" }
            on:click=move |_| show_block_detail(height)
        >
            <div class="flex items-center justify-between mb-1.5">
                <p class="text-[10px] sm:text-xs text-[#a3b5c7] uppercase tracking-wider font-medium">{label}</p>
            </div>
            <p class="text-lg sm:text-xl font-bold text-[#f7931a] font-mono tabular-nums truncate mb-2">{value}</p>
            <div class="flex items-center justify-between gap-2">
                <span class="text-[11px] text-white/80 font-mono tabular-nums truncate">"Block #"{height_str}</span>
                <span class="text-[11px] text-[#f7931a]/85 truncate text-right font-medium">{miner}</span>
            </div>
            <div class="text-[10px] text-white/60 mt-0.5">{date}</div>
        </div>
    }
}

// ---------------------------------------------------------------------------
// Extremes hero section
// ---------------------------------------------------------------------------

/// Clickable card for the oldest dormant coin moved in the selected range.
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
        format!("From #{}", format_number(rec.origin_height))
    } else if rec.height > 0 {
        format!("Block #{}", format_number(rec.height))
    } else {
        "Confirmed tx".to_string()
    };

    view! {
        <button
            type="button"
            class="w-full text-left bg-[#112d4a] border border-amber-400/25 rounded-xl p-3 sm:p-4 hover:border-amber-300/60 hover:bg-[#153556] focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-amber-300/70 transition-all cursor-pointer"
            data-tip="Oldest 10y+ dormant coin wake observed in this range (click to inspect transaction)"
            on:click=move |_| show_tx_detail(&txid)
        >
            <div class="flex items-center justify-between mb-1.5">
                <p class="text-[10px] sm:text-xs text-amber-200/85 uppercase tracking-wider font-medium">"Oldest Dormant Coin"</p>
            </div>
            <p class="text-lg sm:text-xl font-bold text-amber-300 font-mono tabular-nums truncate mb-2">{age_str}</p>
            <div class="flex items-center justify-between gap-2">
                <span class="text-[11px] text-white/80 font-mono tabular-nums truncate">{origin_str}</span>
                <span class="text-[11px] text-amber-300/90 truncate text-right font-mono">{val_str}</span>
            </div>
            <div class="text-[10px] text-white/60 mt-0.5">{date_str}</div>
        </button>
    }
}

/// Hero section showing record-breaking blocks as a grid of clickable ExtremeCards.
/// Filters out zero-value entries and includes an interactive Empty Blocks drawer.
#[component]
fn ExtremesHero(data: ExtremesData, from_ts: u64, to_ts: u64) -> impl IntoView {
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

    // Build the card list, filtering out zero-value entries
    struct Card {
        label: &'static str,
        value: String,
        height: u64,
        miner: String,
        date: String,
        tooltip: &'static str,
    }

    let mut cards = vec![
        Card {
            label: "Largest Block",
            value: fmt_size(d.largest_block.value),
            height: d.largest_block.height,
            miner: d.largest_block.miner.clone(),
            date: fmt_date(d.largest_block.timestamp),
            tooltip: "Largest single block by serialized byte size (including SegWit witness data)",
        },
        Card {
            label: "Most Transactions",
            value: format_number(d.most_txs.value),
            height: d.most_txs.height,
            miner: d.most_txs.miner.clone(),
            date: fmt_date(d.most_txs.timestamp),
            tooltip: "Block with the most transactions",
        },
        Card {
            label: "Largest Transaction",
            value: fmt_size(d.largest_tx.value),
            height: d.largest_tx.height,
            miner: d.largest_tx.miner.clone(),
            date: fmt_date(d.largest_tx.timestamp),
            tooltip: "Single largest transaction by raw byte size",
        },
        Card {
            label: "Most Inputs",
            value: format_number(d.most_inputs.value),
            height: d.most_inputs.height,
            miner: d.most_inputs.miner.clone(),
            date: fmt_date(d.most_inputs.timestamp),
            tooltip: "Block that consumed the most UTXOs (inputs)",
        },
        Card {
            label: "Most Outputs",
            value: format_number(d.most_outputs.value),
            height: d.most_outputs.height,
            miner: d.most_outputs.miner.clone(),
            date: fmt_date(d.most_outputs.timestamp),
            tooltip: "Block that created the most new UTXOs (outputs)",
        },
        Card {
            label: "Highest Fee Block",
            value: fmt_btc(d.highest_fee_block.value),
            height: d.highest_fee_block.height,
            miner: d.highest_fee_block.miner.clone(),
            date: fmt_date(d.highest_fee_block.timestamp),
            tooltip: "Block that collected the most total transaction fees",
        },
        Card {
            label: "Peak Median Fee Rate",
            value: format!("{:.1} sat/vB", d.peak_fee_rate.value),
            height: d.peak_fee_rate.height,
            miner: d.peak_fee_rate.miner.clone(),
            date: fmt_date(d.peak_fee_rate.timestamp),
            tooltip: "Highest median fee rate in any single block (half of txs paid more than this)",
        },
        Card {
            label: "Highest Fee Rate (P90)",
            value: format!("{} sat/vB", format_number(d.peak_p90_fee_rate.value.round() as u64)),
            height: d.peak_p90_fee_rate.height,
            miner: d.peak_p90_fee_rate.miner.clone(),
            date: fmt_date(d.peak_p90_fee_rate.timestamp),
            tooltip: "Highest 90th-percentile fee rate in any single block (90% of txs paid less than this)",
        },
        Card {
            label: "Most RBF",
            value: format_number(d.most_rbf.value),
            height: d.most_rbf.height,
            miner: d.most_rbf.miner.clone(),
            date: fmt_date(d.most_rbf.timestamp),
            tooltip: "Block with the most Replace-By-Fee signaling transactions",
        },
        Card {
            label: "Most Taproot Outputs",
            value: format_number(d.most_taproot.value),
            height: d.most_taproot.height,
            miner: d.most_taproot.miner.clone(),
            date: fmt_date(d.most_taproot.timestamp),
            tooltip: "Block that created the most P2TR (Taproot) outputs. Counts outputs created, not inputs spending them",
        },
        Card {
            label: "Most OP_RETURNs",
            value: format_number(d.most_op_returns.value),
            height: d.most_op_returns.height,
            miner: d.most_op_returns.miner.clone(),
            date: fmt_date(d.most_op_returns.timestamp),
            tooltip: "Block with the most OP_RETURN data outputs",
        },
        Card {
            label: "Most Inscriptions",
            value: format_number(d.most_inscriptions.value),
            height: d.most_inscriptions.height,
            miner: d.most_inscriptions.miner.clone(),
            date: fmt_date(d.most_inscriptions.timestamp),
            tooltip: "Block with the most Ordinals inscriptions",
        },
        Card {
            label: "Most Runes",
            value: format_number(d.most_runes.value),
            height: d.most_runes.height,
            miner: d.most_runes.miner.clone(),
            date: fmt_date(d.most_runes.timestamp),
            tooltip: "Block with the most Runes protocol outputs",
        },
        Card {
            label: "Highest Value Block",
            value: format!("{} BTC", format_number(d.highest_value.value / 100_000_000)),
            height: d.highest_value.height,
            miner: d.highest_value.miner.clone(),
            date: fmt_date(d.highest_value.timestamp),
            tooltip: "Block with the highest total output value (settlement volume)",
        },
        Card {
            label: "Highest Unclaimed Reward",
            value: fmt_btc(d.highest_unclaimed_reward.value),
            height: d.highest_unclaimed_reward.height,
            miner: d.highest_unclaimed_reward.miner.clone(),
            date: fmt_date(d.highest_unclaimed_reward.timestamp),
            tooltip: "Block where the miner claimed less than the allowed subsidy plus fees, permanently burning the difference",
        },
        Card {
            label: "Most Sub-1 sat/vB Txs",
            value: format_number(d.most_sub1_satvb.value),
            height: d.most_sub1_satvb.height,
            miner: d.most_sub1_satvb.miner.clone(),
            date: fmt_date(d.most_sub1_satvb.timestamp),
            tooltip: "Block containing the most non-zero-fee transactions paying strictly under 1 sat/vB",
        },
        Card {
            label: "Most Zero-Fee Txs",
            value: format_number(d.most_zero_fee.value),
            height: d.most_zero_fee.height,
            miner: d.most_zero_fee.miner.clone(),
            date: fmt_date(d.most_zero_fee.timestamp),
            tooltip: "Block containing the most non-coinbase transactions paying 0 sats in fees",
        },
        Card {
            label: "Highest CoinJoin Block",
            value: format_number(d.most_coinjoins.value),
            height: d.most_coinjoins.height,
            miner: d.most_coinjoins.miner.clone(),
            date: fmt_date(d.most_coinjoins.timestamp),
            tooltip: "Block containing the most heuristic-detected equal-output CoinJoin transactions",
        },
        Card {
            label: "Most Dust Outputs",
            value: format_number(d.most_dust_outputs.value),
            height: d.most_dust_outputs.height,
            miner: d.most_dust_outputs.miner.clone(),
            date: fmt_date(d.most_dust_outputs.timestamp),
            tooltip: "Block creating the most spendable sub-dust outputs (<= 546 sats, excluding OP_RETURN)",
        },
    ];

    // Filter out zero-value cards
    cards.retain(|c| {
        c.value != "0"
            && c.value != "0 sats"
            && c.value != "0.0 sat/vB"
            && c.value != "0 B"
            && c.value != "0 BTC"
    });

    let empty_count = d.empty_block_count;
    let total_blocks = d.block_count;

    view! {
        <div class="grid grid-cols-2 sm:grid-cols-3 lg:grid-cols-4 gap-3 sm:gap-4 mb-2">
            {cards.into_iter().map(|c| {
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

            {d.oldest_dormant.map(|rec| view! { <OldestDormantCard rec=rec/> })}

            // Empty blocks: clickable card expanding a list of recent empty blocks
            {(empty_count > 0).then(|| {
                let pct = format!(
                    "{:.2}% of {} blocks",
                    empty_count as f64 / total_blocks.max(1) as f64 * 100.0,
                    format_number(total_blocks),
                );
                view! {
                    <button
                        type="button"
                        class="text-left bg-[#112d4a] border border-[#f7931a]/15 rounded-xl p-3 sm:p-4 hover:border-[#f7931a]/50 hover:bg-[#153556] focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 transition-all cursor-pointer"
                        data-tip="Blocks with only a coinbase transaction (click to browse recent empty blocks in this range)"
                        aria-expanded=move || if empty_open.get() { "true" } else { "false" }
                        on:click=move |_| set_empty_open.update(|v| *v = !*v)
                    >
                        <div class="flex items-center justify-between gap-2 mb-1.5">
                            <p class="text-[10px] sm:text-xs text-[#a3b5c7] uppercase tracking-wider font-medium">"Empty Blocks"</p>
                            <span class="text-[10px] text-[#f7931a]/90 font-medium">
                                {move || if empty_open.get() { "Hide \u{25b4}" } else { "List \u{25be}" }}
                            </span>
                        </div>
                        <p class="text-lg sm:text-xl font-bold text-[#f7931a] font-mono tabular-nums">{format_number(empty_count)}</p>
                        <p class="text-[11px] text-white/60 mt-1">{pct}</p>
                    </button>
                }
            })}
        </div>

        // Expandable Empty Blocks list (lazy-loaded on click)
        {move || empty_open.get().then(|| view! {
            <div class="mt-4 bg-[#0a1a2e] border border-white/10 rounded-xl p-3 sm:p-4">
                <div class="flex items-center justify-between gap-2 mb-2.5">
                    <p class="text-xs font-semibold text-white/90 uppercase tracking-wider">
                        {format!("Recent Empty Blocks in Range (showing up to 50 of {})", format_number(empty_count))}
                    </p>
                    <button
                        type="button"
                        class="text-xs text-white/65 hover:text-white cursor-pointer px-2 py-0.5 rounded hover:bg-white/10 transition-colors"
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
                        <p class="text-xs text-rose-300 py-3 text-center">"Failed to load empty blocks."</p>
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
                                        class="flex items-center justify-between gap-2 px-2.5 py-1.5 rounded-lg bg-white/[0.03] hover:bg-white/[0.08] border border-white/[0.07] hover:border-[#f7931a]/45 text-left transition-colors cursor-pointer"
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
// Stats Summary page
// ---------------------------------------------------------------------------

/// Stats overview page showing aggregate counters and record-breaking blocks for
/// the currently selected time range. Fetches summary, extremes, and mining/price data.
#[component]
pub fn StatsSummaryPage() -> impl IntoView {
    let state = expect_context::<ObservatoryState>();
    let range = state.range;

    let custom_from = state.custom_from;
    let custom_to = state.custom_to;

    // Compute timestamp range from the selected preset or custom dates.
    // Round `now` to the nearest hour so cache keys stay stable across
    // range switches (otherwise every second produces a new key).
    let ts_range = Signal::derive(move || {
        let r = range.get();
        let now = chrono::Utc::now().timestamp() as u64;
        // Snap UP to the next hour boundary so cache keys stay stable per hour
        // without truncating the most recent 0-59 minutes of confirmed blocks (F8).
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
        let from = if is_all_range(&r) {
            0
        } else {
            let seconds = range_to_blocks(&r).saturating_mul(600);
            now_rounded.saturating_sub(seconds)
        };
        (from, now_rounded)
    });

    // Fetch summary data
    let summary = LocalResource::new(move || {
        let (from, to) = ts_range.get();
        async move {
            fetch_range_summary(from, to)
                .await
                .map_err(|e| e.to_string())
        }
    });

    let data = Signal::derive(move || summary.get().and_then(|r| r.ok()));

    // Immediately preceding equal-length window for period-over-period delta
    // badges. Omitted on ALL range (`from == 0`) or when the prior window would
    // reach before Bitcoin genesis (2009-01-03), which would compare a full
    // period against a truncated or empty pre-genesis window.
    let prev_summary = LocalResource::new(move || {
        let (from, to) = ts_range.get();
        async move {
            const GENESIS_TS: u64 = 1_231_006_505;
            if from == 0 || to <= from {
                return None;
            }
            let span = to - from;
            let prev_to = from.saturating_sub(1);
            let prev_from = prev_to.saturating_sub(span);
            if prev_from < GENESIS_TS || prev_from >= prev_to {
                return None;
            }
            fetch_range_summary(prev_from, prev_to)
                .await
                .ok()
                .filter(|s| s.block_count > 0)
        }
    });
    let prev_data = Signal::derive(move || prev_summary.get().flatten());

    // Fetch mining + price context
    let mining_price = LocalResource::new(move || {
        let (from, to) = ts_range.get();
        async move {
            fetch_mining_price_summary(from, to)
                .await
                .map_err(|e| e.to_string())
        }
    });
    let mp_data =
        Signal::derive(move || mining_price.get().and_then(|r| r.ok()));

    // Fetch extremes with block heights
    let extremes_res = LocalResource::new(move || {
        let (from, to) = ts_range.get();
        async move { fetch_extremes(from, to).await.ok() }
    });

    // Format helper: creates a Signal<String> from a RangeSummary field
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
    let mp_stat =
        move |f: fn(&MiningPriceSummary) -> String| -> Signal<String> {
            let d = mp_data;
            Signal::derive(move || {
                d.get()
                    .map(|s| f(&s))
                    .unwrap_or_else(|| "\u{2014}".to_string())
            })
        };

    // Non-coinbase tx count (for percentages that exclude coinbase)
    let user_tx = move |s: &RangeSummary| -> u64 {
        s.total_tx.saturating_sub(s.block_count)
    };

    // === Network ===
    let blocks = stat(|s| format_number(s.block_count));
    let txs = stat(|s| format_compact(s.total_tx));
    let txs_sub = stat(|s| {
        format!("{} total (incl. coinbase)", format_number(s.total_tx))
    });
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
    let avg_block_time = stat(|s| {
        let total_secs = (s.avg_block_time * 60.0).round() as u64;
        format!("{}:{:02}", total_secs / 60, total_secs % 60)
    });
    let avg_tx_per_block = stat(|s| {
        if s.block_count > 0 {
            format_number_f64(s.total_tx as f64 / s.block_count as f64, 1)
        } else {
            "\u{2014}".to_string()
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
    let chain_growth = stat(|s| format_data_size(s.total_size));
    let avg_tps = stat(|s| {
        if s.block_count > 1 && s.avg_block_time > 0.0 {
            let secs = s.avg_block_time * 60.0;
            let avg_tx_per_block = s.total_tx as f64 / s.block_count as f64;
            format!("{:.1} tx/s", avg_tx_per_block / secs)
        } else {
            "\u{2014}".to_string()
        }
    });

    // === Fees ===
    let total_fees_btc = stat(|s| {
        format!(
            "\u{20bf}{}",
            format_number_f64(s.total_fees as f64 / 100_000_000.0, 2)
        )
    });
    let total_fees_sub =
        stat(|s| format!("{} sats", format_number(s.total_fees)));
    let avg_fee_rate = stat(|s| format!("{:.1} sat/vB", s.avg_fee_rate));
    let avg_fee_per_tx = {
        let d = data;
        Signal::derive(move || {
            d.get()
                .map(|s| {
                    let utx = user_tx(&s);
                    if utx > 0 {
                        format!(
                            "{} sats",
                            format_number(
                                (s.total_fees as f64 / utx as f64).round()
                                    as u64
                            )
                        )
                    } else {
                        "\u{2014}".to_string()
                    }
                })
                .unwrap_or_else(|| "\u{2014}".to_string())
        })
    };
    let avg_median_fee = stat(|s| {
        format!("{} sats", format_number(s.avg_median_fee.round() as u64))
    });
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
            let sats =
                (s.total_fees as f64 / s.block_count as f64).round() as u64;
            format!("{} sats", format_number(sats))
        } else {
            String::new()
        }
    });
    let median_fees_per_block_btc = stat(|s| {
        if s.block_count > 0 {
            format!(
                "\u{20bf}{}",
                format_number_f64(
                    s.median_fee_per_block as f64 / 100_000_000.0,
                    4
                )
            )
        } else {
            "\u{2014}".to_string()
        }
    });
    let median_fees_per_block_sub = stat(|s| {
        if s.block_count > 0 {
            format!("{} sats", format_number(s.median_fee_per_block))
        } else {
            String::new()
        }
    });

    // === Adoption ===
    let segwit_pct = {
        let d = data;
        Signal::derive(move || {
            d.get()
                .map(|s| {
                    let utx = user_tx(&s);
                    if utx > 0 {
                        format!(
                            "{:.1}%",
                            s.total_segwit_txs as f64 / utx as f64 * 100.0
                        )
                    } else {
                        "\u{2014}".to_string()
                    }
                })
                .unwrap_or_else(|| "\u{2014}".to_string())
        })
    };
    let taproot_outputs = stat(|s| format_compact(s.total_taproot_outputs));
    let taproot_sub = stat(|s| {
        format!(
            "Key-path: {}  |  Script-path: {}",
            format_compact(s.total_taproot_keypath),
            format_compact(s.total_taproot_scriptpath)
        )
    });
    let witness_pct = stat(|s| format!("{:.1}%", s.witness_pct));
    let total_inputs = stat(|s| format_compact(s.total_inputs));
    let total_outputs = stat(|s| format_compact(s.total_outputs));
    let rbf_pct = {
        let d = data;
        Signal::derive(move || {
            d.get()
                .map(|s| {
                    let utx = user_tx(&s);
                    if utx > 0 {
                        format!(
                            "{:.1}%",
                            s.total_rbf as f64 / utx as f64 * 100.0
                        )
                    } else {
                        "\u{2014}".to_string()
                    }
                })
                .unwrap_or_else(|| "\u{2014}".to_string())
        })
    };

    // === Embedded Data ===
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

    // === Volume ===
    let total_btc_transferred = stat(|s| {
        if s.total_output_value > 0 {
            format!(
                "\u{20bf}{}",
                format_number_f64(
                    s.total_output_value as f64 / 100_000_000.0,
                    2
                )
            )
        } else {
            "\u{2014}".to_string()
        }
    });

    // === Extended Adoption, Privacy & Script Features ===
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
    let same_tx_reuse = stat(|s| format_compact(s.total_same_tx_reuse_txs));
    let same_tx_reuse_sub = stat(|s| {
        format!(
            "\u{20bf}{} volume",
            format_number_f64(s.total_same_tx_reuse_value as f64 / 1e8, 1)
        )
    });
    let coinjoin_vol = stat(|s| {
        format!(
            "\u{20bf}{}",
            format_number_f64(s.total_coinjoin_value as f64 / 1e8, 1)
        )
    });
    let coinjoin_sub =
        stat(|s| format!("{} txs", format_compact(s.total_coinjoin_txs)));
    let uncompressed_pubkeys =
        stat(|s| format_compact(s.total_uncompressed_pubkeys));
    let p2a_spends = stat(|s| format_compact(s.total_p2a_spends));
    let timelocks = stat(|s| format_compact(s.total_timelock_txs));
    let timelocks_sub =
        stat(|s| format!("{} CSV inputs", format_compact(s.total_csv_inputs)));
    let witness_split = stat(|s| {
        let total = s
            .total_taproot_witness_bytes
            .saturating_add(s.total_segwit_v0_witness_bytes);
        if total > 0 {
            let tr_pct =
                s.total_taproot_witness_bytes as f64 / total as f64 * 100.0;
            let v0_pct = 100.0 - tr_pct;
            format!("{tr_pct:.1}% / {v0_pct:.1}%")
        } else {
            "\u{2014}".to_string()
        }
    });
    let witness_split_sub = stat(|s| {
        format!(
            "TR {} | v0 {}",
            format_data_size(s.total_taproot_witness_bytes),
            format_data_size(s.total_segwit_v0_witness_bytes)
        )
    });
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

    // === Period-over-Period Deltas ===
    let d_blocks = delta_stat(|s| s.block_count as f64);
    let d_txs = delta_stat(|s| s.total_tx as f64);
    let d_avg_size = delta_stat(|s| {
        if s.block_count > 0 {
            s.total_size as f64 / s.block_count as f64
        } else {
            0.0
        }
    });
    let d_weight_util = delta_stat(|s| {
        if s.block_count > 0 {
            s.total_weight as f64 / s.block_count as f64
        } else {
            0.0
        }
    });
    let d_volume = delta_stat(|s| s.total_output_value as f64);
    let d_total_fees = delta_stat(|s| s.total_fees as f64);
    let d_avg_fee_rate = delta_stat(|s| s.avg_fee_rate);
    let d_segwit = delta_stat(|s| {
        let utx = s.total_tx.saturating_sub(s.block_count);
        if utx > 0 {
            s.total_segwit_txs as f64 / utx as f64
        } else {
            0.0
        }
    });
    let d_taproot = delta_stat(|s| s.total_taproot_outputs as f64);
    let d_rbf = delta_stat(|s| {
        let utx = s.total_tx.saturating_sub(s.block_count);
        if utx > 0 {
            s.total_rbf as f64 / utx as f64
        } else {
            0.0
        }
    });
    let d_inscriptions = delta_stat(|s| s.total_inscriptions as f64);
    let d_runes = delta_stat(|s| s.total_runes as f64);
    let d_coinjoin = delta_stat(|s| s.total_coinjoin_value as f64);
    let d_reuse = delta_stat(|s| s.total_same_tx_reuse_txs as f64);

    // === Mining ===
    let top_pool = mp_stat(|s| s.top_pool_name.clone());
    let top_pool_sub = mp_stat(|s| {
        format!(
            "{} blocks ({:.1}%)",
            format_number(s.top_pool_blocks),
            s.top_pool_pct
        )
    });
    let pool_count = mp_stat(|s| format_number(s.pool_count));

    // === Price ===
    let price_start = mp_stat(|s| {
        if s.price_start >= 1.0 {
            format!("${}", format_number_f64(s.price_start, 0))
        } else if s.price_start > 0.0 {
            format!("${:.4}", s.price_start)
        } else {
            "$0".to_string()
        }
    });
    let price_end = mp_stat(|s| {
        if s.price_end >= 1.0 {
            format!("${}", format_number_f64(s.price_end, 0))
        } else if s.price_end > 0.0 {
            format!("${:.4}", s.price_end)
        } else {
            "\u{2014}".to_string()
        }
    });
    let price_change = mp_stat(|s| {
        if s.price_start > 0.0 {
            let sign = if s.price_change_pct >= 0.0 { "+" } else { "" };
            format!("{sign}{:.1}%", s.price_change_pct)
        } else if s.price_end > 0.0 {
            // Start is $0 (pre-exchange), end has a price
            "\u{221e}".to_string() // infinity symbol
        } else {
            "\u{2014}".to_string()
        }
    });

    view! {
        <Title text="The Logbook: Bitcoin Network Statistics by Range | We Hodl BTC"/>
        <Meta name="description" content="Range-filtered Bitcoin network observations and clickable block records from 2009 to present: transactions, Core vbyte-weighted fees, SegWit and Taproot adoption, inscriptions, Runes, Counterparty, Bitcoin Stamps, mining pools, and price boundaries."/>
        <crate::extras::schema::SocialMeta
            title="The Logbook: Bitcoin Network Statistics by Range | We Hodl BTC"
            description="Range-filtered Bitcoin network observations and clickable block records from 2009 to present: transactions, Core vbyte-weighted fees, SegWit and Taproot adoption, inscriptions, Runes, Counterparty, Bitcoin Stamps, mining pools, and price boundaries."
            url="https://www.wehodlbtc.com/observatory/logbook"
        />
        <Link rel="canonical" href="https://www.wehodlbtc.com/observatory/logbook"/>

        <crate::routes::observatory::shared::ObservatoryPageHeader
            title="The Logbook"
            description="Network observations across any selected time range"
        />
        <div class="flex flex-wrap items-center justify-between gap-2.5 mb-4">
            <div class="flex items-center gap-1.5">
                // Short dates on mobile, full timestamps on desktop
                <p class="text-xs text-white/75 font-mono sm:hidden">
                    {move || {
                        data.get().map(|s| {
                            let fmt = |ts: u64| {
                                chrono::DateTime::from_timestamp(ts as i64, 0)
                                    .map(|dt| dt.format("%b %d, %Y").to_string())
                                    .unwrap_or_default()
                            };
                            format!("{} \u{2192} {}", fmt(s.min_timestamp), fmt(s.max_timestamp))
                        }).unwrap_or_default()
                    }}
                </p>
                <p class="hidden sm:block text-xs xl:text-sm text-white/75 font-mono">
                    {move || {
                        data.get().map(|s| {
                            let fmt = |ts: u64| {
                                chrono::DateTime::from_timestamp(ts as i64, 0)
                                    .map(|dt| dt.format("%Y-%m-%d %H:%M UTC").to_string())
                                    .unwrap_or_default()
                            };
                            format!("{} \u{2192} {}", fmt(s.min_timestamp), fmt(s.max_timestamp))
                        }).unwrap_or_default()
                    }}
                </p>
                // Pill with Bitcoin glyph + label on desktop so users notice
                // the date-range explanation (most missed it as a bare icon).
                <span
                    class="hidden sm:inline-flex items-center gap-1.5 px-2 py-0.5 rounded-full border border-[#f7931a]/40 text-[#f7931a]/90 hover:text-[#f7931a] hover:border-[#f7931a]/70 hover:bg-[#f7931a]/10 transition-colors cursor-help"
                    data-tip="Timestamps reflect the actual first and last block mined in this range, not the query boundaries. Bitcoin blocks are mined at irregular intervals so times won\u{2019}t align exactly with midnight."
                    tabindex="0"
                >
                    <span class="text-[11px] font-bold leading-none">"\u{20bf}"</span>
                    <span class="text-[10px] font-medium uppercase tracking-wider">"About dates"</span>
                </span>
            </div>
            <super::shared::RangeSelector/>
        </div>

        // Error state
        {move || {
            let has_error = summary.get().map(|r| r.is_err()).unwrap_or(false);
            if has_error {
                view! {
                    <div class="mb-6">
                        <DataLoadError on_retry=Callback::new(move |_| summary.refetch())/>
                    </div>
                }.into_any()
            } else {
                view! { <div></div> }.into_any()
            }
        }}

        // ===================================================================
        // EXTREMES: Hero section at top, clickable cards with block links
        // ===================================================================
        <div class="bg-[#0d2137] border border-[#f7931a]/25 rounded-2xl p-4 sm:p-6 mb-6">
            <h2 class="text-sm font-bold text-[#f7931a] uppercase tracking-widest">"Records"</h2>
            <p class="text-xs text-white/65 mt-0.5 mb-2">"Notable extremes across the selected range (click any card to inspect the block)"</p>
            <div class="border-b border-[#f7931a]/25 mb-4"></div>

            <Suspense fallback=move || view! {
                <div class="grid grid-cols-2 sm:grid-cols-3 lg:grid-cols-4 gap-3 sm:gap-4">
                    {(0..8).map(|_| view! {
                        <div class="bg-[#112d4a] border border-white/5 rounded-xl p-4 h-[88px] animate-pulse"></div>
                    }).collect::<Vec<_>>()}
                </div>
            }>
                {move || {
                    let (from, to) = ts_range.get();
                    let ext = extremes_res.get().flatten();
                    ext.map(|d| view! { <ExtremesHero data=d from_ts=from to_ts=to/> })
                }}
            </Suspense>
        </div>

        // ===================================================================
        // REST OF THE STATS: Network, Fees, Adoption, Embedded, Mining, Price
        // ===================================================================
        <div class="grid grid-cols-2 sm:grid-cols-3 lg:grid-cols-4 gap-3 sm:gap-4">
            <SectionHeader title="Network" subtitle="Block production, size, throughput, and chain growth"/>
            <StatCard label="Blocks" value=blocks delta=d_blocks
                tooltip="Total number of blocks mined in this range"/>
            <StatCard label="Transactions" value=txs sub=txs_sub delta=d_txs
                tooltip="Total transactions including one coinbase per block"/>
            <StatCard label="Avg Block Size" value=avg_size delta=d_avg_size
                tooltip="Average raw block size in megabytes (not weight-adjusted)"/>
            <StatCard label="Avg Block Time" value=avg_block_time
                tooltip="Average time between consecutive blocks (target: 10:00)"/>
            <StatCard label="Avg Txs/Block" value=avg_tx_per_block
                tooltip="Average number of transactions per block including coinbase"/>
            <StatCard label="Weight Utilization" value=weight_util delta=d_weight_util
                tooltip="How full blocks are on average, as % of the 4 MWU consensus limit"/>
            <StatCard label="Chain Growth" value=chain_growth
                tooltip="Total raw block data added to the chain in this range"/>
            <StatCard label="Avg TPS" value=avg_tps
                tooltip="Average transactions per second, derived from avg txs/block divided by avg block time"/>
            <StatCard label="Transaction Volume" value=total_btc_transferred delta=d_volume
                tooltip="Sum of all non-coinbase output values. Includes change outputs, so the same BTC can be counted multiple times"/>

            <SectionHeader title="Fees" subtitle="Miner revenue from transaction fees"/>
            <StatCard label="Total Fees" value=total_fees_btc sub=total_fees_sub delta=d_total_fees
                tooltip="Sum of all transaction fees paid to miners in this range"/>
            <StatCard label="Avg Fee Rate" value=avg_fee_rate delta=d_avg_fee_rate
                tooltip="Average of per-block vbyte-weighted median fee rates (Bitcoin Core method, excluding empty coinbase-only blocks) in satoshis per virtual byte"/>
            <StatCard label="Avg Fee/Tx" value=avg_fee_per_tx
                tooltip="Total fees divided by non-coinbase transaction count"/>
            <StatCard label="Avg Median Fee" value=avg_median_fee
                tooltip="Average of per-block median absolute fees in satoshis (excluding empty coinbase-only blocks)"/>
            <StatCard label="Avg Fees/Block" value=avg_fees_per_block_btc sub=avg_fees_per_block_sub
                tooltip="Total fees in this range divided by the number of blocks"/>
            <StatCard label="Median Fees/Block" value=median_fees_per_block_btc sub=median_fees_per_block_sub
                tooltip="Median of per-block total fees across blocks in this range"/>

            <SectionHeader title="Adoption & Privacy" subtitle="SegWit, Taproot, UTXO set changes, CoinJoins, timelocks, and script features"/>
            <StatCard label="SegWit Transactions" value=segwit_pct delta=d_segwit
                tooltip="Percentage of transactions with at least one SegWit input. A transaction counts even if it also creates legacy outputs, so this is higher than SegWit's share of total outputs"/>
            <StatCard label="Taproot Outputs" value=taproot_outputs sub=taproot_sub delta=d_taproot
                tooltip="Total P2TR outputs created. Key-path is simple spends, script-path enables smart contracts"/>
            <StatCard label="Witness Data" value=witness_pct sub=Signal::derive(|| "of total block data".to_string())
                tooltip="Witness bytes as percentage of total block size. Higher = more SegWit usage"/>
            <StatCard label="Witness Split (TR / v0)" value=witness_split sub=witness_split_sub
                tooltip="Share of total witness bytes between Taproot (SegWit v1) and SegWit v0 inputs"/>
            <StatCard label="Total Inputs" value=total_inputs
                tooltip="Total transaction inputs consumed (UTXOs spent)"/>
            <StatCard label="Total Outputs" value=total_outputs
                tooltip="Total transaction outputs created (new UTXOs)"/>
            <StatCard label="Net UTXO Set Change" value=net_utxo_change sub=net_utxo_sub
                tooltip="Net change in unspent transaction outputs across all spendable script types in this range (outputs created minus inputs spent)"/>
            <StatCard label="RBF Usage" value=rbf_pct delta=d_rbf
                tooltip="Percentage of non-coinbase transactions signaling Replace-By-Fee (nSequence < 0xFFFFFFFE)"/>
            <StatCard label="Same-TX Address Reuse" value=same_tx_reuse sub=same_tx_reuse_sub delta=d_reuse
                tooltip="Transactions sending change or funds back to a scriptPubKey already spent in an input of the same transaction"/>
            <StatCard label="CoinJoin Volume" value=coinjoin_vol sub=coinjoin_sub delta=d_coinjoin
                tooltip="Heuristic-detected equal-output CoinJoin transactions and their equal-output volume"/>
            <StatCard label="Uncompressed Pubkeys" value=uncompressed_pubkeys
                tooltip="Inputs revealing legacy 65-byte uncompressed public keys instead of modern 33-byte compressed keys"/>
            <StatCard label="P2A Spends" value=p2a_spends
                tooltip="Inputs spending Pay-to-Anchor (BIP-431 / Core 28+ ephemeral anchor) outputs"/>
            <StatCard label="Timelocks & CSV" value=timelocks sub=timelocks_sub
                tooltip="Transactions with non-zero nLockTime (block height or timestamp) plus inputs using BIP-68 CSV relative timelocks"/>

            <SectionHeader title="Embedded Data" subtitle="Non-financial protocols using block space"/>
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

            <SectionHeader title="Mining" subtitle="Pool distribution, merged mining, and block production"/>
            <StatCard label="Top Pool" value=top_pool sub=top_pool_sub
                tooltip="Named mining pool that found the most blocks in this range (OCEAN sub-miners grouped under OCEAN)"/>
            <StatCard label="Unique Pools" value=pool_count
                tooltip="Distinct named mining pools identified via payout addresses and coinbase signatures (mempool.space pool catalog)"/>
            <StatCard label="Merged Mining Share" value=merged_mining_share sub=merged_mining_sub
                tooltip="Percentage of blocks carrying a coinbase OP_RETURN merged-mining commitment (Rootstock, CoreDAO, exSat, Hathor, or Syscoin)"/>

            <SectionHeader title="Price" subtitle="BTC/USD at the boundaries of the selected range"/>
            <StatCard label="Start Price" value=price_start
                tooltip="BTC/USD price at the beginning of the selected range (daily granularity)"/>
            <StatCard label="End Price" value=price_end
                tooltip="BTC/USD price at the end of the selected range"/>
            <StatCard label="Change" value=price_change
                tooltip="Percentage price change from start to end of range. May show 0% on 1D range due to daily price granularity"/>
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
}
