//! Mempool Spotlight HUD (multi-select Fee Bands + 13-pill X-Ray +
//! contextual Packages & Notables sub-rows + active stepper pill) and metadata.

use leptos::prelude::*;

use crate::routes::observatory::metric_tips::{self, MetricTip};
use crate::stats::block_projection::{
    BlockProjectionTier, NextBlockHudSummary, UpcomingBlockHudSummary,
    BLOCK_SPOTLIGHT_ALL_MASK,
};
#[cfg(feature = "hydrate")]
use crate::stats::heartbeat_client::HeartbeatClient;
use crate::stats::heartbeat_client::{
    hb_v2_set_spotlight_filter, hb_v2_step_spotlight,
};
use crate::stats::heartbeat_sync::{
    FeeBandStat, FeeBandSummary, XRaySummary, FEE_BAND_COUNT,
    XRAY_NOTABLE_BIT_ALL, XRAY_NOTABLE_BIT_CONSOLIDATION,
    XRAY_NOTABLE_BIT_DORMANT, XRAY_NOTABLE_BIT_FAN_OUT,
    XRAY_NOTABLE_BIT_FEE_OUTLIER, XRAY_NOTABLE_BIT_LARGE_INSCRIPTION,
    XRAY_NOTABLE_BIT_NOVEL_SCRIPT, XRAY_NOTABLE_BIT_OP_RETURN_MSG,
    XRAY_NOTABLE_BIT_PQ, XRAY_NOTABLE_BIT_TAPSCRIPT_VM, XRAY_NOTABLE_BIT_WHALE,
    XRAY_NOTABLE_SUB_BITS, XRAY_NOTABLE_SUB_COUNT, XRAY_PILL_COUNT,
    XRAY_PKG_BIT_1P1C, XRAY_PKG_BIT_ALL, XRAY_PKG_BIT_CHAIN, XRAY_PKG_BIT_CPFP,
    XRAY_PKG_SUB_BITS,
};

#[derive(Clone, Copy)]
pub(super) struct SpotlightHudProps {
    pub fee_bands: ReadSignal<FeeBandSummary>,
    pub xray_summary: ReadSignal<XRaySummary>,
    pub next_block_proj: ReadSignal<Option<NextBlockHudSummary>>,
    pub spotlight_tab: ReadSignal<u8>,
    pub set_spotlight_tab: WriteSignal<u8>,
    pub spotlight_drawer_open: ReadSignal<bool>,
    pub set_spotlight_drawer_open: WriteSignal<bool>,
    pub spotlight_band_mask: ReadSignal<u16>,
    pub set_spotlight_band_mask: WriteSignal<u16>,
    pub spotlight_xray: ReadSignal<u32>,
    pub set_spotlight_xray: WriteSignal<u32>,
    pub spotlight_block_mask: ReadSignal<u8>,
    pub set_spotlight_block_mask: WriteSignal<u8>,
    pub spotlight_match_count: ReadSignal<Option<u64>>,
    pub spotlight_step_pos: ReadSignal<Option<(String, usize, usize)>>,
    pub set_spotlight_step_pos: WriteSignal<Option<(String, usize, usize)>>,
    #[cfg(feature = "hydrate")]
    pub hb_client: StoredValue<Option<HeartbeatClient>, LocalStorage>,
}

/// Depth-stepped accent hex colors for projected Blocks `+1..=+4`, mirrored
/// 1:1 by the Canvas renderer in `assets/js/heartbeat-projection.js`.
/// True 4-quadrant tetrad (`+1` orange, `+2` sky cyan, `+3` electric lime,
/// `+4` soft violet) so every adjacent boundary pops cleanly at every zoom.
pub(super) const PROJECTED_BLOCK_ACCENTS: [&str; 4] = [
    "#f7931a", // Block +1 (Next Block): Bitcoin orange
    "#38bdf8", // Block +2: sky cyan
    "#a3e635", // Block +3: electric lime
    "#9b82f3", // Block +4: soft violet
];

/// Bitmask of projected blocks currently present in `proj` (`bit k-1` = Block `+k`).
pub(super) fn available_block_mask(proj: &NextBlockHudSummary) -> u8 {
    let mut mask = 1u8;
    for b in &proj.upcoming_blocks {
        if (2..=4).contains(&b.block_offset) {
            mask |= 1u8 << (b.block_offset - 1);
        }
    }
    mask
}

/// True when any selected block in `block_mask` has a contested fee floor or
/// receives spillover from an earlier block's contested fee floor span.
pub(super) fn any_selected_block_contested(
    proj: Option<&NextBlockHudSummary>,
    block_mask: u8,
) -> bool {
    let Some(p) = proj else {
        return false;
    };
    let mask = block_mask & BLOCK_SPOTLIGHT_ALL_MASK;
    if mask == 0 {
        return false;
    }
    if p.cutoff_contested {
        let through = p.contested_through_block.max(1);
        let span_mask = BlockProjectionTier::ContestedFloor {
            block: 1,
            through_block: through,
        }
        .block_mask();
        if (span_mask & mask) != 0 {
            return true;
        }
    }
    p.upcoming_blocks.iter().any(|b| {
        if !(2..=4).contains(&b.block_offset) || !b.cutoff_contested {
            return false;
        }
        let through = b.contested_through_block.max(b.block_offset);
        let span_mask = BlockProjectionTier::ContestedFloor {
            block: b.block_offset,
            through_block: through,
        }
        .block_mask();
        (span_mask & mask) != 0
    })
}

fn apply_spotlight_state(
    props: SpotlightHudProps,
    next_bands: u16,
    next_xray: u32,
    next_block_mask: u8,
) {
    let next_block_mask = next_block_mask & BLOCK_SPOTLIGHT_ALL_MASK;
    props.set_spotlight_band_mask.set(next_bands);
    props.set_spotlight_xray.set(next_xray);
    props.set_spotlight_block_mask.set(next_block_mask);
    #[cfg(feature = "hydrate")]
    if let Some(c) = props.hb_client.try_with_value(|c| c.clone()).flatten() {
        c.set_spotlight(next_bands, next_xray, next_block_mask);
        return;
    }
    hb_v2_set_spotlight_filter(next_bands, next_xray, next_block_mask);
}

fn step_spotlight_state(props: SpotlightHudProps, dir: i32) {
    #[cfg(feature = "hydrate")]
    if let Some(c) = props.hb_client.try_with_value(|c| c.clone()).flatten() {
        props.set_spotlight_step_pos.set(c.step_spotlight(dir));
        return;
    }
    props.set_spotlight_step_pos.set(hb_v2_step_spotlight(dir));
}

fn render_next_block_chip_view(
    props: SpotlightHudProps,
    show_upcoming_rates: bool,
) -> impl IntoView {
    let next_block_proj = props.next_block_proj;
    let spotlight_block_mask = props.spotlight_block_mask;
    let spotlight_band_mask = props.spotlight_band_mask;
    let spotlight_xray = props.spotlight_xray;
    let upcoming_chips = [2u8, 3u8, 4u8]
        .into_iter()
        .map(|offset| {
            let bit = 1u8 << (offset - 1);
            let accent = PROJECTED_BLOCK_ACCENTS[(offset - 1) as usize];
            let label = format!("+{offset}");
            view! {
                <Show when=move || {
                    next_block_proj.with(|p| {
                        p.as_ref().is_some_and(|proj| {
                            proj.upcoming_blocks
                                .iter()
                                .any(|b| b.block_offset == offset)
                        })
                    })
                }>
                    <button
                        type="button"
                        aria-label=format!("Toggle Block +{offset} spotlight")
                        aria-pressed=move || {
                            if (spotlight_block_mask.get() & bit) != 0 {
                                "true"
                            } else {
                                "false"
                            }
                        }
                        data-tip=move || {
                            let mask = spotlight_block_mask.get();
                            let on = (mask & bit) != 0;
                            let show_multi_hint =
                                (mask & BLOCK_SPOTLIGHT_ALL_MASK).count_ones()
                                    < 2;
                            next_block_proj.with(|proj| {
                                proj.as_ref()
                                    .and_then(|p| {
                                        p.upcoming_blocks
                                            .iter()
                                            .find(|b| b.block_offset == offset)
                                    })
                                    .map(|b| {
                                        format_upcoming_block_tooltip(
                                            b,
                                            on,
                                            show_multi_hint,
                                        )
                                    })
                                    .unwrap_or_default()
                            })
                        }
                        data-tip-href="/faq#what-are-transaction-fees"
                        data-tip-link="Transaction fees in FAQ \u{2192}"
                        class=move || {
                            let on = (spotlight_block_mask.get() & bit) != 0;
                            if on {
                                "inline-flex items-center gap-1 px-1.5 2xl:px-2 py-1 rounded-md border text-white text-[11px] 2xl:text-xs font-mono font-semibold tabular-nums whitespace-nowrap shrink-0 cursor-pointer transition-all"
                            } else {
                                "inline-flex items-center gap-1 px-1.5 2xl:px-2 py-1 rounded-md border text-white/90 hover:text-white text-[11px] 2xl:text-xs font-mono font-semibold tabular-nums whitespace-nowrap shrink-0 cursor-pointer transition-all opacity-85 hover:opacity-100"
                            }
                        }
                        style=move || {
                            let on = (spotlight_block_mask.get() & bit) != 0;
                            if on {
                                format!(
                                    "background:{accent}36;border-color:{accent}cc;box-shadow:0 0 0 1px {accent}2e"
                                )
                            } else {
                                format!(
                                    "background:{accent}14;border-color:{accent}55"
                                )
                            }
                        }
                        on:click=move |_| {
                            let next_blocks =
                                spotlight_block_mask.get_untracked() ^ bit;
                            let bands = spotlight_band_mask.get_untracked();
                            let mask = spotlight_xray.get_untracked();
                            apply_spotlight_state(
                                props,
                                bands,
                                mask,
                                next_blocks,
                            );
                        }
                    >
                        <span
                            class="w-1.5 h-1.5 rounded-full shrink-0"
                            style=format!("background-color:{accent}")
                        ></span>
                        <span>{label.clone()}</span>
                        {show_upcoming_rates.then(|| view! {
                            <span class="font-mono text-[11px] 2xl:text-xs text-white/85 tabular-nums">
                                {move || {
                                    next_block_proj.with(|proj| {
                                        proj.as_ref()
                                            .and_then(|p| {
                                                p.upcoming_blocks
                                                    .iter()
                                                    .find(|b| b.block_offset == offset)
                                            })
                                            .map(format_upcoming_block_chip_rate)
                                            .unwrap_or_default()
                                    })
                                }}
                            </span>
                        })}
                    </button>
                </Show>
            }
        })
        .collect_view();

    view! {
        <div class="inline-flex items-center gap-1 shrink-0">
            <button
                type="button"
                aria-pressed=move || {
                    if (spotlight_block_mask.get() & 0b0001) != 0 {
                        "true"
                    } else {
                        "false"
                    }
                }
                data-tip=move || {
                    let mask = spotlight_block_mask.get();
                    let on = (mask & 0b0001) != 0;
                    let show_multi_hint =
                        (mask & BLOCK_SPOTLIGHT_ALL_MASK).count_ones() < 2;
                    next_block_proj.with(|proj| {
                        format_next_block_tooltip(
                            proj.as_ref(),
                            on,
                            show_multi_hint,
                        )
                    })
                }
                data-tip-href="/faq#what-are-transaction-fees"
                data-tip-link="Transaction fees in FAQ \u{2192}"
                class=move || {
                    let on = (spotlight_block_mask.get() & 0b0001) != 0;
                    if on {
                        "inline-flex items-center gap-1.5 px-2 2xl:px-2.5 py-1 rounded-md bg-[#f7931a]/22 border border-[#f7931a]/80 text-white text-[11px] 2xl:text-xs font-semibold whitespace-nowrap shrink-0 cursor-pointer transition-all shadow-[0_0_0_1px_rgba(247,147,26,0.18)]"
                    } else {
                        "inline-flex items-center gap-1.5 px-2 2xl:px-2.5 py-1 rounded-md bg-[#f7931a]/[0.08] hover:bg-[#f7931a]/[0.15] border border-[#f7931a]/35 hover:border-[#f7931a]/65 text-white text-[11px] 2xl:text-xs font-semibold whitespace-nowrap shrink-0 cursor-pointer transition-all"
                    }
                }
                on:click=move |_| {
                    let next_blocks =
                        spotlight_block_mask.get_untracked() ^ 0b0001;
                    let bands = spotlight_band_mask.get_untracked();
                    let mask = spotlight_xray.get_untracked();
                    apply_spotlight_state(props, bands, mask, next_blocks);
                }
            >
                <svg
                    class="w-3.5 h-3.5 text-[#f7931a] shrink-0"
                    fill="none"
                    stroke="currentColor"
                    viewBox="0 0 24 24"
                    stroke-width="2.1"
                    stroke-linecap="round"
                    stroke-linejoin="round"
                    aria-hidden="true"
                >
                    <path d="M12 3l8 4.5v9L12 21l-8-4.5v-9L12 3z"/>
                    <path d="M12 12l8-4.5M12 12v9M12 12L4 7.5"/>
                </svg>
                <span class="font-semibold text-white">"Next Block"</span>
                <span class="font-mono text-[11px] 2xl:text-xs text-white/90 tabular-nums">
                    {move || {
                        next_block_proj.with(|proj| {
                            format_next_block_chip_metrics(proj.as_ref())
                        })
                    }}
                </span>
            </button>
            {upcoming_chips}
        </div>
    }
}

/// Stable reactive stepper pill: mounts its 4 buttons once while active and
/// updates only text/class bindings on 2s match-count ticks so focus, hover
/// tooltips, and clicks are never dropped by button remounting.
fn render_stepper_pill_view<F>(
    props: SpotlightHudProps,
    extra_show: F,
) -> impl IntoView
where
    F: Fn() -> bool + Send + Sync + 'static,
{
    let band_mask = props.spotlight_band_mask;
    let xray = props.spotlight_xray;
    let blocks = props.spotlight_block_mask;
    let match_count = props.spotlight_match_count;
    let step_pos = props.spotlight_step_pos;
    let next_block_proj = props.next_block_proj;

    view! {
        <Show when=move || {
            extra_show()
                && (band_mask.get() != 0
                    || xray.get() != 0
                    || blocks.get() != 0)
        }>
            <div
                class="inline-flex items-center rounded-full text-xs font-semibold tabular-nums border overflow-hidden shrink-0 max-w-full"
                style=move || {
                    let accent = spotlight_accent_color(
                        band_mask.get(),
                        xray.get(),
                        blocks.get(),
                    );
                    format!(
                        "color:{accent};border-color:{accent}99;background:{accent}28"
                    )
                }
            >
                <button
                    type="button"
                    aria-label="Previous matching transaction"
                    data-tip="Jump to previous matching brick"
                    class=move || {
                        if match_count.get() == Some(0) {
                            "hidden"
                        } else {
                            "px-2 py-0.5 text-white/90 hover:text-white hover:bg-white/15 cursor-pointer transition-colors border-r border-white/20 shrink-0"
                        }
                    }
                    on:click=move |_| step_spotlight_state(props, -1)
                >
                    "\u{2039}"
                </button>
                <span
                    class="px-2.5 py-0.5 text-white whitespace-nowrap truncate"
                    data-tip=move || {
                        let bm = blocks.get();
                        next_block_proj.with(|proj| {
                            if any_selected_block_contested(proj.as_ref(), bm) {
                                "Includes transactions tied at a contested projected-block fee floor."
                            } else {
                                ""
                            }
                        })
                    }
                >
                    {move || {
                        let bm = band_mask.get();
                        let xm = xray.get();
                        let blk = blocks.get();
                        let sp = step_pos.get();
                        let mc = match_count.get();
                        // Avoid showing two conflicting totals side-by-side
                        // when stepping through matching bricks.
                        let label = format_active_spotlight_label(
                            bm,
                            xm,
                            blk,
                            if sp.is_some() { None } else { mc },
                        );
                        match sp {
                            Some((_, idx, total)) => format!(
                                "{label} \u{00b7} #{} of {}",
                                crate::routes::observatory::helpers::format_number(idx as u64),
                                crate::routes::observatory::helpers::format_number(total as u64),
                            ),
                            None => label,
                        }
                    }}
                </span>
                <button
                    type="button"
                    aria-label="Next matching transaction"
                    data-tip="Jump to next matching brick"
                    class=move || {
                        if match_count.get() == Some(0) {
                            "hidden"
                        } else {
                            "px-2 py-0.5 text-white/90 hover:text-white hover:bg-white/15 cursor-pointer transition-colors border-l border-white/20 shrink-0"
                        }
                    }
                    on:click=move |_| step_spotlight_state(props, 1)
                >
                    "\u{203a}"
                </button>
                <button
                    type="button"
                    aria-label="Clear spotlight"
                    data-tip="Clear spotlight filter"
                    class="px-2 py-0.5 text-white/90 hover:text-white hover:bg-white/15 cursor-pointer transition-colors border-l border-white/20 shrink-0"
                    on:click=move |_| {
                        props.set_spotlight_step_pos.set(None);
                        apply_spotlight_state(props, 0, 0, 0);
                    }
                >
                    "\u{00d7}"
                </button>
            </div>
        </Show>
    }
}

fn render_fee_band_chips_view(props: SpotlightHudProps) -> impl IntoView {
    let fee_bands = props.fee_bands;
    let spotlight_band_mask = props.spotlight_band_mask;
    let spotlight_xray = props.spotlight_xray;
    FEE_BAND_META
        .iter()
        .enumerate()
        .skip(1) // Band 0 ("Pending") stays in the data model for unenriched bricks but is omitted from the UI strip
        .map(|(idx, &(band_label, band_color))| {
            let bit = 1u16 << idx;
            // Compact width below 2xl lets all 8 bands sit unclipped on 1280px
            // laptops while small count min-widths stop digit-width jitter on live ticks.
            let count_min_w = match idx {
                1..=3 => "min-w-[2.4rem] 2xl:min-w-0",
                4..=6 => "min-w-[1.8rem] 2xl:min-w-0",
                _ => "min-w-[1.25rem] 2xl:min-w-0",
            };
            view! {
                <button
                    type="button"
                    aria-pressed=move || {
                        if (spotlight_band_mask.get() & bit) != 0 {
                            "true"
                        } else {
                            "false"
                        }
                    }
                    data-tip=move || {
                        let stat = fee_bands.get().bands[idx];
                        format_band_chip_tooltip(
                            band_label,
                            stat,
                            (spotlight_band_mask.get() & bit) != 0,
                        )
                    }
                    data-tip-href="/faq#what-are-transaction-fees"
                    data-tip-link="Fee rates in FAQ \u{2192}"
                    class=move || {
                        let cur = spotlight_band_mask.get();
                        if (cur & bit) != 0 {
                            "inline-flex items-center justify-between gap-1.5 px-1.5 2xl:px-2 py-1 rounded-md bg-white/[0.15] border border-white/60 text-white text-[11px] 2xl:text-xs whitespace-nowrap shrink-0 cursor-pointer transition-all shadow-[0_0_0_1px_rgba(255,255,255,0.12)]"
                        } else if cur != 0 {
                            "inline-flex items-center justify-between gap-1.5 px-1.5 2xl:px-2 py-1 rounded-md bg-white/[0.03] border border-white/10 text-[11px] 2xl:text-xs whitespace-nowrap shrink-0 cursor-pointer transition-all opacity-55 hover:opacity-90"
                        } else {
                            "inline-flex items-center justify-between gap-1.5 px-1.5 2xl:px-2 py-1 rounded-md bg-white/[0.05] hover:bg-white/[0.11] border border-white/15 hover:border-white/30 text-[11px] 2xl:text-xs whitespace-nowrap shrink-0 cursor-pointer transition-all"
                        }
                    }
                    on:click=move |_| {
                        let next_bands =
                            spotlight_band_mask.get_untracked() ^ bit;
                        let mask = spotlight_xray.get_untracked();
                        let blocks = props.spotlight_block_mask.get_untracked();
                        apply_spotlight_state(props, next_bands, mask, blocks);
                    }
                >
                    <span class="inline-flex items-center gap-1 2xl:gap-1.5 shrink-0">
                        <span
                            class="w-2 h-2 2xl:w-2.5 2xl:h-2.5 rounded-sm shrink-0"
                            style=format!("background-color:{band_color}")
                        ></span>
                        <span class="font-mono font-semibold text-white tabular-nums">
                            {band_label}
                        </span>
                    </span>
                    <span
                        class=move || {
                            if fee_bands.get().bands[idx].tx_count == 0 {
                                format!("font-mono text-[11px] 2xl:text-xs text-white/60 tabular-nums text-right {count_min_w}")
                            } else {
                                format!("font-mono text-[11px] 2xl:text-xs text-white/90 tabular-nums text-right {count_min_w}")
                            }
                        }
                    >
                        // Show full `count · vMB` on mobile touch carousels and wide 2xl+
                        // desktop monitors; keep md..xl compact so all 8 bands fit unclipped
                        // on 1280px laptops (full vMB stays in the hover tooltip). Static
                        // spans avoid per-tick DOM remounting on 2s mempool updates.
                        <span>
                            {move || {
                                let (count, _) = format_band_chip_parts(
                                    fee_bands.get().bands[idx],
                                );
                                if count.is_empty() {
                                    "0".to_string()
                                } else {
                                    count
                                }
                            }}
                        </span>
                        <span class="md:hidden 2xl:inline text-white/75">
                            {move || {
                                let (_, vol) = format_band_chip_parts(
                                    fee_bands.get().bands[idx],
                                );
                                if vol.is_empty() {
                                    String::new()
                                } else {
                                    format!(" \u{00b7} {vol}")
                                }
                            }}
                        </span>
                    </span>
                </button>
            }
        })
        .collect_view()
}

pub(super) fn render_spotlight_hud(props: SpotlightHudProps) -> impl IntoView {
    let xray_summary = props.xray_summary;
    let spotlight_tab = props.spotlight_tab;
    let set_spotlight_tab = props.set_spotlight_tab;
    let spotlight_drawer_open = props.spotlight_drawer_open;
    let set_spotlight_drawer_open = props.set_spotlight_drawer_open;
    let spotlight_band_mask = props.spotlight_band_mask;
    let spotlight_xray = props.spotlight_xray;
    let spotlight_block_mask = props.spotlight_block_mask;
    let apply_spotlight = move |b: u16, x: u32| {
        let blocks = spotlight_block_mask.get_untracked();
        apply_spotlight_state(props, b, x, blocks);
    };
    let render_fee_band_chips = move || render_fee_band_chips_view(props);
    let render_mobile_block_chips =
        move || render_next_block_chip_view(props, true);

    view! {
                    // ── Mobile Docked Active Spotlight Strip (<md when HUD is collapsed) ──
                    <Show when=move || {
                        !spotlight_drawer_open.get()
                            && (spotlight_band_mask.get() != 0
                                || spotlight_xray.get() != 0
                                || spotlight_block_mask.get() != 0)
                    }>
                        <div class="md:hidden shrink-0 px-2.5 py-1.5 border-t border-white/10 bg-[#081726]/95 flex items-center justify-between gap-1.5 pointer-events-auto">
                            <div class="min-w-0 flex-1">
                                {render_stepper_pill_view(props, move || !spotlight_drawer_open.get())}
                            </div>
                            <button
                                type="button"
                                aria-label="Edit spotlight filters"
                                class="inline-flex items-center h-7 px-2.5 rounded-full bg-[#071320]/95 border border-info-tint/60 text-xs font-semibold text-white hover:border-info-tint cursor-pointer shrink-0 transition-colors"
                                on:click=move |_| set_spotlight_drawer_open.set(true)
                            >
                                "Edit"
                            </button>
                        </div>
                    </Show>

                    // ── Unified Spotlight HUD (docked below canvas on phones/laptops; bottom-anchored tray on tall desktops) ──
                    <div
                        id="heartbeat-spotlight-hud"
                        role="region"
                        aria-label="Mempool Spotlight and X-Ray filters"
                        class=move || {
                            if spotlight_drawer_open.get() {
                                "hb-spotlight-hud pointer-events-auto min-h-0 border-t border-info-tint/45 bg-[#071320]/96 backdrop-blur-md px-2.5 sm:px-3.5 py-2 space-y-1.5 md:space-y-2 overflow-y-auto"
                            } else {
                                "hidden"
                            }
                        }
                    >
                        <Show when=move || spotlight_drawer_open.get()>
                        // HUD Header: sleek single-row 3-tab switch on mobile (Blocks | Fees | X-Ray + collapse);
                        // desktop X-Ray heading + coverage note + stepper + collapse.
                        <div class="flex items-center justify-between gap-1.5 sm:gap-2 min-w-0">
                            <div class="flex items-center gap-1.5 sm:gap-2 min-w-0 overflow-x-auto [scrollbar-width:none]">
                                // Mobile-only 3-tab switch keeps the header to one clean line on 360px+ phones
                                <div
                                    role="tablist"
                                    aria-label="Spotlight filter sections"
                                    class="inline-flex md:hidden items-center rounded-lg bg-white/[0.06] border border-white/20 p-0.5 text-xs shrink-0"
                                >
                                    <button
                                        type="button"
                                        role="tab"
                                        aria-selected=move || if spotlight_tab.get() == 2 { "true" } else { "false" }
                                        class=move || {
                                            if spotlight_tab.get() == 2 {
                                                "inline-flex items-center gap-1 px-2 sm:px-2.5 py-0.5 rounded-md bg-[#f7931a]/25 text-white font-semibold cursor-pointer transition-colors"
                                            } else {
                                                "inline-flex items-center gap-1 px-2 sm:px-2.5 py-0.5 rounded-md text-white/85 hover:text-white cursor-pointer transition-colors"
                                            }
                                        }
                                        on:click=move |_| set_spotlight_tab.set(2)
                                    >
                                        <span>"Blocks"</span>
                                        {move || {
                                            let blk = spotlight_block_mask.get();
                                            (blk != 0).then(|| {
                                                let dot_color = spotlight_accent_color(0, 0, blk);
                                                view! {
                                                    <span
                                                        class="w-1.5 h-1.5 rounded-full shrink-0"
                                                        style=format!("background-color:{dot_color}")
                                                    ></span>
                                                }
                                            })
                                        }}
                                    </button>
                                    <button
                                        type="button"
                                        role="tab"
                                        aria-selected=move || if spotlight_tab.get() == 0 { "true" } else { "false" }
                                        class=move || {
                                            if spotlight_tab.get() == 0 {
                                                "inline-flex items-center gap-1 px-2 sm:px-2.5 py-0.5 rounded-md bg-white/16 text-white font-semibold cursor-pointer transition-colors"
                                            } else {
                                                "inline-flex items-center gap-1 px-2 sm:px-2.5 py-0.5 rounded-md text-white/85 hover:text-white cursor-pointer transition-colors"
                                            }
                                        }
                                        on:click=move |_| set_spotlight_tab.set(0)
                                    >
                                        <span>"Fees"</span>
                                        {move || {
                                            let bm = spotlight_band_mask.get();
                                            (bm != 0).then(|| {
                                                let dot_color = spotlight_band_dot_color(bm);
                                                view! {
                                                    <span
                                                        class="w-1.5 h-1.5 rounded-full shrink-0"
                                                        style=format!("background-color:{dot_color}")
                                                    ></span>
                                                }
                                            })
                                        }}
                                    </button>
                                    <button
                                        type="button"
                                        role="tab"
                                        aria-selected=move || if spotlight_tab.get() == 1 { "true" } else { "false" }
                                        class=move || {
                                            if spotlight_tab.get() == 1 {
                                                "inline-flex items-center gap-1 px-2 sm:px-2.5 py-0.5 rounded-md bg-info-tint/30 text-white font-semibold cursor-pointer transition-colors"
                                            } else {
                                                "inline-flex items-center gap-1 px-2 sm:px-2.5 py-0.5 rounded-md text-white/85 hover:text-white cursor-pointer transition-colors"
                                            }
                                        }
                                        on:click=move |_| set_spotlight_tab.set(1)
                                    >
                                        <span>"X-Ray"</span>
                                        {move || (spotlight_xray.get() != 0).then(|| view! {
                                            <span class="w-1.5 h-1.5 rounded-full bg-info shrink-0"></span>
                                        })}
                                    </button>
                                </div>

                                // Desktop-only tray title
                                <div class="hidden md:flex items-center gap-2 min-w-0">
                                    <span class="inline-flex items-center gap-1.5 shrink-0">
                                        <span class="text-xs uppercase tracking-wider font-semibold text-info-text">
                                            "Mempool X-Ray"
                                        </span>
                                        <MetricTip tip=metric_tips::HB_MEMPOOL_XRAY label="Mempool X-Ray"/>
                                    </span>
                                    <span class="text-xs text-white/85 truncate">
                                        "Tap 1+ features (AND) \u{00b7} combines with Projected Blocks & Fee Bands"
                                    </span>
                                </div>

                                // Honest script-inspection coverage note when < 99% of mempool is script-parsed
                                {move || {
                                    let xr = xray_summary.get();
                                    format_xray_coverage_note(xr).map(|(badge, tip)| {
                                        let show_cls = if spotlight_tab.get() == 1 {
                                            "text-xs text-white/90 font-medium tabular-nums px-2 py-0.5 rounded-md bg-white/[0.08] border border-white/15 shrink-0"
                                        } else {
                                            "hidden md:inline text-xs text-white/90 font-medium tabular-nums px-2 py-0.5 rounded-md bg-white/[0.08] border border-white/15 shrink-0"
                                        };
                                        view! {
                                            <span class=show_cls data-tip=tip>
                                                {badge}
                                            </span>
                                        }
                                    })
                                }}
                            </div>

                            <div class="flex items-center gap-1.5 ml-auto min-w-0 shrink-0">
                                <div class="hidden md:inline-flex min-w-0 max-w-[22rem]">
                                    {render_stepper_pill_view(props, move || spotlight_drawer_open.get())}
                                </div>
                                <button
                                    type="button"
                                    aria-label="Collapse spotlight drawer"
                                    data-tip="Collapse spotlight drawer"
                                    class="w-7 h-7 inline-flex items-center justify-center rounded-md text-white/85 hover:text-white hover:bg-white/12 cursor-pointer transition-colors shrink-0"
                                    on:click=move |_| set_spotlight_drawer_open.set(false)
                                >
                                    <svg class="w-4 h-4" fill="none" stroke="currentColor" viewBox="0 0 24 24" stroke-width="2.4" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
                                        <path d="m6 9 6 6 6-6"/>
                                    </svg>
                                </button>
                            </div>
                        </div>

                        // Mobile-only full-width active stepper row (clean truncation, never clips × on 360px phones)
                        <Show when=move || {
                            spotlight_drawer_open.get()
                                && (spotlight_band_mask.get() != 0
                                    || spotlight_xray.get() != 0
                                    || spotlight_block_mask.get() != 0)
                        }>
                            <div class="md:hidden flex items-center min-w-0 max-w-full">
                                {render_stepper_pill_view(props, move || spotlight_drawer_open.get())}
                            </div>
                        </Show>

                        // Mobile-only Projected Blocks horizontal carousel (tab 2 on <md)
                        <div
                            class=move || {
                                if spotlight_tab.get() == 2 {
                                    "flex md:hidden flex-nowrap items-center gap-1.5 overflow-x-auto [scrollbar-width:none] pb-0.5 pr-3 text-xs text-white"
                                } else {
                                    "hidden"
                                }
                            }
                        >
                            {render_mobile_block_chips()}
                        </div>

                        // Mobile-only multi-select Fee Bands horizontal carousel (tab 0 on <md)
                        <div
                            class=move || {
                                if spotlight_tab.get() == 0 {
                                    "flex md:hidden flex-nowrap items-center gap-1.5 overflow-x-auto [scrollbar-width:none] pb-0.5 pr-3 text-xs text-white"
                                } else {
                                    "hidden"
                                }
                            }
                        >
                            {render_fee_band_chips()}
                        </div>

                        // Mempool X-Ray 13-pill row: horizontal carousel on <lg (never wraps on smaller screens), tidy wrap on lg+
                        <div
                            class=move || {
                                if spotlight_tab.get() == 1 {
                                    "flex flex-nowrap lg:flex-wrap items-center gap-1.5 overflow-x-auto lg:overflow-visible [scrollbar-width:none] pb-0.5 lg:pb-0 pr-3 lg:pr-0 text-xs text-white"
                                } else {
                                    "hidden md:flex flex-nowrap lg:flex-wrap items-center gap-1.5 overflow-x-auto lg:overflow-visible [scrollbar-width:none] pb-0.5 lg:pb-0 pr-3 lg:pr-0 text-xs text-white"
                                }
                            }
                        >
                            {XRAY_PILL_META.iter().enumerate().map(|(idx, meta)| {
                                let bit = 1u32 << idx;
                                let pill_color = meta.color;
                                view! {
                                    <button
                                        type="button"
                                        aria-pressed=move || if (spotlight_xray.get() & bit) != 0 { "true" } else { "false" }
                                        data-tip=move || {
                                            let xr = xray_summary.get();
                                            let is_on = (spotlight_xray.get() & bit) != 0;
                                            format_xray_chip_tooltip(idx, xr, is_on)
                                        }
                                        data-tip-href=meta.href.unwrap_or("")
                                        data-tip-link=meta.link_label.unwrap_or("")
                                        class=move || {
                                            let cur = spotlight_xray.get();
                                            if (cur & bit) != 0 {
                                                "inline-flex items-center gap-1.5 px-2.5 py-1 rounded-md bg-white/[0.15] border border-white/60 text-white whitespace-nowrap shrink-0 cursor-pointer transition-all shadow-[0_0_0_1px_rgba(255,255,255,0.12)]"
                                            } else if cur != 0 {
                                                "inline-flex items-center gap-1.5 px-2.5 py-1 rounded-md bg-white/[0.03] border border-white/10 whitespace-nowrap shrink-0 cursor-pointer transition-all opacity-55 hover:opacity-90"
                                            } else {
                                                "inline-flex items-center gap-1.5 px-2.5 py-1 rounded-md bg-white/[0.05] hover:bg-white/[0.11] border border-white/15 hover:border-white/30 whitespace-nowrap shrink-0 cursor-pointer transition-all"
                                            }
                                        }
                                        on:click=move |_| {
                                            let cur = spotlight_xray.get_untracked();
                                            let next_mask = if bit == XRAY_PKG_BIT_ALL
                                                && (cur & XRAY_PKG_BIT_ALL) != 0
                                            {
                                                cur & !(XRAY_PKG_BIT_ALL | XRAY_PKG_SUB_BITS)
                                            } else if bit == XRAY_NOTABLE_BIT_ALL
                                                && (cur & XRAY_NOTABLE_BIT_ALL) != 0
                                            {
                                                cur & !(XRAY_NOTABLE_BIT_ALL | XRAY_NOTABLE_SUB_BITS)
                                            } else {
                                                cur ^ bit
                                            };
                                            let band_mask = spotlight_band_mask.get_untracked();
                                            apply_spotlight(band_mask, next_mask);
                                        }
                                    >
                                        <span
                                            class="w-2 h-2 rounded-full shrink-0"
                                            style=format!("background-color:{pill_color}")
                                        ></span>
                                        <span class="font-semibold text-white">{meta.label}</span>
                                        <span
                                            class=move || {
                                                if format_xray_chip_metrics(idx, xray_summary.get()).is_empty() {
                                                    "hidden"
                                                } else {
                                                    "font-mono text-xs text-white/90 tabular-nums"
                                                }
                                            }
                                        >
                                            {move || format_xray_chip_metrics(idx, xray_summary.get())}
                                        </span>
                                    </button>
                                }
                            }).collect_view()}
                        </div>

                        // Contextual Packages sub-filter row (horizontal carousel on <lg)
                        <div
                            class=move || {
                                let pkg_on = (spotlight_xray.get() & XRAY_PKG_BIT_ALL) != 0;
                                if !pkg_on {
                                    "hidden"
                                } else if spotlight_tab.get() == 1 {
                                    "flex flex-nowrap lg:flex-wrap items-center gap-1.5 overflow-x-auto lg:overflow-visible [scrollbar-width:none] pt-1.5 pr-3 lg:pr-0 border-t border-white/12 text-xs"
                                } else {
                                    "hidden md:flex flex-nowrap lg:flex-wrap items-center gap-1.5 overflow-x-auto lg:overflow-visible [scrollbar-width:none] pt-1.5 pr-3 lg:pr-0 border-t border-white/12 text-xs"
                                }
                            }
                        >
                            <span class="text-xs uppercase tracking-wider text-white/85 font-semibold mr-1 whitespace-nowrap shrink-0">
                                "Package type"
                            </span>
                            {[
                                (
                                    0u32,
                                    "All",
                                    "#7aa8c8",
                                    "All unconfirmed parent/child packages (ancestorcount > 1 or descendantcount > 1).",
                                    "/faq#package-relay-truc-p2a",
                                    "Packages in FAQ \u{2192}",
                                ),
                                (
                                    XRAY_PKG_BIT_1P1C,
                                    "1P1C (0-fee)",
                                    "#6897b8",
                                    "1-Parent-1-Child package relay: a 0-sat parent relayed and rescued together with its paying child (both v3/TRUC and v2).",
                                    "/faq#package-relay-truc-p2a",
                                    "1P1C & TRUC in FAQ \u{2192}",
                                ),
                                (
                                    XRAY_PKG_BIT_CPFP,
                                    "CPFP Boost",
                                    "#6eaa8b",
                                    "Child-Pays-for-Parent fee-bump rescues where a higher-fee child lifts a stuck parent's effective package fee rate by at least 1.5x and +1 sat/vB.",
                                    "/faq#stuck-transaction-rbf-cpfp",
                                    "RBF & CPFP in FAQ \u{2192}",
                                ),
                                (
                                    XRAY_PKG_BIT_CHAIN,
                                    "Chains (3+)",
                                    "#94a3b8",
                                    "Multi-hop unconfirmed chains or clusters of 3+ linked transactions (such as Runes minting or batched payout chains).",
                                    "/faq#package-relay-truc-p2a",
                                    "Packages in FAQ \u{2192}",
                                ),
                            ].into_iter().map(|(sub_bit, lbl, accent, tip, href, link_label)| {
                                view! {
                                    <button
                                        type="button"
                                        aria-pressed=move || {
                                            if (spotlight_xray.get() & XRAY_PKG_SUB_BITS) == sub_bit {
                                                "true"
                                            } else {
                                                "false"
                                            }
                                        }
                                        data-tip=tip
                                        data-tip-href=href
                                        data-tip-link=link_label
                                        class=move || {
                                            if (spotlight_xray.get() & XRAY_PKG_SUB_BITS) == sub_bit {
                                                "inline-flex items-center gap-1.5 px-2.5 py-1 rounded-md bg-white/[0.15] border border-white/60 whitespace-nowrap shrink-0 cursor-pointer transition-all shadow-[0_0_0_1px_rgba(255,255,255,0.12)] font-semibold text-white"
                                            } else {
                                                "inline-flex items-center gap-1.5 px-2.5 py-1 rounded-md bg-white/[0.05] hover:bg-white/[0.11] border border-white/15 hover:border-white/30 whitespace-nowrap shrink-0 cursor-pointer transition-all font-medium text-white/90 hover:text-white"
                                            }
                                        }
                                        on:click=move |_| {
                                            let base = spotlight_xray.get_untracked()
                                                & !XRAY_PKG_SUB_BITS;
                                            let next_mask = base | XRAY_PKG_BIT_ALL | sub_bit;
                                            let band_mask = spotlight_band_mask.get_untracked();
                                            apply_spotlight(band_mask, next_mask);
                                        }
                                    >
                                        <span
                                            class="w-2 h-2 rounded-full shrink-0"
                                            style=format!("background-color:{accent}")
                                        ></span>
                                        <span>{lbl}</span>
                                        <span class="font-mono text-xs text-white/90 tabular-nums">
                                            {move || {
                                                let xr = xray_summary.get();
                                                let count = match sub_bit {
                                                    XRAY_PKG_BIT_1P1C => xr.pkg_1p1c_count,
                                                    XRAY_PKG_BIT_CPFP => xr.pkg_cpfp_count,
                                                    XRAY_PKG_BIT_CHAIN => xr.pkg_chain_count,
                                                    _ => xr.counts[11],
                                                };
                                                format_compact_count(count)
                                            }}
                                        </span>
                                    </button>
                                }
                            }).collect_view()}
                        </div>

                        // Contextual Notables sub-filter row (horizontal carousel on <lg)
                        <div
                            class=move || {
                                let notable_on = (spotlight_xray.get() & XRAY_NOTABLE_BIT_ALL) != 0;
                                if !notable_on {
                                    "hidden"
                                } else if spotlight_tab.get() == 1 {
                                    "flex flex-nowrap lg:flex-wrap items-center gap-1.5 overflow-x-auto lg:overflow-visible [scrollbar-width:none] pt-1.5 pr-3 lg:pr-0 border-t border-white/12 text-xs"
                                } else {
                                    "hidden md:flex flex-nowrap lg:flex-wrap items-center gap-1.5 overflow-x-auto lg:overflow-visible [scrollbar-width:none] pt-1.5 pr-3 lg:pr-0 border-t border-white/12 text-xs"
                                }
                            }
                        >
                            <span class="text-xs uppercase tracking-wider text-white/85 font-semibold mr-1 whitespace-nowrap shrink-0">
                                "Notable type"
                            </span>
                            <button
                                type="button"
                                aria-pressed=move || {
                                    if (spotlight_xray.get() & XRAY_NOTABLE_SUB_BITS) == 0 {
                                        "true"
                                    } else {
                                        "false"
                                    }
                                }
                                data-tip="Show all live notable transactions across every category."
                                class=move || {
                                    if (spotlight_xray.get() & XRAY_NOTABLE_SUB_BITS) == 0 {
                                        "inline-flex items-center gap-1.5 px-2.5 py-1 rounded-md bg-white/[0.15] border border-white/60 whitespace-nowrap shrink-0 cursor-pointer transition-all shadow-[0_0_0_1px_rgba(255,255,255,0.12)] font-semibold text-white"
                                    } else {
                                        "inline-flex items-center gap-1.5 px-2.5 py-1 rounded-md bg-white/[0.05] hover:bg-white/[0.11] border border-white/15 hover:border-white/30 whitespace-nowrap shrink-0 cursor-pointer transition-all font-medium text-white/90 hover:text-white"
                                    }
                                }
                                on:click=move |_| {
                                    let next_mask = (spotlight_xray.get_untracked()
                                        & !XRAY_NOTABLE_SUB_BITS)
                                        | XRAY_NOTABLE_BIT_ALL;
                                    let band_mask = spotlight_band_mask.get_untracked();
                                    apply_spotlight(band_mask, next_mask);
                                }
                            >
                                <span
                                    class="w-2 h-2 rounded-full shrink-0"
                                    style="background-color:#e8be7d"
                                ></span>
                                <span>"All"</span>
                                <span class="font-mono text-xs text-white/90 tabular-nums">
                                    {move || format_compact_count(xray_summary.get().counts[10])}
                                </span>
                            </button>
                            {XRAY_NOTABLE_SUB_META.iter().enumerate().map(|(sub_idx, meta)| {
                                let sub_bit = meta.bit;
                                let accent = meta.color;
                                view! {
                                    <button
                                        type="button"
                                        aria-pressed=move || {
                                            if (spotlight_xray.get() & sub_bit) != 0 {
                                                "true"
                                            } else {
                                                "false"
                                            }
                                        }
                                        data-tip=meta.description
                                        data-tip-href=meta.href.unwrap_or("")
                                        data-tip-link=meta.link_label.unwrap_or("")
                                        class=move || {
                                            let is_on = (spotlight_xray.get() & sub_bit) != 0;
                                            let count = xray_summary.get().notable_counts[sub_idx];
                                            if is_on {
                                                "inline-flex items-center gap-1.5 px-2.5 py-1 rounded-md bg-white/[0.15] border border-white/60 whitespace-nowrap shrink-0 cursor-pointer transition-all shadow-[0_0_0_1px_rgba(255,255,255,0.12)] font-semibold text-white"
                                            } else if count == 0 {
                                                "inline-flex items-center gap-1.5 px-2.5 py-1 rounded-md bg-white/[0.03] hover:bg-white/[0.09] border border-white/12 hover:border-white/25 whitespace-nowrap shrink-0 cursor-pointer transition-all font-medium text-white/65 hover:text-white"
                                            } else {
                                                "inline-flex items-center gap-1.5 px-2.5 py-1 rounded-md bg-white/[0.05] hover:bg-white/[0.11] border border-white/15 hover:border-white/30 whitespace-nowrap shrink-0 cursor-pointer transition-all font-medium text-white/90 hover:text-white"
                                            }
                                        }
                                        on:click=move |_| {
                                            let cur = spotlight_xray.get_untracked();
                                            let next_mask = (cur ^ sub_bit) | XRAY_NOTABLE_BIT_ALL;
                                            let band_mask = spotlight_band_mask.get_untracked();
                                            apply_spotlight(band_mask, next_mask);
                                        }
                                    >
                                        <span
                                            class="w-2 h-2 rounded-full shrink-0"
                                            style=format!("background-color:{accent}")
                                        ></span>
                                        <span>{meta.label}</span>
                                        <span class="font-mono text-xs text-white/90 tabular-nums">
                                            {move || format_compact_count(xray_summary.get().notable_counts[sub_idx])}
                                        </span>
                                    </button>
                                }
                            }).collect_view()}
                        </div>
                        </Show>
                    </div>
    }
}

pub(super) fn render_desktop_fee_strip(
    props: SpotlightHudProps,
) -> impl IntoView {
    let spotlight_drawer_open = props.spotlight_drawer_open;
    let spotlight_band_mask = props.spotlight_band_mask;
    let spotlight_xray = props.spotlight_xray;
    let spotlight_block_mask = props.spotlight_block_mask;
    let render_fee_band_chips = move || render_fee_band_chips_view(props);

    view! {
                // ── Desktop Integrated Slim Spotlight Strip (md+, always above the fold & fullscreen-ready) ──
                // X-Ray lives in the card top header bar, freeing the entire strip width so
                // Next Block (+1..+4) and all 8 fee bands fit unclipped on 1280px laptops.
                <div class="hb-desktop-fee-strip hidden md:flex items-center gap-1.5 2xl:gap-2 px-2.5 2xl:px-3 py-1.5 border-t border-white/10 bg-[#081726]/95 shrink-0">
                    // Pinned projected-block chips (always visible, never scrolled off) + hairline divider
                    {render_next_block_chip_view(props, false)}
                    <div class="w-px h-5 bg-white/15 shrink-0" aria-hidden="true"></div>

                    // Single-line horizontal carousel of multi-select Fee Band chips (fits all 8 unclipped at 1280px+)
                    <div class="flex flex-nowrap items-center gap-1 2xl:gap-1.5 overflow-x-auto [scrollbar-width:none] flex-1 min-w-[6rem] pr-1 text-[11px] 2xl:text-xs text-white">
                        {render_fee_band_chips()}
                    </div>

                    // Right status: bounded shrinkable stepper pill so `truncate` activates on md without clipping `×`
                    <div class="min-w-0 max-w-[13rem] lg:max-w-[16rem] 2xl:max-w-none shrink">
                        {render_stepper_pill_view(props, move || !spotlight_drawer_open.get())}
                        <Show when=move || {
                            !spotlight_drawer_open.get()
                                && spotlight_band_mask.get() == 0
                                && spotlight_xray.get() == 0
                                && spotlight_block_mask.get() == 0
                        }>
                            <span class="hidden 2xl:inline text-xs text-white/85 whitespace-nowrap">
                                "Multi-select (sat/vB)"
                            </span>
                        </Show>
                    </div>
                </div>
    }
}

/// Fixed fee-band labels and canvas colors ordered identically to
/// `heartbeat_sync::fee_band_index` (`0..=8`).
const FEE_BAND_META: [(&str, &str); FEE_BAND_COUNT] = [
    ("Pending", "#64748b"),
    ("< 1", "#2864a8"),
    ("1\u{2013}2", "#3b96c8"),
    ("2\u{2013}5", "#34b37a"),
    ("5\u{2013}15", "#e5b83b"),
    ("15\u{2013}50", "#f7931a"),
    ("50\u{2013}100", "#e8643a"),
    ("100\u{2013}300", "#d94f6b"),
    ("300+", "#9b6de0"),
];

#[derive(Clone, Copy)]
enum XRayDenominator {
    MetaKnown,
    ScriptParsed,
    Total,
}

#[derive(Clone, Copy)]
struct XRayPillMeta {
    label: &'static str,
    color: &'static str,
    denom: XRayDenominator,
    description: &'static str,
    href: Option<&'static str>,
    link_label: Option<&'static str>,
}

/// Fixed Mempool X-Ray pill definitions ordered identically to
/// `heartbeat_sync::xray_matches` and JS `txMatchesXRayMask` (`0..12`).
const XRAY_PILL_META: [XRayPillMeta; XRAY_PILL_COUNT] = [
    XRayPillMeta {
        label: "RBF",
        color: "#f7931a",
        denom: XRayDenominator::MetaKnown,
        description: "BIP-125 Replace-By-Fee signaling: lets the sender broadcast a higher-fee replacement if confirmation stalls (100% mempool coverage from Core).",
        href: Some("/faq#stuck-transaction-rbf-cpfp"),
        link_label: Some("RBF & CPFP in FAQ \u{2192}"),
    },
    XRayPillMeta {
        label: "SegWit",
        color: "#3b96c8",
        denom: XRayDenominator::MetaKnown,
        description: "Segregated Witness transactions that separate signature data for a 75% weight discount (wtxid != txid; 100% mempool coverage).",
        href: Some("/faq#blocks-and-weight"),
        link_label: Some("SegWit & weight in FAQ \u{2192}"),
    },
    XRayPillMeta {
        label: "Legacy",
        color: "#94a3b8",
        denom: XRayDenominator::MetaKnown,
        description: "Pre-SegWit transactions without witness data (wtxid == txid; excludes fee-pending placeholders).",
        href: Some("/faq#bitcoin-address-formats"),
        link_label: Some("Address formats in FAQ \u{2192}"),
    },
    XRayPillMeta {
        label: "Taproot",
        color: "#9b6de0",
        denom: XRayDenominator::ScriptParsed,
        description: "Contains a Taproot P2TR output (bc1p..., OP_1 <32-byte key>), enabling Schnorr signatures and compact script paths.",
        href: Some("/faq#bitcoin-address-formats"),
        link_label: Some("Taproot & addresses in FAQ \u{2192}"),
    },
    XRayPillMeta {
        label: "P2A",
        color: "#2daea8",
        denom: XRayDenominator::ScriptParsed,
        description: "Pay-to-Anchor output (OP_1 0x4e73): a tiny keyless anchor in Bitcoin Core 28+ letting anyone attach a CPFP fee bump at broadcast time.",
        href: Some("/faq#package-relay-truc-p2a"),
        link_label: Some("Packages, TRUC & P2A in FAQ \u{2192}"),
    },
    XRayPillMeta {
        label: "v3 / TRUC",
        color: "#788fd4",
        denom: XRayDenominator::ScriptParsed,
        description: "Version 3 Topologically Restricted Until Confirmation transactions (BIP-431): caps unconfirmed package size to prevent mempool pinning in Lightning and L2 protocols.",
        href: Some("/faq#package-relay-truc-p2a"),
        link_label: Some("Packages, TRUC & P2A in FAQ \u{2192}"),
    },
    XRayPillMeta {
        label: "OP_RETURN",
        color: "#e8643a",
        denom: XRayDenominator::ScriptParsed,
        description: "Contains a provably unspendable OP_RETURN (0x6a) data output that nodes prune from the UTXO set.",
        href: Some("/observatory/learn/protocols"),
        link_label: Some("Protocol Guide \u{2192}"),
    },
    XRayPillMeta {
        label: "Runes",
        color: "#d96363",
        denom: XRayDenominator::ScriptParsed,
        description: "Contains a Runes protocol runestone message (OP_RETURN OP_13 / 0x6a5d).",
        href: Some("/observatory/learn/protocols"),
        link_label: Some("Protocol Guide \u{2192}"),
    },
    XRayPillMeta {
        label: "Inscriptions",
        color: "#d16b9c",
        denom: XRayDenominator::ScriptParsed,
        description: "Contains an Ordinals inscription envelope carrying data inside Taproot witness scripts.",
        href: Some("/observatory/learn/protocols"),
        link_label: Some("Protocol Guide \u{2192}"),
    },
    XRayPillMeta {
        label: "Multisig",
        color: "#e5b83b",
        denom: XRayDenominator::ScriptParsed,
        description: "Revealed M-of-N multisig (P2WSH/P2SH spends, Tapscript CHECKSIGADD, or bare outputs).\n\nExcludes unspent P2SH/P2WSH outputs and private Taproot MuSig2 keypath spends.",
        href: Some("/faq#what-is-multisig"),
        link_label: Some("Multisig in FAQ \u{2192}"),
    },
    XRayPillMeta {
        label: "Notables",
        color: "#edc474",
        denom: XRayDenominator::Total,
        description: "Whales, PQ scripts, Tapscript VM verifiers, novel script templates, dormant coins, fee outliers, consolidations, fan-outs, OP_RETURN messages, and large inscriptions.\n\nTap to reveal individual notable type toggles.",
        href: Some("/observatory/learn/methodology"),
        link_label: Some("Lookout methodology \u{2192}"),
    },
    XRayPillMeta {
        label: "Packages",
        color: "#5ba0cf",
        denom: XRayDenominator::MetaKnown,
        description: "Unconfirmed transactions in a multi-tx parent/child package or CPFP chain (100% mempool coverage from Core).\n\nZero-fee 1P1C package-relayed rescues show a steel ring; click any brick to inspect its full lineage tree.",
        href: Some("/faq#package-relay-truc-p2a"),
        link_label: Some("Packages, TRUC & P2A in FAQ \u{2192}"),
    },
    XRayPillMeta {
        label: "CoinJoin",
        color: "#34b37a",
        denom: XRayDenominator::ScriptParsed,
        description: "Collaborative equal-output CoinJoin transactions (5+ inputs, balanced I/O ratio, no OP_RETURN or inscriptions, zero address reuse, and 5+ equal spendable outputs of at least 10,000 sats).",
        href: Some("/faq#what-is-coinjoin"),
        link_label: Some("What is CoinJoin in FAQ \u{2192}"),
    },
];

struct XRayNotableSubMeta {
    bit: u32,
    label: &'static str,
    color: &'static str,
    description: &'static str,
    href: Option<&'static str>,
    link_label: Option<&'static str>,
}

/// Contextual `Notable type` sub-filters ordered identically to
/// `heartbeat_sync::XRAY_NOTABLE_SUB_FLAGS` and `XRaySummary::notable_counts`.
const XRAY_NOTABLE_SUB_META: [XRayNotableSubMeta; XRAY_NOTABLE_SUB_COUNT] = [
    XRayNotableSubMeta {
        bit: XRAY_NOTABLE_BIT_PQ,
        label: "PQ Script",
        color: "#3b96c8",
        description: "Script-level post-quantum constructions (Grind-PQ P2WSH, PQB, and hash-based signatures).",
        href: Some("/observatory/learn/post-quantum"),
        link_label: Some("Post-Quantum Guide \u{2192}"),
    },
    XRayNotableSubMeta {
        bit: XRAY_NOTABLE_BIT_TAPSCRIPT_VM,
        label: "Tapscript VM",
        color: "#9b6de0",
        description: "Tapscript hash-ladder, BitVM2, and Winternitz ZK verifier spends.",
        href: Some("/observatory/learn/methodology"),
        link_label: Some("Lookout methodology \u{2192}"),
    },
    XRayNotableSubMeta {
        bit: XRAY_NOTABLE_BIT_NOVEL_SCRIPT,
        label: "New Script",
        color: "#2daea8",
        description: "Rare or first-ever structural script templates with fewer than 5 prior sightings on chain.",
        href: Some("/observatory/learn/methodology"),
        link_label: Some("Lookout methodology \u{2192}"),
    },
    XRayNotableSubMeta {
        bit: XRAY_NOTABLE_BIT_WHALE,
        label: "Whale",
        color: "#f7931a",
        description: "High-value transactions exceeding the whale USD output threshold.",
        href: None,
        link_label: None,
    },
    XRayNotableSubMeta {
        bit: XRAY_NOTABLE_BIT_DORMANT,
        label: "Dormant",
        color: "#e5b83b",
        description: "Ancient coins unmoved for 10+ years waking up in the mempool.",
        href: Some("/faq#utxo-management"),
        link_label: Some("UTXOs in FAQ \u{2192}"),
    },
    XRayNotableSubMeta {
        bit: XRAY_NOTABLE_BIT_FEE_OUTLIER,
        label: "Fee Outlier",
        color: "#d96363",
        description: "Unusually high fee rate or absolute fee paid.",
        href: Some("/faq#what-are-transaction-fees"),
        link_label: Some("Transaction fees in FAQ \u{2192}"),
    },
    XRayNotableSubMeta {
        bit: XRAY_NOTABLE_BIT_CONSOLIDATION,
        label: "Consolidation",
        color: "#788fd4",
        description: "Many inputs (>50) swept into few outputs to lower future spend costs.",
        href: Some("/faq#utxo-management"),
        link_label: Some("UTXO consolidation in FAQ \u{2192}"),
    },
    XRayNotableSubMeta {
        bit: XRAY_NOTABLE_BIT_FAN_OUT,
        label: "Fan-out",
        color: "#5ba0cf",
        description: "Few inputs batched out to many outputs (>50), typical of exchange or payroll payouts.",
        href: Some("/faq#utxo-management"),
        link_label: Some("UTXOs in FAQ \u{2192}"),
    },
    XRayNotableSubMeta {
        bit: XRAY_NOTABLE_BIT_OP_RETURN_MSG,
        label: "OP_RETURN Msg",
        color: "#e8643a",
        description: "OP_RETURN payload containing readable ASCII text.",
        href: Some("/observatory/learn/protocols"),
        link_label: Some("Protocol Guide \u{2192}"),
    },
    XRayNotableSubMeta {
        bit: XRAY_NOTABLE_BIT_LARGE_INSCRIPTION,
        label: "Large Inscription",
        color: "#d16b9c",
        description: "Ordinals inscription with over 100 KB of witness data.",
        href: Some("/observatory/learn/protocols"),
        link_label: Some("Protocol Guide \u{2192}"),
    },
];

fn xray_denominator(denom: XRayDenominator, xr: XRaySummary) -> u64 {
    match denom {
        XRayDenominator::MetaKnown => xr.meta_known_txs,
        XRayDenominator::ScriptParsed => xr.script_parsed_txs,
        XRayDenominator::Total => xr.total_txs,
    }
}

/// Compact inline metrics for an X-Ray chip (e.g. `12.4k · 18%`, `42`).
pub(super) fn format_xray_chip_metrics(idx: usize, xr: XRaySummary) -> String {
    let count = xr.counts[idx];
    if count == 0 {
        return String::new();
    }
    let count_str = if count >= 1_000 {
        format!("{:.1}k", count as f64 / 1_000.0)
    } else {
        count.to_string()
    };
    let denom = xray_denominator(XRAY_PILL_META[idx].denom, xr);
    if denom > 0 {
        let pct = ((count as f64 / denom as f64) * 100.0).min(100.0);
        if count >= denom {
            format!("{count_str} \u{00b7} 100%")
        } else if pct >= 99.5 {
            format!("{count_str} \u{00b7} 99.9%")
        } else if pct >= 1.0 {
            format!("{count_str} \u{00b7} {pct:.0}%")
        } else if pct >= 0.1 {
            format!("{count_str} \u{00b7} {pct:.1}%")
        } else {
            count_str
        }
    } else {
        count_str
    }
}

/// Detailed hover tooltip for an X-Ray chip with honest denominator accounting.
fn format_xray_chip_tooltip(
    idx: usize,
    xr: XRaySummary,
    is_active: bool,
) -> String {
    let meta = XRAY_PILL_META[idx];
    let count = xr.counts[idx];
    let denom = xray_denominator(meta.denom, xr);
    let stat_line = if denom > 0 {
        let pct = ((count as f64 / denom as f64) * 100.0).min(100.0);
        let scope = match meta.denom {
            XRayDenominator::MetaKnown => "known txs",
            XRayDenominator::ScriptParsed => "script-inspected txs",
            XRayDenominator::Total => "mempool txs",
        };
        let suffix = if is_active { " \u{00b7} Active" } else { "" };
        format!(
            "{} of {} {scope} ({pct:.1}%){suffix}",
            crate::routes::observatory::helpers::format_number(count),
            crate::routes::observatory::helpers::format_number(denom),
        )
    } else {
        format!(
            "{} txs",
            crate::routes::observatory::helpers::format_number(count)
        )
    };
    format!("{}\n\n{stat_line}", meta.description)
}

/// Format a count concisely for compact sub-filter badges (`0`, `42`, `12.4k`).
fn format_compact_count(count: u64) -> String {
    if count >= 1_000 {
        format!("{:.1}k", count as f64 / 1_000.0)
    } else {
        count.to_string()
    }
}

/// Honest coverage indicator shown in the X-Ray header whenever fewer than 99%
/// of the mempool has had raw scripts inspected (e.g. shortly after a restart).
pub(super) fn format_xray_coverage_note(
    xr: XRaySummary,
) -> Option<(String, String)> {
    if xr.total_txs == 0 {
        return None;
    }
    let pct = (xr.script_parsed_txs as f64 / xr.total_txs as f64) * 100.0;
    if pct >= 99.0 {
        return None;
    }
    let badge = format!("{pct:.0}% scripts inspected");
    let tip = format!(
        "RBF, SegWit, Legacy, and Packages cover all {} mempool txs from Core.\n\nScript features (Taproot, P2A, v3, OP_RETURN, Runes, Inscriptions, Multisig, CoinJoin) are parsed from live rawtx since restart; uninspected older backlog txs are excluded from script %.\n\n{} of {} txs script-inspected ({pct:.1}%)",
        crate::routes::observatory::helpers::format_number(xr.meta_known_txs),
        crate::routes::observatory::helpers::format_number(xr.script_parsed_txs),
        crate::routes::observatory::helpers::format_number(xr.total_txs),
    );
    Some((badge, tip))
}

/// Indicator dot color for the Fee Bands tab: exact band color when a single
/// band is active, or info-cyan when multiple fee ranges are composed together.
fn spotlight_band_dot_color(band_mask: u16) -> &'static str {
    if band_mask != 0 && (band_mask & (band_mask - 1)) == 0 {
        let idx = band_mask.trailing_zeros() as usize;
        if let Some((_, color)) = FEE_BAND_META.get(idx) {
            return color;
        }
    }
    "#6897b8"
}

/// Accent hex color for the active spotlight stepper pill.
fn spotlight_accent_color(
    band_mask: u16,
    xray_mask: u32,
    block_mask: u8,
) -> &'static str {
    let blocks = block_mask & BLOCK_SPOTLIGHT_ALL_MASK;
    if blocks != 0 && band_mask == 0 && xray_mask == 0 {
        let first_idx = blocks.trailing_zeros() as usize;
        if let Some(&color) = PROJECTED_BLOCK_ACCENTS.get(first_idx) {
            return color;
        }
    }
    if band_mask != 0 && (band_mask & (band_mask - 1)) == 0 && xray_mask == 0 {
        let idx = band_mask.trailing_zeros() as usize;
        if let Some((_, color)) = FEE_BAND_META.get(idx) {
            return color;
        }
    }
    let top = xray_mask & ((1u32 << XRAY_PILL_COUNT) - 1);
    if top == XRAY_NOTABLE_BIT_ALL {
        let sub = xray_mask & XRAY_NOTABLE_SUB_BITS;
        if sub != 0 && (sub & (sub - 1)) == 0 {
            if let Some(m) = XRAY_NOTABLE_SUB_META.iter().find(|m| m.bit == sub)
            {
                return m.color;
            }
        }
        return XRAY_PILL_META[10].color;
    } else if top != 0 && (top & (top - 1)) == 0 {
        let idx = top.trailing_zeros() as usize;
        if let Some(m) = XRAY_PILL_META.get(idx) {
            return m.color;
        }
    }
    if band_mask != 0 && (band_mask & (band_mask - 1)) == 0 {
        let idx = band_mask.trailing_zeros() as usize;
        if let Some((_, color)) = FEE_BAND_META.get(idx) {
            return color;
        }
    }
    if blocks != 0 {
        let first_idx = blocks.trailing_zeros() as usize;
        if let Some(&color) = PROJECTED_BLOCK_ACCENTS.get(first_idx) {
            return color;
        }
    }
    "#6897b8"
}

/// Format a projection cutoff rate compactly (`0.45`, `2.4`, `18`).
pub(super) fn format_projection_rate(rate: f64) -> String {
    if !rate.is_finite() || rate <= 0.0 {
        "0.0".to_string()
    } else if rate < 1.0 {
        format!("{rate:.2}")
    } else if rate < 100.0 {
        format!("{rate:.1}")
    } else {
        format!("{rate:.0}")
    }
}

/// Compact inline metrics for the pinned `Next Block` toggle chip.
pub(super) fn format_next_block_chip_metrics(
    proj: Option<&NextBlockHudSummary>,
) -> String {
    let Some(p) = proj else {
        return "Warming...".to_string();
    };
    let count = format_compact_count(u64::from(p.projected_tx_count));
    if !p.is_full_block {
        if p.projected_tx_count == 0 {
            "0".to_string()
        } else {
            format!("All {count}")
        }
    } else {
        let cmp_prefix = if p.cutoff_contested { "~" } else { "\u{2265}" };
        format!(
            "{count} \u{00b7} {cmp_prefix}{}",
            format_projection_rate(p.cutoff_sat_per_vb())
        )
    }
}

/// Compact cutoff label shown beside `+2/+3/+4` on the mobile Blocks tab.
pub(super) fn format_upcoming_block_chip_rate(
    summary: &UpcomingBlockHudSummary,
) -> String {
    if !summary.is_full_block {
        "All".to_string()
    } else {
        let cmp_prefix = if summary.cutoff_contested {
            "~"
        } else {
            "\u{2265}"
        };
        format!(
            "\u{00b7} {cmp_prefix}{}",
            format_projection_rate(summary.cutoff_sat_per_vb())
        )
    }
}

/// Rich plain-English tooltip for the `Next Block` toggle chip.
///
/// Structured into 3 `\n\n` blocks matching `#btc-tooltip`'s styling
/// (`.btc-tip-body` bright summary -> `.btc-tip-note` scannable details ->
/// `.btc-tip-meta` monospace action footer).
pub(super) fn format_next_block_tooltip(
    proj: Option<&NextBlockHudSummary>,
    is_active: bool,
    show_multi_block_hint: bool,
) -> String {
    let action = if is_active {
        "Active \u{00b7} Click to remove Next Block from spotlight"
    } else {
        "Click to toggle in spotlight \u{00b7} Multi-select with +2..+4, Fee Bands & X-Ray"
    };
    let Some(p) = proj else {
        return format!(
            "Projected Next Block\nWarming up initial Block 1 template...\n\nBuilt live from my own node (3.992 MWU budget).\n\n{action}"
        );
    };
    let count_str = crate::routes::observatory::helpers::format_number(
        u64::from(p.projected_tx_count),
    );
    let vmb = f64::from(p.projected_vbytes) / 1_000_000.0;
    let fill_pct = ((f64::from(p.projected_weight) / 3_992_000.0) * 100.0)
        .clamp(0.0, 100.0);
    let fees_btc = p.projected_total_fees as f64 / 100_000_000.0;

    // Block 0 (.btc-tip-body): bright, crisp key numbers first.
    let body = if p.is_full_block {
        format!(
            "Projected Next Block ({fill_pct:.0}% full \u{00b7} {vmb:.2} vMB)\n{count_str} txs \u{00b7} Est. fees {fees_btc:.4} BTC\nCutoff {} sat/vB \u{00b7} Median {} sat/vB",
            format_projection_rate(p.cutoff_sat_per_vb()),
            format_projection_rate(p.median_sat_per_vb()),
        )
    } else {
        format!(
            "Projected Next Block ({fill_pct:.0}% of a block \u{00b7} {vmb:.2} vMB)\nAll {count_str} enriched mempool txs fit\nEst. fees {fees_btc:.4} BTC"
        )
    };

    // Block 1 (.btc-tip-note): scannable 1-fact-per-line details.
    let mut notes = Vec::new();
    if p.cpfp_rescued_count > 0 || p.parent_blocked_count > 0 {
        notes.push(format!(
            "Packages: {} CPFP rescued \u{00b7} {} parent-blocked",
            crate::routes::observatory::helpers::format_number(u64::from(
                p.cpfp_rescued_count
            )),
            crate::routes::observatory::helpers::format_number(u64::from(
                p.parent_blocked_count
            )),
        ));
    }
    if p.cutoff_contested && p.tied_at_cutoff_count > 0 {
        let slots_kvb = (u64::from(p.tied_slots_remaining_vb) + 500) / 1_000;
        let spill = if p.contested_through_block > 1 {
            format!(" (spills into +{})", p.contested_through_block)
        } else {
            String::new()
        };
        notes.push(format!(
            "Fee floor tie: {} txs at {} sat/vB for last {} kvB{spill}",
            crate::routes::observatory::helpers::format_number(u64::from(
                p.tied_at_cutoff_count
            )),
            format_projection_rate(p.cutoff_sat_per_vb()),
            crate::routes::observatory::helpers::format_number(slots_kvb),
        ));
    }
    if let (Some(pct), n) = (p.recent_match_pct(), p.recent_match_blocks) {
        if n > 0 {
            let blk_word = if n == 1 { "block" } else { "blocks" };
            notes.push(format!(
                "Recent accuracy: {pct:.1}% (last {n} {blk_word})"
            ));
        }
    }
    if p.exceptions_truncated {
        notes.push(
            "Note: spotlight exception list capped at 16,384.".to_string(),
        );
    }
    if show_multi_block_hint && !p.upcoming_blocks.is_empty() {
        notes.push(
            "Combine 2+ blocks (+1..+4) to color bricks by projected block."
                .to_string(),
        );
    }
    notes.push("Built live from my own node (3.992 MWU budget).".to_string());

    format!("{body}\n\n{}\n\n{action}", notes.join("\n"))
}

/// Rich 3-block plain-English tooltip for an upcoming projected block chip
/// (`+2`, `+3`, or `+4`), matching `#btc-tooltip`'s styling.
pub(super) fn format_upcoming_block_tooltip(
    summary: &UpcomingBlockHudSummary,
    is_active: bool,
    show_multi_block_hint: bool,
) -> String {
    let offset = summary.block_offset;
    let ord = match offset {
        2 => "2nd",
        3 => "3rd",
        _ => "4th",
    };
    let eta_mins = u32::from(offset) * 10;
    let action = if is_active {
        format!(
            "Active \u{00b7} Click to remove {ord} upcoming block from spotlight"
        )
    } else {
        "Click to toggle in spotlight \u{00b7} Multi-select with Next Block, Fee Bands & X-Ray"
            .to_string()
    };
    let count_str = crate::routes::observatory::helpers::format_number(
        u64::from(summary.tx_count),
    );
    let vmb = f64::from(summary.vbytes) / 1_000_000.0;
    let fill_pct =
        ((f64::from(summary.weight) / 3_992_000.0) * 100.0).clamp(0.0, 100.0);
    let fees_btc = summary.total_fees as f64 / 100_000_000.0;

    let tx_word = if summary.tx_count == 1 { "tx" } else { "txs" };
    let clear_verb = if summary.tx_count == 1 {
        "clears"
    } else {
        "clear"
    };
    let body = if summary.is_full_block {
        format!(
            "{ord} Upcoming Block (~{eta_mins}m \u{00b7} {fill_pct:.0}% full \u{00b7} {vmb:.2} vMB)\n{count_str} {tx_word} \u{00b7} Est. fees {fees_btc:.4} BTC\nCutoff {} sat/vB \u{00b7} Median {} sat/vB",
            format_projection_rate(summary.cutoff_sat_per_vb()),
            format_projection_rate(summary.median_sat_per_vb()),
        )
    } else {
        format!(
            "{ord} Upcoming Block (~{eta_mins}m \u{00b7} {fill_pct:.0}% of a block \u{00b7} {vmb:.2} vMB)\nRemaining {count_str} mempool {tx_word} {clear_verb} here\nEst. fees {fees_btc:.4} BTC"
        )
    };

    let mut notes = Vec::new();
    if summary.cpfp_rescued_count > 0 {
        notes.push(format!(
            "Packages: {} CPFP rescued into {ord} block",
            crate::routes::observatory::helpers::format_number(u64::from(
                summary.cpfp_rescued_count
            )),
        ));
    }
    if summary.cutoff_contested && summary.tied_at_cutoff_count > 0 {
        let slots_kvb =
            (u64::from(summary.tied_slots_remaining_vb) + 500) / 1_000;
        let tied_word = if summary.tied_at_cutoff_count == 1 {
            "tx"
        } else {
            "txs"
        };
        let spill = if summary.contested_through_block > summary.block_offset {
            format!(" (spills into +{})", summary.contested_through_block)
        } else {
            String::new()
        };
        notes.push(format!(
            "Fee floor tie: {} {tied_word} at {} sat/vB for last {} kvB{spill}",
            crate::routes::observatory::helpers::format_number(u64::from(
                summary.tied_at_cutoff_count
            )),
            format_projection_rate(summary.cutoff_sat_per_vb()),
            crate::routes::observatory::helpers::format_number(slots_kvb),
        ));
    }
    if show_multi_block_hint {
        notes.push(
            "Combine 2+ blocks (+1..+4) to color bricks by projected block."
                .to_string(),
        );
    }

    if notes.is_empty() {
        format!("{body}\n\n{action}")
    } else {
        format!("{body}\n\n{}\n\n{action}", notes.join("\n"))
    }
}

/// Concise human-readable label for a 4-bit projected-block spotlight mask.
pub(super) fn format_block_mask_label(block_mask: u8) -> Option<String> {
    let mask = block_mask & BLOCK_SPOTLIGHT_ALL_MASK;
    if mask == 0 {
        return None;
    }
    let selected: Vec<u8> = (1u8..=4)
        .filter(|&b| (mask & (1u8 << (b - 1))) != 0)
        .collect();
    if selected.len() == 1 {
        let b = selected[0];
        return Some(if b == 1 {
            "Next Block".to_string()
        } else {
            format!("Block +{b}")
        });
    }
    let first = selected[0];
    let last = *selected.last().unwrap();
    let is_contiguous =
        selected.windows(2).all(|w| w[1] == w[0].saturating_add(1));
    if is_contiguous {
        Some(format!("Blocks +{first}\u{2013}+{last}"))
    } else {
        let list = selected
            .iter()
            .map(|b| format!("+{b}"))
            .collect::<Vec<_>>()
            .join(", ");
        Some(format!("Blocks {list}"))
    }
}

/// Unified active spotlight pill label combining optional projected blocks
/// (`+1..=+4`) + multi-select Fee Bands (OR union) + 1..N X-Ray pills
/// (including contextual Packages and Notables sub-filters) + exact matched tx count.
pub(super) fn format_active_spotlight_label(
    band_mask: u16,
    xray_mask: u32,
    block_mask: u8,
    match_count: Option<u64>,
) -> String {
    let mut parts: Vec<String> = Vec::new();
    if let Some(block_lbl) = format_block_mask_label(block_mask) {
        parts.push(block_lbl);
    }
    let selected_bands: Vec<&str> = FEE_BAND_META
        .iter()
        .enumerate()
        .filter(|(idx, _)| (band_mask & (1u16 << idx)) != 0)
        .map(|(_, (lbl, _))| *lbl)
        .collect();
    if selected_bands.len() == 1 {
        parts.push(selected_bands[0].to_string());
    } else if selected_bands.len() == 2 {
        parts.push(selected_bands.join(", "));
    } else if selected_bands.len() > 2 {
        parts.push(format!("{} fee bands", selected_bands.len()));
    }
    for (idx, meta) in XRAY_PILL_META.iter().enumerate() {
        let bit = 1u32 << idx;
        if (xray_mask & bit) != 0 {
            if bit == XRAY_NOTABLE_BIT_ALL {
                let sub = xray_mask & XRAY_NOTABLE_SUB_BITS;
                if sub == 0 {
                    parts.push(meta.label.to_string());
                } else {
                    let selected: Vec<&str> = XRAY_NOTABLE_SUB_META
                        .iter()
                        .filter(|m| (sub & m.bit) != 0)
                        .map(|m| m.label)
                        .collect();
                    if selected.len() <= 2 {
                        parts
                            .push(format!("Notables: {}", selected.join(", ")));
                    } else {
                        parts.push(format!(
                            "Notables ({} types)",
                            selected.len()
                        ));
                    }
                }
            } else if bit == XRAY_PKG_BIT_ALL {
                let pkg_label = if (xray_mask & XRAY_PKG_BIT_1P1C) != 0 {
                    "Packages: 1P1C"
                } else if (xray_mask & XRAY_PKG_BIT_CPFP) != 0 {
                    "Packages: CPFP"
                } else if (xray_mask & XRAY_PKG_BIT_CHAIN) != 0 {
                    "Packages: Chains"
                } else {
                    meta.label
                };
                parts.push(pkg_label.to_string());
            } else {
                parts.push(meta.label.to_string());
            }
        }
    }
    let joined = parts.join(" + ");
    match match_count {
        Some(n) => {
            let word = if n == 1 { "tx" } else { "txs" };
            format!(
                "Spotlight: {joined} ({} {word})",
                crate::routes::observatory::helpers::format_number(n)
            )
        }
        None => format!("Spotlight: {joined}"),
    }
}

/// Split a Fee Bands legend chip metric into `(count, volume)` so compact
/// laptop viewports can display the count inline while wide desktop monitors
/// and touch carousels show `count · volume`.
pub(super) fn format_band_chip_parts(stat: FeeBandStat) -> (String, String) {
    if stat.tx_count == 0 {
        return (String::new(), String::new());
    }
    let count_str = if stat.tx_count >= 1_000 {
        format!("{:.1}k", stat.tx_count as f64 / 1_000.0)
    } else {
        stat.tx_count.to_string()
    };
    let vol_str = if stat.vbytes >= 100_000 {
        format!("{:.1} vMB", stat.vbytes as f64 / 1_000_000.0)
    } else if stat.vbytes >= 1_000 {
        format!("{} kvB", (stat.vbytes + 500) / 1_000)
    } else {
        String::new()
    };
    (count_str, vol_str)
}

/// Detailed hover tooltip for a Fee Bands legend chip.
fn format_band_chip_tooltip(
    label: &str,
    stat: FeeBandStat,
    is_active: bool,
) -> String {
    let action = if is_active {
        "Click to remove from spotlight"
    } else {
        "Click to toggle in spotlight (multi-select)"
    };
    let count =
        crate::routes::observatory::helpers::format_number(stat.tx_count);
    let tx_word = if stat.tx_count == 1 { "tx" } else { "txs" };
    if stat.vbytes > 0 {
        let vmb = stat.vbytes as f64 / 1_000_000.0;
        format!("{label} sat/vB: {count} {tx_word} ({vmb:.2} vMB) \u{00b7} {action}")
    } else {
        format!("{label}: {count} {tx_word} \u{00b7} {action}")
    }
}

#[cfg(test)]
mod deep_link_tests {
    use super::*;
    use crate::routes::observatory::metric_tips::tests::{
        assert_valid_deep_link, collect_general_faq_anchors,
    };

    #[test]
    fn every_xray_pill_and_notable_deep_link_resolves() {
        let faq_anchors = collect_general_faq_anchors();
        for meta in XRAY_PILL_META {
            assert_eq!(
                meta.href.is_some(),
                meta.link_label.is_some(),
                "XRAY_PILL_META {} must set href and link_label together",
                meta.label
            );
            if let Some(href) = meta.href {
                assert_valid_deep_link(meta.label, href, &faq_anchors);
            }
        }
        for meta in XRAY_NOTABLE_SUB_META {
            assert_eq!(
                meta.href.is_some(),
                meta.link_label.is_some(),
                "XRAY_NOTABLE_SUB_META {} must set href and link_label together",
                meta.label
            );
            if let Some(href) = meta.href {
                assert_valid_deep_link(meta.label, href, &faq_anchors);
            }
        }
    }
}
