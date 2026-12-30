//! Floating Pinned Transaction Detail Drawer (queue position, fee/vitals,
//! package lineage, RBF replacement timeline, OP_RETURN, and collapsible I/O)
//! plus its pure formatting helpers.

use leptos::prelude::*;
#[cfg(feature = "hydrate")]
use wasm_bindgen::prelude::*;

use super::js_interop::show_block_detail_js;
use crate::routes::observatory::metric_tips::{
    self, DynamicMetricTip, MetricTip,
};
use crate::routes::observatory::package_inspector::ObservatoryPackageModal;
use crate::stats::block_projection::{BlockProjectionTier, NextBlockStatus};
#[cfg(feature = "hydrate")]
use crate::stats::heartbeat_client::HeartbeatClient;
use crate::stats::heartbeat_client::{
    fee_band_for_rate, format_fee_rate, format_overpay_badge,
    hb_v2_focus_block_height, hb_v2_focus_lineage_chain, hb_v2_focus_tx,
    hb_v2_set_pinned_tx, overpay_multiple, primary_notable_label,
    DeepDetailError, PinnedTxStatus, PinnedTxView,
};
use crate::stats::heartbeat_sync::{QueuePosition, TxFlags};
use crate::stats::types::LiveStats;

#[derive(Clone, Copy)]
pub(super) struct PinnedDrawerProps {
    pub cached_live: ReadSignal<Option<LiveStats>>,
    pub pinned_tx: ReadSignal<Option<PinnedTxView>>,
    pub set_pinned_tx: WriteSignal<Option<PinnedTxView>>,
    pub pinned_queue: ReadSignal<Option<QueuePosition>>,
    pub lineage_direct_only: ReadSignal<bool>,
    pub set_lineage_direct_only: WriteSignal<bool>,
    pub lineage_focus: ReadSignal<bool>,
    pub set_lineage_focus: WriteSignal<bool>,
    pub pkg_modal: ObservatoryPackageModal,
    pub expecting_lineage_txid: ReadSignal<Option<String>>,
    pub set_expecting_lineage_txid: WriteSignal<Option<String>>,
    pub set_search_feedback: WriteSignal<Option<(bool, String)>>,
    pub copied_txid: ReadSignal<bool>,
    pub set_copied_txid: WriteSignal<bool>,
    pub copied_tx_link: ReadSignal<bool>,
    pub set_copied_tx_link: WriteSignal<bool>,
    pub spotlight_drawer_open: ReadSignal<bool>,
    pub io_expanded: ReadSignal<bool>,
    pub set_io_expanded: WriteSignal<bool>,
    pub tx_panel_collapsed: ReadSignal<bool>,
    pub set_tx_panel_collapsed: WriteSignal<bool>,
    pub copied_io: ReadSignal<Option<String>>,
    pub set_copied_io: WriteSignal<Option<String>>,
    #[cfg(feature = "hydrate")]
    pub hb_client: StoredValue<Option<HeartbeatClient>, LocalStorage>,
}

pub(super) fn render_pinned_tx_drawer(
    props: PinnedDrawerProps,
) -> impl IntoView {
    let PinnedDrawerProps {
        cached_live,
        pinned_tx,
        set_pinned_tx,
        pinned_queue,
        lineage_direct_only,
        set_lineage_direct_only,
        lineage_focus,
        set_lineage_focus,
        pkg_modal,
        expecting_lineage_txid,
        set_expecting_lineage_txid,
        set_search_feedback,
        copied_txid,
        set_copied_txid,
        copied_tx_link,
        set_copied_tx_link,
        spotlight_drawer_open,
        io_expanded,
        set_io_expanded,
        tx_panel_collapsed,
        set_tx_panel_collapsed,
        copied_io,
        set_copied_io,
        #[cfg(feature = "hydrate")]
        hb_client,
    } = props;
    #[cfg(not(feature = "hydrate"))]
    let _ = (
        expecting_lineage_txid,
        copied_txid,
        set_copied_txid,
        copied_tx_link,
        set_copied_tx_link,
        copied_io,
        set_copied_io,
        set_expecting_lineage_txid,
        set_search_feedback,
    );

    let pinned_open = Memo::new(move |_| pinned_tx.with(|opt| opt.is_some()));

    view! {
                    // Adaptive Pinned Transaction Detail Drawer (visible in fullscreen too):
                    // docks flush beneath the canvas on phones/laptops (< 1280x920) so it never
                    // covers the timeline, and promotes to a floating overlay on tall displays.
                    <Show when=move || pinned_open.get()>
                        {
                            move || {
                                let Some(tx) = pinned_tx.get() else {
                                    return view! { <div></div> }.into_any();
                                };
                                let txid_full = tx.txid.clone();
                                let txid_short = short_txid(&txid_full);
                                #[cfg_attr(not(feature = "hydrate"), allow(unused_variables))]
                                let txid_copy = txid_full.clone();
                                #[cfg_attr(not(feature = "hydrate"), allow(unused_variables))]
                                let txid_share = txid_full.clone();
                                let txid_locate = txid_full.clone();

                                let fee_rate = tx.fee_rate_sat_per_vb();
                                let (band_label, band_color) = fee_band_for_rate(fee_rate);
                                let next_block_fee = cached_live
                                    .get_untracked()
                                    .map(|l| l.next_block_fee)
                                    .unwrap_or(0.0);
                                let overpay_badge = if matches!(tx.status, PinnedTxStatus::Unconfirmed) {
                                    overpay_multiple(fee_rate, next_block_fee)
                                        .map(|m| (format_overpay_badge(m), format!("Overpaying {m:.1}\u{00d7} current next-block fee (~{})", format_fee_rate(Some(next_block_fee)))))
                                } else {
                                    None
                                };
                                let fee_rate_short = if fee_rate.is_some() {
                                    format_fee_rate(fee_rate)
                                } else {
                                    band_label.to_string()
                                };
                                let fee_rate_short_bar = fee_rate_short.clone();
                                let fee_rate_tip = if let Some((_, ref tip)) = overpay_badge {
                                    format!("Fee band: {band_label} \u{b7} {tip}")
                                } else {
                                    format!("Fee band: {band_label}")
                                };
                                let fee_paid_text = tx
                                    .fee
                                    .map(|f| format!("{} sats", crate::routes::observatory::helpers::format_number(f)))
                                    .unwrap_or_else(|| {
                                        if matches!(tx.status, PinnedTxStatus::Replaced { .. }) {
                                            "--".to_string()
                                        } else {
                                            "Pending...".to_string()
                                        }
                                    });
                                let size_text = tx
                                    .vsize
                                    .map(|v| format!("{} vB", crate::routes::observatory::helpers::format_number(u64::from(v))))
                                    .unwrap_or_else(|| {
                                        if matches!(tx.status, PinnedTxStatus::Replaced { .. }) {
                                            "--".to_string()
                                        } else {
                                            "Pending...".to_string()
                                        }
                                    });
                                let weight_text = tx
                                    .deep
                                    .as_ref()
                                    .and_then(|d| d.weight)
                                    .map(|w| format!("{} WU", crate::routes::observatory::helpers::format_number(w)))
                                    .unwrap_or_else(|| {
                                        tx.vsize
                                            .map(|v| format!("~{} WU", crate::routes::observatory::helpers::format_number(u64::from(v) * 4)))
                                            .unwrap_or_else(|| "--".to_string())
                                    });
                                let value_text = tx
                                    .value
                                    .map(|sats| format!("{:.8} BTC", sats as f64 / 1e8))
                                    .unwrap_or_else(|| {
                                        if matches!(tx.status, PinnedTxStatus::Replaced { .. }) {
                                            "--".to_string()
                                        } else {
                                            "Pending...".to_string()
                                        }
                                    });
                                let (time_label, time_value, time_title) =
                                    pinned_timestamp_display(
                                        &tx.status,
                                        tx.first_seen,
                                        tx.deep.as_ref().and_then(|d| d.block_time),
                                        tx.deep_loading,
                                    );
                                let current_txid_for_rbf = tx.txid.clone();
                                let notable = primary_notable_label(tx.flags);
                                let is_novel_script = TxFlags::contains(tx.flags, TxFlags::NOVEL_SCRIPT);
                                let script_tpl_badge = tx
                                    .deep
                                    .as_ref()
                                    .and_then(|d| d.script_template.clone());
                                let header_features: Vec<String> = tx
                                    .deep
                                    .as_ref()
                                    .map(|d| d.features.clone())
                                    .unwrap_or_default();
                                let op_return = tx
                                    .op_return_text
                                    .as_deref()
                                    .filter(|s| !s.is_empty())
                                    .map(str::to_string);
                                let status_for_badge = tx.status.clone();
                                let status_for_actions = tx.status.clone();
                                let status_for_col1 = tx.status.clone();
                                let is_unconfirmed = matches!(tx.status, PinnedTxStatus::Unconfirmed);
                                let deep = tx.deep.clone();
                                let deep_loading = tx.deep_loading;
                                let deep_error = tx.deep_error.clone();
                                let deep_error_for_io = deep_error.clone();
                                let deep_error_for_col3 = deep_error.clone();

                                let has_lineage = deep
                                    .as_ref()
                                    .and_then(|d| d.lineage.as_ref())
                                    .is_some();
                                let has_rbf = deep
                                    .as_ref()
                                    .and_then(|d| d.rbf.as_ref())
                                    .is_some_and(|r| r.timeline.len() > 1);
                                let has_op_return = op_return.is_some();
                                let has_context_section = has_lineage || has_rbf || has_op_return;

                                let io_counts = deep.as_ref().map(|d| {
                                    let tin = d.inputs.unwrap_or(d.input_items.len() as u64);
                                    let tout = d.outputs.unwrap_or(d.output_items.len() as u64);
                                    let has_items = !d.input_items.is_empty() || !d.output_items.is_empty();
                                    (tin, tout, has_items)
                                });
                                let deep_for_col3 = deep.clone();
                                let deep_for_io = deep.clone();

                                view! {
                                    <div
                                        id="heartbeat-pinned-tx-panel"
                                        class=move || {
                                            let state_cls = if tx_panel_collapsed.get() {
                                                "hb-pinned-collapsed"
                                            } else if io_expanded.get() {
                                                "hb-pinned-io-open"
                                            } else {
                                                ""
                                            };
                                            let hud_cls = if spotlight_drawer_open.get() {
                                                "hb-pinned-has-hud"
                                            } else {
                                                ""
                                            };
                                            format!(
                                                "hb-pinned-panel pointer-events-auto relative w-full min-h-0 bg-[#071320]/96 border-t border-white/15 shadow-[0_-8px_24px_rgba(0,0,0,0.38)] backdrop-blur-md text-xs text-white/85 overflow-hidden flex flex-col transition-all duration-200 {state_cls} {hud_cls}"
                                            )
                                        }
                                    >
                                        // Slim Top Bar: status + inline TXID + quiet flags + actions + collapse/close
                                        <div class=move || {
                                            let border_cls = if tx_panel_collapsed.get() {
                                                ""
                                            } else {
                                                " border-b border-white/[0.08]"
                                            };
                                            format!(
                                                "hb-pinned-header shrink-0 flex flex-wrap items-center justify-between gap-x-2.5 gap-y-1 px-3 sm:px-3.5 py-1.5 bg-white/[0.025]{border_cls}"
                                            )
                                        }>
                                            <div class="flex flex-wrap items-center gap-x-2 gap-y-1 min-w-0">
                                                {match status_for_badge {
                                                    PinnedTxStatus::Unconfirmed => view! {
                                                        <span class="inline-flex items-center gap-1.5 px-2 py-0.5 rounded-full text-[10px] font-bold tracking-wider bg-caution-tint/10 border border-caution-tint/25 text-caution-text shrink-0">
                                                            <span class="w-1.5 h-1.5 rounded-full bg-caution"></span>
                                                            "IN MEMPOOL"
                                                        </span>
                                                    }.into_any(),
                                                    PinnedTxStatus::Confirmed { block_height, .. } => {
                                                        let badge_text = if block_height > 0 {
                                                            format!(
                                                                "CONFIRMED #{}",
                                                                crate::routes::observatory::helpers::format_number(block_height)
                                                            )
                                                        } else {
                                                            "CONFIRMED".to_string()
                                                        };
                                                        view! {
                                                            <span class="inline-flex items-center gap-1.5 px-2 py-0.5 rounded-full text-[10px] font-bold tracking-wider bg-safe-tint/10 border border-safe-tint/25 text-safe-text shrink-0">
                                                                <span class="w-1.5 h-1.5 rounded-full bg-safe"></span>
                                                                {badge_text}
                                                            </span>
                                                        }.into_any()
                                                    }
                                                    PinnedTxStatus::Replaced { .. } => view! {
                                                        <span class="inline-flex items-center gap-1.5 px-2 py-0.5 rounded-full text-[10px] font-bold tracking-wider bg-[#f7931a]/12 border border-[#f7931a]/40 text-[#f7931a] shrink-0">
                                                            <span class="w-1.5 h-1.5 rounded-full bg-[#f7931a]"></span>
                                                            "RBF REPLACED"
                                                        </span>
                                                    }.into_any(),
                                                    PinnedTxStatus::Removed => view! {
                                                        <span class="inline-flex items-center gap-1.5 px-2 py-0.5 rounded-full text-[10px] font-bold tracking-wider bg-alert-tint/10 border border-alert-tint/25 text-alert-text shrink-0">
                                                            "REMOVED"
                                                        </span>
                                                    }.into_any(),
                                                }}

                                                // Click-to-copy TXID inline
                                                <button
                                                    type="button"
                                                    data-tip=format!("Click to copy TXID: {txid_full}")
                                                    class="group inline-flex items-center gap-1.5 text-white/95 hover:text-white cursor-pointer transition-colors min-w-0"
                                                    on:click=move |_| {
                                                        #[cfg(feature = "hydrate")]
                                                        {
                                                            if crate::routes::observatory::helpers::copy_to_clipboard(&txid_copy) {
                                                                set_copied_txid.set(true);
                                                                leptos::prelude::set_timeout(
                                                                    move || {
                                                                        let _ = set_copied_txid.try_set(false);
                                                                    },
                                                                    std::time::Duration::from_millis(1500),
                                                                );
                                                            }
                                                        }
                                                    }
                                                >
                                                    <span class="font-mono text-[11px] sm:text-xs xl:text-[13px] 2xl:text-sm font-semibold truncate">{txid_short}</span>
                                                    {move || if copied_txid.get() {
                                                        view! {
                                                            <span class="text-[10px] text-safe-text font-semibold shrink-0">"Copied"</span>
                                                        }.into_any()
                                                    } else {
                                                        view! {
                                                            <svg class="w-3.5 h-3.5 shrink-0 text-white/80 group-hover:text-white transition-colors" fill="none" stroke="currentColor" viewBox="0 0 24 24" stroke-width="2.25" stroke-linecap="round" stroke-linejoin="round">
                                                                <rect x="9" y="9" width="13" height="13" rx="2" ry="2"/>
                                                                <path d="M5 15H4a2 2 0 0 1-2-2V4a2 2 0 0 1 2-2h9a2 2 0 0 1 2 2v1"/>
                                                            </svg>
                                                        }.into_any()
                                                    }}
                                                </button>

                                                // Quiet inline script/protocol flags (no competing neon chips)
                                                {(!header_features.is_empty()).then(|| view! {
                                                    <span class="hidden sm:inline-flex items-center gap-1 text-[11px] text-white/90">
                                                        <span class="text-white/55">"\u{b7}"</span>
                                                        {header_features.into_iter().enumerate().map(|(i, feat)| {
                                                            let tip = match feat.as_str() {
                                                                "RBF" => "Replace-By-Fee (BIP-125): sender can bump the fee before confirmation",
                                                                "Taproot" => "Uses Taproot (SegWit v1 / P2TR) outputs",
                                                                "SegWit" => "Uses Segregated Witness (BIP-141) witness data",
                                                                "Coinbase" => "Block reward coinbase transaction",
                                                                _ => "Transaction script/protocol feature",
                                                            };
                                                            view! {
                                                                {(i > 0).then(|| view! { <span class="text-white/55">"\u{b7}"</span> })}
                                                                <span data-tip=tip class="text-white/90 hover:text-white transition-colors">{feat}</span>
                                                            }
                                                        }).collect_view()}
                                                    </span>
                                                })}

                                                // Notable category link (only when flagged)
                                                {notable.map(|(label, color)| {
                                                    let slug = match label {
                                                        "PQ Script" => "quantum_safe",
                                                        "BitVM / Tapscript" => "tapscript_vm",
                                                        "Dormant Coin" => "dormant_coin",
                                                        "Non-Standard" => "non_standard",
                                                        "Whale" => "whale",
                                                        "Large Inscription" => "large_inscription",
                                                        "Consolidation" => "consolidation",
                                                        "Fan-out" => "fan_out",
                                                        "Fee Outlier" => "fee_outlier",
                                                        "OP_RETURN Msg" => "op_return_msg",
                                                        _ => "all",
                                                    };
                                                    let href = format!("/observatory/lookout?type={slug}");
                                                    view! {
                                                        <a
                                                            href=href
                                                            data-tip="Browse this category in The Lookout"
                                                            class="inline-flex items-center px-1.5 py-0.5 rounded-full text-[10px] font-semibold tracking-wide border hover:brightness-125 transition-all"
                                                            style=format!("color: {color}; border-color: {color}55; background-color: {color}16")
                                                        >
                                                            {label}
                                                        </a>
                                                    }
                                                })}

                                                // Structural script template badge + Lookout filter link
                                                {match script_tpl_badge {
                                                    Some(tpl) => {
                                                        let short = format!(
                                                            "#{}",
                                                            tpl.template_hash
                                                                .chars()
                                                                .take(8)
                                                                .collect::<String>()
                                                        );
                                                        let href = format!(
                                                            "/observatory/lookout?template={}",
                                                            tpl.template_hash
                                                        );
                                                        let (badge_txt, badge_cls) = if tpl.seen_count <= 1 {
                                                            (
                                                                format!("{short} \u{00b7} 1\u{00d7} NEW"),
                                                                "inline-flex items-center px-1.5 py-0.5 rounded-full text-[10px] font-mono font-semibold bg-safe-tint/10 text-safe-text border border-safe-tint/25 hover:brightness-125 transition-all",
                                                            )
                                                        } else if tpl.seen_count <= 5 {
                                                            (
                                                                format!("{short} \u{00b7} {}\u{00d7} RARE", crate::routes::observatory::helpers::format_number(tpl.seen_count)),
                                                                "inline-flex items-center px-1.5 py-0.5 rounded-full text-[10px] font-mono font-semibold bg-caution-tint/10 text-caution-text border border-caution-tint/25 hover:brightness-125 transition-all",
                                                            )
                                                        } else {
                                                            (
                                                                format!("{short} \u{00b7} {}\u{00d7}", crate::routes::observatory::helpers::format_number(tpl.seen_count)),
                                                                "inline-flex items-center px-2 py-0.5 rounded-full text-[11px] font-mono bg-white/[0.08] text-white/90 border border-white/20 hover:border-info-tint/60 hover:text-white transition-all",
                                                            )
                                                        };
                                                        let tip = match tpl.first_seen_height {
                                                            Some(h) => format!(
                                                                "{} ({}) template, {} sighting{}, first seen in block #{}. Click to view all in The Lookout.",
                                                                tpl.family_label,
                                                                tpl.context_label,
                                                                crate::routes::observatory::helpers::format_number(tpl.seen_count),
                                                                if tpl.seen_count == 1 { "" } else { "s" },
                                                                crate::routes::observatory::helpers::format_number(h),
                                                            ),
                                                            None => format!(
                                                                "{} ({}) template, {} sighting{}. Click to view all in The Lookout.",
                                                                tpl.family_label,
                                                                tpl.context_label,
                                                                crate::routes::observatory::helpers::format_number(tpl.seen_count),
                                                                if tpl.seen_count == 1 { "" } else { "s" },
                                                            ),
                                                        };
                                                        Some(view! {
                                                            <a href=href data-tip=tip class=badge_cls>
                                                                {badge_txt}
                                                            </a>
                                                        }.into_any())
                                                    }
                                                    None if is_novel_script => Some(view! {
                                                        <span
                                                            data-tip="Rare or first-seen structural script template"
                                                            class="inline-flex items-center px-1.5 py-0.5 rounded-full text-[10px] font-bold tracking-wide bg-safe-tint/10 text-safe-text border border-safe-tint/25"
                                                        >
                                                            "NEW SCRIPT"
                                                        </span>
                                                    }.into_any()),
                                                    None => None,
                                                }}

                                                // Inline fee rate when collapsed to 1-line ticker
                                                {move || tx_panel_collapsed.get().then(|| view! {
                                                    <span class="inline-flex items-center gap-1.5 font-mono text-[11px] text-white/85 tabular-nums pl-0.5 sm:pl-1">
                                                        <span class="text-white/25">"\u{b7}"</span>
                                                        <span class="w-1.5 h-1.5 rounded-full shrink-0" style=format!("background-color: {band_color}")></span>
                                                        <span>{fee_rate_short_bar.clone()}</span>
                                                    </span>
                                                })}
                                            </div>

                                            // Right action cluster
                                            <div class="flex items-center gap-1.5 shrink-0">
                                                {match status_for_actions {
                                                    PinnedTxStatus::Unconfirmed => view! {
                                                        <button
                                                            type="button"
                                                            data-tip="Center canvas on this transaction"
                                                            class="px-2 py-0.5 rounded-md bg-safe-tint/10 hover:bg-safe-tint/20 border border-safe-tint/30 text-[10px] sm:text-[11px] font-semibold text-safe-text cursor-pointer transition-colors"
                                                            on:click=move |_| {
                                                                let focused = hb_v2_focus_tx(&txid_locate);
                                                                if !focused {
                                                                    set_search_feedback.set(Some((
                                                                        false,
                                                                        "In node mempool (outside rendered window)".to_string(),
                                                                    )));
                                                                }
                                                            }
                                                        >
                                                            "Locate"
                                                        </button>
                                                    }.into_any(),
                                                    PinnedTxStatus::Confirmed { block_height, .. } if block_height > 0 => view! {
                                                        <button
                                                            type="button"
                                                            data-tip="Jump to this confirmed block on the timeline"
                                                            class="px-2 py-0.5 rounded-md bg-[#f7931a]/15 hover:bg-[#f7931a]/25 border border-[#f7931a]/40 text-[10px] sm:text-[11px] font-semibold text-[#f7931a] cursor-pointer transition-colors"
                                                            on:click=move |_| {
                                                                #[cfg(feature = "hydrate")]
                                                                {
                                                                    let client = hb_client.try_with_value(|c| c.clone()).flatten();
                                                                    if let Some(c) = client {
                                                                        c.view_block_height(block_height);
                                                                        return;
                                                                    }
                                                                }
                                                                let _ = hb_v2_focus_block_height(block_height);
                                                            }
                                                        >
                                                            "View block"
                                                        </button>
                                                        <button
                                                            type="button"
                                                            data-tip="Open full block details"
                                                            class="hidden sm:inline-flex px-2 py-0.5 rounded-md bg-white/[0.05] hover:bg-white/15 border border-white/12 text-[10px] sm:text-[11px] font-medium text-white/75 hover:text-white cursor-pointer transition-colors"
                                                            on:click=move |_| show_block_detail_js(block_height)
                                                        >
                                                            "Block details"
                                                        </button>
                                                    }.into_any(),
                                                    PinnedTxStatus::Replaced { final_txid, .. } if !final_txid.is_empty() => {
                                                        let jump_id = final_txid.clone();
                                                        view! {
                                                            <button
                                                                type="button"
                                                                data-tip="Jump to the higher-fee replacement transaction"
                                                                class="inline-flex items-center gap-1 px-2 py-0.5 rounded-md bg-[#f7931a]/15 hover:bg-[#f7931a]/28 border border-[#f7931a]/45 text-[10px] sm:text-[11px] font-semibold text-[#f7931a] cursor-pointer transition-colors"
                                                                on:click=move |_| {
                                                                    #[cfg(feature = "hydrate")]
                                                                    {
                                                                        let client = hb_client.try_with_value(|c| c.clone()).flatten();
                                                                        if let Some(c) = client {
                                                                            c.search(&format!("tx:{jump_id}"));
                                                                        }
                                                                    }
                                                                    #[cfg(not(feature = "hydrate"))]
                                                                    let _ = &jump_id;
                                                                }
                                                            >
                                                                <span>"View replacement"</span>
                                                                <svg class="w-3 h-3 shrink-0" fill="none" stroke="currentColor" viewBox="0 0 24 24" stroke-width="2.5" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
                                                                    <path d="M5 12h14m-6-6 6 6-6 6"/>
                                                                </svg>
                                                            </button>
                                                        }.into_any()
                                                    }
                                                    _ => view! { <span></span> }.into_any(),
                                                }}
                                                {
                                                    let txid_inspect = txid_share.clone();
                                                    let txid_prefetch = txid_share.clone();
                                                    view! {
                                                        <button
                                                            type="button"
                                                            data-tip="Open Transaction Anatomy (inputs, outputs, scripts, witness, raw hex)"
                                                            class="inline-flex items-center gap-1 px-2 py-0.5 rounded-md bg-white/[0.06] hover:bg-white/15 border border-white/15 text-[10px] sm:text-[11px] font-medium text-white/85 hover:text-white cursor-pointer transition-colors"
                                                            on:mouseenter=move |_| {
                                                                crate::routes::observatory::components::schedule_tx_prefetch(&txid_prefetch);
                                                            }
                                                            on:mouseleave=move |_| {
                                                                crate::routes::observatory::components::cancel_tx_prefetch();
                                                            }
                                                            on:click=move |_| {
                                                                crate::routes::observatory::components::show_tx_detail(&txid_inspect);
                                                            }
                                                        >
                                                            <span>"Anatomy"</span>
                                                        </button>
                                                    }
                                                }
                                                <button
                                                    type="button"
                                                    data-tip="Copy a direct shareable link to this transaction"
                                                    class="hidden sm:inline-flex px-2 py-0.5 rounded-md bg-white/[0.06] hover:bg-white/15 border border-white/15 text-[10px] sm:text-[11px] text-white/85 hover:text-white cursor-pointer transition-colors"
                                                    on:click=move |_| {
                                                        #[cfg(feature = "hydrate")]
                                                        {
                                                            if let Some(win) = leptos::web_sys::window() {
                                                                let origin = win
                                                                    .location()
                                                                    .origin()
                                                                    .unwrap_or_else(|_| "https://www.wehodlbtc.com".to_string());
                                                                let url = format!("{origin}/observatory/heartbeat?tx={txid_share}");
                                                                if crate::routes::observatory::helpers::copy_to_clipboard(&url) {
                                                                    set_copied_tx_link.set(true);
                                                                    leptos::prelude::set_timeout(
                                                                        move || {
                                                                            let _ = set_copied_tx_link.try_set(false);
                                                                        },
                                                                        std::time::Duration::from_millis(1500),
                                                                    );
                                                                }
                                                            }
                                                        }
                                                    }
                                                >
                                                    {move || if copied_tx_link.get() { "Copied" } else { "Link" }}
                                                </button>
                                                <button
                                                    type="button"
                                                    aria-label=move || if tx_panel_collapsed.get() { "Expand transaction drawer" } else { "Collapse transaction drawer" }
                                                    data-tip=move || if tx_panel_collapsed.get() { "Expand transaction details" } else { "Collapse to compact bar" }
                                                    class="w-6 h-6 shrink-0 rounded-md bg-white/[0.06] hover:bg-white/15 border border-white/15 text-white/90 hover:text-white flex items-center justify-center cursor-pointer transition-colors"
                                                    on:click=move |_| set_tx_panel_collapsed.update(|v| *v = !*v)
                                                >
                                                    {move || if tx_panel_collapsed.get() {
                                                        view! {
                                                            <svg class="w-3.5 h-3.5" fill="none" stroke="currentColor" viewBox="0 0 24 24" stroke-width="2.5" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
                                                                <path d="m18 15-6-6-6 6"/>
                                                            </svg>
                                                        }.into_any()
                                                    } else {
                                                        view! {
                                                            <svg class="w-3.5 h-3.5" fill="none" stroke="currentColor" viewBox="0 0 24 24" stroke-width="2.5" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
                                                                <path d="m6 9 6 6 6-6"/>
                                                            </svg>
                                                        }.into_any()
                                                    }}
                                                </button>
                                                <button
                                                    type="button"
                                                    aria-label="Close transaction panel"
                                                    data-tip="Unpin transaction and clear overlay"
                                                    class="w-6 h-6 shrink-0 rounded-md bg-white/[0.06] hover:bg-white/15 border border-white/15 text-white/90 hover:text-white flex items-center justify-center cursor-pointer transition-colors"
                                                    on:click=move |_| {
                                                        set_copied_txid.set(false);
                                                        #[cfg(feature = "hydrate")]
                                                        {
                                                            let client = hb_client.try_with_value(|c| c.clone()).flatten();
                                                            if let Some(c) = client {
                                                                c.clear_pinned_tx();
                                                                return;
                                                            }
                                                        }
                                                        set_pinned_tx.set(None);
                                                        hb_v2_set_pinned_tx(None);
                                                    }
                                                >
                                                    <svg class="w-3.5 h-3.5" fill="none" stroke="currentColor" viewBox="0 0 24 24" stroke-width="2.5" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
                                                        <path d="M18 6 6 18M6 6l12 12"/>
                                                    </svg>
                                                </button>
                                            </div>
                                        </div>

                                        // Scrollable Drawer Body (hidden when collapsed to ticker)
                                        <div class=move || if tx_panel_collapsed.get() { "hidden" } else { "bd-modal-scroll flex-1 min-h-0 overflow-y-auto overscroll-contain" }>
                                            // Calm 3-column hairline grid (wider Col 3 for Package/RBF breathing room)
                                            <div class="hb-pinned-grid grid grid-cols-1 md:grid-cols-[minmax(0,1fr)_minmax(0,0.95fr)_minmax(0,1.25fr)] divide-y md:divide-y-0 md:divide-x divide-white/[0.08]">
                                                // Column 1: Queue Position / Status + Fee
                                                <div class="hb-pinned-col px-3 py-2 flex flex-col justify-between gap-2 min-w-0">
                                                    {if is_unconfirmed {
                                                        // Reads `pinned_queue` inside its own reactive scope so 2.5s
                                                        // refreshes update only these nodes without remounting the drawer.
                                                        let q_view = Memo::new(move |_| {
                                                            match pinned_queue.get() {
                                                                Some(q) => format_queue_position(q),
                                                                None => (
                                                                    "Awaiting fee details".to_string(),
                                                                    String::new(),
                                                                    "#e2e8f0",
                                                                ),
                                                            }
                                                        });
                                                        view! {
                                                            <div
                                                                class="border-l-2 pl-2.5 py-0.5"
                                                                style=move || format!("border-left-color: {}", q_view.get().2)
                                                            >
                                                                <div class="flex items-baseline justify-between gap-2">
                                                                    <span class="inline-flex items-center gap-1.5 shrink-0">
                                                                        <span class="text-[11px] text-white/90 font-semibold uppercase tracking-wider">"Queue (est.)"</span>
                                                                        <MetricTip tip=metric_tips::HB_TX_QUEUE label="Estimated Queue Position"/>
                                                                    </span>
                                                                    <span
                                                                        class="font-mono text-xs sm:text-sm xl:text-base font-bold tabular-nums text-right"
                                                                        style=move || format!("color: {}", q_view.get().2)
                                                                    >
                                                                        {move || q_view.get().0}
                                                                    </span>
                                                                </div>
                                                                <div
                                                                    class=move || if q_view.get().1.is_empty() {
                                                                        "hidden"
                                                                    } else {
                                                                        "text-xs text-white/90 tabular-nums leading-snug mt-0.5"
                                                                    }
                                                                >
                                                                    {move || q_view.get().1}
                                                                </div>
                                                            </div>
                                                        }.into_any()
                                                    } else {
                                                        let status_note = match status_for_col1 {
                                                            PinnedTxStatus::Confirmed { block_height, .. } if block_height > 0 => format!(
                                                                "Confirmed in block #{}",
                                                                crate::routes::observatory::helpers::format_number(block_height)
                                                            ),
                                                            PinnedTxStatus::Confirmed { .. } => "Confirmed on chain".to_string(),
                                                            PinnedTxStatus::Replaced { final_status, final_block_height, .. } => {
                                                                if final_status == "confirmed" {
                                                                    match final_block_height {
                                                                        Some(h) if h > 0 => format!(
                                                                            "Replacement confirmed #{}",
                                                                            crate::routes::observatory::helpers::format_number(h)
                                                                        ),
                                                                        _ => "Replacement confirmed".to_string(),
                                                                    }
                                                                } else if final_status == "unconfirmed" {
                                                                    "Replacement active in mempool".to_string()
                                                                } else {
                                                                    "Superseded via Replace-By-Fee".to_string()
                                                                }
                                                            }
                                                            PinnedTxStatus::Removed => "Replaced or evicted from mempool".to_string(),
                                                            PinnedTxStatus::Unconfirmed => String::new(),
                                                        };
                                                        view! {
                                                            <div class="border-l-2 border-white/25 pl-2.5 py-0.5 text-xs text-white/90">
                                                                {status_note}
                                                            </div>
                                                        }.into_any()
                                                    }}

                                                    <div class="grid grid-cols-2 gap-3 pt-1">
                                                        <div>
                                                            <div class="inline-flex items-center gap-1.5">
                                                                <span class="text-[11px] text-white/90 font-semibold uppercase tracking-wider">"Fee Rate"</span>
                                                                <DynamicMetricTip
                                                                    tip=Signal::derive(move || fee_rate_tip.clone())
                                                                    label="Fee Rate"
                                                                    href="/faq#what-are-transaction-fees"
                                                                    link_label="Transaction fees in FAQ \u{2192}"
                                                                />
                                                            </div>
                                                            <div class="flex items-center gap-1.5 font-mono text-white font-semibold tabular-nums mt-0.5">
                                                                <span
                                                                    class="w-1.5 h-1.5 rounded-full shrink-0"
                                                                    style=format!("background-color: {band_color}")
                                                                ></span>
                                                                <span class="truncate">{fee_rate_short}</span>
                                                                {overpay_badge.map(|(badge, tip)| view! {
                                                                    <span
                                                                        data-tip=tip
                                                                        class="inline-flex items-center px-1.5 py-0.5 rounded text-[10px] font-bold bg-caution-tint/15 border border-caution-tint/40 text-caution-text shrink-0 leading-none"
                                                                    >
                                                                        {badge}
                                                                    </span>
                                                                })}
                                                            </div>
                                                        </div>
                                                        <div>
                                                            <div class="inline-flex items-center gap-1.5">
                                                                <span class="text-[11px] text-white/90 font-semibold uppercase tracking-wider">"Fee Paid"</span>
                                                                <MetricTip tip=metric_tips::HB_TX_FEE_PAID label="Fee Paid"/>
                                                            </div>
                                                            <div class="font-mono text-white font-semibold tabular-nums mt-0.5 truncate">{fee_paid_text}</div>
                                                        </div>
                                                    </div>
                                                </div>

                                                // Column 2: Vitals & Upward I/O Toggle
                                                <div class="hb-pinned-col px-3 py-2 flex flex-col justify-between gap-2 min-w-0">
                                                    <div class="hb-pinned-vitals-grid grid grid-cols-2 gap-x-3 gap-y-1.5">
                                                        <div>
                                                            <div class="inline-flex items-center gap-1.5">
                                                                <span class="text-[11px] text-white/90 font-semibold uppercase tracking-wider">"Output Value"</span>
                                                                <MetricTip tip=metric_tips::HB_TX_OUTPUT_VALUE label="Output Value"/>
                                                            </div>
                                                            <div class="font-mono text-white font-semibold tabular-nums mt-0.5 truncate">{value_text}</div>
                                                        </div>
                                                        <div>
                                                            <div class="inline-flex items-center gap-1.5">
                                                                <span class="text-[11px] text-white/90 font-semibold uppercase tracking-wider">"Size / Weight"</span>
                                                                <MetricTip tip=metric_tips::HB_TX_SIZE_WEIGHT label="Size and Weight"/>
                                                            </div>
                                                            <div class="font-mono text-white font-semibold tabular-nums mt-0.5 truncate">
                                                                <span>{size_text}</span>
                                                                <span class="text-[11px] text-white/85 font-normal ml-1.5">{weight_text}</span>
                                                            </div>
                                                        </div>
                                                        <div>
                                                            <div class="text-[11px] text-white/90 font-semibold uppercase tracking-wider">{time_label}</div>
                                                            <div
                                                                class="font-mono text-white tabular-nums mt-0.5 truncate"
                                                                data-tip=time_title
                                                            >
                                                                {time_value}
                                                            </div>
                                                        </div>
                                                        <div>
                                                            <div class="inline-flex items-center gap-1.5">
                                                                <div class="inline-flex items-center gap-1 text-[11px] text-white/90 font-semibold uppercase tracking-wider">
                                                                    <span>"Inputs"</span>
                                                                    <svg class="w-3 h-3 text-white/85 shrink-0" fill="none" stroke="currentColor" viewBox="0 0 24 24" stroke-width="2.5" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
                                                                        <path d="M5 12h14m-6-6 6 6-6 6"/>
                                                                    </svg>
                                                                    <span>"Outputs"</span>
                                                                </div>
                                                                <MetricTip tip=metric_tips::HB_TX_INPUTS_OUTPUTS label="Inputs and Outputs"/>
                                                            </div>
                                                            <div class="mt-0.5">
                                                                {match io_counts {
                                                                    Some((tin, tout, true)) => {
                                                                        let tin_txt = crate::routes::observatory::helpers::format_number(tin);
                                                                        let tout_txt = crate::routes::observatory::helpers::format_number(tout);
                                                                        view! {
                                                                            <button
                                                                                type="button"
                                                                                aria-expanded=move || if io_expanded.get() { "true" } else { "false" }
                                                                                data-tip=move || if io_expanded.get() { "Hide inputs and outputs" } else { "Expand inputs and outputs" }
                                                                                class=move || if io_expanded.get() {
                                                                                    "inline-flex items-center gap-1.5 px-2 py-0.5 -ml-1 rounded bg-white/12 border border-white/25 font-mono text-white font-semibold tabular-nums cursor-pointer transition-colors"
                                                                                } else {
                                                                                    "inline-flex items-center gap-1.5 px-2 py-0.5 -ml-1 rounded bg-white/[0.05] hover:bg-white/12 border border-white/15 font-mono text-white/95 hover:text-white font-semibold tabular-nums cursor-pointer transition-colors"
                                                                                }
                                                                                on:click=move |_| set_io_expanded.update(|v| *v = !*v)
                                                                            >
                                                                                <span>{tin_txt}</span>
                                                                                <svg class="w-3 h-3 text-white/80 shrink-0" fill="none" stroke="currentColor" viewBox="0 0 24 24" stroke-width="2.5" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
                                                                                    <path d="M5 12h14m-6-6 6 6-6 6"/>
                                                                                </svg>
                                                                                <span>{tout_txt}</span>
                                                                                <svg
                                                                                    class=move || if io_expanded.get() {
                                                                                        "w-3.5 h-3.5 text-white/90 shrink-0 rotate-90 transition-transform"
                                                                                    } else {
                                                                                        "w-3.5 h-3.5 text-white/85 shrink-0 transition-transform"
                                                                                    }
                                                                                    fill="none"
                                                                                    stroke="currentColor"
                                                                                    viewBox="0 0 24 24"
                                                                                    stroke-width="2.5"
                                                                                    stroke-linecap="round"
                                                                                    stroke-linejoin="round"
                                                                                    aria-hidden="true"
                                                                                >
                                                                                    <path d="m9 6 6 6-6 6"/>
                                                                                </svg>
                                                                            </button>
                                                                        }.into_any()
                                                                    }
                                                                    Some((tin, tout, false)) => view! {
                                                                        <span class="inline-flex items-center gap-1.5 font-mono text-white/90 font-semibold tabular-nums">
                                                                            <span>{crate::routes::observatory::helpers::format_number(tin)}</span>
                                                                            <svg class="w-3 h-3 text-white/80 shrink-0" fill="none" stroke="currentColor" viewBox="0 0 24 24" stroke-width="2.5" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
                                                                                <path d="M5 12h14m-6-6 6 6-6 6"/>
                                                                            </svg>
                                                                            <span>{crate::routes::observatory::helpers::format_number(tout)}</span>
                                                                        </span>
                                                                    }.into_any(),
                                                                    None if matches!(deep_error_for_io, Some(DeepDetailError::Retrying)) => view! {
                                                                        <span class="text-[11px] text-caution-text animate-pulse">"Node busy..."</span>
                                                                    }.into_any(),
                                                                    None if deep_loading => view! {
                                                                        <span class="text-[11px] text-white/45 animate-pulse">"Loading..."</span>
                                                                    }.into_any(),
                                                                    None if matches!(deep_error_for_io, Some(DeepDetailError::NodeBusy)) => view! {
                                                                        <span class="text-[11px] text-caution-text">"Node busy"</span>
                                                                    }.into_any(),
                                                                    None => view! {
                                                                        <span class="text-white/50">"--"</span>
                                                                    }.into_any(),
                                                                }}
                                                            </div>
                                                        </div>
                                                    </div>
                                                </div>

                                                // Column 3: Contextual Details (Package / RBF / OP_RETURN / Quick Flow Preview)
                                                <div class="hb-pinned-col px-3 py-2 space-y-1.5 min-w-0">
                                                    // 3a. Mempool Package & Lineage (unconfirmed only)
                                                    {is_unconfirmed.then(|| deep_for_col3.as_ref().and_then(|d| d.lineage.clone())).flatten().map(|lin| {
                                                        let parents_list = lin.parents.clone();
                                                        let children_list = lin.children.clone();
                                                        let cpfp_boosted = lin.cpfp_boosted;
                                                        let paying_for_parent = lin.paying_for_parent;
                                                        let has_deep_tree = lin.ancestors.len() > parents_list.len()
                                                            || lin.descendants.len() > children_list.len();
                                                        let eff_rate_str = if lin.effective_fee_rate < 1.0 {
                                                            format!("{:.2} sat/vB", lin.effective_fee_rate)
                                                        } else {
                                                            format!("{:.1} sat/vB", lin.effective_fee_rate)
                                                        };
                                                        let shape_cls = crate::routes::observatory::package_inspector::shape_badge_classes(lin.shape);
                                                        let shape_text = if lin.shape_label.is_empty() {
                                                            lin.shape.badge_label().to_string()
                                                        } else {
                                                            lin.shape_label.clone()
                                                        };
                                                        let shape_tip = lin.shape_detail.clone();
                                                        let near_limit = lin.near_core_limit();
                                                        let peak_count = lin.ancestor_count.max(lin.descendant_count);
                                                        view! {
                                                            <div class="space-y-2 text-[11px] sm:text-xs">
                                                                <div class="flex flex-wrap items-center justify-between gap-2">
                                                                    <div class="inline-flex flex-wrap items-center gap-1.5 min-w-0">
                                                                        <span class="text-white/90 font-semibold uppercase tracking-wider text-[11px]">"Package"</span>
                                                                        <span
                                                                            data-tip=shape_tip
                                                                            tabindex="0"
                                                                            class=format!("px-1.5 py-0.5 rounded border text-[11px] font-medium {}", shape_cls)
                                                                        >
                                                                            {shape_text}
                                                                        </span>
                                                                        <MetricTip tip=metric_tips::HB_TX_PACKAGE label="Mempool Package"/>
                                                                    </div>
                                                                    <button
                                                                        type="button"
                                                                        class="inline-flex items-center gap-1 px-2.5 py-0.5 rounded-md bg-[#f7931a]/15 hover:bg-[#f7931a]/28 border border-[#f7931a]/45 text-[11px] sm:text-xs font-semibold text-[#f4a949] hover:text-white cursor-pointer transition-colors shrink-0"
                                                                        data-tip="Open interactive Package Tree DAG, hop table, and JSON/CSV/DOT export"
                                                                        on:click=move |_| {
                                                                            if let Some(p) = pinned_tx.get_untracked() {
                                                                                if let Some(lin) = p.deep.and_then(|d| d.lineage) {
                                                                                    pkg_modal.open_with(p.txid, lin);
                                                                                }
                                                                            }
                                                                        }
                                                                    >
                                                                        <span>"Inspect Tree"</span>
                                                                        <svg class="w-3 h-3 shrink-0" fill="none" stroke="currentColor" viewBox="0 0 24 24" stroke-width="2.5" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
                                                                            <path d="M5 12h14m-6-6 6 6-6 6"/>
                                                                        </svg>
                                                                    </button>
                                                                </div>

                                                                <div class="flex flex-wrap items-center justify-between gap-2 text-xs text-white/90">
                                                                    <span class="inline-flex flex-wrap items-center gap-1.5">
                                                                        <span
                                                                            tabindex="0"
                                                                            data-tip="Fee rate miners see for this transaction after accounting for unconfirmed parents and any higher-fee child boosting it (CPFP)."
                                                                            data-tip-href="/faq#stuck-transaction-rbf-cpfp"
                                                                            data-tip-link="RBF & CPFP in FAQ \u{2192}"
                                                                        >
                                                                            "Eff. "<strong class="font-mono text-white tabular-nums">{eff_rate_str}</strong>
                                                                        </span>
                                                                        {cpfp_boosted.then(|| view! {
                                                                            <span
                                                                                tabindex="0"
                                                                                data-tip="Child-Pays-For-Parent: a higher-fee descendant is lifting this transaction's effective fee rate."
                                                                                data-tip-href="/faq#stuck-transaction-rbf-cpfp"
                                                                                data-tip-link="RBF & CPFP in FAQ \u{2192}"
                                                                                class="text-safe-text font-semibold"
                                                                            >
                                                                                "\u{b7} CPFP boost"
                                                                            </span>
                                                                        })}
                                                                        {(!cpfp_boosted && paying_for_parent).then(|| view! {
                                                                            <span
                                                                                tabindex="0"
                                                                                data-tip="This transaction spends a lower-fee unconfirmed parent, pulling its combined ancestor fee rate down."
                                                                                data-tip-href="/faq#stuck-transaction-rbf-cpfp"
                                                                                data-tip-link="RBF & CPFP in FAQ \u{2192}"
                                                                                class="text-caution-text font-semibold"
                                                                            >
                                                                                "\u{b7} Paying for parent"
                                                                            </span>
                                                                        })}
                                                                        {near_limit.then(|| view! {
                                                                            <span
                                                                                tabindex="0"
                                                                                class="font-mono text-[11px] text-caution-text tabular-nums"
                                                                                data-tip="Bitcoin Core's default mempool relay limit is 25 transactions or 101 kvB per ancestor/descendant package."
                                                                                data-tip-href="/faq#package-relay-truc-p2a"
                                                                                data-tip-link="Packages & TRUC in FAQ \u{2192}"
                                                                            >
                                                                                {format!("\u{b7} {peak_count}/25 limit")}
                                                                            </span>
                                                                        })}
                                                                    </span>
                                                                    // Unified subtle segmented canvas-overlay controls
                                                                    <div class="inline-flex items-center rounded-md bg-white/[0.04] border border-white/12 p-0.5 shrink-0">
                                                                        <button
                                                                            type="button"
                                                                            aria-pressed=move || if lineage_focus.get() { "true" } else { "false" }
                                                                            class=move || {
                                                                                if lineage_focus.get() {
                                                                                    "inline-flex items-center gap-1 px-2 py-0.5 rounded-[4px] bg-white/15 text-[11px] font-semibold text-white cursor-pointer transition-colors"
                                                                                } else {
                                                                                    "inline-flex items-center gap-1 px-2 py-0.5 rounded-[4px] text-[11px] font-medium text-white/70 hover:text-white hover:bg-white/[0.08] cursor-pointer transition-colors"
                                                                                }
                                                                            }
                                                                            data-tip="Elevate and fan out this chain above the mempool skyline"
                                                                            on:click=move |_| {
                                                                                let next = !lineage_focus.get_untracked();
                                                                                if next {
                                                                                    if hb_v2_focus_lineage_chain() {
                                                                                        set_lineage_focus.set(true);
                                                                                    }
                                                                                } else {
                                                                                    set_lineage_focus.set(false);
                                                                                }
                                                                            }
                                                                        >
                                                                            <svg class="w-3 h-3 shrink-0" fill="none" stroke="currentColor" viewBox="0 0 24 24" stroke-width="2.25" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
                                                                                <circle cx="12" cy="12" r="3"/>
                                                                                <path d="M12 2v3m0 14v3M2 12h3m14 0h3"/>
                                                                            </svg>
                                                                            <span>"Focus"</span>
                                                                        </button>
                                                                        {has_deep_tree.then(|| view! {
                                                                            <span class="w-px h-3 bg-white/12 mx-0.5" aria-hidden="true"></span>
                                                                            <button
                                                                                type="button"
                                                                                aria-pressed=move || if lineage_direct_only.get() { "true" } else { "false" }
                                                                                on:click=move |_| set_lineage_direct_only.update(|v| *v = !*v)
                                                                                class=move || {
                                                                                    if lineage_direct_only.get() {
                                                                                        "px-2 py-0.5 rounded-[4px] bg-white/15 text-[11px] font-semibold text-white cursor-pointer transition-colors"
                                                                                    } else {
                                                                                        "px-2 py-0.5 rounded-[4px] text-[11px] font-medium text-white/70 hover:text-white hover:bg-white/[0.08] cursor-pointer transition-colors"
                                                                                    }
                                                                                }
                                                                                data-tip="Switch between full ancestor/descendant tree and direct parents/children only"
                                                                            >
                                                                                {move || if lineage_direct_only.get() { "Direct" } else { "Full tree" }}
                                                                            </button>
                                                                        })}
                                                                    </div>
                                                                </div>

                                                                {(!parents_list.is_empty() || !children_list.is_empty()).then(|| view! {
                                                                    <div class="hb-pinned-sublist flex flex-wrap gap-1.5 max-h-14 overflow-y-auto pt-0.5">
                                                                        {parents_list.into_iter().map(|ptx| {
                                                                            let short = short_io_label(&ptx);
                                                                            let target = ptx.clone();
                                                                            view! {
                                                                                <button
                                                                                    type="button"
                                                                                    data-tip=format!("Pin parent transaction\n\n{ptx}")
                                                                                    class="inline-flex items-center gap-1 px-2 py-0.5 rounded bg-info-tint/12 hover:bg-info-tint/24 border border-info-tint/35 font-mono text-[11px] text-info-text hover:text-white cursor-pointer transition-colors"
                                                                                    on:click=move |_| {
                                                                                        #[cfg(feature = "hydrate")]
                                                                                        {
                                                                                            set_expecting_lineage_txid.set(Some(target.clone()));
                                                                                            if let Some(c) = hb_client.try_with_value(|v| v.clone()).flatten() {
                                                                                                if lineage_focus.get_untracked() {
                                                                                                    c.select_tx_from_canvas(&target);
                                                                                                } else {
                                                                                                    c.search(&target);
                                                                                                }
                                                                                            }
                                                                                        }
                                                                                        #[cfg(not(feature = "hydrate"))]
                                                                                        let _ = &target;
                                                                                    }
                                                                                >
                                                                                    <svg class="w-3 h-3 text-info-text shrink-0" fill="none" stroke="currentColor" viewBox="0 0 24 24" stroke-width="2.5" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
                                                                                        <path d="M12 19V5m-6 6 6-6 6 6"/>
                                                                                    </svg>
                                                                                    <span>{short}</span>
                                                                                </button>
                                                                            }
                                                                        }).collect_view()}
                                                                        {children_list.into_iter().map(|ctx| {
                                                                            let short = short_io_label(&ctx);
                                                                            let target = ctx.clone();
                                                                            view! {
                                                                                <button
                                                                                    type="button"
                                                                                    data-tip=format!("Pin child transaction\n\n{ctx}")
                                                                                    class="inline-flex items-center gap-1 px-2 py-0.5 rounded bg-safe-tint/12 hover:bg-safe-tint/24 border border-safe-tint/35 font-mono text-[11px] text-safe-text hover:text-white cursor-pointer transition-colors"
                                                                                    on:click=move |_| {
                                                                                        #[cfg(feature = "hydrate")]
                                                                                        {
                                                                                            set_expecting_lineage_txid.set(Some(target.clone()));
                                                                                            if let Some(c) = hb_client.try_with_value(|v| v.clone()).flatten() {
                                                                                                if lineage_focus.get_untracked() {
                                                                                                    c.select_tx_from_canvas(&target);
                                                                                                } else {
                                                                                                    c.search(&target);
                                                                                                }
                                                                                            }
                                                                                        }
                                                                                        #[cfg(not(feature = "hydrate"))]
                                                                                        let _ = &target;
                                                                                    }
                                                                                >
                                                                                    <svg class="w-3 h-3 text-safe-text shrink-0" fill="none" stroke="currentColor" viewBox="0 0 24 24" stroke-width="2.5" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
                                                                                        <path d="M12 5v14m-6-6 6 6 6-6"/>
                                                                                    </svg>
                                                                                    <span>{short}</span>
                                                                                </button>
                                                                            }
                                                                        }).collect_view()}
                                                                    </div>
                                                                })}
                                                            </div>
                                                        }
                                                    })}

                                                    // 3b. RBF Replacement Timeline
                                                    {deep_for_col3.as_ref().and_then(|d| d.rbf.clone()).filter(|r| r.timeline.len() > 1).map(|rbf| {
                                                        let total_hops = rbf.timeline.len();
                                                        let bump_badge = rbf
                                                            .timeline
                                                            .first()
                                                            .and_then(|h| h.fee_rate_sat_per_vb())
                                                            .zip(rbf.timeline.last().and_then(|h| h.fee_rate_sat_per_vb()))
                                                            .filter(|(first_r, _)| *first_r > 0.0)
                                                            .map(|(first_r, last_r)| {
                                                                let pct = ((last_r - first_r) / first_r * 100.0).round() as i64;
                                                                if pct >= 0 {
                                                                    format!("+{pct}% fee")
                                                                } else {
                                                                    format!("{pct}% fee")
                                                                }
                                                            });
                                                        let final_status_for_rows = rbf.final_status.clone();
                                                        let final_height_for_rows = rbf.final_block_height;
                                                        let viewing_id = current_txid_for_rbf.clone();
                                                        let hops = rbf.timeline.clone();
                                                        let top_div = if has_lineage { "pt-2 border-t border-white/[0.07] space-y-1.5" } else { "space-y-1.5" };
                                                        view! {
                                                            <div class=top_div>
                                                                <div class="flex items-center justify-between gap-2 text-[10px]">
                                                                    <span class="text-[#f7931a] uppercase tracking-wider font-semibold">
                                                                        {format!("RBF ({total_hops} versions)")}
                                                                    </span>
                                                                    {bump_badge.map(|b| view! {
                                                                        <span class="font-mono text-[#f4a949] font-semibold tabular-nums">{b}</span>
                                                                    })}
                                                                </div>
                                                                <div class="hb-pinned-sublist space-y-1 max-h-14 overflow-y-auto">
                                                                    {hops.into_iter().enumerate().map(|(idx, hop)| {
                                                                        let is_viewing = hop.txid.eq_ignore_ascii_case(&viewing_id);
                                                                        let is_last = idx + 1 == total_hops;
                                                                        let short = format!(
                                                                            "{}\u{2026}{}",
                                                                            hop.txid.get(..6).unwrap_or(&hop.txid),
                                                                            hop.txid.get(hop.txid.len().saturating_sub(4)..).unwrap_or(""),
                                                                        );
                                                                        let rate_label = match hop.fee_rate_sat_per_vb() {
                                                                            Some(r) if r < 1.0 => format!("{r:.2} sat/vB"),
                                                                            Some(r) => format!("{r:.1} sat/vB"),
                                                                            None => "--".to_string(),
                                                                        };
                                                                        let status_chip = if !is_last {
                                                                            "Replaced".to_string()
                                                                        } else if final_status_for_rows == "confirmed" {
                                                                            match final_height_for_rows {
                                                                                Some(h) if h > 0 => format!("#{}", crate::routes::observatory::helpers::format_number(h)),
                                                                                _ => "Confirmed".to_string(),
                                                                            }
                                                                        } else if final_status_for_rows == "unconfirmed" {
                                                                            "Active".to_string()
                                                                        } else {
                                                                            "Latest".to_string()
                                                                        };
                                                                        let hop_txid = hop.txid.clone();
                                                                        let row_cls = if is_viewing {
                                                                            "w-full flex items-center justify-between gap-2 px-2 py-0.5 xl:py-1 rounded bg-[#f7931a]/15 border border-[#f7931a]/40 text-[10px] xl:text-[11px] text-white text-left"
                                                                        } else {
                                                                            "w-full flex items-center justify-between gap-2 px-2 py-0.5 xl:py-1 rounded bg-white/[0.03] hover:bg-white/[0.08] border border-white/[0.08] text-[10px] xl:text-[11px] text-white/80 hover:text-white cursor-pointer transition-colors text-left"
                                                                        };
                                                                        let chip_cls = if !is_last {
                                                                            "text-[9px] text-white/45"
                                                                        } else if final_status_for_rows == "confirmed" || final_status_for_rows == "unconfirmed" {
                                                                            "text-[9px] text-safe-text font-semibold"
                                                                        } else {
                                                                            "text-[9px] text-[#f7931a]"
                                                                        };
                                                                        view! {
                                                                            <button
                                                                                type="button"
                                                                                class=row_cls
                                                                                data-tip=format!("Pin RBF v{}\n\n{}", idx + 1, hop_txid)
                                                                                on:click=move |_| {
                                                                                    if is_viewing {
                                                                                        return;
                                                                                    }
                                                                                    #[cfg(feature = "hydrate")]
                                                                                    {
                                                                                        let client = hb_client.try_with_value(|c| c.clone()).flatten();
                                                                                        if let Some(c) = client {
                                                                                            c.search(&format!("tx:{hop_txid}"));
                                                                                        }
                                                                                    }
                                                                                    #[cfg(not(feature = "hydrate"))]
                                                                                    let _ = &hop_txid;
                                                                                }
                                                                            >
                                                                                <span class="inline-flex items-center gap-1.5 font-mono min-w-0">
                                                                                    <span class="text-[#f7931a] font-bold">{format!("v{}", idx + 1)}</span>
                                                                                    <span class="truncate">{short}</span>
                                                                                </span>
                                                                                <span class="inline-flex items-center gap-1.5 shrink-0">
                                                                                    <span class="font-mono text-white/90 font-semibold tabular-nums">{rate_label}</span>
                                                                                    <span class=chip_cls>{status_chip}</span>
                                                                                </span>
                                                                            </button>
                                                                        }
                                                                    }).collect_view()}
                                                                </div>
                                                            </div>
                                                        }
                                                    })}

                                                    // 3c. OP_RETURN message
                                                    {op_return.map(|msg| {
                                                        let top_div = if has_lineage || has_rbf { "pt-2 border-t border-white/[0.07] space-y-1" } else { "space-y-1" };
                                                        view! {
                                                            <div class=top_div>
                                                                <div class="text-[10px] text-caution-text uppercase tracking-wider font-semibold">"OP_RETURN"</div>
                                                                <p class="hb-pinned-opret font-mono text-[11px] text-white/85 break-words line-clamp-2 whitespace-pre-wrap">{msg}</p>
                                                            </div>
                                                        }
                                                    })}

                                                    // 3d. Transient node-stall / retry cue (shown whenever deep fetch stalled,
                                                    // even if OP_RETURN is already visible above)
                                                    {(deep_for_col3.is_none() && deep_error_for_col3.is_some()).then(|| {
                                                        let err_kind = deep_error_for_col3.clone().unwrap();
                                                        let (cue_text, btn_label, is_retrying) = match err_kind {
                                                            DeepDetailError::Retrying => (
                                                                "Node busy \u{b7} retrying automatically...",
                                                                "Retry now",
                                                                true,
                                                            ),
                                                            DeepDetailError::NodeBusy => (
                                                                "Node busy while syncing a block.",
                                                                "Retry",
                                                                false,
                                                            ),
                                                            DeepDetailError::Unavailable => (
                                                                "Details temporarily unavailable.",
                                                                "Retry",
                                                                false,
                                                            ),
                                                        };
                                                        let top_div = if has_op_return {
                                                            "pt-2 border-t border-white/[0.06] flex flex-wrap items-center justify-between gap-2"
                                                        } else {
                                                            "flex flex-wrap items-center justify-between gap-2"
                                                        };
                                                        let cue_cls = if is_retrying {
                                                            "text-[11px] text-caution-text animate-pulse"
                                                        } else {
                                                            "text-[11px] text-caution-text"
                                                        };
                                                        view! {
                                                            <div class=top_div>
                                                                <span class=cue_cls>{cue_text}</span>
                                                                <button
                                                                    type="button"
                                                                    class="inline-flex items-center gap-1 px-2 py-0.5 rounded bg-caution-tint/10 hover:bg-caution-tint/20 border border-caution-tint/25 text-[10px] font-semibold text-caution-text hover:text-white cursor-pointer transition-colors shrink-0"
                                                                    on:click=move |_| {
                                                                        #[cfg(feature = "hydrate")]
                                                                        {
                                                                            if let Some(c) = hb_client.try_with_value(|v| v.clone()).flatten() {
                                                                                c.retry_pinned_deep_details();
                                                                            }
                                                                        }
                                                                    }
                                                                >
                                                                    {btn_label}
                                                                </button>
                                                            </div>
                                                        }
                                                    })}

                                                    // 3e. Standalone transaction fallback: compact output preview or loading skeleton
                                                    {(!has_context_section && !(deep_for_col3.is_none() && deep_error_for_col3.is_some())).then(|| {
                                                        if let Some(d) = deep_for_col3.as_ref() {
                                                            let preview_outs: Vec<_> = d.output_items.iter().take(4).cloned().collect();
                                                            let total_out = d.outputs.unwrap_or(d.output_items.len() as u64);
                                                            let more_io = total_out > 2 || !d.input_items.is_empty();
                                                            if !preview_outs.is_empty() {
                                                                view! {
                                                                    <div class="space-y-1.5 xl:space-y-2">
                                                                        <div class="flex items-center justify-between gap-2 text-[11px]">
                                                                            <span class="text-white/90 font-semibold uppercase tracking-wider">"Top Outputs"</span>
                                                                            {more_io.then(|| view! {
                                                                                <button
                                                                                    type="button"
                                                                                    class="inline-flex items-center gap-1 text-white/90 hover:text-white font-medium cursor-pointer transition-colors"
                                                                                    on:click=move |_| set_io_expanded.update(|v| *v = !*v)
                                                                                >
                                                                                    <span>{move || if io_expanded.get() { "Hide I/O" } else { "All I/O" }}</span>
                                                                                    <svg
                                                                                        class=move || if io_expanded.get() {
                                                                                            "w-3 h-3 shrink-0 rotate-180 transition-transform"
                                                                                        } else {
                                                                                            "w-3 h-3 shrink-0 transition-transform"
                                                                                        }
                                                                                        fill="none"
                                                                                        stroke="currentColor"
                                                                                        viewBox="0 0 24 24"
                                                                                        stroke-width="2.5"
                                                                                        stroke-linecap="round"
                                                                                        stroke-linejoin="round"
                                                                                        aria-hidden="true"
                                                                                    >
                                                                                        <path d="m6 9 6 6 6-6"/>
                                                                                    </svg>
                                                                                </button>
                                                                            })}
                                                                        </div>
                                                                        <div class="space-y-1 xl:space-y-1.5 font-mono text-[11px] xl:text-xs">
                                                                            {preview_outs.into_iter().enumerate().map(|(idx, entry)| {
                                                                                let st_badge = entry.script_type.clone();
                                                                                let short_lbl = short_io_label(&entry.label);
                                                                                let amt = entry
                                                                                    .value
                                                                                    .map(|s| format!("{:.8} BTC", s as f64 / 1e8))
                                                                                    .unwrap_or_else(|| "--".to_string());
                                                                                let row_cls = if idx >= 2 {
                                                                                    "hb-pinned-extra-out hidden items-center justify-between gap-2"
                                                                                } else {
                                                                                    "flex items-center justify-between gap-2"
                                                                                };
                                                                                view! {
                                                                                    <div class=row_cls>
                                                                                        <span class="inline-flex items-center gap-1.5 min-w-0">
                                                                                            {st_badge.map(|st| view! {
                                                                                                <span class="px-1.5 py-[1px] rounded bg-white/[0.10] border border-white/20 text-[10px] text-white/95 shrink-0">{st}</span>
                                                                                            })}
                                                                                            <span class="text-white/90 truncate">{short_lbl}</span>
                                                                                        </span>
                                                                                        <span class="text-white font-medium tabular-nums shrink-0">{amt}</span>
                                                                                    </div>
                                                                                }
                                                                            }).collect_view()}
                                                                        </div>
                                                                    </div>
                                                                }.into_any()
                                                            } else {
                                                                view! {
                                                                    <div class="text-xs text-white/85 leading-relaxed">
                                                                        "Standalone transaction \u{b7} no unconfirmed package or RBF history."
                                                                    </div>
                                                                }.into_any()
                                                            }
                                                        } else if deep_loading {
                                                            let show_lineage_skeleton = is_unconfirmed
                                                                && expecting_lineage_txid
                                                                    .get_untracked()
                                                                    .as_deref()
                                                                    == Some(tx.txid.as_str());
                                                            view! {
                                                                <div class="space-y-1.5 animate-pulse">
                                                                    {show_lineage_skeleton.then(|| view! {
                                                                        <div class="space-y-1.5">
                                                                            <div class="h-3 w-32 rounded bg-white/10"></div>
                                                                            <div class="h-4 w-48 rounded bg-white/[0.06]"></div>
                                                                        </div>
                                                                    })}
                                                                    <div class="text-[11px] text-white/85">
                                                                        "Loading package, scripts & I/O..."
                                                                    </div>
                                                                </div>
                                                            }.into_any()
                                                        } else {
                                                            view! {
                                                                <div class="text-xs text-white/85 leading-relaxed">
                                                                    "No longer in my mempool."
                                                                </div>
                                                            }.into_any()
                                                        }
                                                    })}
                                                </div>
                                            </div>

                                            // Upward-expanding side-by-side Inputs & Outputs Drawer
                                            {deep_for_io.and_then(|d| {
                                                let total_in = d.inputs.unwrap_or(d.input_items.len() as u64);
                                                let total_out = d.outputs.unwrap_or(d.output_items.len() as u64);
                                                let has_io_items = !d.input_items.is_empty() || !d.output_items.is_empty();
                                                if !has_io_items {
                                                    return None;
                                                }
                                                let in_items = d.input_items.clone();
                                                let out_items = d.output_items.clone();
                                                let extra_in = total_in.saturating_sub(in_items.len() as u64);
                                                let extra_out = total_out.saturating_sub(out_items.len() as u64);
                                                Some(view! {
                                                    <div
                                                        class=move || if io_expanded.get() {
                                                            "hb-pinned-io-scroll bd-modal-scroll border-t border-white/[0.08] bg-[#040c16]/85 px-3 py-2 max-h-36 overflow-y-auto overscroll-contain"
                                                        } else {
                                                            "hidden"
                                                        }
                                                    >
                                                        <div class="grid grid-cols-1 sm:grid-cols-2 gap-4 text-[11px] sm:text-xs">
                                                            // Inputs column
                                                            <div class="space-y-1 min-w-0">
                                                                <div class="text-[11px] text-white/90 font-semibold uppercase tracking-wider pb-0.5">
                                                                    {format!("Inputs ({})", crate::routes::observatory::helpers::format_number(total_in))}
                                                                </div>
                                                                {in_items.iter().enumerate().map(|(idx, entry)| {
                                                                    let st_badge = entry.script_type.clone();
                                                                    let show_label = st_badge.as_deref() != Some(entry.label.as_str());
                                                                    let short_lbl = short_io_label(&entry.label);
                                                                    let amt = entry
                                                                        .value
                                                                        .map(|s| format!("{:.8} BTC", s as f64 / 1e8))
                                                                        .unwrap_or_else(|| "--".to_string());
                                                                    let row_key = format!("in:{idx}");
                                                                    let copy_val = entry.copy.clone();
                                                                    let full_lbl = copy_val.clone().unwrap_or_else(|| entry.label.clone());
                                                                    view! {
                                                                        <div class="flex items-center justify-between gap-2 py-0.5 border-b border-white/[0.05] last:border-b-0 font-mono">
                                                                            <div class="flex items-center gap-1.5 min-w-0">
                                                                                {st_badge.map(|st| view! {
                                                                                    <span class="px-1.5 py-[1px] rounded bg-white/[0.08] border border-white/20 text-[10px] font-medium text-white/90 tracking-tight shrink-0">{st}</span>
                                                                                })}
                                                                                {if let Some(copy_str) = copy_val {
                                                                                    let row_key_click = row_key.clone();
                                                                                    let row_key_view = row_key.clone();
                                                                                    let tip = format!("Click to copy: {full_lbl}");
                                                                                    view! {
                                                                                        <button
                                                                                            type="button"
                                                                                            data-tip=tip
                                                                                            class="group inline-flex items-center gap-1.5 text-left text-white/80 hover:text-white truncate min-w-0 cursor-pointer transition-colors"
                                                                                            on:click=move |_| {
                                                                                                #[cfg(feature = "hydrate")]
                                                                                                {
                                                                                                    if crate::routes::observatory::helpers::copy_to_clipboard(&copy_str) {
                                                                                                        let k = row_key_click.clone();
                                                                                                        set_copied_io.set(Some(k.clone()));
                                                                                                        set_timeout(
                                                                                                            move || {
                                                                                                                let _ = set_copied_io.try_update(|cur| {
                                                                                                                    if cur.as_deref() == Some(k.as_str()) {
                                                                                                                        *cur = None;
                                                                                                                    }
                                                                                                                });
                                                                                                            },
                                                                                                            std::time::Duration::from_millis(1500),
                                                                                                        );
                                                                                                    }
                                                                                                }
                                                                                                #[cfg(not(feature = "hydrate"))]
                                                                                                {
                                                                                                    let _ = (&copy_str, &row_key_click);
                                                                                                }
                                                                                            }
                                                                                        >
                                                                                            <span class="truncate">{short_lbl}</span>
                                                                                            {move || {
                                                                                                if copied_io.get().as_deref() == Some(row_key_view.as_str()) {
                                                                                                    view! {
                                                                                                        <span class="font-sans text-[9px] font-semibold text-safe-text shrink-0">"Copied"</span>
                                                                                                    }.into_any()
                                                                                                } else {
                                                                                                    view! {
                                                                                                        <svg class="w-3.5 h-3.5 shrink-0 text-white/80 group-hover:text-white transition-colors" fill="none" stroke="currentColor" viewBox="0 0 24 24" stroke-width="2.25" stroke-linecap="round" stroke-linejoin="round">
                                                                                                            <rect x="9" y="9" width="13" height="13" rx="2" ry="2"/>
                                                                                                            <path d="M5 15H4a2 2 0 0 1-2-2V4a2 2 0 0 1 2-2h9a2 2 0 0 1 2 2v1"/>
                                                                                                        </svg>
                                                                                                    }.into_any()
                                                                                                }
                                                                                            }}
                                                                                        </button>
                                                                                    }.into_any()
                                                                                } else if show_label {
                                                                                    view! {
                                                                                        <span class="text-white/90 truncate min-w-0" title=full_lbl>{short_lbl}</span>
                                                                                    }.into_any()
                                                                                } else {
                                                                                    view! { <span></span> }.into_any()
                                                                                }}
                                                                            </div>
                                                                            <span class="text-white/90 font-medium tabular-nums shrink-0">{amt}</span>
                                                                        </div>
                                                                    }
                                                                }).collect_view()}
                                                                {(extra_in > 0).then(|| {
                                                                    let tid = txid_full.clone();
                                                                    view! {
                                                                        <button
                                                                            type="button"
                                                                            class="text-[10px] text-[#f7931a] hover:text-[#f4a949] pt-0.5 cursor-pointer text-left transition-colors"
                                                                            on:click=move |_| crate::routes::observatory::components::show_tx_detail(&tid)
                                                                        >
                                                                            {format!("+ {} more inputs (Inspect \u{2192})", crate::routes::observatory::helpers::format_number(extra_in))}
                                                                        </button>
                                                                    }
                                                                })}
                                                            </div>

                                                            // Outputs column
                                                            <div class="space-y-1 min-w-0">
                                                                <div class="text-[11px] text-white/90 font-semibold uppercase tracking-wider pb-0.5">
                                                                    {format!("Outputs ({})", crate::routes::observatory::helpers::format_number(total_out))}
                                                                </div>
                                                                {out_items.iter().enumerate().map(|(idx, entry)| {
                                                                    let st_badge = entry.script_type.clone();
                                                                    let show_label = st_badge.as_deref() != Some(entry.label.as_str());
                                                                    let short_lbl = short_io_label(&entry.label);
                                                                    let amt = entry
                                                                        .value
                                                                        .map(|s| format!("{:.8} BTC", s as f64 / 1e8))
                                                                        .unwrap_or_else(|| "--".to_string());
                                                                    let row_key = format!("out:{idx}");
                                                                    let copy_val = entry.copy.clone();
                                                                    let full_lbl = copy_val.clone().unwrap_or_else(|| entry.label.clone());
                                                                    view! {
                                                                        <div class="flex items-center justify-between gap-2 py-0.5 border-b border-white/[0.05] last:border-b-0 font-mono">
                                                                            <div class="flex items-center gap-1.5 min-w-0">
                                                                                {st_badge.map(|st| view! {
                                                                                    <span class="px-1.5 py-[1px] rounded bg-white/[0.08] border border-white/20 text-[10px] font-medium text-white/90 tracking-tight shrink-0">{st}</span>
                                                                                })}
                                                                                {if let Some(copy_str) = copy_val {
                                                                                    let row_key_click = row_key.clone();
                                                                                    let row_key_view = row_key.clone();
                                                                                    let tip = format!("Click to copy: {full_lbl}");
                                                                                    view! {
                                                                                        <button
                                                                                            type="button"
                                                                                            data-tip=tip
                                                                                            class="group inline-flex items-center gap-1.5 text-left text-white/80 hover:text-white truncate min-w-0 cursor-pointer transition-colors"
                                                                                            on:click=move |_| {
                                                                                                #[cfg(feature = "hydrate")]
                                                                                                {
                                                                                                    if crate::routes::observatory::helpers::copy_to_clipboard(&copy_str) {
                                                                                                        let k = row_key_click.clone();
                                                                                                        set_copied_io.set(Some(k.clone()));
                                                                                                        set_timeout(
                                                                                                            move || {
                                                                                                                let _ = set_copied_io.try_update(|cur| {
                                                                                                                    if cur.as_deref() == Some(k.as_str()) {
                                                                                                                        *cur = None;
                                                                                                                    }
                                                                                                                });
                                                                                                            },
                                                                                                            std::time::Duration::from_millis(1500),
                                                                                                        );
                                                                                                    }
                                                                                                }
                                                                                                #[cfg(not(feature = "hydrate"))]
                                                                                                {
                                                                                                    let _ = (&copy_str, &row_key_click);
                                                                                                }
                                                                                            }
                                                                                        >
                                                                                            <span class="truncate">{short_lbl}</span>
                                                                                            {move || {
                                                                                                if copied_io.get().as_deref() == Some(row_key_view.as_str()) {
                                                                                                    view! {
                                                                                                        <span class="font-sans text-[9px] font-semibold text-safe-text shrink-0">"Copied"</span>
                                                                                                    }.into_any()
                                                                                                } else {
                                                                                                    view! {
                                                                                                        <svg class="w-3.5 h-3.5 shrink-0 text-white/80 group-hover:text-white transition-colors" fill="none" stroke="currentColor" viewBox="0 0 24 24" stroke-width="2.25" stroke-linecap="round" stroke-linejoin="round">
                                                                                                            <rect x="9" y="9" width="13" height="13" rx="2" ry="2"/>
                                                                                                            <path d="M5 15H4a2 2 0 0 1-2-2V4a2 2 0 0 1 2-2h9a2 2 0 0 1 2 2v1"/>
                                                                                                        </svg>
                                                                                                    }.into_any()
                                                                                                }
                                                                                            }}
                                                                                        </button>
                                                                                    }.into_any()
                                                                                } else if show_label {
                                                                                    view! {
                                                                                        <span class="text-white/90 truncate min-w-0" title=full_lbl>{short_lbl}</span>
                                                                                    }.into_any()
                                                                                } else {
                                                                                    view! { <span></span> }.into_any()
                                                                                }}
                                                                            </div>
                                                                            <span class="text-white/90 font-medium tabular-nums shrink-0">{amt}</span>
                                                                        </div>
                                                                    }
                                                                }).collect_view()}
                                                                {(extra_out > 0).then(|| {
                                                                    let tid = txid_full.clone();
                                                                    view! {
                                                                        <button
                                                                            type="button"
                                                                            class="text-[10px] text-[#f7931a] hover:text-[#f4a949] pt-0.5 cursor-pointer text-left transition-colors"
                                                                            on:click=move |_| crate::routes::observatory::components::show_tx_detail(&tid)
                                                                        >
                                                                            {format!("+ {} more outputs (Inspect \u{2192})", crate::routes::observatory::helpers::format_number(extra_out))}
                                                                        </button>
                                                                    }
                                                                })}
                                                            </div>
                                                        </div>
                                                    </div>
                                                })
                                            })}
                                        </div>
                                    </div>
                                }.into_any()
                            }
                        }
                    </Show>
    }
}

/// Format a [`crate::stats::heartbeat_sync::QueuePosition`] into `(primary, detail, color)`
/// for the Pinned TX Panel. Pure Rust so both SSR and WASM agree and unit tests cover it.
pub(super) fn format_queue_position(
    q: crate::stats::heartbeat_sync::QueuePosition,
) -> (String, String, &'static str) {
    let base_detail = if q.txs_ahead == 0 || q.vbytes_ahead == 0 {
        "Top of mempool \u{00b7} no higher-fee txs ahead".to_string()
    } else {
        let vmb_str = if q.vbytes_ahead < 10_000 {
            "<0.01 vMB".to_string()
        } else {
            format!("{:.2} vMB", q.vbytes_ahead as f64 / 1_000_000.0)
        };
        let tx_word = if q.txs_ahead == 1 { "tx" } else { "txs" };
        format!(
            "{vmb_str} of higher-fee txs ahead ({} {tx_word})",
            crate::routes::observatory::helpers::format_number(q.txs_ahead)
        )
    };

    let append_unenriched = |text: String| -> String {
        // Only surface the unenriched caveat when enough transactions lack fee
        // metadata (>= 100) to potentially shift the estimate; 1-2 brand-new ZMQ
        // arrivals awaiting RPC enrichment are routine noise.
        if q.unenriched_count >= 100 {
            format!(
                "{text} \u{00b7} {} fee-pending excluded",
                crate::routes::observatory::helpers::format_number(
                    q.unenriched_count
                )
            )
        } else {
            text
        }
    };

    if let Some(tier) = q.projected_block {
        match tier {
            BlockProjectionTier::InBlock {
                block: 1,
                via_cpfp: true,
            } => {
                return (
                    "Next Block (via CPFP)".to_string(),
                    append_unenriched(
                        "Pulled into projected Block 1 by a higher-fee child"
                            .to_string(),
                    ),
                    "#9fd0b6",
                );
            }
            BlockProjectionTier::InBlock {
                block: 1,
                via_cpfp: false,
            } => {
                let d = if q.txs_ahead == 0 || q.vbytes_ahead == 0 {
                    "Top of mempool \u{00b7} inside projected Block 1"
                        .to_string()
                } else {
                    format!("{base_detail} \u{00b7} inside projected Block 1")
                };
                return (
                    "Likely Next Block".to_string(),
                    append_unenriched(d),
                    "#9fd0b6",
                );
            }
            BlockProjectionTier::InBlock { block, via_cpfp } => {
                let eta_mins = u32::from(block) * 10;
                let ord = match block {
                    2 => "2nd",
                    3 => "3rd",
                    _ => "4th",
                };
                let color = match block {
                    2 => "#38bdf8",
                    3 => "#a3e635",
                    _ => "#9b82f3",
                };
                if via_cpfp {
                    return (
                        format!("In ~{block} blocks (via CPFP)"),
                        append_unenriched(format!(
                            "Pulled into the {ord} upcoming block (~{eta_mins}m) by a higher-fee child"
                        )),
                        color,
                    );
                }
                if matches!(
                    q.next_block_status,
                    Some(NextBlockStatus::LaterBlock {
                        blocked_by_parent: true
                    })
                ) {
                    return (
                        format!("In ~{block} blocks (~{eta_mins}m)"),
                        append_unenriched(format!(
                            "Held out of next block by a lower-fee parent \u{00b7} {ord} upcoming block"
                        )),
                        color,
                    );
                }
                return (
                    format!("In ~{block} blocks (~{eta_mins}m)"),
                    append_unenriched(format!(
                        "{base_detail} \u{00b7} {ord} upcoming block"
                    )),
                    color,
                );
            }
            BlockProjectionTier::ContestedFloor {
                block,
                through_block,
            } => {
                let ord = match block {
                    1 => "next-block",
                    2 => "2nd-block",
                    3 => "3rd-block",
                    _ => "4th-block",
                };
                let (primary, detail) = if block == 1 && through_block <= 1 {
                    (
                        "Contested (Next Block)".to_string(),
                        "Tied at the next-block fee floor \u{00b7} competes for remaining space"
                            .to_string(),
                    )
                } else if through_block > block {
                    (
                        format!("Contested (~{block}\u{2013}{through_block} blocks)"),
                        format!(
                            "Tied at the {ord} fee floor \u{00b7} spans blocks {block} to {through_block}"
                        ),
                    )
                } else {
                    (
                        format!("Contested (~{block} blocks)"),
                        format!(
                            "Tied at the {ord} fee floor \u{00b7} competes for remaining space"
                        ),
                    )
                };
                return (primary, append_unenriched(detail), "#e5b83b");
            }
            BlockProjectionTier::Later {
                blocked_by_parent: true,
            } => {
                return (
                    "Waiting on lower-fee parent".to_string(),
                    append_unenriched(
                        "Solo fee rate beats cutoff, but an unconfirmed ancestor holds it back"
                            .to_string(),
                    ),
                    "#f7931a",
                );
            }
            BlockProjectionTier::Later {
                blocked_by_parent: false,
            } => {
                let horizon = q.projected_horizon.max(1);
                let min_blocks = u64::from(horizon).saturating_add(1);
                let blocks = q.est_blocks.max(min_blocks);
                let primary = format!(
                    "~{} blocks",
                    crate::routes::observatory::helpers::format_number(blocks)
                );
                let color = if blocks <= 6 {
                    "#a0c4de"
                } else if blocks <= 24 {
                    "#f7931a"
                } else {
                    "#cbd5e1"
                };
                let horizon_note = if horizon <= 1 {
                    "outside projected next block".to_string()
                } else {
                    format!("beyond next {horizon} blocks")
                };
                return (
                    primary,
                    append_unenriched(format!(
                        "{base_detail} \u{00b7} {horizon_note}"
                    )),
                    color,
                );
            }
            BlockProjectionTier::Pending => {}
        }
    }

    if let Some(status) = q.next_block_status {
        match status {
            NextBlockStatus::LikelyIn { via_cpfp: true } => {
                return (
                    "Next Block (via CPFP)".to_string(),
                    append_unenriched(
                        "Pulled into projected Block 1 by a higher-fee child"
                            .to_string(),
                    ),
                    "#9fd0b6",
                );
            }
            NextBlockStatus::LikelyIn { via_cpfp: false } => {
                let d = if q.txs_ahead == 0 || q.vbytes_ahead == 0 {
                    "Top of mempool \u{00b7} inside projected Block 1"
                        .to_string()
                } else {
                    format!("{base_detail} \u{00b7} inside projected Block 1")
                };
                return (
                    "Likely Next Block".to_string(),
                    append_unenriched(d),
                    "#9fd0b6",
                );
            }
            NextBlockStatus::ContestedAtFloor => {
                return (
                    "Contested (Next Block)".to_string(),
                    append_unenriched(
                        "Tied at the Block 1 fee floor \u{00b7} competes for remaining space"
                            .to_string(),
                    ),
                    "#e5b83b",
                );
            }
            NextBlockStatus::LaterBlock {
                blocked_by_parent: true,
            } => {
                return (
                    "Waiting on lower-fee parent".to_string(),
                    append_unenriched(
                        "Solo fee rate beats cutoff, but an unconfirmed ancestor holds it out of Block 1"
                            .to_string(),
                    ),
                    "#f7931a",
                );
            }
            NextBlockStatus::LaterBlock {
                blocked_by_parent: false,
            } => {
                let blocks = q.est_blocks.max(2);
                let primary = format!(
                    "~{} blocks",
                    crate::routes::observatory::helpers::format_number(blocks)
                );
                let color = if blocks <= 6 {
                    "#a0c4de"
                } else if blocks <= 24 {
                    "#f7931a"
                } else {
                    "#cbd5e1"
                };
                return (
                    primary,
                    append_unenriched(format!(
                        "{base_detail} \u{00b7} outside projected Block 1"
                    )),
                    color,
                );
            }
            NextBlockStatus::Pending => {}
        }
    }

    let primary = if q.est_blocks <= 1 {
        "~Next block".to_string()
    } else {
        format!(
            "~{} blocks",
            crate::routes::observatory::helpers::format_number(q.est_blocks)
        )
    };
    let detail = append_unenriched(base_detail);
    let color = if q.est_blocks <= 1 {
        "#9fd0b6"
    } else if q.est_blocks <= 6 {
        "#a0c4de"
    } else if q.est_blocks <= 24 {
        "#f7931a"
    } else {
        "#cbd5e1"
    };
    (primary, detail, color)
}

fn short_txid(txid: &str) -> String {
    if txid.len() > 24 {
        if let (Some(prefix), Some(suffix)) =
            (txid.get(..12), txid.get(txid.len() - 8..))
        {
            return format!("{prefix}...{suffix}");
        }
    }
    txid.to_string()
}

/// UTF-8 safe shortening for long Bitcoin addresses inside the collapsible
/// Inputs & Outputs preview; leaves short script labels (`OP_RETURN`,
/// `Coinbase`, `Taproot`) intact.
pub(super) fn short_io_label(label: &str) -> String {
    if label.len() > 22 {
        if let (Some(prefix), Some(suffix)) =
            (label.get(..10), label.get(label.len() - 6..))
        {
            return format!("{prefix}\u{2026}{suffix}");
        }
    }
    label.to_string()
}

pub(super) fn pinned_timestamp_display(
    status: &PinnedTxStatus,
    first_seen: u64,
    block_time: Option<u64>,
    deep_loading: bool,
) -> (&'static str, String, &'static str) {
    if first_seen > 0 {
        return (
            "First Observed",
            format_first_seen(first_seen),
            "Time this node first saw the transaction enter the mempool",
        );
    }
    match status {
        PinnedTxStatus::Confirmed { .. } => {
            let value = match block_time.filter(|&ts| ts > 0) {
                Some(ts) => format_first_seen(ts),
                None if deep_loading => "Loading...".to_string(),
                None => "--".to_string(),
            };
            (
                "Confirmed At",
                value,
                "Block timestamp of the confirming block",
            )
        }
        PinnedTxStatus::Replaced { replaced_at, .. } => {
            let value = match replaced_at.filter(|&ts| ts > 0) {
                Some(ts) => format_first_seen(ts),
                None => "--".to_string(),
            };
            (
                "Replaced At",
                value,
                "Time this transaction was replaced by a higher-fee RBF spend",
            )
        }
        PinnedTxStatus::Unconfirmed | PinnedTxStatus::Removed => (
            "First Observed",
            "Pre-session".to_string(),
            "Already in mempool before this session (arrival time unknown)",
        ),
    }
}

fn format_first_seen(ts: u64) -> String {
    if ts == 0 {
        return "Pre-session".to_string();
    }
    #[cfg(feature = "hydrate")]
    {
        const MONTHS: [&str; 12] = [
            "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep",
            "Oct", "Nov", "Dec",
        ];
        let now = leptos::web_sys::js_sys::Date::new_0();
        let now_secs = (now.get_time() / 1000.0).max(0.0) as u64;
        let date = leptos::web_sys::js_sys::Date::new(&JsValue::from_f64(
            (ts as f64) * 1000.0,
        ));
        let same_local_year = date.get_full_year() == now.get_full_year();
        let same_local_day = same_local_year
            && date.get_month() == now.get_month()
            && date.get_date() == now.get_date();
        let older_than_18h = now_secs.saturating_sub(ts) > 18 * 3600;
        let month = MONTHS
            .get(date.get_month() as usize)
            .copied()
            .unwrap_or("???");
        if !same_local_year {
            format!("{month} {}, {}", date.get_date(), date.get_full_year())
        } else if !same_local_day || older_than_18h {
            format!(
                "{month} {}, {:02}:{:02}:{:02}",
                date.get_date(),
                date.get_hours(),
                date.get_minutes(),
                date.get_seconds()
            )
        } else {
            format!(
                "{:02}:{:02}:{:02}",
                date.get_hours(),
                date.get_minutes(),
                date.get_seconds()
            )
        }
    }
    #[cfg(not(feature = "hydrate"))]
    {
        let now_ts = chrono::Utc::now().timestamp().max(0) as u64;
        format_first_seen_utc(ts, now_ts)
    }
}

#[cfg(not(feature = "hydrate"))]
pub(super) fn format_first_seen_utc(ts: u64, now_ts: u64) -> String {
    if ts == 0 {
        return "Pre-session".to_string();
    }
    let Some(dt) = chrono::DateTime::from_timestamp(ts as i64, 0) else {
        return "Pre-session".to_string();
    };
    let now_dt = chrono::DateTime::from_timestamp(now_ts as i64, 0);
    let same_year = now_dt.is_some_and(|n| {
        chrono::Datelike::year(&dt) == chrono::Datelike::year(&n)
    });
    let same_day = now_dt.is_some_and(|n| dt.date_naive() == n.date_naive());
    let older_than_18h = now_ts.saturating_sub(ts) > 18 * 3600;
    if !same_year {
        dt.format("%b %-d, %Y").to_string()
    } else if !same_day || older_than_18h {
        dt.format("%b %-d, %H:%M:%S UTC").to_string()
    } else {
        dt.format("%H:%M:%S UTC").to_string()
    }
}
