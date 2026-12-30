//! Observatory Dashboard (`/observatory`): "The Observatory Desk" live readings.
//!
//! Renders a calm, Observatory-native instrument desk backed by two sources:
//! - [`LiveContext`] (`LiveStats`, polled on a ~6s cadence) for real-time node
//!   mempool, fee estimates, hashrate, difficulty, price, and supply.
//! - [`fetch_readings_snapshot`] (single cached server call, 30s TTL +
//!   invalidated on new blocks) for the latest 6 confirmed blocks, retarget
//!   epoch anchors, rolling 24-hour chain metrics, live key-exposed UTXO stock,
//!   4 high-signal Lookout entries, Horizon summary, and today's Almanac counts.
//!
//! Palette discipline: deep navy canvas (`#123c64`), slate-navy cards
//! (`#0d2137`), recessed wells (`#0a1a2e`), white opacity hierarchy, Bitcoin
//! orange (`#f7931a`) as the sole accent, and one quiet connection status dot.

use leptos::prelude::*;
use leptos_meta::*;

use super::components::{show_block_detail, show_tx_detail};
use super::helpers::{format_compact, format_number, format_number_f64};
use super::metric_tips::{self, MetricTip, MetricTipDef};
use super::shared::{
    classify_wake_gap, should_detect_sleep_jump, use_value_pulse, LiveContext,
    ObservatoryState, WakeAction,
};
use crate::extras::schema::{static_docs, StaticJsonLd};
#[cfg(feature = "hydrate")]
use crate::stats::server_fns::fetch_readings_blocks_before;
use crate::stats::server_fns::fetch_readings_snapshot;
use crate::stats::types::{NotableTxInfo, ReadingsBlock, ReadingsSnapshot};

/// Chart slugs linked from the Chain & 24-Hour Readings ledger and Protocol Clocks.
/// Verified by unit test so every link resolves in `registry::CHARTS`.
#[cfg(test)]
const LEDGER_SLUGS: [&str; 12] = [
    "hash-rate",
    "interval",
    "utxo-value-by-type",
    "chain-size",
    "pq-exposed-stock",
    "txcount",
    "fee-revenue-share",
    "miner-dominance",
    "segwit",
    "opreturn-count",
    "diff-adjustment",
    "halving-era",
];

/// Format a relative age in seconds into compact readable text (`just now`, `6m ago`, `1h 7m`).
fn fmt_age_secs(now: u64, ts: u64) -> String {
    if ts == 0 || now == 0 {
        return "\u{2014}".to_string();
    }
    let diff = now.saturating_sub(ts);
    if diff < 60 {
        "just now".to_string()
    } else if diff < 3_600 {
        format!("{}m ago", diff / 60)
    } else if diff < 86_400 {
        let h = diff / 3_600;
        let m = (diff % 3_600) / 60;
        if m == 0 {
            format!("{h}h ago")
        } else {
            format!("{h}h {m}m")
        }
    } else {
        format!("{}d ago", diff / 86_400)
    }
}

/// Format a short relative age without `"ago"` for tight right-aligned wire rows (`6m`, `2h`, `1d`).
fn fmt_age_compact(now: u64, ts: u64) -> String {
    if ts == 0 || now == 0 {
        return "\u{2014}".to_string();
    }
    let diff = now.saturating_sub(ts);
    if diff < 60 {
        "<1m".to_string()
    } else if diff < 3_600 {
        format!("{}m", diff / 60)
    } else if diff < 86_400 {
        format!("{}h", diff / 3_600)
    } else {
        format!("{}d", diff / 86_400)
    }
}

/// Block subsidy in satoshis at `height` (50 BTC halving every 210,000 blocks).
fn block_subsidy_sats(height: u64) -> u64 {
    let halvings = height / 210_000;
    if halvings >= 64 {
        0
    } else {
        5_000_000_000u64 >> halvings
    }
}

/// Format satoshis as compact BTC (`916.38 BTC`, `0.0601 BTC`).
fn fmt_btc_sats(sats: u64) -> String {
    let btc = sats as f64 / 100_000_000.0;
    if btc >= 100.0 {
        format!("{} BTC", format_number_f64(btc, 2))
    } else if btc >= 1.0 {
        format!("{btc:.2} BTC")
    } else {
        format!("{btc:.4} BTC")
    }
}

/// Format USD amounts compactly (`$55.3M`, `$603K`, `$855`).
/// Returns empty for sub-dollar dust amounts so zero-value outputs never display `$0`.
fn fmt_usd_compact(usd: f64) -> String {
    if usd >= 1e9 {
        format!("${:.2}B", usd / 1e9)
    } else if usd >= 1e6 {
        format!("${:.1}M", usd / 1e6)
    } else if usd >= 1e3 {
        format!("${:.0}K", usd / 1e3)
    } else if usd >= 1.0 {
        format!("${usd:.0}")
    } else {
        String::new()
    }
}

/// Format a fee rate cleanly (`1.2`, `0.10`, `14.5`).
fn fmt_fee_rate(rate: f64) -> String {
    if rate >= 100.0 {
        format!("{rate:.0}")
    } else if rate >= 1.0 {
        format!("{rate:.1}")
    } else {
        format!("{rate:.2}")
    }
}

/// Visual pulse state for the live "Next Block" card, combining elapsed wait
/// time since the last block (matching Heartbeat's EKG ramp) with next-block
/// fee pressure.
#[derive(Clone, Copy, Debug, PartialEq)]
struct NextBlockPulse {
    hex: &'static str,
    rgb: &'static str,
    duration_secs: f32,
    wait_progress_pct: f64,
}

fn next_block_pulse(wait_secs: u64, next_fee_sat_vb: f64) -> NextBlockPulse {
    let wait_tier: u8 = match wait_secs {
        0..300 => 0,       // < 5m: fresh
        300..720 => 1,     // 5–12m: normal target window
        720..1_200 => 2,   // 12–20m: warming wait
        1_200..2_100 => 3, // 20–35m: overdue
        2_100..3_600 => 4, // 35–60m: drought building
        _ => 5,            // 60m+: extended drought
    };
    let fee_tier: u8 = if next_fee_sat_vb >= 100.0 {
        5
    } else if next_fee_sat_vb >= 40.0 {
        4
    } else if next_fee_sat_vb >= 15.0 {
        3
    } else if next_fee_sat_vb >= 5.0 {
        2
    } else if next_fee_sat_vb >= 2.0 {
        1
    } else {
        0
    };
    let level = wait_tier.max(fee_tier);
    let (hex, rgb, duration_secs) = match level {
        0 => ("#34b37a", "52, 179, 122", 3.0),
        1 => ("#e0a53c", "224, 165, 60", 2.6),
        2 => ("#e5b83b", "229, 184, 59", 2.2),
        3 => ("#f7931a", "247, 147, 26", 1.85),
        4 => ("#e8643a", "232, 100, 58", 1.55),
        _ => ("#d96363", "217, 99, 99", 1.3),
    };
    let wait_progress_pct =
        (wait_secs as f64 / 600.0 * 100.0).clamp(5.0, 100.0);
    NextBlockPulse {
        hex,
        rgb,
        duration_secs,
        wait_progress_pct,
    }
}

/// Neutral calm pulse shown on the Next Block card while resyncing after a
/// long hidden tab or system sleep so stale timestamps never flash a red
/// drought pulse before fresh chain data lands.
const NEXT_BLOCK_SYNCING_PULSE: NextBlockPulse = NextBlockPulse {
    hex: "#94a3b8",
    rgb: "148, 163, 184",
    duration_secs: 2.2,
    wait_progress_pct: 15.0,
};

fn next_block_pulse_or_syncing(
    wait_secs: u64,
    next_fee_sat_vb: f64,
    resyncing: bool,
) -> NextBlockPulse {
    if resyncing {
        NEXT_BLOCK_SYNCING_PULSE
    } else {
        next_block_pulse(wait_secs, next_fee_sat_vb)
    }
}

/// Compact live elapsed timer for the Next Block card (`0m 42s`, `6m 14s`, `1h 04m`).
fn fmt_elapsed_live(wait_secs: u64) -> String {
    if wait_secs < 3_600 {
        format!("{}m {:02}s", wait_secs / 60, wait_secs % 60)
    } else {
        format!("{}h {:02}m", wait_secs / 3_600, (wait_secs % 3_600) / 60)
    }
}

fn next_block_elapsed_text(
    tip_ts: u64,
    wait_secs: u64,
    resyncing: bool,
) -> String {
    if resyncing {
        "Syncing...".to_string()
    } else if tip_ts == 0 {
        "Mempool".to_string()
    } else {
        fmt_elapsed_live(wait_secs)
    }
}

fn hero_tip_age_text(tip_ts: u64, now_secs: u64, resyncing: bool) -> String {
    if resyncing {
        "Syncing...".to_string()
    } else if now_secs == 0 {
        "\u{2014}".to_string()
    } else {
        fmt_age_secs(now_secs.max(tip_ts), tip_ts)
    }
}

/// Catch-up poll cadence (seconds) when `cached_live` reports a higher tip
/// height than the latest SQLite-backed `ReadingsSnapshot` (e.g. for 1-3s
/// while a newly mined block finishes ingesting on the server).
const SNAP_CATCHUP_INTERVAL_SECS: u32 = 3;

/// Maximum consecutive catch-up retries per block height before falling back
/// to the normal 30-second snapshot interval.
const SNAP_CATCHUP_MAX_RETRIES: u32 = 10;

/// Advance the snapshot catch-up counter by one 1-second visible tick.
/// Returns `(should_refetch_now, next_elapsed_secs, next_retries)`.
fn step_snap_catchup(
    live_height: u64,
    snap_height: u64,
    elapsed_secs: u32,
    retries: u32,
) -> (bool, u32, u32) {
    if live_height == 0 || snap_height >= live_height {
        return (false, 0, 0);
    }
    if retries >= SNAP_CATCHUP_MAX_RETRIES {
        return (false, elapsed_secs, retries);
    }
    let next_elapsed = elapsed_secs.saturating_add(1);
    if next_elapsed >= SNAP_CATCHUP_INTERVAL_SECS {
        (true, 0, retries.saturating_add(1))
    } else {
        (false, next_elapsed, retries)
    }
}

/// Sub-line under the Hero Block Height card. Avoids attributing the previous
/// block's miner and tx count to a newly mined tip height during the brief
/// window while SQLite finishes ingesting the new block.
fn hero_tip_sub_text(
    live_height: u64,
    latest_block: Option<&ReadingsBlock>,
) -> String {
    match latest_block {
        Some(blk) if live_height > 0 && blk.height < live_height => {
            "Indexing latest block...".to_string()
        }
        Some(blk) => {
            let miner = if blk.miner.is_empty() {
                "Unknown"
            } else {
                blk.miner.as_str()
            };
            let wt_pct =
                (blk.weight as f64 / 4_000_000.0 * 100.0).clamp(0.0, 100.0);
            format!(
                "{miner} \u{00b7} {} txs \u{00b7} {wt_pct:.1}% full",
                format_number(blk.tx_count)
            )
        }
        None => "Click to inspect latest block".to_string(),
    }
}

/// Map a `notable_type` slug to its concise uppercase wire label.
fn wire_kind_label(slug: &str) -> &'static str {
    match slug {
        "quantum_safe" => "PQ Script",
        "tapscript_vm" => "BitVM / Tapscript",
        "dormant_coin" => "Dormant",
        "non_standard" => "Non-Standard",
        "whale" => "Whale",
        "op_return_msg" => "OP_RETURN",
        "fee_outlier" => "High Fee",
        "large_inscription" => "Inscription",
        "fan_out" => "Fan-Out",
        "consolidation" => "Consol",
        _ => "Notable",
    }
}

/// Derive the primary readout + optional secondary figure for a Lookout wire row.
/// Returns `(main_text, sub_text, is_italic_prose)`.
fn format_wire_entry(tx: &NotableTxInfo) -> (String, String, bool) {
    let disp_sats = if tx.effective_value > 0 {
        tx.effective_value
    } else {
        tx.value
    };
    let disp_usd = if tx.effective_value_usd > 0.0 {
        tx.effective_value_usd
    } else {
        tx.value_usd
    };

    match tx.notable_type.as_str() {
        "dormant_coin" => {
            let years = tx.coin_age_blocks as f64 / 52_596.0;
            let main = if years >= 1.0 {
                format!("{years:.1}y dormant")
            } else {
                format!("{} blocks", format_number(tx.coin_age_blocks))
            };
            (main, fmt_btc_sats(disp_sats), false)
        }
        "non_standard" => {
            let main = match tx.nonstandard_reason.as_deref() {
                Some("taproot_annex") => "Taproot Annex",
                Some("unknown_tapleaf") => "Unknown Tapleaf",
                Some("op_success") => "OP_SUCCESS",
                Some("unknown_witness_v") => "Unknown Witness",
                Some("nonstandard_script") => "Non-Std Script",
                Some("bare_multisig_gt3") => "Bare Multisig >3",
                Some("oversized_weight") => ">400k WU",
                Some("p2wsh_policy") => "P2WSH Policy",
                Some("invalid_version") => "Unusual Version",
                Some("undersized_tx") => "<65B Stripped",
                Some("scriptsig_policy") => "ScriptSig Policy",
                Some("zero_fee_solo") => "0-Fee Out-of-Band",
                _ => "Non-Standard",
            };
            (main.to_string(), fmt_btc_sats(disp_sats), false)
        }
        "quantum_safe" => {
            let family = tx
                .detail_meta
                .as_deref()
                .and_then(|s| serde_json::from_str::<serde_json::Value>(s).ok())
                .and_then(|v| {
                    v.get("pq_family").and_then(|f| f.as_str()).map(|s| match s
                    {
                        "grind_pq_p2wsh" => "Grind-PQ P2WSH",
                        "pqb_v1" => "PQB v1",
                        "hash_sig_pq" => "Hash-Sig PQ",
                        "tapscript_hash_ladder" => "Tapscript Hash-Ladder",
                        _ => "PQ Script",
                    })
                })
                .unwrap_or("PQ Script");
            (family.to_string(), fmt_btc_sats(disp_sats), false)
        }
        "tapscript_vm" => (
            "Tapscript Hash-Ladder".to_string(),
            fmt_btc_sats(disp_sats),
            false,
        ),
        "op_return_msg" => {
            if let Some(ref msg) = tx.op_return_text {
                if !msg.trim().is_empty() {
                    let quoted = if msg.chars().count() > 72 {
                        let clipped: String = msg.chars().take(72).collect();
                        format!("\"{clipped}\u{2026}\"")
                    } else {
                        format!("\"{msg}\"")
                    };
                    return (quoted, String::new(), true);
                }
            }
            (fmt_btc_sats(disp_sats), fmt_usd_compact(disp_usd), false)
        }
        "fee_outlier" => {
            let rate = if tx.vsize > 0 {
                tx.fee as f64 / tx.vsize as f64
            } else {
                0.0
            };
            let main = format!("{} sat/vB", fmt_fee_rate(rate));
            let sub = fmt_btc_sats(tx.fee);
            (main, sub, false)
        }
        "large_inscription" => {
            let bytes = if tx.inscription_bytes > 0 {
                tx.inscription_bytes
            } else if tx.witness_bytes > 0 {
                tx.witness_bytes
            } else {
                tx.vsize as u64
            };
            let main = if bytes >= 1_048_576 {
                format!("{:.2} MB", bytes as f64 / 1_048_576.0)
            } else if bytes >= 1_024 {
                format!("{:.1} KB", bytes as f64 / 1_024.0)
            } else {
                format!("{bytes} B")
            };
            let sub = tx
                .inscription_mime
                .clone()
                .filter(|m| !m.trim().is_empty())
                .unwrap_or_else(|| {
                    format!("{} vB", format_number(tx.vsize as u64))
                });
            (main, sub, false)
        }
        "fan_out" | "consolidation" => {
            let main =
                format!("{} \u{2192} {} I/O", tx.input_count, tx.output_count);
            let sub = fmt_btc_sats(disp_sats);
            (main, sub, false)
        }
        _ => (fmt_btc_sats(disp_sats), fmt_usd_compact(disp_usd), false),
    }
}

/// Clickable ledger row used inside the Band 2 Chain & 24-Hour Readings surface.
#[component]
fn LedgerRow(
    href: &'static str,
    name: &'static str,
    tip: MetricTipDef,
    #[prop(into)] sub: Signal<String>,
    #[prop(into)] value: Signal<String>,
    #[prop(into)] note: Signal<String>,
    #[prop(optional)] mono_value: Option<bool>,
    #[prop(optional)] mono_note: Option<bool>,
) -> impl IntoView {
    let val_pulse = use_value_pulse(value);
    let note_pulse = use_value_pulse(note);
    let val_base = if mono_value.unwrap_or(true) {
        "inline-block rounded px-1 -mx-1 text-sm font-semibold font-mono tabular-nums text-white group-hover:text-[#f7931a] transition-colors"
    } else {
        "inline-block rounded px-1 -mx-1 text-sm font-semibold text-white group-hover:text-[#f7931a] transition-colors"
    };
    let note_base = if mono_note.unwrap_or(false) {
        "inline-block rounded px-1 -mx-1 text-[11px] font-mono tabular-nums text-white/65 mt-0.5"
    } else {
        "inline-block rounded px-1 -mx-1 text-[11px] tabular-nums text-white/65 mt-0.5"
    };
    let link_aria = format!("Open historical chart for {name}");
    view! {
        <div class="group relative flex items-baseline justify-between gap-3 py-2.5 px-1.5 -mx-1.5 border-b border-white/[0.06] last:border-b-0 rounded-md hover:bg-white/[0.04] transition-colors">
            <a
                href=href
                aria-label=link_aria
                class="absolute inset-0 rounded-md focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70"
            ></a>
            <div class="min-w-0 pointer-events-none">
                <div class="flex items-center gap-1.5 min-w-0">
                    <span class="text-[13px] font-medium text-white/90 truncate">{name}</span>
                    <MetricTip tip=tip label=name/>
                </div>
                <div class="text-[11.5px] tabular-nums text-white/65 mt-0.5 truncate">{move || sub.get()}</div>
            </div>
            <div class="text-right shrink-0 pointer-events-none">
                <div>
                    <span class=move || format!("{val_base} {}", val_pulse.get())>
                        {move || value.get()}
                    </span>
                </div>
                <div>
                    <span class=move || format!("{note_base} {}", note_pulse.get())>
                        {move || note.get()}
                    </span>
                </div>
            </div>
        </div>
    }
}

/// Observatory dashboard page (`/observatory`) implementing the restrained
/// Observatory Desk layout.
#[component]
pub fn ObservatoryOverview() -> impl IntoView {
    let state = expect_context::<ObservatoryState>();
    let live_ctx = expect_context::<LiveContext>();
    let cached_live = state.cached_live;

    // Trigger counter for unified snapshot refreshes: bumps on initial load,
    // manual Refresh, post-wake resync, every 30s (for fresh Lookout activity),
    // whenever `cached_live` observes a new chain tip height, or every 3s while
    // `cached_snap` is briefly behind `cached_live` during block ingestion.
    let (snap_trigger, set_snap_trigger) = signal(0u64);
    let (last_seen_height, set_last_seen_height) = signal(0u64);
    let (cached_snap, set_cached_snap) =
        signal(Option::<ReadingsSnapshot>::None);
    let was_resyncing = StoredValue::new(false);
    let wake_snap_pending = StoredValue::new(false);
    let snap_catchup_state = StoredValue::new((0u32, 0u32));

    // 1-second wall-clock tick so the Next Block card's live elapsed timer and
    // relative block ages tick smoothly in real time without extra fetches.
    // Freezes while a post-wake resync is in flight so returning to a tab that
    // was hidden for hours never flashes multi-hour stale elapsed times.
    let initial_now = chrono::Utc::now().timestamp().max(0) as u64;
    let (now_secs, set_now_secs) = signal(initial_now);
    let (last_tick_secs, set_last_tick_secs) = signal(initial_now);
    leptos_use::use_interval_fn(
        move || {
            #[cfg(feature = "hydrate")]
            if leptos::prelude::document().hidden() {
                return;
            }
            let wall_now = chrono::Utc::now().timestamp().max(0) as u64;
            let prev_tick = last_tick_secs.get_untracked();
            set_last_tick_secs.set(wall_now);
            if live_ctx.live_resyncing.get_untracked()
                || (should_detect_sleep_jump(prev_tick, wall_now)
                    && classify_wake_gap(
                        live_ctx.last_live_sync_secs.get_untracked(),
                        wall_now,
                    ) == WakeAction::ResyncGated)
            {
                return;
            }
            set_now_secs.set(wall_now);

            // If `cached_live` already reports a newly mined block whose row
            // had not yet committed to SQLite when the first snapshot fired,
            // retry every 3s until the confirmed block strip catches up.
            let live_h = cached_live
                .get_untracked()
                .map(|s| s.blockchain.blocks)
                .unwrap_or(0);
            let snap_h = cached_snap
                .get_untracked()
                .map(|s| s.tip_height)
                .unwrap_or(0);
            let (elapsed, retries) = snap_catchup_state.get_value();
            let (should_refetch, next_elapsed, next_retries) =
                step_snap_catchup(live_h, snap_h, elapsed, retries);
            snap_catchup_state.set_value((next_elapsed, next_retries));
            if should_refetch {
                set_snap_trigger.update(|n| *n += 1);
            }
        },
        1_000,
    );

    Effect::new(move || {
        let resyncing = live_ctx.live_resyncing.get();
        let prev = was_resyncing.get_value();
        was_resyncing.set_value(resyncing);
        if resyncing && !prev {
            // Pull fresh confirmed blocks + Lookout wire in parallel with the
            // live stats resync instead of waiting up to 30s.
            wake_snap_pending.set_value(true);
            snap_catchup_state.set_value((0, 0));
            set_snap_trigger.update(|n| *n += 1);
        } else if !resyncing && prev {
            // Snap wall-clock immediately when fresh live data lands so the
            // Next Block timer updates cleanly on the exact same frame.
            let wall_now = chrono::Utc::now().timestamp().max(0) as u64;
            set_last_tick_secs.set(wall_now);
            set_now_secs.set(wall_now);
        }
    });

    Effect::new(move || {
        if let Some(h) = cached_live.get().map(|s| s.blockchain.blocks) {
            let prev = last_seen_height.get_untracked();
            if h > 0 && h != prev {
                set_last_seen_height.set(h);
                snap_catchup_state.set_value((0, 0));
                if prev > 0 && !wake_snap_pending.get_value() {
                    set_snap_trigger.update(|n| *n += 1);
                }
            }
        }
    });

    leptos_use::use_interval_fn(
        move || {
            #[cfg(feature = "hydrate")]
            if leptos::prelude::document().hidden() {
                return;
            }
            set_snap_trigger.update(|n| *n += 1);
        },
        30_000,
    );

    let snap_res = LocalResource::new(move || {
        let _ = snap_trigger.get();
        async move { fetch_readings_snapshot().await.ok() }
    });

    // Retain the latest successful snapshot across background refreshes so the
    // page updates smoothly in place with zero loading flicker. Also track
    // newly arrived blocks and newly arrived / newly confirmed notable txs
    // after initial paint so they flash subtly in warm orange once.
    let seen_blocks = StoredValue::new(std::collections::HashSet::<u64>::new());
    let seen_notables = StoredValue::new(std::collections::HashMap::<
        String,
        Option<u64>,
    >::new());
    let (fresh_blocks, set_fresh_blocks) =
        signal(std::collections::HashSet::<u64>::new());
    let (fresh_notables, set_fresh_notables) =
        signal(std::collections::HashSet::<String>::new());

    Effect::new(move || match snap_res.get() {
        Some(Some(s)) => {
            let was_wake_pending = wake_snap_pending.get_value();
            wake_snap_pending.set_value(false);
            let mut new_blocks = std::collections::HashSet::new();
            seen_blocks.update_value(|seen| {
                let had_any = !seen.is_empty();
                for blk in &s.recent_blocks {
                    if had_any && !seen.contains(&blk.height) {
                        new_blocks.insert(blk.height);
                    }
                    seen.insert(blk.height);
                }
            });

            let mut new_notables = std::collections::HashSet::new();
            seen_notables.update_value(|seen| {
                let had_any = !seen.is_empty();
                for tx in &s.recent_notables {
                    if had_any {
                        match seen.get(&tx.txid) {
                            None => {
                                new_notables.insert(tx.txid.clone());
                            }
                            Some(prev_h) if *prev_h != tx.confirmed_height => {
                                new_notables.insert(tx.txid.clone());
                            }
                            _ => {}
                        }
                    }
                    seen.insert(tx.txid.clone(), tx.confirmed_height);
                }
            });

            let snap_height = s.tip_height;
            set_fresh_blocks.set(new_blocks);
            set_fresh_notables.set(new_notables);
            set_cached_snap.set(Some(s));
            if was_wake_pending
                && snap_height > 0
                && snap_height < last_seen_height.get_untracked()
            {
                // A block confirmed right between wake start and live sync;
                // refresh once more so the confirmed strip catches up.
                set_snap_trigger.update(|n| *n += 1);
            }
        }
        Some(None) => {
            wake_snap_pending.set_value(false);
        }
        None => {}
    });

    // Helper for formatting LiveStats fields with em-dash fallback.
    let live_field =
        move |f: fn(&crate::stats::types::LiveStats) -> String| -> String {
            cached_live
                .get()
                .map(|s| f(&s))
                .unwrap_or_else(|| "\u{2014}".to_string())
        };

    // Prefer LiveStats tip height when available, falling back to DB tip so
    // the desk renders real numbers even if live RPC is momentarily unavailable.
    let tip_height_num = Signal::derive(move || {
        cached_live
            .get()
            .map(|s| s.blockchain.blocks)
            .filter(|&h| h > 0)
            .or_else(|| cached_snap.get().map(|s| s.tip_height))
            .unwrap_or(0)
    });

    let tip_timestamp = Signal::derive(move || {
        cached_live
            .get()
            .map(|s| s.blockchain.time)
            .filter(|&t| t > 0)
            .or_else(|| cached_snap.get().map(|s| s.tip_timestamp))
            .unwrap_or(0)
    });

    // ── Band 1: 4 Hero Readings ─────────────────────────────────────────
    let hero_height = Signal::derive(move || {
        let h = tip_height_num.get();
        if h > 0 {
            format!("#{}", format_number(h))
        } else {
            "\u{2014}".to_string()
        }
    });

    let hero_tip_age = Signal::derive(move || {
        hero_tip_age_text(
            tip_timestamp.get(),
            now_secs.get(),
            live_ctx.live_resyncing.get(),
        )
    });

    let hero_tip_sub = Signal::derive(move || {
        let live_h = tip_height_num.get();
        let snap = cached_snap.get();
        let latest = snap.as_ref().and_then(|s| s.recent_blocks.first());
        hero_tip_sub_text(live_h, latest)
    });

    let hero_next_fee = Signal::derive(move || {
        cached_live
            .get()
            .filter(|s| s.next_block_fee > 0.0)
            .map(|s| fmt_fee_rate(s.next_block_fee))
            .unwrap_or_else(|| "\u{2014}".to_string())
    });

    let hero_fee_sub = Signal::derive(move || {
        if let Some(s) = cached_live.get() {
            let hour = if s.hour_fee > 0.0 {
                fmt_fee_rate(s.hour_fee)
            } else {
                "\u{2014}".to_string()
            };
            let min_sat_vb = s.mempool.mempoolminfee * 100_000.0;
            let min_str = if s.mempool_available && min_sat_vb > 0.0 {
                fmt_fee_rate(min_sat_vb)
            } else {
                "\u{2014}".to_string()
            };
            format!("6-block est. {hour} \u{00b7} min relay {min_str}")
        } else {
            "Estimates from Bitcoin Core".to_string()
        }
    });

    let hero_mempool_vmb = Signal::derive(move || {
        cached_live
            .get()
            .filter(|s| s.mempool_available)
            .map(|s| format!("{:.1}", s.mempool.bytes as f64 / 1e6))
            .unwrap_or_else(|| "\u{2014}".to_string())
    });

    let hero_mempool_rate = Signal::derive(move || {
        cached_live
            .get()
            .and_then(|s| s.mempool.tx_per_sec)
            .map(|r| {
                if r >= 100.0 {
                    format!("{r:.0} tx/s")
                } else {
                    format!("{r:.1} tx/s")
                }
            })
            .unwrap_or_else(|| "live queue".to_string())
    });

    let hero_mempool_sub = Signal::derive(move || match cached_live.get() {
        Some(s) if s.mempool_available => {
            let ram_pct = if s.mempool.maxmempool > 0 {
                s.mempool.usage as f64 / s.mempool.maxmempool as f64 * 100.0
            } else {
                0.0
            };
            let fees = format!("{:.2} BTC", s.mempool.total_fee);
            format!(
                "{} waiting \u{00b7} {ram_pct:.0}% RAM ({fees} fees)",
                format_number(s.mempool.size)
            )
        }
        Some(_) => "Mempool unavailable".to_string(),
        None => "Connecting to node...".to_string(),
    });

    let hero_price = Signal::derive(move || {
        cached_live
            .get()
            .filter(|s| s.network.price_usd > 0.0)
            .map(|s| format!("${}", format_number_f64(s.network.price_usd, 0)))
            .unwrap_or_else(|| "\u{2014}".to_string())
    });

    let hero_sats_per_dollar = Signal::derive(move || {
        cached_live
            .get()
            .filter(|s| s.network.sats_per_dollar > 0)
            .map(|s| {
                format!("{} sats/$", format_number(s.network.sats_per_dollar))
            })
            .unwrap_or_else(|| "\u{2014}".to_string())
    });

    let hero_price_sub = Signal::derive(move || {
        if let Some(s) = cached_live.get() {
            let mcap = if s.network.market_cap_usd >= 1e12 {
                format!("${:.2}T", s.network.market_cap_usd / 1e12)
            } else if s.network.market_cap_usd > 0.0 {
                format!("${:.1}B", s.network.market_cap_usd / 1e9)
            } else {
                "\u{2014}".to_string()
            };
            format!(
                "{mcap} market cap \u{00b7} {:.2}% issued",
                s.network.percent_issued
            )
        } else {
            "\u{2014}".to_string()
        }
    });

    // Pending Next Block preview (living pulsing card on the left of the strip)
    let pending_fee_line = Signal::derive(move || {
        cached_live
            .get()
            .filter(|s| s.next_block_fee > 0.0)
            .map(|s| format!("~{} sat/vB", fmt_fee_rate(s.next_block_fee)))
            .unwrap_or_else(|| "Mempool tip".to_string())
    });
    let next_block_wait_secs = Signal::derive(move || {
        let ts = tip_timestamp.get();
        if ts == 0 {
            0
        } else {
            now_secs.get().saturating_sub(ts)
        }
    });
    let next_block_state = Signal::derive(move || {
        let wait = next_block_wait_secs.get();
        let fee = cached_live.get().map(|s| s.next_block_fee).unwrap_or(0.0);
        next_block_pulse_or_syncing(wait, fee, live_ctx.live_resyncing.get())
    });
    let next_block_elapsed_label = Signal::derive(move || {
        next_block_elapsed_text(
            tip_timestamp.get(),
            next_block_wait_secs.get(),
            live_ctx.live_resyncing.get(),
        )
    });
    let next_block_tip = Signal::derive(move || {
        if live_ctx.live_resyncing.get() {
            return "Syncing latest block height and mempool from node..."
                .to_string();
        }
        let wait = next_block_elapsed_label.get();
        let fee = pending_fee_line.get();
        let h = tip_height_num.get();
        if h > 0 {
            format!(
                "Live mempool candidate for the next block ({wait} since #{}, {fee} est. cutoff).\n\nPulse color and cadence shift with wait time and fee pressure \u{00b7} Click to watch in Heartbeat",
                format_number(h)
            )
        } else {
            "Live mempool candidate for the next block.\n\nPulse color and cadence shift with wait time and fee pressure \u{00b7} Click to watch in Heartbeat".to_string()
        }
    });
    let pending_tx_line = Signal::derive(move || {
        cached_live
            .get()
            .filter(|s| s.mempool_available)
            .map(|s| format!("{} waiting", format_compact(s.mempool.size)))
            .unwrap_or_else(|| "\u{2014}".to_string())
    });
    let pending_fee_btc = Signal::derive(move || {
        cached_live
            .get()
            .filter(|s| s.mempool_available)
            .map(|s| format!("{:.2} BTC", s.mempool.total_fee))
            .unwrap_or_else(|| "\u{2014}".to_string())
    });

    // ── Epoch & Halving Calculations (pure signals from LiveStats + Snapshot) ─
    let diff_period_start = Signal::derive(move || {
        let h = tip_height_num.get();
        if h == 0 {
            0
        } else {
            (h / 2016) * 2016
        }
    });
    let diff_blocks_into = Signal::derive(move || {
        tip_height_num.get().saturating_sub(diff_period_start.get())
    });
    let diff_blocks_remaining =
        Signal::derive(move || 2016u64.saturating_sub(diff_blocks_into.get()));
    let diff_progress_pct = Signal::derive(move || {
        (diff_blocks_into.get() as f64 / 2016.0 * 1000.0).round() / 10.0
    });

    let measured_block_min = Signal::derive(move || {
        let blocks_in = diff_blocks_into.get();
        if blocks_in < 10 {
            return 10.0f64;
        }
        let start_ts = cached_snap
            .get()
            .filter(|s| s.period_start_height == diff_period_start.get())
            .map(|s| s.period_start_ts)
            .unwrap_or(0);
        let cur_ts = tip_timestamp.get();
        if start_ts == 0 || cur_ts <= start_ts {
            return 10.0;
        }
        (cur_ts - start_ts) as f64 / 60.0 / blocks_in as f64
    });

    let avg_block_time = Signal::derive(move || {
        let blocks_in = diff_blocks_into.get();
        let start_ts = cached_snap
            .get()
            .filter(|s| s.period_start_height == diff_period_start.get())
            .map(|s| s.period_start_ts)
            .unwrap_or(0);
        let cur_ts = tip_timestamp.get();
        if blocks_in < 2 || start_ts == 0 || cur_ts <= start_ts {
            return "\u{2014}".to_string();
        }
        let avg_secs =
            ((cur_ts - start_ts) as f64 / blocks_in as f64).round() as u64;
        format!("{}:{:02}", avg_secs / 60, avg_secs % 60)
    });

    let last_retarget_note = Signal::derive(move || {
        let Some(snap) = cached_snap.get() else {
            return "Current 2,016-block epoch".to_string();
        };
        let change = if let Some(exact) = snap.last_retarget_pct {
            exact
        } else if snap.prev_period_start_ts > 0
            && snap.period_start_ts > snap.prev_period_start_ts
        {
            let actual =
                (snap.period_start_ts - snap.prev_period_start_ts) as f64;
            (2016.0 * 600.0 / actual - 1.0) * 100.0
        } else {
            return "Current 2,016-block epoch".to_string();
        };
        if change >= 0.0 {
            format!("Last retarget +{change:.2}%")
        } else {
            format!("Last retarget {change:.2}%")
        }
    });

    let diff_expected_change = Signal::derive(move || {
        let blocks_in = diff_blocks_into.get();
        if blocks_in < 10 {
            return "\u{2014}".to_string();
        }
        let start_ts = cached_snap
            .get()
            .filter(|s| s.period_start_height == diff_period_start.get())
            .map(|s| s.period_start_ts)
            .unwrap_or(0);
        let cur_ts = tip_timestamp.get();
        if start_ts == 0 || cur_ts <= start_ts {
            return "\u{2014}".to_string();
        }
        let projected = (cur_ts - start_ts) as f64 * 2016.0 / blocks_in as f64;
        let change = (2016.0 * 600.0 / projected - 1.0) * 100.0;
        if change >= 0.0 {
            format!("Est. +{change:.1}%")
        } else {
            format!("Est. {change:.1}%")
        }
    });

    let diff_est_date = Signal::derive(move || {
        let rem = diff_blocks_remaining.get();
        if rem == 0 {
            return "\u{2014}".to_string();
        }
        let secs = (rem as f64 * measured_block_min.get() * 60.0) as i64;
        let est = chrono::Utc::now() + chrono::Duration::seconds(secs);
        format!("~{}", est.format("%b %-d, %Y"))
    });

    let next_halving_height = Signal::derive(move || {
        let h = tip_height_num.get();
        if h == 0 {
            0
        } else {
            ((h / 210_000) + 1) * 210_000
        }
    });
    let current_epoch_num = Signal::derive(move || {
        let h = tip_height_num.get();
        if h == 0 {
            0
        } else {
            (h / 210_000) + 1
        }
    });
    let halving_blocks_remaining = Signal::derive(move || {
        next_halving_height
            .get()
            .saturating_sub(tip_height_num.get())
    });
    let halving_progress_pct = Signal::derive(move || {
        let elapsed = 210_000u64.saturating_sub(halving_blocks_remaining.get());
        (elapsed as f64 / 210_000.0 * 1000.0).round() / 10.0
    });
    let halving_subsidy_arrow = Signal::derive(move || {
        let h = tip_height_num.get();
        if h == 0 {
            return "\u{2014}".to_string();
        }
        let cur_era = h / 210_000;
        let cur = if cur_era >= 64 {
            0.0
        } else {
            (5_000_000_000u64 >> cur_era) as f64 / 1e8
        };
        let next = if cur_era + 1 >= 64 {
            0.0
        } else {
            (5_000_000_000u64 >> (cur_era + 1)) as f64 / 1e8
        };
        format!("{cur:.3} \u{2192} {next:.4} BTC")
    });
    let halving_est_date = Signal::derive(move || {
        let rem = halving_blocks_remaining.get();
        if rem == 0 {
            return "\u{2014}".to_string();
        }
        // Use the 10-minute consensus target over multi-year halving horizons
        // rather than extrapolating a single noisy 2-week epoch cadence (F8).
        let secs = (rem as f64 * 600.0) as i64;
        let est = chrono::Utc::now() + chrono::Duration::seconds(secs);
        format!("~{}", est.format("%b %-d, %Y"))
    });

    // ── Band 2 Left: Security & Supply Ledger Signals ───────────────────
    let hashrate_val = Signal::derive(move || {
        live_field(|s| {
            let h = s.network.hashrate;
            if h >= 1e18 {
                format!("{} EH/s", format_number_f64(h / 1e18, 0))
            } else if h >= 1e15 {
                format!("{:.0} PH/s", h / 1e15)
            } else {
                format!("{:.0} TH/s", h / 1e12)
            }
        })
    });
    let difficulty_note = Signal::derive(move || {
        live_field(|s| format!("{:.2}T diff", s.blockchain.difficulty / 1e12))
    });
    let supply_val = Signal::derive(move || {
        live_field(|s| {
            format!("{} BTC", format_number_f64(s.network.total_supply, 0))
        })
    });
    let supply_sub = Signal::derive(move || {
        live_field(|s| {
            format!("{:.2}% of 21,000,000 cap", s.network.percent_issued)
        })
    });
    let utxo_note = Signal::derive(move || {
        cached_live
            .get()
            .filter(|s| s.network.utxo_count > 0)
            .map(|s| format!("{} UTXOs", format_compact(s.network.utxo_count)))
            .unwrap_or_else(|| "UTXO set".to_string())
    });
    let chain_size_val = Signal::derive(move || {
        live_field(|s| format!("{:.1} GB", s.network.chain_size_gb))
    });
    let exposed_val = Signal::derive(move || {
        cached_snap
            .get()
            .filter(|s| s.exposed_sats > 0)
            .map(|s| {
                format!("{} BTC", format_number(s.exposed_sats / 100_000_000))
            })
            .unwrap_or_else(|| "\u{2014}".to_string())
    });
    let exposed_note = Signal::derive(move || {
        let Some(sats) =
            cached_snap.get().map(|s| s.exposed_sats).filter(|&v| v > 0)
        else {
            return "\u{2014}".to_string();
        };
        let supply_btc = cached_live
            .get()
            .map(|l| l.network.total_supply)
            .filter(|&v| v > 0.0)
            .unwrap_or_else(|| {
                crate::stats::types::calc_supply(tip_height_num.get())
            });
        if supply_btc > 0.0 {
            let pct = (sats as f64 / 1e8) / supply_btc * 100.0;
            format!("{pct:.1}% of supply")
        } else {
            "\u{2014}".to_string()
        }
    });

    // ── Band 2 Left: Last 24 Hours Ledger Signals ───────────────────────
    let pulse_heading = Signal::derive(move || {
        cached_snap
            .get()
            .filter(|s| s.pulse_24h.block_count > 0)
            .map(|s| {
                format!(
                    "Last 24 Hours \u{00b7} {} Blocks",
                    s.pulse_24h.block_count
                )
            })
            .unwrap_or_else(|| "Last 24 Hours".to_string())
    });
    let tx24_val = Signal::derive(move || {
        cached_snap
            .get()
            .map(|s| format_number(s.pulse_24h.tx_count))
            .unwrap_or_else(|| "\u{2014}".to_string())
    });
    let tx24_sub = Signal::derive(move || {
        cached_snap
            .get()
            .filter(|s| s.pulse_24h.block_count > 0)
            .map(|s| {
                let avg = s.pulse_24h.tx_count / s.pulse_24h.block_count;
                format!("Avg {} per block", format_number(avg))
            })
            .unwrap_or_else(|| "\u{2014}".to_string())
    });
    let tx24_note = Signal::derive(move || {
        cached_snap
            .get()
            .filter(|s| s.pulse_24h.block_count > 0)
            .map(|s| format!("{:.1}% avg weight", s.pulse_24h.avg_weight_pct))
            .unwrap_or_else(|| "\u{2014}".to_string())
    });
    let fees24_val = Signal::derive(move || {
        cached_snap
            .get()
            .map(|s| fmt_btc_sats(s.pulse_24h.total_fees_sats))
            .unwrap_or_else(|| "\u{2014}".to_string())
    });
    let fees24_sub = Signal::derive(move || {
        cached_snap
            .get()
            .filter(|s| s.pulse_24h.median_fee_rate > 0.0)
            .map(|s| {
                format!(
                    "Median rate {} sat/vB",
                    fmt_fee_rate(s.pulse_24h.median_fee_rate)
                )
            })
            .unwrap_or_else(|| "Weight-weighted median".to_string())
    });
    let fees24_note = Signal::derive(move || {
        cached_snap
            .get()
            .map(|s| {
                let total_rev = s.pulse_24h.total_fees_sats
                    + s.pulse_24h.total_subsidy_sats;
                if total_rev > 0 {
                    let share = s.pulse_24h.total_fees_sats as f64
                        / total_rev as f64
                        * 100.0;
                    format!("{share:.2}% of reward")
                } else {
                    "\u{2014}".to_string()
                }
            })
            .unwrap_or_else(|| "\u{2014}".to_string())
    });
    let pool_val = Signal::derive(move || {
        cached_snap
            .get()
            .and_then(|s| s.pulse_24h.top_pools.into_iter().next())
            .map(|(name, _)| name)
            .unwrap_or_else(|| "\u{2014}".to_string())
    });
    let pool_sub = Signal::derive(move || {
        cached_snap
            .get()
            .map(|s| {
                let total = s.pulse_24h.block_count.max(1) as f64;
                let runners: Vec<String> = s
                    .pulse_24h
                    .top_pools
                    .into_iter()
                    .skip(1)
                    .take(2)
                    .map(|(m, c)| {
                        format!("{m} {:.1}%", c as f64 / total * 100.0)
                    })
                    .collect();
                if runners.is_empty() {
                    "Pool share over last 24h".to_string()
                } else {
                    runners.join(" \u{00b7} ")
                }
            })
            .unwrap_or_else(|| "\u{2014}".to_string())
    });
    let pool_note = Signal::derive(move || {
        cached_snap
            .get()
            .and_then(|s| {
                let total = s.pulse_24h.block_count;
                s.pulse_24h.top_pools.into_iter().next().map(|(_, c)| {
                    let pct = if total > 0 {
                        c as f64 / total as f64 * 100.0
                    } else {
                        0.0
                    };
                    format!("{pct:.1}% ({c}/{total})")
                })
            })
            .unwrap_or_else(|| "\u{2014}".to_string())
    });
    let segwit_val = Signal::derive(move || {
        cached_snap
            .get()
            .filter(|s| s.pulse_24h.block_count > 0)
            .map(|s| format!("{:.1}% SegWit", s.pulse_24h.segwit_pct))
            .unwrap_or_else(|| "\u{2014}".to_string())
    });
    let segwit_sub = Signal::derive(move || {
        cached_snap
            .get()
            .map(|s| {
                format!(
                    "{} Taproot outputs",
                    format_number(s.pulse_24h.taproot_outputs)
                )
            })
            .unwrap_or_else(|| "\u{2014}".to_string())
    });
    let segwit_note = Signal::derive(move || {
        cached_snap
            .get()
            .filter(|s| s.pulse_24h.block_count > 0)
            .map(|s| format!("{:.1}% RBF", s.pulse_24h.rbf_pct))
            .unwrap_or_else(|| "\u{2014}".to_string())
    });
    let embed_val = Signal::derive(move || {
        cached_snap
            .get()
            .map(|s| format_number(s.pulse_24h.op_return_count))
            .unwrap_or_else(|| "\u{2014}".to_string())
    });
    let embed_sub = Signal::derive(move || {
        cached_snap
            .get()
            .map(|s| {
                format!(
                    "{} Runes \u{00b7} {} Inscriptions",
                    format_number(s.pulse_24h.runes_count),
                    format_number(s.pulse_24h.inscription_count)
                )
            })
            .unwrap_or_else(|| "\u{2014}".to_string())
    });

    // ── Band 3: Quiet Wing Directory Signals ────────────────────────────
    let wing_hb_copy = Signal::derive(move || {
        let rate = cached_live.get().and_then(|s| s.mempool.tx_per_sec);
        match rate {
            Some(r) => format!(
                "Live mempool stream and block EKG at {r:.1} tx/s with fee-band and script X-Ray."
            ),
            None => "Live mempool stream and block EKG with fee-band and script X-Ray.".to_string(),
        }
    });
    let wing_horizon_copy = Signal::derive(move || {
        if let Some(s) = cached_snap.get() {
            let pct = if s.bip54_total > 0 {
                s.bip54_compatible as f64 / s.bip54_total as f64 * 100.0
            } else {
                0.0
            };
            format!(
                "{} active BIP-9 forks \u{00b7} BIP-54 coinbase readiness at {pct:.1}% ({}/{}).",
                s.horizon_active_bits, s.bip54_compatible, s.bip54_total
            )
        } else {
            "Live BIP-9 version-bit scanner, BIP-54 tracker, and consensus proposal briefs."
                .to_string()
        }
    });
    let wing_almanac_title = Signal::derive(move || {
        cached_snap
            .get()
            .filter(|s| !s.almanac_date_label.is_empty())
            .map(|s| format!("Almanac \u{00b7} {}", s.almanac_date_label))
            .unwrap_or_else(|| "Almanac".to_string())
    });
    let wing_almanac_copy = Signal::derive(move || {
        if let Some(s) = cached_snap
            .get()
            .filter(|s| !s.almanac_date_label.is_empty())
        {
            format!(
                "{} blocks and {} txs today across {} years of {} history.",
                format_number(s.almanac_today_blocks),
                format_compact(s.almanac_today_txs),
                s.almanac_years,
                s.almanac_date_label
            )
        } else {
            "Explore what happened on the Bitcoin network on this calendar day across history."
                .to_string()
        }
    });
    // Warm-orange pulse classes whenever any live hero, Next Block, or Clock reading updates.
    let pulse_height = use_value_pulse(hero_height);
    let pulse_fee = use_value_pulse(hero_next_fee);
    let pulse_fee_sub = use_value_pulse(hero_fee_sub);
    let pulse_mempool = use_value_pulse(hero_mempool_vmb);
    let pulse_mempool_rate = use_value_pulse(hero_mempool_rate);
    let pulse_mempool_sub = use_value_pulse(hero_mempool_sub);
    let pulse_price = use_value_pulse(hero_price);
    let pulse_sats_per_dollar = use_value_pulse(hero_sats_per_dollar);
    let pulse_pending_fee = use_value_pulse(pending_fee_line);
    let pulse_pending_tx = use_value_pulse(pending_tx_line);
    let pulse_diff_est = use_value_pulse(diff_expected_change);
    let diff_blocks_label = Signal::derive(move || {
        format!("{} / 2,016", format_number(diff_blocks_into.get()))
    });
    let pulse_diff_blocks = use_value_pulse(diff_blocks_label);
    let halving_rem_label =
        Signal::derive(move || format_number(halving_blocks_remaining.get()));
    let pulse_halving_rem = use_value_pulse(halving_rem_label);

    // Latest Confirmed Blocks horizontal pan state (single scrollbar-free row
    // matching Heartbeat's Package Inspector strip: drag-to-pan + edge arrows).
    #[derive(Default)]
    #[cfg_attr(not(feature = "hydrate"), allow(dead_code))]
    struct StripDragState {
        active: bool,
        moved: bool,
        start_x: i32,
        start_scroll_left: i32,
    }
    let blocks_scroll_ref: NodeRef<leptos::html::Div> = NodeRef::new();
    #[cfg_attr(not(feature = "hydrate"), allow(unused_variables))]
    let (blocks_can_left, set_blocks_can_left) = signal(false);
    #[cfg_attr(not(feature = "hydrate"), allow(unused_variables))]
    let (blocks_can_right, set_blocks_can_right) = signal(false);
    #[cfg_attr(not(feature = "hydrate"), allow(unused_variables))]
    let (blocks_dragging, set_blocks_dragging) = signal(false);
    #[cfg_attr(not(feature = "hydrate"), allow(unused_variables))]
    let (blocks_smooth, set_blocks_smooth) = signal(false);
    let blocks_drag = StoredValue::new_local(StripDragState::default());

    // Lazy-loaded older blocks appended as the reader scrolls right.
    #[cfg_attr(not(feature = "hydrate"), allow(unused_variables))]
    let (extra_blocks, set_extra_blocks) = signal(Vec::<ReadingsBlock>::new());
    let (loading_older_blocks, set_loading_older_blocks) = signal(false);
    let (reached_genesis, set_reached_genesis) = signal(false);
    #[cfg_attr(not(feature = "hydrate"), allow(unused_variables))]
    let (load_more_tick, set_load_more_tick) = signal(0u64);

    // Combined descending block list: latest 12 from `cached_snap` followed by
    // any older blocks loaded lazily, deduplicated by height so 30s refreshes
    // never wipe out scroll history.
    let displayed_blocks = Signal::derive(move || {
        let mut out = cached_snap
            .get()
            .map(|s| s.recent_blocks)
            .unwrap_or_default();
        let oldest_snap = out.last().map(|b| b.height);
        for blk in extra_blocks.get() {
            if oldest_snap.is_none_or(|min_h| blk.height < min_h) {
                out.push(blk);
            }
        }
        out
    });

    let sync_blocks_scroll = move || {
        #[cfg(feature = "hydrate")]
        {
            if let Some(el) = blocks_scroll_ref.get_untracked() {
                let sl = el.scroll_left();
                let cw = el.client_width();
                let sw = el.scroll_width();
                let _ = set_blocks_can_left.try_set(sl > 4);
                let has_more_dom = sl + cw < sw - 4;
                let can_fetch_more = !reached_genesis.get_untracked()
                    && !displayed_blocks.get_untracked().is_empty();
                let _ = set_blocks_can_right
                    .try_set(has_more_dom || can_fetch_more);
                // Pre-fetch the next 12 older blocks when within ~2 cards of the tail.
                if can_fetch_more
                    && !loading_older_blocks.get_untracked()
                    && sw > 0
                    && sl + cw >= sw - 420
                {
                    let _ = set_load_more_tick.try_update(|n| *n += 1);
                }
            } else {
                let _ = set_blocks_can_left.try_set(false);
                let _ = set_blocks_can_right.try_set(false);
            }
        }
    };

    // Fetch next 12 older confirmed blocks whenever `load_more_tick` bumps.
    Effect::new(move |_| {
        let tick = load_more_tick.get();
        if tick == 0
            || loading_older_blocks.get_untracked()
            || reached_genesis.get_untracked()
        {
            return;
        }
        let oldest_h =
            match displayed_blocks.get_untracked().last().map(|b| b.height) {
                Some(0) => {
                    set_reached_genesis.set(true);
                    return;
                }
                Some(h) => h,
                None => return,
            };
        set_loading_older_blocks.set(true);
        #[cfg(feature = "hydrate")]
        {
            leptos::task::spawn_local(async move {
                if let Ok(rows) =
                    fetch_readings_blocks_before(oldest_h, 12).await
                {
                    if rows.is_empty()
                        || rows.last().is_some_and(|b| b.height == 0)
                    {
                        set_reached_genesis.set(true);
                    }
                    if !rows.is_empty() {
                        set_extra_blocks.update(|existing| {
                            let last_h = existing
                                .last()
                                .map(|b| b.height)
                                .unwrap_or(oldest_h);
                            for b in rows {
                                if b.height < last_h {
                                    existing.push(b);
                                }
                            }
                        });
                    }
                }
                set_loading_older_blocks.set(false);
                request_animation_frame(sync_blocks_scroll);
            });
        }
        #[cfg(not(feature = "hydrate"))]
        {
            let _ = oldest_h;
            set_loading_older_blocks.set(false);
        }
    });

    let scroll_blocks_to_tip = move || {
        #[cfg(feature = "hydrate")]
        {
            if let Some(el) = blocks_scroll_ref.get_untracked() {
                set_blocks_smooth.set(true);
                el.set_scroll_left(0);
                set_blocks_can_left.set(false);
                request_animation_frame(sync_blocks_scroll);
            }
        }
    };

    let nudge_blocks_scroll = move |delta_px: i32| {
        #[cfg(feature = "hydrate")]
        {
            if let Some(el) = blocks_scroll_ref.get_untracked() {
                let max_sl = (el.scroll_width() - el.client_width()).max(0);
                let next = (el.scroll_left() + delta_px).clamp(0, max_sl);
                set_blocks_smooth.set(true);
                el.set_scroll_left(next);
                set_blocks_can_left.set(next > 4);
                let can_fetch_more = !reached_genesis.get_untracked()
                    && !displayed_blocks.get_untracked().is_empty();
                set_blocks_can_right.set(
                    next + el.client_width() < el.scroll_width() - 4
                        || can_fetch_more,
                );
                if delta_px > 0
                    && can_fetch_more
                    && !loading_older_blocks.get_untracked()
                    && next + el.client_width() >= el.scroll_width() - 420
                {
                    let _ = set_load_more_tick.try_update(|n| *n += 1);
                }
            }
        }
        #[cfg(not(feature = "hydrate"))]
        {
            let _ = delta_px;
        }
    };

    // Re-sync edge arrow visibility whenever blocks populate or append.
    Effect::new(move |_| {
        let _ = displayed_blocks.get();
        #[cfg(feature = "hydrate")]
        {
            request_animation_frame(sync_blocks_scroll);
        }
    });

    // Global drag-to-pan mousemove/mouseup + window resize listeners (cleaned up on unmount).
    #[cfg(feature = "hydrate")]
    {
        use wasm_bindgen::{closure::Closure, JsCast};
        let on_mousemove =
            Closure::<dyn FnMut(leptos::web_sys::MouseEvent)>::new(
                move |ev: leptos::web_sys::MouseEvent| {
                    let active = blocks_drag
                        .try_with_value(|d| d.active)
                        .unwrap_or(false);
                    if !active {
                        return;
                    }
                    let (start_x, start_sl) = blocks_drag
                        .try_with_value(|d| (d.start_x, d.start_scroll_left))
                        .unwrap_or((0, 0));
                    let dx = ev.client_x() - start_x;
                    if dx.abs() > 4 {
                        let _ =
                            blocks_drag.try_update_value(|d| d.moved = true);
                    }
                    if let Some(el) = blocks_scroll_ref.get_untracked() {
                        let max_sl =
                            (el.scroll_width() - el.client_width()).max(0);
                        let next = (start_sl - dx).clamp(0, max_sl);
                        el.set_scroll_left(next);
                        set_blocks_can_left.set(next > 4);
                        set_blocks_can_right.set(
                            next + el.client_width() < el.scroll_width() - 4,
                        );
                    }
                },
            );
        let on_mouseup = Closure::<dyn FnMut(leptos::web_sys::MouseEvent)>::new(
            move |_ev: leptos::web_sys::MouseEvent| {
                let was_active =
                    blocks_drag.try_with_value(|d| d.active).unwrap_or(false);
                if was_active {
                    let _ = blocks_drag.try_update_value(|d| d.active = false);
                    set_blocks_dragging.set(false);
                }
            },
        );
        let on_resize = Closure::<dyn FnMut()>::new(move || {
            sync_blocks_scroll();
        });

        if let Some(win) = leptos::web_sys::window() {
            let _ = win.add_event_listener_with_callback(
                "mousemove",
                on_mousemove.as_ref().unchecked_ref(),
            );
            let _ = win.add_event_listener_with_callback(
                "mouseup",
                on_mouseup.as_ref().unchecked_ref(),
            );
            let _ = win.add_event_listener_with_callback(
                "resize",
                on_resize.as_ref().unchecked_ref(),
            );
        }
        let stored_mousemove = StoredValue::new_local(Some(on_mousemove));
        let stored_mouseup = StoredValue::new_local(Some(on_mouseup));
        let stored_resize = StoredValue::new_local(Some(on_resize));
        on_cleanup(move || {
            if let Some(win) = leptos::web_sys::window() {
                if let Some(Some(cb)) =
                    stored_mousemove.try_update_value(|v| v.take())
                {
                    let _ = win.remove_event_listener_with_callback(
                        "mousemove",
                        cb.as_ref().unchecked_ref(),
                    );
                }
                if let Some(Some(cb)) =
                    stored_mouseup.try_update_value(|v| v.take())
                {
                    let _ = win.remove_event_listener_with_callback(
                        "mouseup",
                        cb.as_ref().unchecked_ref(),
                    );
                }
                if let Some(Some(cb)) =
                    stored_resize.try_update_value(|v| v.take())
                {
                    let _ = win.remove_event_listener_with_callback(
                        "resize",
                        cb.as_ref().unchecked_ref(),
                    );
                }
            }
        });
    }

    // Manual Refresh cooldown (10s)
    let (cooldown, set_cooldown) = signal(0u32);
    leptos_use::use_interval_fn(
        move || {
            set_cooldown.update(|c| {
                if *c > 0 {
                    *c -= 1;
                }
            });
        },
        1_000,
    );

    let requested_block = leptos_router::hooks::use_query_map()
        .get_untracked()
        .get("block")
        .and_then(|raw| raw.trim().parse::<u64>().ok())
        .filter(|&h| h <= i64::MAX as u64);

    let (
        page_title,
        meta_desc,
        social_title,
        social_desc,
        social_url,
        social_img,
    ) = if let Some(h) = requested_block {
        let pretty = format_number(h);
        (
                format!("Block #{pretty} | The Bitcoin Observatory | We Hodl BTC"),
                format!("Bitcoin Block #{pretty} metrics: transactions, fees, median fee rate, and block weight verified from an archival node."),
                format!("Bitcoin Block #{pretty} | We Hodl BTC"),
                format!("Bitcoin Block #{pretty}: transactions, total fees, median fee rate, and weight utilization from an archival node."),
                format!("https://www.wehodlbtc.com/observatory?block={h}"),
                format!("https://www.wehodlbtc.com/api/stats/og/block/{h}.png"),
            )
    } else {
        (
                "The Bitcoin Observatory: Live Network Readings | We Hodl BTC".to_string(),
                "Live Bitcoin network readings, mempool heartbeat, and full-chain analytics from an archival Bitcoin Core node.".to_string(),
                "The Bitcoin Observatory | We Hodl BTC".to_string(),
                "Live Bitcoin network readings, mempool heartbeat, and full-chain analytics from an archival node.".to_string(),
                "https://www.wehodlbtc.com/observatory".to_string(),
                "https://www.wehodlbtc.com/api/stats/og/network.png".to_string(),
            )
    };

    view! {
        <Title text=page_title/>
        <Meta name="description" content=meta_desc/>
        <crate::extras::schema::SocialMeta
            title=social_title
            description=social_desc
            url=social_url
            image=social_img
        />
        <Link rel="canonical" href="https://www.wehodlbtc.com/observatory"/>
        <StaticJsonLd doc=static_docs::OBSERVATORY/>

        // =====================================================================
        // BAND 1: LIVE TIP, 4 CALM HERO READINGS, AND 6-BLOCK LEDGER STRIP
        // =====================================================================
        <section class="bg-[#0d2137] border border-white/10 rounded-2xl p-4 sm:p-4 xl:p-6">
            // Top Status Row
            <div class="flex flex-wrap items-center justify-between gap-2 pb-3 xl:pb-4 border-b border-white/[0.06]">
                <div class="flex items-center gap-2.5 min-w-0">
                    <span
                        class=move || {
                            let resolved = live_ctx.live.get().is_some();
                            let unhealthy = live_ctx.node_unhealthy.get();
                            let cached = cached_live.get();
                            if !resolved || (!unhealthy && cached.is_none()) {
                                return "w-2 h-2 rounded-full bg-white/25 animate-pulse shrink-0";
                            }
                            let connected = live_ctx.connected.get();
                            let stale = unhealthy
                                && cached.as_ref().map(|s| s.stale).unwrap_or(false);
                            if !unhealthy || (connected && !stale) {
                                "w-2 h-2 rounded-full bg-safe shadow-[0_0_0_3px_rgba(60,179,124,0.22)] shrink-0"
                            } else if cached.is_some() {
                                "w-2 h-2 rounded-full bg-caution animate-pulse shrink-0"
                            } else {
                                "w-2 h-2 rounded-full bg-alert/80 shrink-0"
                            }
                        }
                    ></span>
                    <span class="text-sm font-semibold text-white">"Live Node Readings"</span>
                    <MetricTip tip=metric_tips::LIVE_NODE_READINGS label="Live Node Readings"/>
                    {move || {
                        if live_ctx.live.get().is_none()
                            || !live_ctx.node_unhealthy.get()
                        {
                            return view! { <span></span> }.into_any();
                        }
                        let connected = live_ctx.connected.get();
                        let cached = cached_live.get();
                        let stale = cached.as_ref().map(|s| s.stale).unwrap_or(false);
                        if !connected && cached.is_none() {
                            view! { <span class="text-xs text-alert-text">"(disconnected)"</span> }.into_any()
                        } else if !connected {
                            view! { <span class="text-xs text-caution-text">"(reconnecting)"</span> }.into_any()
                        } else if stale {
                            view! { <span class="text-xs text-caution-text">"(stale)"</span> }.into_any()
                        } else {
                            view! { <span></span> }.into_any()
                        }
                    }}
                </div>
                <div class="flex items-center justify-between sm:justify-end gap-2.5 w-full sm:w-auto text-xs text-white/65">
                    <div class="flex items-center gap-2">
                        <span>
                            {move || {
                                if live_ctx.live_resyncing.get() {
                                    "syncing...".to_string()
                                } else {
                                    live_ctx.last_updated.get()
                                }
                            }}
                        </span>
                        <span class="font-mono tabular-nums text-white/60">
                            {move || format!("{}s", live_ctx.countdown.get())}
                        </span>
                    </div>
                    <button
                        type="button"
                        class=move || {
                            if cooldown.get() > 0 {
                                "px-2.5 py-1.5 rounded-lg border border-white/10 text-white/45 text-xs font-medium cursor-not-allowed inline-flex items-center gap-1.5"
                            } else {
                                "px-2.5 py-1.5 rounded-lg border border-white/20 hover:border-[#f7931a]/50 bg-white/[0.06] hover:bg-white/[0.12] text-white/85 hover:text-white text-xs font-medium cursor-pointer focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 transition-colors inline-flex items-center gap-1.5"
                            }
                        }
                        on:click=move |_| {
                            if cooldown.get_untracked() > 0 {
                                return;
                            }
                            set_cooldown.set(10);
                            live_ctx.set_countdown.set(5);
                            live_ctx.live.refetch();
                            set_snap_trigger.update(|n| *n += 1);
                            live_ctx.set_last_updated.set(format!(
                                "updated {}",
                                chrono::Local::now().format("%H:%M:%S")
                            ));
                        }
                    >
                        {move || {
                            let c = cooldown.get();
                            if c > 0 {
                                format!("{c}s")
                            } else {
                                "Refresh".to_string()
                            }
                        }}
                    </button>
                </div>
            </div>

            // 4 Primary Hero Instruments (hairline dividers, zero nested boxes)
            <div class="grid grid-cols-1 sm:grid-cols-2 lg:grid-cols-4 divide-y sm:divide-y-0 lg:divide-x divide-white/[0.06] pt-1.5 pb-2 sm:py-5 border-b border-white/[0.06]">
                // 1. Block Height (click -> BlockDetailModal)
                <div class="group relative py-2.5 sm:py-2 lg:py-0.5 sm:pr-5 lg:pr-6 rounded-lg hover:bg-white/[0.03] transition-colors min-w-0">
                    <button
                        type="button"
                        aria-label="Inspect latest confirmed block"
                        class="absolute inset-0 rounded-lg focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 cursor-pointer"
                        on:click=move |_| {
                            let h = tip_height_num.get_untracked();
                            if h > 0 {
                                show_block_detail(h);
                            }
                        }
                    ></button>
                    <div class="pointer-events-none">
                        <div class="flex items-center justify-between gap-2 mb-1.5">
                            <span class="inline-flex items-center gap-1.5 min-w-0">
                                <span class="text-[11px] font-semibold uppercase tracking-[0.09em] text-[#a3b5c7]">
                                    "Block Height"
                                </span>
                                <MetricTip tip=metric_tips::BLOCK_HEIGHT label="Block Height"/>
                            </span>
                            <span class="text-[11.5px] font-mono tabular-nums text-white/65 shrink-0">
                                {move || hero_tip_age.get()}
                            </span>
                        </div>
                        <div class="text-2xl sm:text-3xl font-bold font-mono tabular-nums tracking-tight text-[#f7931a] leading-tight mb-1.5">
                            <span class=move || format!("inline-block rounded-md px-1 -mx-1 {}", pulse_height.get())>
                                {move || hero_height.get()}
                            </span>
                        </div>
                        <div class="text-xs sm:text-[12.5px] text-white/75 tabular-nums truncate">
                            {move || hero_tip_sub.get()}
                        </div>
                    </div>
                </div>

                // 2. Next Block Fee (click -> live Heartbeat fee bands)
                <div class="group relative py-2.5 sm:py-2 lg:py-0.5 sm:pl-5 lg:px-6 rounded-lg hover:bg-white/[0.03] transition-colors min-w-0">
                    <a
                        href="/observatory/heartbeat"
                        aria-label="Watch live fee bands in Heartbeat"
                        class="absolute inset-0 rounded-lg focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70"
                    ></a>
                    <div class="pointer-events-none">
                        <div class="flex items-center justify-between gap-2 mb-1.5">
                            <span class="inline-flex items-center gap-1.5 min-w-0">
                                <span class="text-[11px] font-semibold uppercase tracking-[0.09em] text-[#a3b5c7]">
                                    "Next Block Fee"
                                </span>
                                <MetricTip tip=metric_tips::NEXT_BLOCK_FEE label="Next Block Fee"/>
                            </span>
                            <span class="text-[11.5px] text-white/65 shrink-0">"Est. target"</span>
                        </div>
                        <div class="text-2xl sm:text-3xl font-bold font-mono tabular-nums tracking-tight text-white leading-tight mb-1.5">
                            <span class=move || format!("inline-block rounded-md px-1 -mx-1 {}", pulse_fee.get())>
                                {move || hero_next_fee.get()}
                            </span>
                            <span class="font-sans text-[13px] font-medium text-white/65 ml-1.5">
                                "sat/vB"
                            </span>
                        </div>
                        <div class="text-xs sm:text-[12.5px] text-white/75 tabular-nums truncate">
                            <span class=move || format!("inline-block rounded px-1 -mx-1 {}", pulse_fee_sub.get())>
                                {move || hero_fee_sub.get()}
                            </span>
                        </div>
                    </div>
                </div>

                // 3. Mempool Queue
                <div class="group relative py-2.5 sm:py-2 lg:py-0.5 sm:pr-5 lg:px-6 rounded-lg hover:bg-white/[0.03] transition-colors min-w-0">
                    <a
                        href="/observatory/heartbeat"
                        aria-label="Watch live mempool queue in Heartbeat"
                        class="absolute inset-0 rounded-lg focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70"
                    ></a>
                    <div class="pointer-events-none">
                        <div class="flex items-center justify-between gap-2 mb-1.5">
                            <span class="inline-flex items-center gap-1.5 min-w-0">
                                <span class="text-[11px] font-semibold uppercase tracking-[0.09em] text-[#a3b5c7]">
                                    "Mempool Queue"
                                </span>
                                <MetricTip tip=metric_tips::MEMPOOL_QUEUE label="Mempool Queue"/>
                            </span>
                            <span class=move || format!("text-[11.5px] font-mono tabular-nums text-white/65 rounded px-1 -mx-1 shrink-0 {}", pulse_mempool_rate.get())>
                                {move || hero_mempool_rate.get()}
                            </span>
                        </div>
                        <div class="text-2xl sm:text-3xl font-bold font-mono tabular-nums tracking-tight text-white leading-tight mb-1.5">
                            <span class=move || format!("inline-block rounded-md px-1 -mx-1 {}", pulse_mempool.get())>
                                {move || hero_mempool_vmb.get()}
                            </span>
                            <span class="font-sans text-[13px] font-medium text-white/65 ml-1.5">
                                "vMB"
                            </span>
                        </div>
                        <div class="text-xs sm:text-[12.5px] text-white/75 tabular-nums truncate">
                            <span class=move || format!("inline-block rounded px-1 -mx-1 {}", pulse_mempool_sub.get())>
                                {move || hero_mempool_sub.get()}
                            </span>
                        </div>
                    </div>
                </div>

                // 4. Bitcoin Price (static live readout — no dedicated price chart)
                <div class="py-2.5 sm:py-2 lg:py-0.5 sm:pl-5 lg:pl-6 min-w-0">
                    <div class="flex items-center justify-between gap-2 mb-1.5">
                        <span class="inline-flex items-center gap-1.5 min-w-0">
                            <span class="text-[11px] font-semibold uppercase tracking-[0.09em] text-[#a3b5c7]">
                                "Bitcoin Price"
                            </span>
                            <MetricTip tip=metric_tips::BITCOIN_PRICE label="Bitcoin Price"/>
                        </span>
                        <span class=move || format!("text-[11.5px] font-mono tabular-nums text-white/65 rounded px-1 -mx-1 shrink-0 {}", pulse_sats_per_dollar.get())>
                            {move || hero_sats_per_dollar.get()}
                        </span>
                    </div>
                    <div class="text-2xl sm:text-3xl font-bold font-mono tabular-nums tracking-tight text-white leading-tight mb-1.5">
                        <span class=move || format!("inline-block rounded-md px-1 -mx-1 {}", pulse_price.get())>
                            {move || hero_price.get()}
                        </span>
                    </div>
                    <div class="text-xs sm:text-[12.5px] text-white/75 tabular-nums truncate">
                        {move || hero_price_sub.get()}
                    </div>
                </div>
            </div>

            // Latest Confirmed Blocks Strip (Next Block + lazy-loaded chain history)
            <div class="pt-4">
                <div class="flex flex-wrap items-baseline justify-between gap-x-3 gap-y-1 mb-3">
                    <div class="flex flex-wrap items-center gap-x-2 gap-y-1">
                        <span class="text-[11px] font-semibold uppercase tracking-[0.09em] text-[#a3b5c7]">
                            "Latest Confirmed Blocks"
                        </span>
                        <MetricTip tip=metric_tips::CONFIRMED_BLOCKS_STRIP label="Latest Confirmed Blocks"/>
                        {move || blocks_can_left.get().then(|| view! {
                            <button
                                type="button"
                                class="text-[11px] font-medium text-[#f7931a]/85 hover:text-[#f7931a] cursor-pointer focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 rounded transition-colors"
                                on:click=move |_| scroll_blocks_to_tip()
                            >
                                "\u{2190} Back to latest"
                            </button>
                        })}
                    </div>
                    <a
                        href="/observatory/heartbeat"
                        class="text-xs font-medium text-white/75 hover:text-[#f7931a] focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 rounded transition-colors whitespace-nowrap"
                    >
                        <span class="sm:hidden">"Heartbeat \u{2192}"</span>
                        <span class="hidden sm:inline">"Watch live in Heartbeat \u{2192}"</span>
                    </a>
                </div>

                <div class="relative">
                    // Left edge fade + floating scroll button (desktop/tablet; touch phones swipe natively)
                    {move || blocks_can_left.get().then(|| view! {
                        <div class="pointer-events-none absolute inset-y-0 left-0 w-8 sm:w-10 bg-gradient-to-r from-[#0d2137] via-[#0d2137]/80 to-transparent z-10"></div>
                        <button
                            type="button"
                            aria-label="Scroll blocks left"
                            title="Scroll left"
                            class="hidden sm:flex absolute left-1.5 top-1/2 -translate-y-1/2 z-20 w-8 h-8 rounded-full bg-[#0a1a2e]/95 hover:bg-[#132f4c] border border-white/25 hover:border-[#f7931a]/60 text-white/90 hover:text-white shadow-lg items-center justify-center cursor-pointer focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 transition-colors"
                            on:click=move |_| nudge_blocks_scroll(-260)
                        >
                            <svg class="w-4 h-4" fill="none" stroke="currentColor" viewBox="0 0 24 24" stroke-width="2.5" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
                                <path d="m15 18-6-6 6-6"/>
                            </svg>
                        </button>
                    })}

                    // Right edge fade + floating scroll button (desktop/tablet; touch phones swipe natively)
                    {move || blocks_can_right.get().then(|| view! {
                        <div class="pointer-events-none absolute inset-y-0 right-0 w-8 sm:w-10 bg-gradient-to-l from-[#0d2137] via-[#0d2137]/80 to-transparent z-10"></div>
                        <button
                            type="button"
                            aria-label="Scroll blocks right"
                            title="Scroll right"
                            class="hidden sm:flex absolute right-1.5 top-1/2 -translate-y-1/2 z-20 w-8 h-8 rounded-full bg-[#0a1a2e]/95 hover:bg-[#132f4c] border border-white/25 hover:border-[#f7931a]/60 text-white/90 hover:text-white shadow-lg items-center justify-center cursor-pointer focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 transition-colors"
                            on:click=move |_| nudge_blocks_scroll(260)
                        >
                            <svg class="w-4 h-4" fill="none" stroke="currentColor" viewBox="0 0 24 24" stroke-width="2.5" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
                                <path d="m9 18 6-6-6-6"/>
                            </svg>
                        </button>
                    })}

                    <div
                        node_ref=blocks_scroll_ref
                        class=move || {
                            let dragging = blocks_dragging.get();
                            let can_pan = blocks_can_left.get() || blocks_can_right.get();
                            let cursor_cls = if dragging {
                                "cursor-grabbing"
                            } else if can_pan {
                                "cursor-grab"
                            } else {
                                ""
                            };
                            let smooth_cls = if blocks_smooth.get() && !dragging {
                                "scroll-smooth"
                            } else {
                                ""
                            };
                            format!(
                                "hb-no-scrollbar overflow-x-auto select-none grid grid-flow-col auto-cols-[12.5rem] sm:auto-cols-[13.5rem] gap-2.5 {cursor_cls} {smooth_cls}"
                            )
                        }
                        on:scroll=move |_| sync_blocks_scroll()
                        on:mousedown=move |ev: leptos::ev::MouseEvent| {
                            if ev.button() != 0 {
                                return;
                            }
                            #[cfg(feature = "hydrate")]
                            {
                                if let Some(el) = blocks_scroll_ref.get_untracked() {
                                    let sl = el.scroll_left();
                                    let can_pan = el.scroll_width() > el.client_width() + 2;
                                    if can_pan {
                                        set_blocks_smooth.set(false);
                                        blocks_drag.set_value(StripDragState {
                                            active: true,
                                            moved: false,
                                            start_x: ev.client_x(),
                                            start_scroll_left: sl,
                                        });
                                        set_blocks_dragging.set(true);
                                    } else {
                                        let _ = blocks_drag.try_update_value(|d| {
                                            d.active = false;
                                            d.moved = false;
                                        });
                                    }
                                }
                            }
                            #[cfg(not(feature = "hydrate"))]
                            {
                                let _ = ev;
                            }
                        }
                    >
                    // Living pulsing Next Block card -> Heartbeat
                    <a
                        href="/observatory/heartbeat"
                        draggable="false"
                        class="readings-next-block flex flex-col justify-between gap-2 rounded-xl p-3 border border-dashed focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 transition-colors min-w-0"
                        on:click=move |ev: leptos::ev::MouseEvent| {
                            let was_drag = blocks_drag
                                .try_with_value(|d| d.moved)
                                .unwrap_or(false);
                            if was_drag {
                                ev.prevent_default();
                                let _ = blocks_drag.try_update_value(|d| d.moved = false);
                            }
                        }
                        style=move || {
                            let st = next_block_state.get();
                            format!(
                                "--nb-rgb: {}; --nb-dur: {:.2}s;",
                                st.rgb, st.duration_secs
                            )
                        }
                        data-tip=move || next_block_tip.get()
                    >
                        <div class="flex items-center justify-between gap-1.5">
                            <span class="inline-flex items-center gap-1.5 text-[11px] font-semibold uppercase tracking-[0.08em] text-white/90 whitespace-nowrap">
                                <span class="relative flex h-2 w-2 shrink-0">
                                    <span
                                        class="animate-ping absolute inline-flex h-full w-full rounded-full opacity-70"
                                        style=move || format!("background-color: {};", next_block_state.get().hex)
                                    ></span>
                                    <span
                                        class="relative inline-flex rounded-full h-2 w-2"
                                        style=move || format!("background-color: {};", next_block_state.get().hex)
                                    ></span>
                                </span>
                                "Next Block"
                            </span>
                            <span
                                class="text-[11px] font-mono tabular-nums font-medium whitespace-nowrap"
                                style=move || format!("color: {};", next_block_state.get().hex)
                            >
                                {move || next_block_elapsed_label.get()}
                            </span>
                        </div>
                        <div class="text-xs font-mono tabular-nums font-semibold text-white truncate">
                            <span class=move || format!("inline-block rounded px-1 -mx-1 {}", pulse_pending_fee.get())>
                                {move || pending_fee_line.get()}
                            </span>
                        </div>
                        <div>
                            <div class="flex items-baseline justify-between gap-1 text-[11px] font-mono tabular-nums text-white/60 mb-1.5">
                                <span class=move || format!("truncate rounded px-0.5 -mx-0.5 {}", pulse_pending_tx.get())>
                                    {move || pending_tx_line.get()}
                                </span>
                                <span class="shrink-0">{move || pending_fee_btc.get()}</span>
                            </div>
                            <div class="h-0.5 rounded-full bg-white/10 overflow-hidden">
                                <div
                                    class="h-full transition-all duration-700"
                                    style=move || {
                                        let st = next_block_state.get();
                                        format!(
                                            "width: {:.1}%; background-color: {};",
                                            st.wait_progress_pct, st.hex
                                        )
                                    }
                                ></div>
                            </div>
                        </div>
                    </a>

                    // Confirmed Blocks (click opens BlockDetailModal; lazy-loads older
                    // pages as the reader scrolls right).
                    // `now_secs` is read inside each block's age span so the tiles
                    // stay mounted across 1s ticks and newly mined blocks flash once.
                    {move || {
                        let fresh = fresh_blocks.get_untracked();
                        let blocks = displayed_blocks.get();
                        if !blocks.is_empty() {
                            blocks
                                .into_iter()
                                .map(|blk| {
                                    let h = blk.height;
                                    let blk_ts = blk.timestamp;
                                    let is_fresh = fresh.contains(&h);
                                    let miner = if blk.miner.is_empty() {
                                        "Unknown".to_string()
                                    } else {
                                        blk.miner
                                    };
                                    let wt_pct = (blk.weight as f64 / 4_000_000.0 * 100.0)
                                        .clamp(0.0, 100.0);
                                    let subsidy_sats = block_subsidy_sats(h);
                                    let reward_btc =
                                        (subsidy_sats.saturating_add(blk.total_fees)) as f64 / 1e8;
                                    let reward_str = format!("{reward_btc:.3} BTC");
                                    let txs = format!("{} txs", format_number(blk.tx_count));
                                    let block_tip = format!(
                                        "Block #{} mined by {miner} ({txs}, {wt_pct:.1}% of 4 MWU weight limit).\n\nReward: {:.4} BTC subsidy + {:.4} BTC fees \u{00b7} Click to inspect",
                                        format_number(h),
                                        subsidy_sats as f64 / 1e8,
                                        blk.total_fees as f64 / 1e8,
                                    );
                                    let card_cls = if is_fresh {
                                        "readings-row-flash text-left flex flex-col justify-between gap-2 rounded-xl p-3 bg-[#0a1a2e] border border-white/10 hover:border-[#f7931a]/45 hover:bg-[#0e223b] focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 transition-colors cursor-pointer min-w-0"
                                    } else {
                                        "text-left flex flex-col justify-between gap-2 rounded-xl p-3 bg-[#0a1a2e] border border-white/10 hover:border-[#f7931a]/45 hover:bg-[#0e223b] focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 transition-colors cursor-pointer min-w-0"
                                    };
                                    view! {
                                        <button
                                            type="button"
                                            class=card_cls
                                            data-tip=block_tip
                                            on:click=move |_| {
                                                let was_drag = blocks_drag
                                                    .try_with_value(|d| d.moved)
                                                    .unwrap_or(false);
                                                if was_drag {
                                                    let _ = blocks_drag.try_update_value(|d| d.moved = false);
                                                    return;
                                                }
                                                show_block_detail(h);
                                            }
                                        >
                                            <div class="flex items-baseline justify-between gap-1.5">
                                                <span class="text-[13px] font-bold font-mono tabular-nums text-[#f7931a]">
                                                    {format!("#{}", format_number(h))}
                                                </span>
                                                <span class="text-[11px] font-mono tabular-nums text-white/65 whitespace-nowrap">
                                                    {move || {
                                                        let now = now_secs.get();
                                                        if now == 0 {
                                                            "\u{2014}".to_string()
                                                        } else {
                                                            fmt_age_secs(now.max(blk_ts), blk_ts)
                                                        }
                                                    }}
                                                </span>
                                            </div>
                                            <div class="text-xs font-medium text-white/90 truncate">
                                                {miner}
                                            </div>
                                            <div>
                                                <div class="flex items-baseline justify-between gap-1 text-[11px] font-mono tabular-nums text-white/65 mb-1.5">
                                                    <span class="truncate">{txs}</span>
                                                    <span class="shrink-0">{reward_str}</span>
                                                </div>
                                                <div class="h-0.5 rounded-full bg-white/[0.08] overflow-hidden">
                                                    <div
                                                        class="h-full bg-[#f7931a]/75"
                                                        style=format!("width: {wt_pct:.1}%")
                                                    ></div>
                                                </div>
                                            </div>
                                        </button>
                                    }
                                })
                                .collect_view()
                                .into_any()
                        } else {
                            (0..6)
                                .map(|_| {
                                    view! {
                                        <div class="rounded-xl p-3 bg-[#0a1a2e] border border-white/10 h-[86px] animate-pulse"></div>
                                    }
                                })
                                .collect_view()
                                .into_any()
                        }
                    }}
                    {move || loading_older_blocks.get().then(|| view! {
                        <div class="rounded-xl p-3 bg-[#0a1a2e]/70 border border-white/10 h-[86px] animate-pulse"></div>
                        <div class="rounded-xl p-3 bg-[#0a1a2e]/70 border border-white/10 h-[86px] animate-pulse"></div>
                    })}
                    </div>
                </div>
            </div>
        </section>

        // =====================================================================
        // BAND 2: CHAIN & 24-HOUR LEDGER (7 COLS) + CLOCKS & WIRE (5 COLS)
        // =====================================================================
        <div class="grid grid-cols-1 lg:grid-cols-12 gap-5 mt-5 items-stretch">
            // Left (7 cols): Chain & 24-Hour Readings
            <section class="lg:col-span-7 bg-[#0d2137] border border-white/10 rounded-2xl p-4 sm:p-5 lg:p-6 flex flex-col">
                <div class="flex items-baseline justify-between gap-3 mb-4">
                    <h2 class="text-[15px] font-semibold text-white tracking-tight">
                        "Chain & 24-Hour Readings"
                    </h2>
                    <a
                        href="/observatory/logbook"
                        class="text-xs font-medium text-white/70 hover:text-[#f7931a] focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 rounded transition-colors"
                    >
                        "Open The Logbook \u{2192}"
                    </a>
                </div>

                <div class="grid grid-cols-1 sm:grid-cols-2 gap-x-7 gap-y-5">
                    // Column 1: Security & Supply
                    <div>
                        <div class="text-[11px] font-semibold uppercase tracking-[0.09em] text-[#f7931a] pb-2 mb-0.5 border-b border-white/10">
                            "Security & Supply"
                        </div>
                        <LedgerRow
                            href="/observatory/chart/hash-rate"
                            name="Network Hashrate"
                            tip=metric_tips::NETWORK_HASHRATE
                            sub=Signal::derive(|| "Implied from current target".to_string())
                            value=hashrate_val
                            note=difficulty_note
                            mono_note=true
                        />
                        <LedgerRow
                            href="/observatory/chart/interval"
                            name="Avg Block Time"
                            tip=metric_tips::AVG_BLOCK_TIME
                            sub=Signal::derive(|| "Current 2,016-block epoch".to_string())
                            value=avg_block_time
                            note=last_retarget_note
                        />
                        <LedgerRow
                            href="/observatory/chart/utxo-value-by-type"
                            name="Circulating Supply"
                            tip=metric_tips::CIRCULATING_SUPPLY
                            sub=supply_sub
                            value=supply_val
                            note=utxo_note
                            mono_note=true
                        />
                        <LedgerRow
                            href="/observatory/chart/chain-size"
                            name="Chain Size on Disk"
                            tip=metric_tips::CHAIN_SIZE
                            sub=Signal::derive(|| "Archival blocks & undo data".to_string())
                            value=chain_size_val
                            note=Signal::derive(|| "Since Jan 3, 2009".to_string())
                        />
                        <LedgerRow
                            href="/observatory/chart/pq-exposed-stock"
                            name="Key-Exposed UTXO Stock"
                            tip=metric_tips::KEY_EXPOSED_UTXO_STOCK
                            sub=Signal::derive(|| "P2PK, Taproot & bare multisig".to_string())
                            value=exposed_val
                            note=exposed_note
                        />
                    </div>

                    // Column 2: Last 24 Hours
                    <div>
                        <div class="text-[11px] font-semibold uppercase tracking-[0.09em] text-[#f7931a] pb-2 mb-0.5 border-b border-white/10 tabular-nums">
                            {move || pulse_heading.get()}
                        </div>
                        <LedgerRow
                            href="/observatory/chart/txcount"
                            name="Transactions Confirmed"
                            tip=metric_tips::TXS_CONFIRMED_24H
                            sub=tx24_sub
                            value=tx24_val
                            note=tx24_note
                            mono_note=true
                        />
                        <LedgerRow
                            href="/observatory/chart/fee-revenue-share"
                            name="Total Miner Fees"
                            tip=metric_tips::TOTAL_MINER_FEES_24H
                            sub=fees24_sub
                            value=fees24_val
                            note=fees24_note
                        />
                        <LedgerRow
                            href="/observatory/chart/miner-dominance"
                            name="Leading Mining Pool"
                            tip=metric_tips::LEADING_MINING_POOL_24H
                            sub=pool_sub
                            value=pool_val
                            note=pool_note
                            mono_value=false
                            mono_note=true
                        />
                        <LedgerRow
                            href="/observatory/chart/segwit"
                            name="SegWit & RBF Share"
                            tip=metric_tips::SEGWIT_RBF_SHARE_24H
                            sub=segwit_sub
                            value=segwit_val
                            note=segwit_note
                            mono_note=true
                        />
                        <LedgerRow
                            href="/observatory/chart/opreturn-count"
                            name="Embedded Data Outputs"
                            tip=metric_tips::EMBEDDED_DATA_24H
                            sub=embed_sub
                            value=embed_val
                            note=Signal::derive(|| "OP_RETURN outputs".to_string())
                        />
                    </div>
                </div>

                <div class="mt-auto pt-3.5 border-t border-white/[0.06] flex flex-wrap items-center justify-between gap-2 text-[11.5px] text-white/65">
                    <span>"Hover or tap ? for details \u{00b7} Click any row for full chart"</span>
                    <span class="font-mono tabular-nums">
                        {move || {
                            let h = tip_height_num.get();
                            if h > 0 {
                                format!("Node tip #{} \u{00b7} 24h rolling window", format_number(h))
                            } else {
                                "24h rolling window".to_string()
                            }
                        }}
                    </span>
                </div>
            </section>

            // Right (5 cols): Protocol Clocks + Recent Notable Activity
            <div class="lg:col-span-5 flex flex-col gap-5">
                // Protocol Clocks
                <section class="bg-[#0d2137] border border-white/10 rounded-2xl p-4 sm:p-5 lg:p-6">
                    <div class="flex items-baseline justify-between gap-3 mb-4">
                        <h2 class="text-[15px] font-semibold text-white tracking-tight">
                            "Protocol Clocks"
                        </h2>
                        <a
                            href="/observatory/charts/mining"
                            class="text-xs font-medium text-white/70 hover:text-[#f7931a] focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 rounded transition-colors whitespace-nowrap"
                        >
                            "Mining Charts \u{2192}"
                        </a>
                    </div>

                    // Difficulty Adjustment (click -> Difficulty Adjustment chart)
                    <div class="group relative rounded-lg p-1.5 -m-1.5 hover:bg-white/[0.035] transition-colors">
                        <a
                            href="/observatory/chart/diff-adjustment"
                            aria-label="Open Difficulty Adjustment historical chart"
                            class="absolute inset-0 rounded-lg focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70"
                        ></a>
                        <div class="pointer-events-none">
                            <div class="flex flex-wrap items-center justify-between gap-x-2 gap-y-0.5 mb-2">
                                <span class="inline-flex items-center gap-1.5">
                                    <span class="text-[13.5px] font-semibold text-white group-hover:text-[#f7931a] transition-colors">
                                        "Next Difficulty Adjustment"
                                    </span>
                                    <MetricTip tip=metric_tips::NEXT_DIFFICULTY_ADJUSTMENT label="Next Difficulty Adjustment"/>
                                </span>
                                <span class=move || format!("inline-block rounded px-1 -mx-1 text-[13px] font-semibold font-mono tabular-nums text-[#f7931a] {}", pulse_diff_est.get())>
                                    {move || diff_expected_change.get()}
                                </span>
                            </div>
                            <div class="w-full h-1.5 rounded-full bg-white/[0.08] overflow-hidden">
                                <div
                                    class="h-full rounded-full bg-[#f7931a] transition-all duration-500"
                                    style=move || format!("width: {:.1}%", diff_progress_pct.get().clamp(0.0, 100.0))
                                ></div>
                            </div>
                            <div class="flex flex-wrap items-baseline justify-between gap-x-3 gap-y-0.5 mt-2 text-xs text-white/65 tabular-nums">
                                <span>
                                    <span class=move || format!("font-mono rounded px-0.5 -mx-0.5 {}", pulse_diff_blocks.get())>
                                        {move || diff_blocks_label.get()}
                                    </span>
                                    " blocks ("
                                    <span class="font-mono">
                                        {move || format!("{:.1}%", diff_progress_pct.get())}
                                    </span>
                                    ")"
                                </span>
                                <span>
                                    <span class="font-mono">
                                        {move || format_number(diff_blocks_remaining.get())}
                                    </span>
                                    " left \u{00b7} "
                                    {move || diff_est_date.get()}
                                </span>
                            </div>
                        </div>
                    </div>

                    // Halving Countdown (click -> Halving Era Comparison chart on ALL)
                    <div class="mt-4 pt-4 border-t border-white/[0.06]">
                        <div class="group relative rounded-lg p-1.5 -m-1.5 hover:bg-white/[0.035] transition-colors">
                            <a
                                href="/observatory/chart/halving-era?range=all"
                                aria-label="Open Halving Era Comparison historical chart"
                                class="absolute inset-0 rounded-lg focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70"
                            ></a>
                            <div class="pointer-events-none">
                                <div class="flex flex-wrap items-center justify-between gap-x-2 gap-y-0.5 mb-2">
                                    <span class="inline-flex items-center gap-1.5">
                                        <span class="text-[13.5px] font-semibold text-white group-hover:text-[#f7931a] transition-colors">
                                            "Next Halving "
                                            <span class="font-mono font-medium text-white/65">
                                                {move || {
                                                    let nh = next_halving_height.get();
                                                    if nh > 0 {
                                                        format!("#{}", format_number(nh))
                                                    } else {
                                                        String::new()
                                                    }
                                                }}
                                            </span>
                                        </span>
                                        <MetricTip tip=metric_tips::NEXT_HALVING label="Next Halving"/>
                                    </span>
                                    <span class="text-[13px] font-semibold font-mono tabular-nums text-[#f7931a]">
                                        {move || halving_subsidy_arrow.get()}
                                    </span>
                                </div>
                                <div class="w-full h-1.5 rounded-full bg-white/[0.08] overflow-hidden">
                                    <div
                                        class="h-full rounded-full bg-[#f7931a] transition-all duration-500"
                                        style=move || format!("width: {:.1}%", halving_progress_pct.get().clamp(0.0, 100.0))
                                    ></div>
                                </div>
                                <div class="flex flex-wrap items-baseline justify-between gap-x-3 gap-y-0.5 mt-2 text-xs text-white/65 tabular-nums">
                                    <span>
                                        <span class="font-mono">
                                            {move || format!("{:.1}%", halving_progress_pct.get())}
                                        </span>
                                        {move || {
                                            let ep = current_epoch_num.get();
                                            if ep > 0 {
                                                format!(" of Epoch {ep}")
                                            } else {
                                                " through epoch".to_string()
                                            }
                                        }}
                                    </span>
                                    <span>
                                        <span class=move || format!("font-mono rounded px-0.5 -mx-0.5 {}", pulse_halving_rem.get())>
                                            {move || halving_rem_label.get()}
                                        </span>
                                        " left \u{00b7} "
                                        {move || halving_est_date.get()}
                                    </span>
                                </div>
                            </div>
                        </div>
                    </div>
                </section>

                // Recent Notable Activity (Quiet Monochrome Wire)
                <section class="bg-[#0d2137] border border-white/10 rounded-2xl p-4 sm:p-5 lg:p-6 flex-1 flex flex-col">
                    <div class="flex items-baseline justify-between gap-3 mb-3">
                        <div class="inline-flex items-center gap-1.5">
                            <h2 class="text-[15px] font-semibold text-white tracking-tight">
                                "Recent Notable Activity"
                            </h2>
                            <MetricTip tip=metric_tips::RECENT_NOTABLE_ACTIVITY label="Recent Notable Activity"/>
                        </div>
                        <a
                            href="/observatory/lookout"
                            class="text-xs font-medium text-white/70 hover:text-[#f7931a] focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 rounded transition-colors whitespace-nowrap"
                        >
                            "The Lookout \u{2192}"
                        </a>
                    </div>

                    <div class="flex-1">
                        // `now_secs` is read inside each row's age span so rows stay
                        // mounted across 1s ticks and newly arrived / confirmed rows flash once.
                        {move || {
                            let fresh = fresh_notables.get_untracked();
                            match cached_snap.get() {
                                Some(snap) if !snap.recent_notables.is_empty() => {
                                    snap.recent_notables
                                        .into_iter()
                                        .map(|tx| {
                                            let txid = tx.txid.clone();
                                            let first_seen = tx.first_seen;
                                            let is_fresh = fresh.contains(&txid);
                                            let kind = wire_kind_label(&tx.notable_type);
                                            let kind_tip = metric_tips::notable_kind_tip(&tx.notable_type);
                                            let (main, sub, is_quote) = format_wire_entry(&tx);
                                            let status = match tx.confirmed_height {
                                                Some(h) if h > 0 => format!("#{}", format_number(h)),
                                                _ => "mempool".to_string(),
                                            };
                                            let status_desktop = status.clone();
                                            let btn_aria = format!("Inspect {kind} transaction: {main}");
                                            let main_cls = if is_quote {
                                                "text-[13px] italic text-white/90 group-hover:text-[#f7931a] transition-colors truncate"
                                            } else {
                                                "text-[13px] font-semibold font-mono tabular-nums text-white group-hover:text-[#f7931a] transition-colors truncate"
                                            };
                                            let row_cls = if is_fresh {
                                                "readings-row-flash group relative w-[calc(100%+0.75rem)] text-left flex flex-col sm:flex-row sm:items-baseline sm:justify-between gap-1 sm:gap-3 py-2.5 px-1.5 -mx-1.5 border-b border-white/[0.06] last:border-b-0 rounded-md hover:bg-white/[0.04] transition-colors"
                                            } else {
                                                "group relative w-[calc(100%+0.75rem)] text-left flex flex-col sm:flex-row sm:items-baseline sm:justify-between gap-1 sm:gap-3 py-2.5 px-1.5 -mx-1.5 border-b border-white/[0.06] last:border-b-0 rounded-md hover:bg-white/[0.04] transition-colors"
                                            };
                                            view! {
                                                <div class=row_cls>
                                                    <button
                                                        type="button"
                                                        aria-label=btn_aria
                                                        class="absolute inset-0 rounded-md focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 cursor-pointer"
                                                        on:click=move |_| show_tx_detail(&txid)
                                                    ></button>
                                                    // Mobile top line: kind + status/age; Desktop inline left cluster
                                                    <div class="pointer-events-none flex items-center justify-between sm:justify-start gap-2.5 min-w-0 w-full sm:w-auto">
                                                        <span class="inline-flex items-center gap-1.5 sm:min-w-[120px] whitespace-nowrap shrink-0">
                                                            <span class="text-[11px] font-semibold uppercase tracking-[0.06em] text-[#a3b5c7]">
                                                                {kind}
                                                            </span>
                                                            <MetricTip tip=kind_tip label=kind/>
                                                        </span>
                                                        <span class="sm:hidden text-[11.5px] font-mono tabular-nums text-white/65 whitespace-nowrap shrink-0">
                                                            {move || {
                                                                let now = now_secs.get();
                                                                let age = if now == 0 {
                                                                    "\u{2014}".to_string()
                                                                } else {
                                                                    fmt_age_compact(now.max(first_seen), first_seen)
                                                                };
                                                                format!("{status} \u{00b7} {age}")
                                                            }}
                                                        </span>
                                                        <span class=format!("hidden sm:inline {main_cls}")>
                                                            {main.clone()}
                                                            {(!sub.is_empty()).then(|| view! {
                                                                <span class="font-mono font-normal text-xs text-white/65 ml-1.5">
                                                                    {sub.clone()}
                                                                </span>
                                                            })}
                                                        </span>
                                                    </div>
                                                    // Mobile full-width second line for main value + sub / quote
                                                    <div class=format!("pointer-events-none sm:hidden {main_cls} w-full")>
                                                        {main}
                                                        {(!sub.is_empty()).then(|| view! {
                                                            <span class="font-mono font-normal text-xs text-white/65 ml-1.5">
                                                                {sub}
                                                            </span>
                                                        })}
                                                    </div>
                                                    // Desktop right-aligned status + age
                                                    <span class="pointer-events-none hidden sm:inline text-[11.5px] font-mono tabular-nums text-white/65 whitespace-nowrap shrink-0">
                                                        {move || {
                                                            let now = now_secs.get();
                                                            let age = if now == 0 {
                                                                "\u{2014}".to_string()
                                                            } else {
                                                                fmt_age_compact(now.max(first_seen), first_seen)
                                                            };
                                                            format!("{status_desktop} \u{00b7} {age}")
                                                        }}
                                                    </span>
                                                </div>
                                            }
                                        })
                                        .collect_view()
                                        .into_any()
                                }
                                Some(_) => view! {
                                    <p class="text-xs text-white/65 py-6 text-center">
                                        "No recent notable transactions recorded yet."
                                    </p>
                                }
                                .into_any(),
                                None => (0..4)
                                    .map(|_| {
                                        view! {
                                            <div class="h-9 my-1.5 rounded-md bg-white/[0.04] animate-pulse"></div>
                                        }
                                    })
                                    .collect_view()
                                    .into_any(),
                            }
                        }}
                    </div>
                </section>
            </div>
        </div>

        // =====================================================================
        // BAND 3: OBSERVATORY WING DIRECTORY CARDS
        // =====================================================================
        <div class="mt-4 xl:mt-5 grid grid-cols-1 sm:grid-cols-2 lg:grid-cols-4 gap-3.5 xl:gap-4">
            <a
                href="/observatory/heartbeat"
                class="group block bg-[#0d2137] border border-white/10 hover:border-[#f7931a]/45 hover:bg-[#102842] focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 rounded-2xl p-3.5 xl:p-5 transition-colors"
            >
                <div class="flex items-center justify-between text-sm font-semibold text-white group-hover:text-[#f7931a] transition-colors mb-1.5">
                    <span>"Block Heartbeat"</span>
                    <span class="text-xs text-white/65 group-hover:text-[#f7931a]">"\u{2192}"</span>
                </div>
                <p class="text-xs text-white/75 leading-relaxed tabular-nums">
                    {move || wing_hb_copy.get()}
                </p>
            </a>

            <a
                href="/observatory/horizon"
                class="group block bg-[#0d2137] border border-white/10 hover:border-[#f7931a]/45 hover:bg-[#102842] focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 rounded-2xl p-3.5 xl:p-5 transition-colors"
            >
                <div class="flex items-center justify-between text-sm font-semibold text-white group-hover:text-[#f7931a] transition-colors mb-1.5">
                    <span>"Horizon"</span>
                    <span class="text-xs text-white/65 group-hover:text-[#f7931a]">"\u{2192}"</span>
                </div>
                <p class="text-xs text-white/75 leading-relaxed tabular-nums">
                    {move || wing_horizon_copy.get()}
                </p>
            </a>

            <a
                href="/observatory/almanac"
                class="group block bg-[#0d2137] border border-white/10 hover:border-[#f7931a]/45 hover:bg-[#102842] focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 rounded-2xl p-3.5 xl:p-5 transition-colors"
            >
                <div class="flex items-center justify-between text-sm font-semibold text-white group-hover:text-[#f7931a] transition-colors mb-1.5">
                    <span>{move || wing_almanac_title.get()}</span>
                    <span class="text-xs text-white/65 group-hover:text-[#f7931a]">"\u{2192}"</span>
                </div>
                <p class="text-xs text-white/75 leading-relaxed tabular-nums">
                    {move || wing_almanac_copy.get()}
                </p>
            </a>

            <a
                href="/observatory/charts/network"
                class="group block bg-[#0d2137] border border-white/10 hover:border-[#f7931a]/45 hover:bg-[#102842] focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 rounded-2xl p-3.5 xl:p-5 transition-colors"
            >
                <div class="flex items-center justify-between text-sm font-semibold text-white group-hover:text-[#f7931a] transition-colors mb-1.5">
                    <span>{format!("{} Charts & Archives", crate::stats::charts::registry::CHARTS.len())}</span>
                    <span class="text-xs text-white/65 group-hover:text-[#f7931a]">"\u{2192}"</span>
                </div>
                <p class="text-xs text-white/75 leading-relaxed">
                    "Full chain history from Genesis #0 across fees, mining, embedded data, and key hygiene."
                </p>
            </a>
        </div>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_readings_ledger_slug_exists_in_chart_registry() {
        for slug in LEDGER_SLUGS {
            assert!(
                crate::stats::charts::registry::find(slug).is_some(),
                "Readings ledger links to unregistered chart slug: {slug}"
            );
        }
    }

    #[test]
    fn age_formatters_cover_seconds_minutes_hours_and_days() {
        assert_eq!(fmt_age_secs(1000, 960), "just now");
        assert_eq!(fmt_age_secs(1000, 640), "6m ago");
        assert_eq!(fmt_age_secs(10_000, 6_400), "1h ago");
        assert_eq!(fmt_age_secs(10_000, 5_980), "1h 7m");
        assert_eq!(fmt_age_secs(200_000, 100_000), "1d ago");

        assert_eq!(fmt_age_compact(1000, 980), "<1m");
        assert_eq!(fmt_age_compact(1000, 640), "6m");
        assert_eq!(fmt_age_compact(10_000, 2_800), "2h");
        assert_eq!(fmt_age_compact(200_000, 100_000), "1d");
    }

    #[test]
    fn wire_formatter_handles_op_return_whale_and_fee_outlier() {
        let mut tx = NotableTxInfo {
            txid: "aa".repeat(32),
            notable_type: "op_return_msg".to_string(),
            value: 1_000_000,
            value_usd: 600.0,
            fee: 500,
            vsize: 200,
            input_count: 1,
            output_count: 2,
            op_return_text: Some("Hello Bitcoin".to_string()),
            first_seen: 1_700_000_000,
            confirmed_height: None,
            max_output_value: 0,
            flags: 64,
            effective_value: 0,
            effective_value_usd: 0.0,
            matched_output_value: 0,
            witness_bytes: 0,
            inscription_bytes: 0,
            inscription_mime: None,
            confirmed_at: None,
            coin_age_blocks: 0,
            nonstandard_reason: None,
            detail_meta: None,
            ..Default::default()
        };
        let (main, sub, quote) = format_wire_entry(&tx);
        assert_eq!(main, "\"Hello Bitcoin\"");
        assert!(sub.is_empty());
        assert!(quote);

        tx.notable_type = "whale".to_string();
        tx.effective_value = 91_638_000_000;
        tx.effective_value_usd = 55_300_000.0;
        let (main, sub, quote) = format_wire_entry(&tx);
        assert_eq!(main, "916.38 BTC");
        assert_eq!(sub, "$55.3M");
        assert!(!quote);

        tx.notable_type = "fee_outlier".to_string();
        tx.fee = 25_000;
        tx.vsize = 250;
        let (main, sub, quote) = format_wire_entry(&tx);
        assert_eq!(main, "100 sat/vB");
        assert_eq!(sub, "0.0003 BTC");
        assert!(!quote);

        tx.notable_type = "large_inscription".to_string();
        tx.value = 546;
        tx.value_usd = 0.32;
        tx.effective_value = 0;
        tx.effective_value_usd = 0.0;
        tx.inscription_bytes = 64_512;
        tx.inscription_mime = Some("image/webp".to_string());
        let (main, sub, quote) = format_wire_entry(&tx);
        assert_eq!(main, "63.0 KB");
        assert_eq!(sub, "image/webp");
        assert!(!quote);
        assert_eq!(fmt_usd_compact(0.32), "");
    }

    #[test]
    fn next_block_pulse_escalates_on_wait_time_or_fee_pressure() {
        // Fresh block + calm fee -> calm viridian, slow 3.0s cadence
        let calm = next_block_pulse(90, 1.0);
        assert_eq!(calm.hex, "#34b37a");
        assert_eq!(calm.duration_secs, 3.0);

        // Fresh block + high fee spike -> fee pressure overrides color & speeds cadence
        let fee_spike = next_block_pulse(90, 25.0);
        assert_eq!(fee_spike.hex, "#f7931a");
        assert!(fee_spike.duration_secs < calm.duration_secs);

        // Calm fee + 45-minute drought -> wait time drives urgent vermilion pulse
        let drought = next_block_pulse(2_700, 1.0);
        assert_eq!(drought.hex, "#e8643a");
        assert_eq!(drought.wait_progress_pct, 100.0);

        // 1h+ drought or 100+ sat/vB -> coral-crimson alert, fastest cadence
        let severe = next_block_pulse(4_000, 1.0);
        assert_eq!(severe.hex, "#d96363");
        assert_eq!(next_block_pulse(60, 120.0).hex, "#d96363");

        assert_eq!(fmt_elapsed_live(374), "6m 14s");
        assert_eq!(fmt_elapsed_live(3_840), "1h 04m");

        assert_eq!(block_subsidy_sats(0), 5_000_000_000);
        assert_eq!(block_subsidy_sats(210_000), 2_500_000_000);
        assert_eq!(block_subsidy_sats(420_000), 1_250_000_000);
        assert_eq!(block_subsidy_sats(630_000), 625_000_000);
        assert_eq!(block_subsidy_sats(840_000), 312_500_000);
    }

    #[test]
    fn post_wake_resync_gate_suppresses_stale_hours_without_hiding_real_droughts(
    ) {
        let tip_ts = 1_700_000_000;
        let real_drought_wait = 4_200; // 1h 10m real block drought

        // Active tab during a real 70-minute drought -> shows real time + red pulse.
        assert_eq!(
            next_block_elapsed_text(tip_ts, real_drought_wait, false),
            "1h 10m"
        );
        assert_eq!(
            next_block_pulse_or_syncing(real_drought_wait, 1.0, false).hex,
            "#d96363"
        );
        assert_eq!(
            hero_tip_age_text(tip_ts, tip_ts + real_drought_wait, false),
            "1h 10m"
        );

        // Waking from a multi-hour hidden tab -> holds calm neutral pulse + "Syncing..."
        // until the fresh live payload resolves (never flashes bogus hours).
        let stale_wake_wait = 4 * 3_600 + 600;
        assert_eq!(
            next_block_elapsed_text(tip_ts, stale_wake_wait, true),
            "Syncing..."
        );
        assert_eq!(
            next_block_pulse_or_syncing(stale_wake_wait, 1.0, true),
            NEXT_BLOCK_SYNCING_PULSE
        );
        assert_eq!(
            hero_tip_age_text(tip_ts, tip_ts + stale_wake_wait, true),
            "Syncing..."
        );

        // Initial cold load before any tip arrives -> still shows "Mempool".
        assert_eq!(next_block_elapsed_text(0, 0, false), "Mempool");
    }

    #[test]
    fn snap_catchup_retries_every_3s_until_snapshot_matches_live_tip() {
        // Already caught up -> resets counters and never refetches.
        assert_eq!(step_snap_catchup(979_500, 979_500, 2, 4), (false, 0, 0));
        assert_eq!(step_snap_catchup(0, 979_500, 2, 4), (false, 0, 0));

        // Behind by 1 block -> fires on tick 3, then again on tick 6.
        let (fire1, e1, r1) = step_snap_catchup(979_500, 979_499, 0, 0);
        assert_eq!((fire1, e1, r1), (false, 1, 0));
        let (fire2, e2, r2) = step_snap_catchup(979_500, 979_499, e1, r1);
        assert_eq!((fire2, e2, r2), (false, 2, 0));
        let (fire3, e3, r3) = step_snap_catchup(979_500, 979_499, e2, r2);
        assert_eq!((fire3, e3, r3), (true, 0, 1));

        // Capped at SNAP_CATCHUP_MAX_RETRIES so a stalled ingester never hammers the server.
        assert_eq!(
            step_snap_catchup(979_500, 979_499, 2, SNAP_CATCHUP_MAX_RETRIES),
            (false, 2, SNAP_CATCHUP_MAX_RETRIES)
        );

        // Hero sub-line never misattributes previous block metadata to a newer tip height.
        let prev_blk = ReadingsBlock {
            height: 979_499,
            timestamp: 1_700_000_000,
            tx_count: 3_210,
            weight: 3_996_000,
            total_fees: 25_000_000,
            miner: "Foundry USA".to_string(),
        };
        assert_eq!(
            hero_tip_sub_text(979_500, Some(&prev_blk)),
            "Indexing latest block..."
        );
        assert_eq!(
            hero_tip_sub_text(979_499, Some(&prev_blk)),
            "Foundry USA \u{00b7} 3,210 txs \u{00b7} 99.9% full"
        );
        assert_eq!(
            hero_tip_sub_text(979_500, None),
            "Click to inspect latest block"
        );
    }
}
