//! "On This Day in Bitcoin" - what happened on today's date across every year.
//!
//! Fetches per-year data for a given month/day (blocks mined, transactions, fees,
//! price, supply, weight utilization, SegWit %, Taproot outputs, inscriptions, Runes)
//! and renders a stack of year cards from most recent to oldest.
//!
//! Each year card shows key metrics with color-coded fee intensity, block fullness
//! bars, and event badges for notable milestones. Users can navigate between days
//! with prev/next arrows, jump to today, pick any date, or select from a curated
//! list of notable dates (genesis block, halvings, Pizza Day, etc.).

use leptos::prelude::*;
use leptos_meta::*;
use leptos_router::hooks::use_query_map;

use super::components::{show_tx_detail, DataLoadError};
use super::helpers::*;
use super::metric_tips::{
    MetricTip, ALMANAC_BLOCKS, ALMANAC_BLOCK_FULLNESS, ALMANAC_COUNTERPARTY,
    ALMANAC_FEES, ALMANAC_INSCRIPTIONS, ALMANAC_NOTABLE_TXS, ALMANAC_PAGE,
    ALMANAC_PRICE, ALMANAC_RUNES, ALMANAC_SEGWIT, ALMANAC_STAMPS,
    ALMANAC_SUBSIDY, ALMANAC_SUPPLY, ALMANAC_TAPROOT, ALMANAC_TXS,
};
use crate::stats::hall_of_fame_data::HALL_OF_FAME;
use crate::stats::server_fns::*;
use crate::stats::types::{calc_supply, AlmanacNotableTx, OnThisDayYear};

fn almanac_notable_badge(slug: &str) -> (&'static str, &'static str) {
    let label = match slug {
        "quantum_safe" => "PQ Spend",
        "tapscript_vm" => "BitVM / Tapscript",
        "dormant_coin" => "Dormant",
        "non_standard" => "Non-Std",
        "whale" => "Whale",
        "fee_outlier" => "Fee Outlier",
        "large_inscription" => "Inscription",
        "op_return_msg" => "Message",
        "consolidation" => "Consolidation",
        "fan_out" => "Fan-out",
        _ => "Notable",
    };
    (label, "bg-white/[0.05] text-white/75 border-white/10")
}

fn almanac_notable_summary(tx: &AlmanacNotableTx) -> String {
    let sats = if tx.effective_value > 0 {
        tx.effective_value
    } else {
        tx.value
    };
    let btc = sats as f64 / 1e8;
    match tx.notable_type.as_str() {
        "fee_outlier" if tx.vsize > 0 && tx.fee > 0 => {
            let rate = tx.fee as f64 / tx.vsize as f64;
            let rate_str = if rate >= 100.0 {
                format_number(rate.round() as u64)
            } else {
                format!("{rate:.1}")
            };
            let fee_btc = tx.fee as f64 / 1e8;
            let fee_str = if fee_btc >= 0.01 {
                format!("{fee_btc:.3} BTC")
            } else {
                format!("{} sats", format_number(tx.fee))
            };
            format!("{rate_str} sat/vB \u{00b7} {fee_str}")
        }
        "dormant_coin" if tx.coin_age_blocks > 0 => {
            let years = tx.coin_age_blocks as f64 / 52_596.0;
            format!("{years:.1}y dormant \u{00b7} {:.2} BTC", btc)
        }
        "op_return_msg" => {
            if let Some(ref msg) = tx.op_return_text {
                let clipped: String = msg.chars().take(48).collect();
                if msg.chars().count() > 48 {
                    format!("\"{clipped}\u{2026}\"")
                } else {
                    format!("\"{clipped}\"")
                }
            } else {
                format!("{:.2} BTC", btc)
            }
        }
        _ => {
            if tx.effective_value_usd >= 1_000_000.0 {
                format!(
                    "${:.1}M ({:.1} BTC)",
                    tx.effective_value_usd / 1e6,
                    btc
                )
            } else if btc >= 1.0 {
                format!("{:.2} BTC", btc)
            } else {
                format!("{} sats", format_number(sats))
            }
        }
    }
}

/// Color temperature based on fee density (fees per block in BTC).
/// Returns a readable editorial ramp from muted steel (low fees) to crimson-rose (fee storms).
fn fee_color(total_fees: u64, block_count: u64) -> &'static str {
    if block_count == 0 {
        return "#6897b8"; // muted steel
    }
    let btc_per_block = total_fees as f64 / block_count as f64 / 100_000_000.0;
    if btc_per_block >= 1.0 {
        "#f07080" // crimson-rose (extreme)
    } else if btc_per_block >= 0.3 {
        "#e8854a" // warm vermilion
    } else if btc_per_block >= 0.1 {
        "#f7931a" // bitcoin orange
    } else if btc_per_block >= 0.01 {
        "#e5b83b" // warm gold
    } else if btc_per_block > 0.0 {
        "#7aa8c8" // light steel
    } else {
        "#6897b8" // muted steel
    }
}

/// Curated landmark slugs for the Notable Dates dropdown, in chronological
/// order. Dates and titles are resolved directly from [`HALL_OF_FAME`] so the
/// dropdown can never drift from the Archives source of truth.
const NOTABLE_ALMANAC_SLUGS: &[(&str, &str)] = &[
    ("genesis-block", "Genesis Block"),
    ("first-transaction", "First Transaction"),
    ("pizza-day", "Pizza Day"),
    ("satoshi-last-post", "Satoshi\u{2019}s Last Post"),
    ("btc-reaches-1", "BTC Reaches $1"),
    ("mt-gox-hack", "Mt. Gox Hack"),
    ("first-halving", "First Halving"),
    ("berkeleydb-chain-split", "BerkeleyDB Split"),
    ("btc-1b-market-cap", "$1B Market Cap"),
    ("silk-road-shutdown", "Silk Road Shutdown"),
    ("second-halving", "Second Halving"),
    ("bitfinex-hack", "Bitfinex Hack"),
    ("bitcoin-cash-fork", "BCH Fork"),
    ("segwit-activation", "SegWit Activates"),
    ("segwit2x-cancelled", "SegWit2x Cancelled"),
    ("btc-reaches-20000", "BTC $20K"),
    ("lightning-mainnet-beta", "Lightning Mainnet Beta"),
    ("cve-2018-17144", "CVE-2018-17144 Patched"),
    ("black-thursday", "Black Thursday"),
    ("third-halving", "Third Halving"),
    ("china-mining-ban", "China Mining Ban"),
    ("btc-ath-69k", "BTC ATH $69K"),
    ("taproot-activation", "Taproot Activates"),
    ("ftx-collapse", "FTX Bankruptcy"),
    ("first-spot-etfs", "Spot ETFs Approved"),
    ("fourth-halving", "Fourth Halving + Runes"),
    ("bitcoin-core-28", "Bitcoin Core 28.0"),
    ("btc-reaches-100k", "BTC $100K"),
    ("first-taproot-annex", "First Taproot Annex"),
    ("btc-ath-126k", "BTC $126K"),
    ("twenty-million-btc", "20M BTC Mined"),
    ("first-grind-pq-p2wsh", "First Grind-PQ P2WSH"),
];

/// Build `(option_value "MM-DD:YYYY", display_label)` pairs for the Notable
/// Dates dropdown directly from [`HALL_OF_FAME`].
fn notable_almanac_options() -> Vec<(String, String)> {
    const SHORT_MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct",
        "Nov", "Dec",
    ];
    NOTABLE_ALMANAC_SLUGS
        .iter()
        .filter_map(|&(slug, short_label)| {
            let entry = HALL_OF_FAME.iter().find(|e| e.slug == slug)?;
            if entry.date.len() != 10 {
                return None;
            }
            let year = &entry.date[0..4];
            let month: usize = entry.date[5..7].parse().ok()?;
            let day: u32 = entry.date[8..10].parse().ok()?;
            let month_name = SHORT_MONTHS.get(month.checked_sub(1)?)?;
            let value = format!("{}:{}", &entry.date[5..10], year);
            let label =
                format!("{month_name} {day} \u{2013} {short_label} ({year})");
            Some((value, label))
        })
        .collect()
}

/// Strip simple inline HTML tags (such as `<a>` links in `short_context`) for
/// plain-text social meta descriptions while preserving bare `<` comparisons.
fn strip_inline_html(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(lt) = rest.find('<') {
        out.push_str(&rest[..lt]);
        let after = &rest[lt + 1..];
        let looks_like_tag = after
            .as_bytes()
            .first()
            .is_some_and(|b| b.is_ascii_alphabetic() || *b == b'/');
        if looks_like_tag {
            if let Some(gt) = after.find('>') {
                rest = &after[gt + 1..];
                continue;
            }
        }
        out.push('<');
        rest = after;
    }
    out.push_str(rest);
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Bound a meta/social description to `max_chars` cleanly on a word boundary.
fn bound_meta_words(input: &str, max_chars: usize) -> String {
    let trimmed = input.trim();
    if trimmed.chars().count() <= max_chars {
        return trimmed.to_string();
    }
    let limit = max_chars.saturating_sub(3);
    let mut last_space = None;
    let mut limit_byte = trimmed.len();
    for (i, (byte_idx, ch)) in trimmed.char_indices().enumerate() {
        if i == limit {
            limit_byte = byte_idx;
            break;
        }
        if ch.is_whitespace() {
            last_space = Some(byte_idx);
        }
    }
    if trimmed[limit_byte..]
        .chars()
        .next()
        .is_some_and(char::is_whitespace)
    {
        last_space = Some(limit_byte);
    }
    let cut = last_space.filter(|&p| p > 0).unwrap_or(limit_byte);
    let head = trimmed[..cut].trim_end_matches(|c: char| {
        c.is_whitespace()
            || matches!(c, '.' | ',' | ';' | ':' | '-' | '—' | '–')
    });
    format!("{head}...")
}

/// Year card showing one year's data for the selected date. Displays block range,
/// key metrics, event badges, direct share link, and extra adoption/embedded data metrics.
#[component]
fn YearCard(
    year: OnThisDayYear,
    month_day: String,
    highlighted_year: ReadSignal<Option<u32>>,
    set_highlighted_year: WriteSignal<Option<u32>>,
) -> impl IntoView {
    let color = fee_color(year.total_fees, year.block_count);
    let card_year = year.year;
    let bitcoin_age = year.year - 2009;
    let age_label = if bitcoin_age == 0 {
        "Genesis year".to_string()
    } else {
        format!("Year {bitcoin_age}")
    };

    #[allow(unused_variables)]
    let (copied, set_copied) = signal(false);

    let copy_card_link = {
        #[cfg_attr(not(feature = "hydrate"), allow(unused_variables))]
        let md = month_day.clone();
        move |_| {
            set_highlighted_year.set(Some(card_year));
            #[cfg(feature = "hydrate")]
            {
                let window = leptos::prelude::window();
                let origin = window.location().origin().unwrap_or_else(|_| {
                    "https://www.wehodlbtc.com".to_string()
                });
                let rel =
                    format!("/observatory/almanac?date={md}&year={card_year}");
                let url = format!("{origin}{rel}");
                let _ =
                    window.history().expect("history").replace_state_with_url(
                        &wasm_bindgen::JsValue::NULL,
                        "",
                        Some(&rel),
                    );
                let nav = window.navigator();
                let has_clipboard = leptos::web_sys::js_sys::Reflect::get(
                    &nav,
                    &wasm_bindgen::JsValue::from_str("clipboard"),
                )
                .ok()
                .is_some_and(|v| !v.is_undefined() && !v.is_null());
                if has_clipboard {
                    let _ = nav.clipboard().write_text(&url);
                    let _ = set_copied.try_set(true);
                    leptos::prelude::set_timeout(
                        move || {
                            let _ = set_copied.try_set(false);
                        },
                        std::time::Duration::from_millis(1600),
                    );
                }
            }
        }
    };

    let fees_btc = year.total_fees as f64 / 100_000_000.0;
    let price_str = if year.price_usd >= 1.0 {
        format!("${}", format_number_f64(year.price_usd, 0))
    } else if year.price_usd > 0.0 {
        format!("${:.4}", year.price_usd)
    } else {
        "\u{2014}".to_string()
    };
    let supply = calc_supply(year.last_block);
    let supply_str = format!("\u{20bf}{}", format_number_f64(supply, 0));
    let mcap_str = if year.price_usd > 0.0 {
        let mcap = supply * year.price_usd;
        if mcap >= 1e12 {
            format!("${:.2}T mcap", mcap / 1e12)
        } else if mcap >= 1e9 {
            format!("${:.1}B mcap", mcap / 1e9)
        } else if mcap >= 1e6 {
            format!("${:.0}M mcap", mcap / 1e6)
        } else {
            // Sub-$1M market cap, which is 2010 only. This branch never
            // rendered until the early-price lookup started returning a value
            // for 2010, so it kept a bare unseparated number while every
            // other branch had a unit suffix.
            format!("${} mcap", format_number_f64(mcap, 0))
        }
    } else {
        String::new()
    };

    let has_events = !year.events.is_empty();
    let is_highlighted = move || highlighted_year.get() == Some(card_year);

    view! {
        <div
            id=format!("year-{card_year}")
            class=move || if is_highlighted() {
                "bg-[#102945] border border-[#f7931a]/65 ring-2 ring-[#f7931a]/55 rounded-xl transition-all"
            } else {
                "bg-[#0d2137] border border-white/10 rounded-xl transition-all hover:border-white/20"
            }
        >
            <div class="p-3 sm:p-5">
                // Year header
                <div class="flex flex-wrap items-center justify-between gap-2 mb-2 sm:mb-3">
                    <div class="flex items-center gap-2 sm:gap-3">
                        <span class="text-xl sm:text-3xl font-title text-white font-bold">{card_year}</span>
                        <span class="text-xs text-white/75 bg-white/10 rounded-full px-2.5 py-0.5">{age_label}</span>
                    </div>
                    <div class="flex items-center gap-2.5 text-xs text-white/75">
                        <div class="flex items-center gap-1 font-mono">
                            <button
                                type="button"
                                class="hover:text-[#f7931a] underline decoration-white/25 hover:decoration-[#f7931a] underline-offset-2 cursor-pointer transition-colors"
                                aria-label=format!("Inspect block #{}", format_number(year.first_block))
                                data-tip=format!("Inspect block #{}", format_number(year.first_block))
                                on:click=move |_| super::components::show_block_detail(year.first_block)
                            >
                                {format!("#{}", format_number(year.first_block))}
                            </button>
                            {(year.last_block != year.first_block).then(|| view! {
                                <span class="text-white/45">"\u{2013}"</span>
                                <button
                                    type="button"
                                    class="hover:text-[#f7931a] underline decoration-white/25 hover:decoration-[#f7931a] underline-offset-2 cursor-pointer transition-colors"
                                    aria-label=format!("Inspect block #{}", format_number(year.last_block))
                                    data-tip=format!("Inspect block #{}", format_number(year.last_block))
                                    on:click=move |_| super::components::show_block_detail(year.last_block)
                                >
                                    {format!("#{}", format_number(year.last_block))}
                                </button>
                            })}
                        </div>
                        <button
                            type="button"
                            on:click=copy_card_link
                            data-tip=format!("Copy direct link to {card_year} card")
                            class="inline-flex items-center gap-1 px-2 py-0.5 rounded-md text-[11px] font-medium bg-white/[0.05] hover:bg-white/[0.12] text-white/75 hover:text-[#f7931a] border border-white/12 hover:border-[#f7931a]/45 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 transition-colors cursor-pointer"
                        >
                            <svg class="w-3 h-3 shrink-0" fill="none" stroke="currentColor" viewBox="0 0 24 24" stroke-width="2" aria-hidden="true">
                                <path stroke-linecap="round" stroke-linejoin="round" d="M13.828 10.172a4 4 0 00-5.656 0l-4 4a4 4 0 105.656 5.656l1.102-1.101m-.758-4.899a4 4 0 005.656 0l4-4a4 4 0 00-5.656-5.656l-1.1 1.1"/>
                            </svg>
                            {move || if copied.get() { "Copied!" } else { "Link" }}
                        </button>
                    </div>
                </div>

                // Event badges with context
                {if has_events {
                    let events = year.events.iter().map(|e| {
                        view! {
                            <div class="bg-[#f7931a]/10 border border-[#f7931a]/25 rounded-xl p-3 sm:p-4">
                                <div class="flex flex-wrap items-center gap-2 mb-1.5">
                                    <svg class="w-4 h-4 text-[#f7931a] shrink-0" fill="currentColor" viewBox="0 0 20 20">
                                        <path fill-rule="evenodd" d="M10 18a8 8 0 1 0 0-16 8 8 0 0 0 0 16Zm.75-11.25a.75.75 0 0 0-1.5 0v2.5h-2.5a.75.75 0 0 0 0 1.5h2.5v2.5a.75.75 0 0 0 1.5 0v-2.5h2.5a.75.75 0 0 0 0-1.5h-2.5v-2.5Z" clip-rule="evenodd"/>
                                    </svg>
                                    <span class="text-sm font-semibold text-[#f7931a]">{e.title.clone()}</span>
                                    <div class="flex items-center gap-1.5 ml-auto">
                                        {e.txid.clone().map(|txid| view! {
                                            <button
                                                type="button"
                                                class="text-[11px] font-mono text-white/85 hover:text-[#f7931a] bg-white/[0.06] hover:bg-white/12 border border-white/15 hover:border-[#f7931a]/45 px-2 py-0.5 rounded-md transition-colors cursor-pointer"
                                                on:click=move |_| show_tx_detail(&txid)
                                            >
                                                "TX \u{2192}"
                                            </button>
                                        })}
                                        {e.block.map(|height| view! {
                                            <button
                                                type="button"
                                                class="text-[11px] font-mono text-[#f7931a]/90 hover:text-[#f7931a] bg-[#f7931a]/10 hover:bg-[#f7931a]/20 border border-[#f7931a]/30 px-2 py-0.5 rounded-md transition-colors cursor-pointer"
                                                on:click=move |_| super::components::show_block_detail(height)
                                            >
                                                {format!("Block #{}", super::helpers::format_number(height))}
                                                " \u{2192}"
                                            </button>
                                        })}
                                    </div>
                                </div>
                                <p class="text-xs text-white/80 leading-relaxed pl-6" inner_html=e.context.clone()></p>
                            </div>
                        }
                    }).collect::<Vec<_>>();
                    view! { <div class="space-y-2 mb-3">{events}</div> }.into_any()
                } else {
                    view! { <div></div> }.into_any()
                }}

                // Stats grid: top 4 always visible, last 2 hidden on mobile
                <div class="grid grid-cols-2 sm:grid-cols-3 lg:grid-cols-6 gap-2.5 sm:gap-3 text-sm">
                    <div>
                        <p class="flex items-center gap-1 text-[10px] sm:text-[11px] text-white/65 uppercase tracking-wider">
                            <span>"Blocks"</span>
                            <MetricTip tip=ALMANAC_BLOCKS label="Blocks mined"/>
                        </p>
                        <p class="text-white font-mono font-semibold tabular-nums text-sm sm:text-base mt-0.5">{format_number(year.block_count)}</p>
                    </div>
                    <div>
                        <p class="flex items-center gap-1 text-[10px] sm:text-[11px] text-white/65 uppercase tracking-wider">
                            <span>"Txs"</span>
                            <MetricTip tip=ALMANAC_TXS label="Transactions"/>
                        </p>
                        <p class="text-white font-mono font-semibold tabular-nums text-sm sm:text-base mt-0.5">{format_compact(year.total_tx)}</p>
                    </div>
                    <div>
                        <p class="flex items-center gap-1 text-[10px] sm:text-[11px] text-white/65 uppercase tracking-wider">
                            <span>"Fees"</span>
                            <MetricTip tip=ALMANAC_FEES label="Miner fees"/>
                        </p>
                        <p
                            class={
                                if year.block_count > 0
                                    && (fees_btc / year.block_count as f64) >= 1.0
                                {
                                    "font-mono font-bold tabular-nums text-sm sm:text-base mt-0.5"
                                } else {
                                    "font-mono font-semibold tabular-nums text-sm sm:text-base mt-0.5"
                                }
                            }
                            style=format!("color: {color}")
                        >
                            {format!("\u{20bf}{:.4}", fees_btc)}
                        </p>
                    </div>
                    <div>
                        <p class="flex items-center gap-1 text-[10px] sm:text-[11px] text-white/65 uppercase tracking-wider">
                            <span>"Price"</span>
                            <MetricTip tip=ALMANAC_PRICE label="BTC price"/>
                        </p>
                        <p class="text-white font-mono font-semibold tabular-nums text-sm sm:text-base mt-0.5">{price_str}</p>
                        {(!mcap_str.is_empty()).then(|| view! {
                            <p class="text-[10px] font-mono text-white/65 mt-0.5">{mcap_str.clone()}</p>
                        })}
                    </div>
                    <div class="hidden sm:block">
                        <p class="flex items-center gap-1 text-[11px] text-white/65 uppercase tracking-wider">
                            <span>"Supply"</span>
                            <MetricTip tip=ALMANAC_SUPPLY label="Scheduled BTC supply"/>
                        </p>
                        <p class="text-white font-mono font-semibold tabular-nums text-sm sm:text-base mt-0.5">{supply_str}</p>
                    </div>
                    <div class="hidden sm:block">
                        <p class="flex items-center gap-1 text-[11px] text-white/65 uppercase tracking-wider">
                            <span>"Block Fullness"</span>
                            <MetricTip tip=ALMANAC_BLOCK_FULLNESS label="Block fullness"/>
                        </p>
                        {
                            let pct = year.avg_weight_util.clamp(0.0, 100.0);
                            view! {
                                <div class="flex items-center gap-2 mt-1.5">
                                    <div class="h-1.5 flex-1 max-w-[76px] rounded-full bg-white/10 overflow-hidden">
                                        <div
                                            class="h-full rounded-full"
                                            style=format!("width: {pct:.1}%; background: {color}")
                                        ></div>
                                    </div>
                                    <span
                                        class="text-xs sm:text-sm font-mono font-semibold tabular-nums"
                                        style=format!("color: {color}")
                                    >
                                        {format!("{:.0}%", year.avg_weight_util)}
                                    </span>
                                </div>
                            }
                        }
                    </div>
                </div>

                // Extra metrics row: hidden on mobile
                <div class="hidden sm:flex flex-wrap items-center gap-x-5 gap-y-1.5 mt-2.5 pt-2.5 border-t border-white/10 text-xs text-white/65">
                    <span class="inline-flex items-center gap-1">{
                        let era = year.last_block / 210_000;
                        let subsidy = 50.0_f64 / 2.0_f64.powi(era as i32);
                        // Subsidy is always 50/2^n so the decimal representation terminates.
                        // Format with enough precision then strip trailing zeros so 50 stays
                        // "50" but 3.125 shows as "3.125" rather than being rounded to "3".
                        let formatted = format!("{subsidy:.8}");
                        let trimmed = formatted.trim_end_matches('0').trim_end_matches('.');
                        view! {
                            <span>"Subsidy"</span>
                            <span class="font-mono font-medium text-white/90 ml-0.5">{format!("\u{20bf}{trimmed}")}</span>
                            <MetricTip tip=ALMANAC_SUBSIDY label="Block subsidy"/>
                        }
                    }</span>
                    {(year.segwit_pct > 0.0).then(|| view! {
                        <span class="inline-flex items-center gap-1">
                            <span>"SegWit"</span>
                            <span class="font-mono font-medium text-white/90 ml-0.5">{format!("{:.0}%", year.segwit_pct)}</span>
                            <MetricTip tip=ALMANAC_SEGWIT label="SegWit share"/>
                        </span>
                    })}
                    {(year.taproot_outputs > 0).then(|| view! {
                        <span class="inline-flex items-center gap-1">
                            <span>"Taproot"</span>
                            <span class="font-mono font-medium text-white/90 ml-0.5">{format_compact(year.taproot_outputs)}</span>
                            <MetricTip tip=ALMANAC_TAPROOT label="Taproot outputs"/>
                        </span>
                    })}
                    {(year.total_inscriptions > 0).then(|| view! {
                        <span class="inline-flex items-center gap-1">
                            <span>"Inscriptions"</span>
                            <span class="font-mono font-medium text-white/90 ml-0.5">{format_compact(year.total_inscriptions)}</span>
                            <MetricTip tip=ALMANAC_INSCRIPTIONS label="Ordinals inscriptions"/>
                        </span>
                    })}
                    {(year.total_runes > 0).then(|| view! {
                        <span class="inline-flex items-center gap-1">
                            <span>"Runes"</span>
                            <span class="font-mono font-medium text-white/90 ml-0.5">{format_compact(year.total_runes)}</span>
                            <MetricTip tip=ALMANAC_RUNES label="Runes outputs"/>
                        </span>
                    })}
                    {(year.total_counterparty > 0).then(|| view! {
                        <span class="inline-flex items-center gap-1">
                            <span>"Counterparty"</span>
                            <span class="font-mono font-medium text-white/90 ml-0.5">{format_compact(year.total_counterparty)}</span>
                            <MetricTip tip=ALMANAC_COUNTERPARTY label="Counterparty outputs"/>
                        </span>
                    })}
                    {(year.total_stamps > 0).then(|| view! {
                        <span class="inline-flex items-center gap-1">
                            <span>"Stamps"</span>
                            <span class="font-mono font-medium text-white/90 ml-0.5">{format_compact(year.total_stamps)}</span>
                            <MetricTip tip=ALMANAC_STAMPS label="Bitcoin Stamps"/>
                        </span>
                    })}
                </div>

                // Top notable transactions confirmed on this date in this year
                {(!year.notable_txs.is_empty()).then(|| {
                    let txs = year.notable_txs.clone();
                    view! {
                        <div class="mt-2.5 pt-2.5 border-t border-white/10">
                            <p class="flex items-center gap-1.5 text-[10px] uppercase tracking-wider text-white/65 font-semibold mb-2.5">
                                <span>"Notable Transactions on This Day"</span>
                                <MetricTip tip=ALMANAC_NOTABLE_TXS label="Notable Transactions on This Day"/>
                            </p>
                            <div class="flex flex-wrap gap-1.5">
                                {txs.into_iter().map(|ntx| {
                                    let (badge_lbl, badge_cls) = almanac_notable_badge(&ntx.notable_type);
                                    let summary = almanac_notable_summary(&ntx);
                                    let txid = ntx.txid.clone();
                                    let short_id = if ntx.txid.len() > 12 {
                                        format!("{}...", &ntx.txid[..8])
                                    } else {
                                        ntx.txid.clone()
                                    };
                                    view! {
                                        <button
                                            type="button"
                                            class="inline-flex items-center gap-1.5 px-2 py-1 rounded-lg bg-white/[0.04] hover:bg-white/[0.10] border border-white/10 hover:border-[#f7931a]/45 text-xs text-white/85 transition-colors cursor-pointer max-w-full"
                                            data-tip=format!("Inspect notable transaction {short_id}")
                                            on:click=move |_| show_tx_detail(&txid)
                                        >
                                            <span class=format!("px-1.5 py-0.5 rounded text-[10px] font-semibold border shrink-0 {badge_cls}")>
                                                {badge_lbl}
                                            </span>
                                            <span class="font-mono text-[11px] text-white/85 truncate">{summary}</span>
                                        </button>
                                    }
                                }).collect::<Vec<_>>()}
                            </div>
                        </div>
                    }
                })}
            </div>
        </div>
    }
}

/// Validate that a `MM-DD` string is a real calendar month/day (using leap year 2024).
fn is_valid_month_day(md: &str) -> bool {
    let b = md.as_bytes();
    if b.len() != 5
        || b[2] != b'-'
        || !b[0..2].iter().all(u8::is_ascii_digit)
        || !b[3..5].iter().all(u8::is_ascii_digit)
    {
        return false;
    }
    let Ok(m) = md[0..2].parse::<u32>() else {
        return false;
    };
    let Ok(d) = md[3..5].parse::<u32>() else {
        return false;
    };
    chrono::NaiveDate::from_ymd_opt(2024, m, d).is_some()
}

/// Parse `?date=` (either `MM-DD` or ISO `YYYY-MM-DD`) and optional `?year=YYYY`.
fn parse_almanac_query(
    date_param: Option<String>,
    year_param: Option<String>,
    default_date: String,
) -> (String, Option<u32>) {
    let explicit_year = year_param.and_then(|s| s.parse::<u32>().ok());
    if let Some(raw) = date_param {
        let b = raw.as_bytes();
        // Full ISO YYYY-MM-DD
        if b.len() == 10
            && b[4] == b'-'
            && b[7] == b'-'
            && b[0..4].iter().all(u8::is_ascii_digit)
            && is_valid_month_day(&raw[5..10])
        {
            let yr = explicit_year.or_else(|| raw[0..4].parse::<u32>().ok());
            return (raw[5..10].to_string(), yr);
        }
        // Canonical MM-DD
        if is_valid_month_day(&raw) {
            return (raw, explicit_year);
        }
    }
    (default_date, explicit_year)
}

/// On This Day page. Reads the initial date from the `?date=MM-DD` (or
/// `?date=YYYY-MM-DD`) query param (defaults to today) and fetches per-year
/// data. Supports day navigation, a date picker, and a Notable Dates dropdown
/// that scrolls to the relevant year card.
#[component]
pub fn OnThisDayPage() -> impl IntoView {
    let query = use_query_map();
    let now = chrono::Utc::now();
    let default_date = format!("{:02}-{:02}", now.month(), now.day());

    let (initial_date, initial_year) = {
        let q = query.read_untracked();
        parse_almanac_query(q.get("date"), q.get("year"), default_date)
    };

    // Build SSR-ready social metadata so direct year-card links
    // (`/observatory/almanac?date=MM-DD&year=YYYY`) unfurl with that year's
    // live pure-Rust OG image and milestone title on Nostr/X.
    let today_utc = now.date_naive();
    let genesis_date =
        chrono::NaiveDate::from_ymd_opt(2009, 1, 3).expect("valid genesis");
    let valid_social_date = initial_year.and_then(|yr| {
        let parts: Vec<&str> = initial_date.split('-').collect();
        if parts.len() != 2 {
            return None;
        }
        let m = parts[0].parse::<u32>().ok()?;
        let d = parts[1].parse::<u32>().ok()?;
        let dt = chrono::NaiveDate::from_ymd_opt(yr as i32, m, d)?;
        (dt >= genesis_date && dt <= today_utc).then_some((yr, m, d, dt))
    });
    let (social_title, social_desc, social_url, social_image) = if let Some((
        yr,
        m,
        d,
        dt,
    )) =
        valid_social_date
    {
        let pretty_date = dt.format("%B %-d, %Y").to_string();
        let canon_md = format!("{m:02}-{d:02}");
        let iso = format!("{yr:04}-{m:02}-{d:02}");
        let event = HALL_OF_FAME
            .iter()
            .find(|e| e.almanac && e.date == iso && e.short_context.is_some());
        let title = match event {
            Some(e) => {
                format!("{pretty_date}: {} | Bitcoin Almanac", e.title)
            }
            None => {
                format!("{pretty_date} | The Bitcoin Almanac | We Hodl BTC")
            }
        };
        let desc = match event.and_then(|e| e.short_context) {
                Some(ctx) => bound_meta_words(&strip_inline_html(ctx), 158),
                None => format!(
                    "Bitcoin on {pretty_date}: blocks mined, transactions, fees, price, and supply verified from my own node."
                ),
            };
        let url = format!(
                "https://www.wehodlbtc.com/observatory/almanac?date={canon_md}&year={yr:04}"
            );
        let img = format!(
                "https://www.wehodlbtc.com/api/stats/og/almanac/{canon_md}-{yr:04}.png"
            );
        (title, desc, url, Some(img))
    } else {
        (
                "The Bitcoin Almanac: On This Day in Bitcoin History | We Hodl BTC"
                    .to_string(),
                "What happened on any calendar date across every year of Bitcoin's existence. Compare blocks, fees, prices, and milestones from 2009 to present."
                    .to_string(),
                "https://www.wehodlbtc.com/observatory/almanac".to_string(),
                None,
            )
    };

    let (selected_date, set_selected_date) = signal(initial_date);
    let (sort_by, set_sort_by) = signal("year_desc".to_string());
    #[allow(unused_variables)]
    let (link_copied, set_link_copied) = signal(false);
    #[allow(unused_variables)]
    let (pending_scroll_year, set_pending_scroll_year) = signal(initial_year);
    let (highlighted_year, set_highlighted_year) = signal(initial_year);

    let month_day = Signal::derive(move || {
        let d = selected_date.get();
        let parts: Vec<&str> = d.split('-').collect();
        if parts.len() == 2 {
            (
                parts[0].parse::<u32>().unwrap_or(1),
                parts[1].parse::<u32>().unwrap_or(1),
            )
        } else {
            (1, 1)
        }
    });

    let data = LocalResource::new(move || {
        let (m, d) = month_day.get();
        async move { fetch_on_this_day(m, d).await.map_err(|e| e.to_string()) }
    });

    // Scroll to the requested year card as soon as the matching date's year
    // list finishes rendering (works reliably whether the API responds in 50ms
    // or 2s, and never fires early on a previous date's stale payload).
    #[cfg(feature = "hydrate")]
    Effect::new(move |_| {
        let Some(yr) = pending_scroll_year.get() else {
            return;
        };
        let (m, d) = month_day.get();
        let Some(Ok(otd)) = data.get() else {
            return;
        };
        if otd.month != m || otd.day != d {
            return;
        }
        set_pending_scroll_year.set(None);
        let target_id = format!("year-{yr}");
        leptos::prelude::set_timeout(
            move || {
                if let Some(el) =
                    leptos::prelude::document().get_element_by_id(&target_id)
                {
                    let rect = el.get_bounding_client_rect();
                    let offset =
                        leptos::prelude::window().scroll_y().unwrap_or(0.0)
                            + rect.top()
                            - 80.0;
                    leptos::prelude::window()
                        .scroll_to_with_x_and_y(0.0, offset);
                }
            },
            std::time::Duration::from_millis(80),
        );
    });

    let display_date = Signal::derive(move || {
        let (m, d) = month_day.get();
        let date = chrono::NaiveDate::from_ymd_opt(2024, m, d); // 2024 is leap year for Feb 29
        date.map(|dt| dt.format("%B %-d").to_string())
            .unwrap_or_else(|| format!("{m}/{d}"))
    });

    let notable_select_ref: NodeRef<leptos::html::Select> = NodeRef::new();

    // Reset the Notable Dates dropdown to placeholder and clear year highlight
    let reset_notable = move || {
        set_pending_scroll_year.set(None);
        set_highlighted_year.set(None);
        #[cfg(feature = "hydrate")]
        if let Some(el) = notable_select_ref.get() {
            el.set_value("");
        }
    };

    let nav_prev = move |_| {
        let (m, d) = month_day.get_untracked();
        let date = chrono::NaiveDate::from_ymd_opt(2024, m, d)
            .and_then(|dt| dt.pred_opt());
        if let Some(prev) = date {
            let new = format!("{:02}-{:02}", prev.month(), prev.day());
            set_selected_date.set(new.clone());
            reset_notable();
            #[cfg(feature = "hydrate")]
            {
                let window = leptos::prelude::window();
                let pathname = window.location().pathname().unwrap_or_default();
                let url = format!("{pathname}?date={new}");
                let _ =
                    window.history().expect("history").replace_state_with_url(
                        &wasm_bindgen::JsValue::NULL,
                        "",
                        Some(&url),
                    );
            }
        }
    };

    let nav_next = move |_| {
        let (m, d) = month_day.get_untracked();
        let date = chrono::NaiveDate::from_ymd_opt(2024, m, d)
            .and_then(|dt| dt.succ_opt());
        if let Some(next) = date {
            let new = format!("{:02}-{:02}", next.month(), next.day());
            set_selected_date.set(new.clone());
            reset_notable();
            #[cfg(feature = "hydrate")]
            {
                let window = leptos::prelude::window();
                let pathname = window.location().pathname().unwrap_or_default();
                let url = format!("{pathname}?date={new}");
                let _ =
                    window.history().expect("history").replace_state_with_url(
                        &wasm_bindgen::JsValue::NULL,
                        "",
                        Some(&url),
                    );
            }
        }
    };

    let nav_today = move |_| {
        let now = chrono::Utc::now();
        let new = format!("{:02}-{:02}", now.month(), now.day());
        set_selected_date.set(new.clone());
        reset_notable();
        #[cfg(feature = "hydrate")]
        {
            let window = leptos::prelude::window();
            let pathname = window.location().pathname().unwrap_or_default();
            let url = format!("{pathname}?date={new}");
            let _ = window.history().expect("history").replace_state_with_url(
                &wasm_bindgen::JsValue::NULL,
                "",
                Some(&url),
            );
        }
    };

    let nav_random = move |_| {
        let cur = selected_date.get_untracked();
        let candidates: Vec<(&str, &str)> = HALL_OF_FAME
            .iter()
            .filter(|e| e.almanac && e.date.len() == 10 && e.date[5..] != *cur)
            .map(|e| (&e.date[5..], &e.date[..4]))
            .collect();
        if candidates.is_empty() {
            return;
        }
        #[cfg(feature = "hydrate")]
        let idx = {
            let r = leptos::web_sys::js_sys::Math::random();
            ((r * candidates.len() as f64) as usize).min(candidates.len() - 1)
        };
        #[cfg(not(feature = "hydrate"))]
        let idx = 0usize;

        let (md, yr) = candidates[idx];
        let new_date = md.to_string();
        let target_yr = yr.parse::<u32>().ok();
        set_selected_date.set(new_date.clone());
        reset_notable();
        set_highlighted_year.set(target_yr);
        set_pending_scroll_year.set(target_yr);
        #[cfg(feature = "hydrate")]
        {
            let window = leptos::prelude::window();
            let pathname = window.location().pathname().unwrap_or_default();
            let url = format!("{pathname}?date={new_date}&year={yr}");
            let _ = window.history().expect("history").replace_state_with_url(
                &wasm_bindgen::JsValue::NULL,
                "",
                Some(&url),
            );
        }
    };

    let copy_permalink = move |_| {
        #[cfg(feature = "hydrate")]
        {
            let md = selected_date.get_untracked();
            let window = leptos::prelude::window();
            let origin = window
                .location()
                .origin()
                .unwrap_or_else(|_| "https://www.wehodlbtc.com".to_string());
            let url = format!("{origin}/observatory/almanac?date={md}");
            let nav = window.navigator();
            let has_clipboard = leptos::web_sys::js_sys::Reflect::get(
                &nav,
                &wasm_bindgen::JsValue::from_str("clipboard"),
            )
            .ok()
            .is_some_and(|v| !v.is_undefined() && !v.is_null());
            if has_clipboard {
                let clipboard = nav.clipboard();
                let _ = clipboard.write_text(&url);
                let _ = set_link_copied.try_set(true);
                leptos::prelude::set_timeout(
                    move || {
                        let _ = set_link_copied.try_set(false);
                    },
                    std::time::Duration::from_millis(1600),
                );
            }
        }
    };

    use chrono::Datelike;

    let page_title = Signal::derive(move || {
        let d = display_date.get();
        if let Some(yr) = highlighted_year.get().filter(|&y| y >= 2009) {
            let (m, day) = month_day.get();
            let iso = format!("{yr:04}-{m:02}-{day:02}");
            if let Some(ev) = HALL_OF_FAME.iter().find(|e| {
                e.almanac && e.date == iso && e.short_context.is_some()
            }) {
                return format!("{d}, {yr}: {} | Bitcoin Almanac", ev.title);
            }
            return format!("{d}, {yr} | The Bitcoin Almanac | We Hodl BTC");
        }
        format!("The Bitcoin Almanac: {d} | We Hodl BTC")
    });

    view! {
        <Title text=move || page_title.get()/>
        <Meta name="description" content=social_desc.clone()/>
        {match social_image {
            Some(img) => view! {
                <crate::extras::schema::SocialMeta
                    title=social_title
                    description=social_desc
                    url=social_url
                    image=img
                />
            }.into_any(),
            None => view! {
                <crate::extras::schema::SocialMeta
                    title=social_title
                    description=social_desc
                    url=social_url
                    image="https://www.wehodlbtc.com/api/stats/og/page/almanac.png"
                />
            }.into_any(),
        }}
        <Link rel="canonical" href="https://www.wehodlbtc.com/observatory/almanac"/>
        <crate::extras::schema::StaticJsonLd doc=crate::extras::schema::static_docs::DATASET_ALMANAC/>
        <crate::extras::schema::JsonLd data=crate::extras::schema::observatory_breadcrumbs(&[("Almanac", "")])/>
        <p class="sr-only">"The Bitcoin Almanac compares any calendar date across every year of Bitcoin history from January 3, 2009 to present. For each year, it reports daily blocks mined, transactions, total fees, UTC close price, circulating supply, block fullness, SegWit and Taproot activity, inscriptions, Runes, Counterparty, Stamps, per-year notable transactions, and curated historical milestones."</p>

        <crate::routes::observatory::shared::ObservatoryPageHeader
            title="Almanac"
            description="What happened on this date across every year of Bitcoin \u{b7} All times UTC"
            tip=ALMANAC_PAGE
        />

        // Unified left-aligned date navigation + picker + sort toolbar
        <div class="flex flex-col lg:flex-row lg:items-center lg:justify-between gap-3 mb-5">
            // Left: prev/next date stepper + year count
            <div class="flex items-center justify-between sm:justify-start gap-2 flex-wrap">
                <div class="flex items-center gap-1 -ml-1.5">
                    <button
                        type="button"
                        aria-label="Previous day"
                        class="text-white/75 hover:text-white cursor-pointer p-1.5 rounded-lg hover:bg-white/10 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 transition-colors"
                        on:click=nav_prev
                        data-tip="Previous day"
                    >
                        <svg class="w-5 h-5" fill="none" stroke="currentColor" viewBox="0 0 24 24" stroke-width="2" aria-hidden="true">
                            <path stroke-linecap="round" stroke-linejoin="round" d="M15 19l-7-7 7-7"/>
                        </svg>
                    </button>
                    <p class="text-2xl sm:text-3xl font-title text-[#f7931a] font-bold tracking-wide px-1">
                        {move || display_date.get()}
                    </p>
                    <button
                        type="button"
                        aria-label="Next day"
                        class="text-white/75 hover:text-white cursor-pointer p-1.5 rounded-lg hover:bg-white/10 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 transition-colors"
                        on:click=nav_next
                        data-tip="Next day"
                    >
                        <svg class="w-5 h-5" fill="none" stroke="currentColor" viewBox="0 0 24 24" stroke-width="2" aria-hidden="true">
                            <path stroke-linecap="round" stroke-linejoin="round" d="M9 5l7 7-7 7"/>
                        </svg>
                    </button>
                </div>
                {move || {
                    let d = data.get().and_then(|r| r.ok());
                    d.map(|otd| view! {
                        <span class="text-[11px] sm:text-xs text-white/70 bg-white/[0.06] border border-white/15 rounded-full px-2 sm:px-2.5 py-0.5 font-mono whitespace-nowrap">
                            {format!("{} years of data", otd.years.len())}
                        </span>
                    })
                }}
            </div>

            // Right: clean 2-row grid on phones, compact inline bar on sm+/lg+
            <div class="flex flex-col sm:flex-row sm:flex-wrap sm:items-center gap-2 w-full lg:w-auto">
            {move || {
                let now = chrono::Utc::now();
                let today = format!("{:02}-{:02}", now.month(), now.day());
                let cur_md = selected_date.get();
                let is_today = cur_md == today;
                // Always keep the Month/Day picker visible (initialized from the
                // currently selected date) AND allow Feb 29 regardless of whether
                // the current calendar year is a leap year, since the Almanac
                // compares across all Bitcoin years including 2012/2016/2020/2024 (F8).
                let (init_month, init_day) = cur_md
                    .split_once('-')
                    .and_then(|(ms, ds)| Some((ms.parse::<i32>().ok()?, ds.parse::<i32>().ok()?)))
                    .unwrap_or((now.month() as i32, now.day() as i32));
                let days_in_month = move |m: i32| -> i32 {
                    match m {
                        4 | 6 | 9 | 11 => 30,
                        2 => 29,
                        _ => 31,
                    }
                };
                let (picker_month, set_picker_month) = signal(init_month);
                let (picker_day, set_picker_day) = signal(init_day);
                let go = move |_| {
                    let m = picker_month.get_untracked();
                    let d = picker_day.get_untracked();
                    let md = format!("{m:02}-{d:02}");
                    // Don't thrash state if user hits Go without changing anything
                    if md == selected_date.get_untracked() { return; }
                    set_selected_date.set(md.clone());
                    reset_notable();
                    #[cfg(feature = "hydrate")]
                    {
                        let window = leptos::prelude::window();
                        let pathname = window.location().pathname().unwrap_or_default();
                        let url = format!("{pathname}?date={md}");
                        let _ = window.history().expect("history").replace_state_with_url(
                            &wasm_bindgen::JsValue::NULL, "", Some(&url),
                        );
                    }
                };
                let month_names = ["January","February","March","April","May","June","July","August","September","October","November","December"];
                view! {
                    <div class="flex flex-col sm:flex-row sm:items-center gap-2 w-full sm:w-auto">
                        <div class="grid grid-cols-2 sm:flex items-center gap-2 w-full sm:w-auto">
                            <div class="relative min-w-0">
                                <select
                                    aria-label="Month"
                                    class="w-full sm:w-auto appearance-none [color-scheme:dark] bg-[#0a1a2e] text-white/90 text-xs font-medium border border-white/15 rounded-lg pl-2.5 pr-7 py-1.5 cursor-pointer focus:outline-none focus:border-[#f7931a]/60 focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 transition-colors"
                                    on:change=move |ev| {
                                        let m: i32 = event_target_value(&ev).parse().unwrap_or(init_month);
                                        set_picker_month.set(m);
                                        // Clamp the day if the new month has fewer days (e.g. Mar 31 -> Feb)
                                        let max_d = days_in_month(m);
                                        if picker_day.get_untracked() > max_d { set_picker_day.set(max_d); }
                                    }
                                >
                                    {(1..=12i32).map(|m| view! {
                                        <option class="bg-[#0a1a2e] text-white" value=m.to_string() selected=move || picker_month.get() == m>
                                            {month_names[(m - 1) as usize]}
                                        </option>
                                    }).collect::<Vec<_>>()}
                                </select>
                                <svg class="absolute right-2 top-1/2 -translate-y-1/2 pointer-events-none w-3.5 h-3.5 text-white/65" fill="none" stroke="currentColor" viewBox="0 0 24 24" aria-hidden="true">
                                    <path stroke-linecap="round" stroke-linejoin="round" stroke-width="2" d="M19 9l-7 7-7-7"/>
                                </svg>
                            </div>
                            <div class="flex items-center gap-1.5 min-w-0">
                                <div class="relative flex-1 sm:flex-none min-w-0">
                                    <select
                                        aria-label="Day"
                                        class="w-full sm:w-auto appearance-none [color-scheme:dark] bg-[#0a1a2e] text-white/90 text-xs font-medium border border-white/15 rounded-lg pl-2.5 pr-7 py-1.5 cursor-pointer focus:outline-none focus:border-[#f7931a]/60 focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 transition-colors"
                                        on:change=move |ev| {
                                            let d: i32 = event_target_value(&ev).parse().unwrap_or(init_day);
                                            set_picker_day.set(d);
                                        }
                                    >
                                        {move || {
                                            let max_d = days_in_month(picker_month.get());
                                            (1..=max_d).map(|d| view! {
                                                <option class="bg-[#0a1a2e] text-white" value=d.to_string() selected=move || picker_day.get() == d>
                                                    {d.to_string()}
                                                </option>
                                            }).collect::<Vec<_>>()
                                        }}
                                    </select>
                                    <svg class="absolute right-2 top-1/2 -translate-y-1/2 pointer-events-none w-3.5 h-3.5 text-white/65" fill="none" stroke="currentColor" viewBox="0 0 24 24" aria-hidden="true">
                                        <path stroke-linecap="round" stroke-linejoin="round" stroke-width="2" d="M19 9l-7 7-7-7"/>
                                    </svg>
                                </div>
                                <button
                                    type="button"
                                    class="text-xs font-semibold text-[#f7931a] hover:text-white bg-[#f7931a]/15 hover:bg-[#f7931a]/25 border border-[#f7931a]/45 hover:border-[#f7931a]/75 px-3.5 py-1.5 rounded-lg cursor-pointer focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 transition-colors shrink-0"
                                    on:click=go
                                    aria-label="Go to selected date"
                                    data-tip="Jump to selected month and day"
                                >
                                    "Go"
                                </button>
                            </div>
                        </div>
                        {(!is_today).then(|| view! {
                            <button
                                type="button"
                                class="w-full sm:w-auto text-xs font-medium text-white/85 hover:text-white bg-white/[0.06] hover:bg-white/12 px-3 py-1.5 rounded-lg border border-white/15 hover:border-white/30 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 cursor-pointer transition-colors whitespace-nowrap"
                                on:click=nav_today
                            >
                                "Back to Today"
                            </button>
                        })}
                    </div>
                }
            }}
            <div class="grid grid-cols-2 sm:flex sm:flex-wrap items-center gap-2 w-full sm:w-auto">
                <button
                    type="button"
                    on:click=nav_random
                    data-tip="Jump to a random landmark date in Bitcoin history"
                    class="inline-flex items-center justify-center gap-1.5 px-2.5 py-1.5 rounded-lg text-xs font-medium bg-[#f7931a]/12 hover:bg-[#f7931a]/22 text-[#f7931a] border border-[#f7931a]/35 hover:border-[#f7931a]/60 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 whitespace-nowrap transition-colors cursor-pointer"
                >
                    <svg class="w-3.5 h-3.5 shrink-0" fill="none" stroke="currentColor" viewBox="0 0 24 24" stroke-width="2" aria-hidden="true">
                        <path stroke-linecap="round" stroke-linejoin="round" d="M16 3h5v5M4 20L21 3M21 16v5h-5M15 15l6 6M4 4l5 5"/>
                    </svg>
                    "Random Date"
                </button>
                <button
                    type="button"
                    on:click=copy_permalink
                    data-tip="Copy shareable permalink for this date"
                    class="inline-flex items-center justify-center gap-1.5 px-2.5 py-1.5 rounded-lg text-xs font-medium bg-[#0a1a2e] hover:bg-white/10 text-white/85 hover:text-white border border-white/15 hover:border-white/30 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 whitespace-nowrap transition-colors cursor-pointer"
                >
                    <svg class="w-3.5 h-3.5 shrink-0 text-[#f7931a]" fill="none" stroke="currentColor" viewBox="0 0 24 24" stroke-width="2" aria-hidden="true">
                        <path stroke-linecap="round" stroke-linejoin="round" d="M13.828 10.172a4 4 0 00-5.656 0l-4 4a4 4 0 105.656 5.656l1.102-1.101m-.758-4.899a4 4 0 005.656 0l4-4a4 4 0 00-5.656-5.656l-1.1 1.1"/>
                    </svg>
                    {move || if link_copied.get() { "Copied!" } else { "Copy Link" }}
                </button>
                <div class="relative min-w-0">
                    <select
                        node_ref=notable_select_ref
                        aria-label="Notable dates"
                        class="w-full sm:w-auto appearance-none [color-scheme:dark] bg-[#0a1a2e] text-white/90 text-xs font-medium border border-white/15 rounded-lg pl-2.5 pr-7 py-1.5 cursor-pointer focus:outline-none focus:border-[#f7931a]/60 focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 transition-colors truncate"
                        on:change=move |ev| {
                            use wasm_bindgen::JsCast;
                            if let Some(t) = ev.target() {
                                if let Ok(s) = t.dyn_into::<leptos::web_sys::HtmlSelectElement>() {
                                    let val = s.value();
                                    if !val.is_empty() {
                                        // Format: "MM-DD:YYYY": date + target year for scrolling
                                        let parts: Vec<&str> = val.split(':').collect();
                                        let date = parts[0].to_string();
                                        let target_yr = parts.get(1).and_then(|y| y.parse::<u32>().ok());
                                        set_selected_date.set(date.clone());
                                        set_highlighted_year.set(target_yr);
                                        set_pending_scroll_year.set(target_yr);
                                        #[cfg(feature = "hydrate")]
                                        {
                                            let window = leptos::prelude::window();
                                            let pathname = window.location().pathname().unwrap_or_default();
                                            let url = match target_yr {
                                                Some(y) => format!("{pathname}?date={date}&year={y}"),
                                                None => format!("{pathname}?date={date}"),
                                            };
                                            let _ = window.history().expect("history").replace_state_with_url(
                                                &wasm_bindgen::JsValue::NULL, "", Some(&url),
                                            );
                                        }
                                        // Keep selection visible (don't reset to placeholder)
                                    }
                                }
                            }
                        }
                    >
                        <option class="bg-[#0a1a2e] text-white/60" value="" disabled selected>"Notable Dates"</option>
                        {notable_almanac_options().into_iter().map(|(val, lbl)| view! {
                            <option class="bg-[#0a1a2e] text-white" value=val>{lbl}</option>
                        }).collect::<Vec<_>>()}
                    </select>
                    <svg class="absolute right-2 top-1/2 -translate-y-1/2 pointer-events-none w-3.5 h-3.5 text-white/65" fill="none" stroke="currentColor" viewBox="0 0 24 24" aria-hidden="true">
                        <path stroke-linecap="round" stroke-linejoin="round" stroke-width="2" d="M19 9l-7 7-7-7"/>
                    </svg>
                </div>
                <div class="relative min-w-0">
                    <select
                        aria-label="Sort years"
                        class="w-full sm:w-auto appearance-none [color-scheme:dark] bg-[#0a1a2e] border border-white/15 text-white/90 text-xs font-medium rounded-lg pl-2.5 pr-7 py-1.5 cursor-pointer focus:outline-none focus:border-[#f7931a]/60 focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 transition-colors truncate"
                        on:change=move |ev| {
                            set_sort_by.set(event_target_value(&ev));
                        }
                    >
                        <option class="bg-[#0a1a2e] text-white" value="year_desc" selected>"Newest first"</option>
                        <option class="bg-[#0a1a2e] text-white" value="year_asc">"Oldest first"</option>
                        <option class="bg-[#0a1a2e] text-white" value="price_desc">"Price (high to low)"</option>
                        <option class="bg-[#0a1a2e] text-white" value="blocks_desc">"Blocks (most)"</option>
                        <option class="bg-[#0a1a2e] text-white" value="tx_desc">"Transactions (most)"</option>
                        <option class="bg-[#0a1a2e] text-white" value="fees_desc">"Fees (highest)"</option>
                    </select>
                    <svg class="absolute right-2 top-1/2 -translate-y-1/2 pointer-events-none w-3.5 h-3.5 text-white/65" fill="none" stroke="currentColor" viewBox="0 0 24 24" aria-hidden="true">
                        <path stroke-linecap="round" stroke-linejoin="round" stroke-width="2" d="M19 9l-7 7-7-7"/>
                    </svg>
                </div>
            </div>
            </div>
        </div>

        // Year cards
        <div class="space-y-3 min-h-[60vh]">
            {move || match data.get() {
                Some(Ok(otd)) => {
                    // Check if date is after genesis (Jan 3)
                    let is_after_genesis = otd.month > 1
                        || (otd.month == 1 && otd.day >= 3);
                    let has_2009 = otd.years.iter().any(|y| y.year == 2009);

                    if otd.years.is_empty() && !is_after_genesis {
                        view! {
                            <div class="text-center text-white/65 py-20">
                                <p class="text-lg text-white/85">"No blocks mined on this date"</p>
                                <p class="text-sm mt-1">"Bitcoin didn\u{2019}t exist yet; the genesis block was mined on January 3, 2009."</p>
                            </div>
                        }.into_any()
                    } else {
                        let md_str = format!("{:02}-{:02}", otd.month, otd.day);
                        let mut years = otd.years;
                        let sort = sort_by.get();
                        match sort.as_str() {
                            "year_asc" => years.sort_by_key(|y| y.year),
                            "price_desc" => years.sort_by(|a, b| b.price_usd.partial_cmp(&a.price_usd).unwrap_or(std::cmp::Ordering::Equal)),
                            "blocks_desc" => years.sort_by_key(|y| std::cmp::Reverse(y.block_count)),
                            "tx_desc" => years.sort_by_key(|y| std::cmp::Reverse(y.total_tx)),
                            "fees_desc" => years.sort_by_key(|y| std::cmp::Reverse(y.total_fees)),
                            _ => {} // year_desc is default from server
                        }
                        let mut cards: Vec<leptos::tachys::view::any_view::AnyView> = years.into_iter().map(|year| {
                            view! {
                                <YearCard
                                    year=year
                                    month_day=md_str.clone()
                                    highlighted_year=highlighted_year
                                    set_highlighted_year=set_highlighted_year
                                />
                            }.into_any()
                        }).collect();

                        // Append a 2009 placeholder if date is after genesis but no 2009 data
                        if is_after_genesis && !has_2009 {
                            cards.push(view! {
                                <div id="year-2009" class="bg-[#0d2137] border border-white/10 rounded-xl overflow-hidden">
                                    <div class="p-4 sm:p-5">
                                        <div class="flex items-center gap-3 mb-2">
                                            <span class="text-2xl sm:text-3xl font-title text-white font-bold">"2009"</span>
                                            <span class="text-xs text-white/75 bg-white/10 rounded-full px-2.5 py-0.5">"Genesis year"</span>
                                        </div>
                                        <p class="text-sm text-white/80">"No blocks were mined on this date."</p>
                                        <p class="text-xs text-white/65 mt-2 leading-relaxed">"In Bitcoin\u{2019}s earliest days, Satoshi was often the only miner. After the genesis block on January 3rd, the next block wasn\u{2019}t mined until January 9th, a gap of over 5 days. Some believe this was intentional, giving people time to see the announcement on the cryptography mailing list and begin mining. Others think Satoshi was still testing the software. Either way, entire days with zero blocks were common in 2009."</p>
                                    </div>
                                </div>
                            }.into_any());
                        }
                        view! { <div class="space-y-3">{cards}</div> }.into_any()
                    }
                }
                Some(Err(_)) => view! {
                    <DataLoadError on_retry=Callback::new(move |_| data.refetch())/>
                }.into_any(),
                None => view! {
                    <div class="flex justify-center py-20">
                        <div class="animate-pulse flex items-center gap-2 text-white/65">
                            <div class="w-3 h-3 rounded-full bg-[#f7931a]/50 animate-ping"></div>
                            "Loading Bitcoin history..."
                        </div>
                    </div>
                }.into_any(),
            }}
        </div>
    }
}

#[cfg(test)]
mod tests {
    use super::{
        notable_almanac_options, parse_almanac_query, NOTABLE_ALMANAC_SLUGS,
    };
    use crate::stats::hall_of_fame_data::HALL_OF_FAME;

    #[test]
    fn parse_almanac_query_handles_month_day_and_full_iso_dates() {
        assert_eq!(
            parse_almanac_query(
                Some("07-19".into()),
                Some("2026".into()),
                "12-11".into(),
            ),
            ("07-19".to_string(), Some(2026))
        );
        assert_eq!(
            parse_almanac_query(
                Some("2026-07-19".into()),
                None,
                "12-11".into(),
            ),
            ("07-19".to_string(), Some(2026))
        );
        assert_eq!(
            parse_almanac_query(Some("invalid".into()), None, "12-11".into(),),
            ("12-11".to_string(), None)
        );
    }

    #[test]
    fn notable_almanac_options_resolve_from_hall_of_fame_in_order() {
        let opts = notable_almanac_options();
        assert_eq!(opts.len(), NOTABLE_ALMANAC_SLUGS.len());
        let mut prev_iso = "";
        for &(slug, _) in NOTABLE_ALMANAC_SLUGS {
            let entry = HALL_OF_FAME
                .iter()
                .find(|e| e.slug == slug)
                .unwrap_or_else(|| panic!("missing HALL_OF_FAME slug: {slug}"));
            assert!(
                entry.almanac && entry.short_context.is_some(),
                "notable dropdown slug {slug} must appear on Almanac cards"
            );
            assert!(
                entry.date >= prev_iso,
                "notable dropdown out of chronological order at {slug} ({} < {prev_iso})",
                entry.date
            );
            prev_iso = entry.date;
        }
        // China Mining Ban must resolve to May 21, 2021 (not May 19).
        assert!(opts.iter().any(|(v, _)| v == "05-21:2021"));
    }
}
