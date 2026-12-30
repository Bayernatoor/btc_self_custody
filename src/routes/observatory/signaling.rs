//! Horizon (`/observatory/horizon`): live on-chain signaling telemetry,
//! historical soft-fork activation curves, and neutral consensus proposals.
//!
//! Organized into three tabs so visitors land immediately on live visual chain
//! telemetry while keeping deep historical curves and proposal briefs one click
//! away (all three panels remain in SSR HTML for full crawlability):
//! 1. **Live Chain Telemetry** (default): automatic current-window BIP-9
//!    version-bit scanner (bits 0..=12, excluding BIP-320 Overt ASICBoost
//!    rolling bits) plus the BIP-54 coinbase locktime/sequence compatibility
//!    tracker.
//! 2. **Activation History**: real node-verified curves reconstructed from
//!    `blocks` for BIP-34, BIP-66, BIP-65, CSV, SegWit, SegWit2x (NYA),
//!    Taproot, and BIP-110.
//! 3. **Consensus Proposals** (`horizon_data::PROPOSALS`): curated neutral
//!    plain-English / enables / trade-offs / technical briefs with an explicit
//!    editorial last-reviewed date visually separated from chain data.

use leptos::prelude::*;
use leptos_meta::*;

use super::components::*;
use super::helpers::*;
use super::metric_tips::*;
use crate::extras::schema::{static_docs, StaticJsonLd};
use crate::stats::horizon_data::{ConsensusProposal, LAST_REVIEWED, PROPOSALS};
use crate::stats::server_fns::*;

#[derive(Clone, Copy, PartialEq, Eq)]
enum HorizonTab {
    Live,
    History,
    Proposals,
}

impl HorizonTab {
    fn from_search(search: &str) -> Self {
        let query = search.trim_start_matches('?');
        for pair in query.split('&') {
            if let Some(val) = pair.strip_prefix("tab=") {
                match val {
                    "history" => return Self::History,
                    "proposals" => return Self::Proposals,
                    "live" => return Self::Live,
                    _ => {}
                }
            }
        }
        Self::Live
    }

    fn from_hash(hash: &str) -> Option<Self> {
        let h = hash.trim_start_matches('#');
        if h == "section-live-telemetry" {
            return Some(Self::Live);
        }
        if h == "section-activation-history" {
            return Some(Self::History);
        }
        if h == "section-proposals" || PROPOSALS.iter().any(|p| p.slug == h) {
            return Some(Self::Proposals);
        }
        None
    }

    #[cfg(feature = "hydrate")]
    fn sync_url(self) {
        if let Some(win) = leptos::web_sys::window() {
            if let Ok(loc) = win.location().search() {
                let mut kept: Vec<String> = loc
                    .trim_start_matches('?')
                    .split('&')
                    .filter(|p| !p.is_empty() && !p.starts_with("tab="))
                    .map(ToString::to_string)
                    .collect();
                match self {
                    Self::Live => {}
                    Self::History => kept.push("tab=history".to_string()),
                    Self::Proposals => kept.push("tab=proposals".to_string()),
                }
                let url = if kept.is_empty() {
                    "/observatory/horizon".to_string()
                } else {
                    format!("/observatory/horizon?{}", kept.join("&"))
                };
                if let Ok(hist) = win.history() {
                    let _ = hist.replace_state_with_url(
                        &wasm_bindgen::JsValue::NULL,
                        "",
                        Some(&url),
                    );
                }
            }
        }
    }
}

/// Verified specification / reference links for each historical soft-fork curve.
fn activation_spec_links(id: &str) -> &'static [(&'static str, &'static str)] {
    match id {
        "bip34" => &[(
            "BIP-34 Spec",
            "https://github.com/bitcoin/bips/blob/master/bip-0034.mediawiki",
        )],
        "bip66" => &[(
            "BIP-66 Spec",
            "https://github.com/bitcoin/bips/blob/master/bip-0066.mediawiki",
        )],
        "bip65" => &[(
            "BIP-65 Spec",
            "https://github.com/bitcoin/bips/blob/master/bip-0065.mediawiki",
        )],
        "csv" => &[
            (
                "BIP-68 Spec",
                "https://github.com/bitcoin/bips/blob/master/bip-0068.mediawiki",
            ),
            (
                "BIP-112 Spec",
                "https://github.com/bitcoin/bips/blob/master/bip-0112.mediawiki",
            ),
            (
                "BIP-113 Spec",
                "https://github.com/bitcoin/bips/blob/master/bip-0113.mediawiki",
            ),
        ],
        "segwit" => &[(
            "BIP-141 Spec",
            "https://github.com/bitcoin/bips/blob/master/bip-0141.mediawiki",
        )],
        "segwit2x" => &[("SegWit2x Reference", "https://en.bitcoin.it/wiki/SegWit2x")],
        "taproot" => &[
            (
                "BIP-341 Spec",
                "https://github.com/bitcoin/bips/blob/master/bip-0341.mediawiki",
            ),
            (
                "BIP-342 Spec",
                "https://github.com/bitcoin/bips/blob/master/bip-0342.mediawiki",
            ),
        ],
        "bip110" => &[(
            "BIP-110 Spec",
            "https://github.com/bitcoin/bips/blob/master/bip-0110.mediawiki",
        )],
        _ => &[],
    }
}

/// Skeleton placeholder for the live BIP-54 telemetry block.
#[component]
fn SignalingSkeleton() -> impl IntoView {
    view! {
        <div class="space-y-6">
            <div class="bg-[#0d2137] border border-white/10 rounded-2xl p-5 lg:p-6">
                <div class="flex flex-col lg:flex-row lg:items-start lg:gap-8">
                    <div class="flex-1 space-y-3 mb-4 lg:mb-0">
                        <div class="h-8 w-32 bg-white/10 rounded animate-pulse"></div>
                        <div class="h-2.5 bg-white/10 rounded-full animate-pulse"></div>
                        <div class="h-1.5 w-3/4 bg-white/10 rounded-full animate-pulse"></div>
                        <div class="h-3 w-1/2 bg-white/10 rounded animate-pulse"></div>
                    </div>
                    <div class="lg:max-w-sm lg:border-l lg:border-white/10 lg:pl-8 space-y-2">
                        <div class="h-4 w-40 bg-white/10 rounded animate-pulse"></div>
                        <div class="h-3 bg-white/10 rounded animate-pulse"></div>
                        <div class="h-3 w-4/5 bg-white/10 rounded animate-pulse"></div>
                    </div>
                </div>
            </div>
            <div class="bg-[#0d2137] border border-white/10 rounded-2xl p-5 lg:p-6">
                <div class="h-4 w-40 bg-white/10 rounded mb-4 animate-pulse"></div>
                <div class="h-[180px] bg-white/5 rounded animate-pulse"></div>
            </div>
        </div>
    }
}

/// Curated neutral consensus proposal reference card (Proposals tab).
#[component]
fn ProposalCard(
    proposal: &'static ConsensusProposal,
    default_open: bool,
    focused_slug: ReadSignal<Option<String>>,
    on_jump_live: Callback<()>,
) -> impl IntoView {
    let (expanded, set_expanded) = signal(default_open);
    let slug = proposal.slug;
    Effect::new(move |_| {
        if focused_slug.get().as_deref() == Some(slug) {
            set_expanded.set(true);
        }
    });
    view! {
        <article
            id=proposal.slug
            class=move || {
                if focused_slug.get().as_deref() == Some(slug) {
                    "bg-[#0d2137] border border-[#f7931a]/60 ring-1 ring-[#f7931a]/30 rounded-2xl p-5 lg:p-6 transition-colors"
                } else {
                    "bg-[#0d2137] border border-white/10 rounded-2xl p-5 lg:p-6 transition-colors hover:border-white/25"
                }
            }
        >
            <div class="flex flex-wrap items-center gap-2 mb-2.5">
                <span class="px-2.5 py-0.5 rounded-full text-[11px] font-mono font-bold bg-[#f7931a]/15 text-[#f7931a] border border-[#f7931a]/40">
                    {proposal.bip}
                </span>
                <span class="px-2 py-0.5 rounded-full text-[10px] font-semibold uppercase tracking-wider bg-white/10 text-white/80">
                    {proposal.category}
                </span>
                {let status_tip = horizon_bip_status_tip(proposal.status);
                let status_label = if proposal.status.starts_with("Pre-BIP") {
                    format!("Status: {}", proposal.status)
                } else {
                    format!("BIP status: {}", proposal.status)
                };
                let status_aria = format!("About {status_label}");
                view! {
                    <button
                        type="button"
                        aria-label=status_aria
                        data-tip=status_tip.tip_text()
                        data-tip-href=status_tip.href.unwrap_or("")
                        data-tip-link=status_tip.link_label.unwrap_or("")
                        data-tip-click=""
                        class="inline-flex items-center gap-1 px-2 py-0.5 rounded-full text-[10px] font-medium bg-white/[0.05] text-white/75 border border-white/10 hover:border-[#f7931a]/45 hover:text-white focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-[#f7931a]/70 transition-colors cursor-help"
                    >
                        <span>{status_label}</span>
                        <span class="text-[9px] text-white/45 font-bold" aria-hidden="true">"?"</span>
                    </button>
                }}
                {proposal.has_live_tracker.then(|| view! {
                    <button
                        type="button"
                        on:click=move |_| on_jump_live.run(())
                        class="ml-auto inline-flex items-center gap-1.5 px-2.5 py-0.5 rounded-full text-[10px] font-semibold bg-safe-tint/10 text-safe-text border border-safe-tint/25 hover:bg-safe-tint/20 transition-colors cursor-pointer"
                    >
                        <span class="w-1.5 h-1.5 rounded-full bg-safe"></span>
                        "View live tracker \u{2192}"
                    </button>
                })}
            </div>

            <h3 class="text-base sm:text-lg font-bold text-white mb-2">
                {proposal.title}
            </h3>

            // Plain-English intro always visible
            <p class="text-xs sm:text-sm text-white/85 leading-relaxed mb-3">
                {proposal.eli5}
            </p>

            // Expandable deeper 3-part breakdown
            <div class="flex flex-wrap items-center justify-between gap-2 pt-2 border-t border-white/10">
                <button
                    type="button"
                    aria-expanded=move || if expanded.get() { "true" } else { "false" }
                    class="inline-flex items-center gap-1.5 text-xs font-medium text-[#f7931a] hover:text-[#f4a949] cursor-pointer transition-colors"
                    on:click=move |_| set_expanded.update(|v| *v = !*v)
                >
                    <span>{move || if expanded.get() { "Hide technical breakdown" } else { "Read what it enables, trade-offs & technical spec" }}</span>
                    <span class="text-[10px]">{move || if expanded.get() { "\u{25B4}" } else { "\u{25BE}" }}</span>
                </button>
                <div class="flex flex-wrap items-center gap-3 text-xs">
                    {proposal.related_link.map(|(lbl, href)| view! {
                        <a href=href class="text-white/75 hover:text-[#f7931a] underline decoration-white/25 hover:decoration-[#f7931a] underline-offset-2 transition-colors">
                            {lbl}
                        </a>
                    })}
                    <a
                        href=proposal.spec_link.1
                        target="_blank"
                        rel="noopener"
                        class="inline-flex items-center gap-1 text-white/75 hover:text-[#f7931a] transition-colors"
                    >
                        {proposal.spec_link.0}
                        <svg class="w-3 h-3" fill="none" stroke="currentColor" viewBox="0 0 24 24" stroke-width="2">
                            <path stroke-linecap="round" stroke-linejoin="round" d="M10 6H6a2 2 0 00-2 2v10a2 2 0 002 2h10a2 2 0 002-2v-4M14 4h6m0 0v6m0-6L10 14"/>
                        </svg>
                    </a>
                </div>
            </div>

            <div class=move || if expanded.get() { "mt-4 pt-4 border-t border-white/10 grid grid-cols-1 lg:grid-cols-3 gap-4" } else { "hidden" }>
                <div class="bg-[#0a1a2e] border border-white/10 rounded-xl p-4">
                    <div class="text-[10px] font-bold uppercase tracking-widest text-safe-text mb-1.5">"What it enables"</div>
                    <p class="text-xs text-white/80 leading-relaxed">{proposal.enables}</p>
                </div>
                <div class="bg-[#0a1a2e] border border-white/10 rounded-xl p-4">
                    <div class="text-[10px] font-bold uppercase tracking-widest text-caution-text mb-1.5">"Trade-offs & debate"</div>
                    <p class="text-xs text-white/80 leading-relaxed">{proposal.tradeoffs}</p>
                </div>
                <div class="bg-[#0a1a2e] border border-white/10 rounded-xl p-4">
                    <div class="text-[10px] font-bold uppercase tracking-widest text-info-text mb-1.5">"Technical & measurement"</div>
                    <p class="text-xs text-white/80 leading-relaxed">{proposal.technical}</p>
                </div>
            </div>
        </article>
    }
}

/// Horizon page (exported as `SignalingPage` to keep route imports clean while
/// serving `/observatory/horizon` with a 301 redirect from `/observatory/signaling`).
#[component]
pub fn SignalingPage() -> impl IntoView {
    let location = leptos_router::hooks::use_location();
    let initial_tab = HorizonTab::from_search(&location.search.get_untracked());
    let (active_tab, set_active_tab) = signal(initial_tab);
    let (focused_proposal, set_focused_proposal) =
        signal(Option::<String>::None);
    let select_tab = move |tab: HorizonTab| {
        set_active_tab.set(tab);
        #[cfg(feature = "hydrate")]
        tab.sync_url();
    };
    let jump_to_proposal = move |slug: &'static str| {
        set_focused_proposal.set(Some(slug.to_string()));
        select_tab(HorizonTab::Proposals);
        #[cfg(feature = "hydrate")]
        {
            leptos::prelude::set_timeout(
                move || {
                    if let Some(doc) = leptos::prelude::window().document() {
                        if let Some(el) = doc.get_element_by_id(slug) {
                            el.scroll_into_view();
                        }
                    }
                },
                std::time::Duration::from_millis(60),
            );
        }
    };

    // React to hash navigation (e.g. `#bip-54` or `#section-activation-history`)
    // without causing SSR/hydration mismatches on initial mount.
    Effect::new(move |_| {
        let h = location.hash.get();
        if let Some(target) = HorizonTab::from_hash(&h) {
            if target != active_tab.get_untracked() {
                set_active_tab.set(target);
            }
            let slug = h.trim_start_matches('#');
            if PROPOSALS.iter().any(|p| p.slug == slug) {
                set_focused_proposal.set(Some(slug.to_string()));
            }
            #[cfg(feature = "hydrate")]
            {
                let target_id = h.trim_start_matches('#').to_string();
                leptos::prelude::set_timeout(
                    move || {
                        if let Some(doc) = leptos::prelude::window().document()
                        {
                            if let Some(el) = doc.get_element_by_id(&target_id)
                            {
                                el.scroll_into_view();
                            }
                        }
                    },
                    std::time::Duration::from_millis(60),
                );
            }
        }
    });

    let (period_offset, set_period_offset) = signal(0u64);
    let (selected_history_id, set_selected_history_id) =
        signal("taproot".to_string());

    let bit_scan_res = LocalResource::new(move || async move {
        fetch_horizon_bit_scan().await.map_err(|e| e.to_string())
    });

    let history_res = LocalResource::new(move || async move {
        fetch_horizon_activation_curves()
            .await
            .map_err(|e| e.to_string())
    });

    let signaling_data = LocalResource::new(move || {
        let offset = period_offset.get();
        async move {
            let stats = super::helpers::fetch_stats_summary_cached().await?;
            let bit = 0u32;
            let method = "locktime".to_string();

            let current_period = stats.max_height / 2016;
            let target_period = current_period.saturating_sub(offset);
            let period_start = target_period * 2016;
            let period_end = (period_start + 2015).min(stats.max_height);

            let (blocks_res, periods_res) = super::helpers::join2(
                fetch_signaling(bit, method.clone(), period_start, period_end),
                fetch_signaling_periods(bit, method),
            )
            .await;
            let blocks_result = blocks_res.map_err(|e| e.to_string())?;
            let periods = periods_res.map_err(|e| e.to_string())?;

            Ok::<_, String>((
                blocks_result,
                periods,
                period_start,
                period_end,
                current_period,
                target_period,
            ))
        }
    });

    let selected_history_option = Signal::derive(move || {
        let id = selected_history_id.get();
        history_res
            .get()
            .and_then(|r| r.ok())
            .and_then(|curves| curves.into_iter().find(|c| c.id == id))
            .map(|curve| {
                let v = crate::stats::charts::horizon_activation_curve_chart(
                    &curve,
                );
                serde_json::to_string(&v).unwrap_or_default()
            })
            .unwrap_or_default()
    });

    let proposal_count = PROPOSALS.len();
    let meta_desc = format!(
        "Live Bitcoin BIP-9 and BIP-54 signaling, soft-fork activation history, and neutral guides to {proposal_count} active consensus proposals."
    );
    let social_desc = meta_desc.clone();

    view! {
        <Title text="Horizon: Bitcoin Consensus & BIP Signaling | We Hodl BTC"/>
        <Meta name="description" content=meta_desc/>
        <crate::extras::schema::SocialMeta
            title="Horizon: Bitcoin Consensus & BIP Signaling | We Hodl BTC"
            description=social_desc
            url="https://www.wehodlbtc.com/observatory/horizon"
            image="https://www.wehodlbtc.com/api/stats/og/page/horizon.png"
        />
        <Link rel="canonical" href="https://www.wehodlbtc.com/observatory/horizon"/>
        <StaticJsonLd doc=static_docs::DATASET_SIGNALING/>
        <crate::extras::schema::JsonLd data=crate::extras::schema::observatory_breadcrumbs(&[("Horizon", "")])/>

        <crate::routes::observatory::shared::ObservatoryPageHeader
            title="Horizon"
            description="Live on-chain signaling telemetry, soft-fork activation history, and consensus proposals"
            tip=HORIZON_PAGE
        />

        // Active Discussion Spotlight: surfaces the highest-priority protocol
        // debates right at the top of Horizon above live signaling & BIP-54.
        <section
            aria-label="Active protocol discussion spotlight"
            class="bg-[#0d2137] border border-[#f7931a]/30 rounded-2xl p-4 sm:p-5 mb-5 sm:mb-6"
        >
            <div class="flex flex-col sm:flex-row sm:items-center justify-between gap-2 mb-3">
                <div class="flex flex-wrap items-center gap-2">
                    <span class="inline-flex items-center gap-1.5 px-2.5 py-0.5 rounded-full text-[10px] font-bold uppercase tracking-wider bg-[#f7931a]/15 text-[#f7931a] border border-[#f7931a]/40">
                        <span class="w-1.5 h-1.5 rounded-full bg-[#f7931a] animate-pulse"></span>
                        "Active Protocol Debate"
                    </span>
                    <span class="inline-flex items-center gap-1.5 text-xs font-semibold text-white">
                        "Post-Quantum & Cryptography Upgrade Proposals"
                        <MetricTip tip=HORIZON_PQ_SPOTLIGHT label="Post-Quantum Upgrade Proposals"/>
                    </span>
                    <span class="text-[11px] font-mono text-white/55">"Dec 2026"</span>
                </div>
                <div class="flex flex-wrap items-center gap-3 text-xs">
                    <a
                        href="/observatory/learn/post-quantum"
                        class="inline-flex items-center gap-1 px-2.5 py-1 rounded-lg bg-[#f7931a]/15 border border-[#f7931a]/45 text-[#f7931a] hover:bg-[#f7931a]/25 font-semibold focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 transition-colors"
                    >
                        "Interactive SHRINCS & PQ Guide \u{2192}"
                    </a>
                    <a
                        href="/observatory/charts/post-quantum"
                        class="text-white/80 hover:text-[#f7931a] font-medium transition-colors"
                    >
                        "Live PQ Exposure Charts \u{2192}"
                    </a>
                    <a
                        href="/observatory/lookout?type=quantum_safe"
                        class="text-white/70 hover:text-white transition-colors"
                    >
                        "Observed PQ Spends \u{2192}"
                    </a>
                </div>
            </div>

            <p class="text-xs text-white/75 leading-relaxed mb-3.5 max-w-4xl">
                "Two competing post-quantum signature designs are at the center of Bitcoin protocol review right now, both pairing opt-in Pay-to-Merkle-Root outputs (BIP-360), NIST P-521 Schnorr, and SHA-256 hash-based SHRINCS signatures (BIP-363) with no consensus tripwire, while debating standalone secp256k1 leaves and 1-byte prefixed keys vs. key-length dispatch in leaf 0xc2."
            </p>

            <div class="grid grid-cols-1 md:grid-cols-3 gap-3">
                // Card 1: Waystone (Delving #3789, evolved from #3338)
                <div class="bg-[#0a1a2e] border border-white/10 hover:border-[#f7931a]/40 rounded-xl p-3.5 flex flex-col justify-between gap-2.5 transition-colors">
                    <div>
                        <div class="flex items-center justify-between gap-2 mb-1.5">
                            <span class="px-2 py-0.5 rounded-full text-[10px] font-mono font-bold bg-[#f7931a]/15 text-[#f7931a] border border-[#f7931a]/35">
                                "Waystone (#3789)"
                            </span>
                            <span class="text-[10px] text-white/60 font-medium">"Pre-BIP"</span>
                        </div>
                        <h2 class="text-xs sm:text-sm font-bold text-white leading-snug">
                            "Waystone Cryptography Upgrade"
                        </h2>
                        <p class="text-[11px] text-white/70 mt-1 leading-relaxed">
                            "P2MR + 1 prefixed leaf with P-521 Schnorr, SHRINCS, and explicit hybrids (evolved from #3338; Tripwire dropped, no standalone secp256k1)."
                        </p>
                    </div>
                    <div class="flex items-center justify-between gap-2 pt-2 border-t border-white/10 text-[11px]">
                        <button
                            type="button"
                            on:click=move |_| jump_to_proposal("crypto-upgrade-shrincs-p521")
                            class="font-semibold text-[#f7931a] hover:text-[#f4a949] cursor-pointer transition-colors"
                        >
                            "Read full brief \u{2192}"
                        </button>
                        <a
                            href="https://delvingbitcoin.org/t/waystone-bitcoin-cryptography-upgrade-proposal/3789"
                            target="_blank"
                            rel="noopener"
                            class="text-white/70 hover:text-[#f7931a] transition-colors"
                        >
                            "Delving \u{2197}"
                        </a>
                    </div>
                </div>

                // Card 2: Hashstone (Delving #3835, evolved from Hashcover + P-521 in leaf 0xc2)
                <div class="bg-[#0a1a2e] border border-white/10 hover:border-[#f7931a]/40 rounded-xl p-3.5 flex flex-col justify-between gap-2.5 transition-colors">
                    <div>
                        <div class="flex items-center justify-between gap-2 mb-1.5">
                            <span class="px-2 py-0.5 rounded-full text-[10px] font-mono font-bold bg-[#f7931a]/15 text-[#f7931a] border border-[#f7931a]/35">
                                "Hashstone (#3835)"
                            </span>
                            <span class="text-[10px] text-white/60 font-medium">"Pre-BIP · Draft specs"</span>
                        </div>
                        <h2 class="text-xs sm:text-sm font-bold text-white leading-snug">
                            "Hashcover + P-521 in Leaf 0xc2"
                        </h2>
                        <p class="text-[11px] text-white/70 mt-1 leading-relaxed">
                            "Evolved from Hashcover (Dec 19) and refined to Tapscript leaf 0xc2 (Dec 22–28): dispatches 32 B k1, 48 B SHRINCS, and 66 B P-521 on CHECKSIG* with zero new opcodes."
                        </p>
                    </div>
                    <div class="flex items-center justify-between gap-2 pt-2 border-t border-white/10 text-[11px]">
                        <button
                            type="button"
                            on:click=move |_| jump_to_proposal("hashstone")
                            class="font-semibold text-[#f7931a] hover:text-[#f4a949] cursor-pointer transition-colors"
                        >
                            "Read full brief \u{2192}"
                        </button>
                        <a
                            href="https://hashstone.org/"
                            target="_blank"
                            rel="noopener"
                            class="text-white/70 hover:text-[#f7931a] transition-colors"
                        >
                            "hashstone.org \u{2197}"
                        </a>
                    </div>
                </div>

                // Card 3: Foundational BIPs (BIP-360 P2MR & BIP-361 Sunset)
                <div class="bg-[#0a1a2e] border border-white/10 hover:border-[#f7931a]/40 rounded-xl p-3.5 flex flex-col justify-between gap-2.5 transition-colors">
                    <div>
                        <div class="flex items-center justify-between gap-2 mb-1.5">
                            <span class="px-2 py-0.5 rounded-full text-[10px] font-mono font-bold bg-white/10 text-white/90 border border-white/15">
                                "BIP-360 & BIP-361"
                            </span>
                            <span class="text-[10px] text-white/60 font-medium">"Draft BIPs"</span>
                        </div>
                        <h2 class="text-xs sm:text-sm font-bold text-white leading-snug">
                            "P2MR Foundation & Legacy Sunset"
                        </h2>
                        <p class="text-[11px] text-white/70 mt-1 leading-relaxed">
                            "BIP-360 defines the hash-committed SegWit v2 output (bc1z...) both designs build on. BIP-361 outlines the debated legacy signature sunset."
                        </p>
                    </div>
                    <div class="flex items-center gap-3 pt-2 border-t border-white/10 text-[11px]">
                        <button
                            type="button"
                            on:click=move |_| jump_to_proposal("bip-360")
                            class="font-semibold text-[#f7931a] hover:text-[#f4a949] cursor-pointer transition-colors"
                        >
                            "BIP-360 \u{2192}"
                        </button>
                        <button
                            type="button"
                            on:click=move |_| jump_to_proposal("bip-361")
                            class="font-semibold text-white/80 hover:text-[#f7931a] cursor-pointer transition-colors"
                        >
                            "BIP-361 \u{2192}"
                        </button>
                    </div>
                </div>
            </div>
        </section>

        // Sleek underline tab bar (matches ObservatoryNav) + provenance note
        <div class="relative flex flex-col sm:flex-row sm:items-end justify-between gap-2 border-b border-white/10 mb-5 sm:mb-6">
            <div
                role="tablist"
                aria-label="Horizon sections"
                class="flex items-center gap-5 sm:gap-6 overflow-x-auto scrollbar-hide pr-8 sm:pr-0 -mb-px"
                on:keydown=move |ev: leptos::ev::KeyboardEvent| {
                    let cur = active_tab.get_untracked();
                    let next = match ev.key().as_str() {
                        "ArrowRight" => Some(match cur {
                            HorizonTab::Live => HorizonTab::History,
                            HorizonTab::History => HorizonTab::Proposals,
                            HorizonTab::Proposals => HorizonTab::Live,
                        }),
                        "ArrowLeft" => Some(match cur {
                            HorizonTab::Live => HorizonTab::Proposals,
                            HorizonTab::History => HorizonTab::Live,
                            HorizonTab::Proposals => HorizonTab::History,
                        }),
                        _ => None,
                    };
                    if let Some(t) = next {
                        ev.prevent_default();
                        select_tab(t);
                    }
                }
            >
                <button
                    id="horizon-tab-live"
                    type="button"
                    role="tab"
                    aria-controls="section-live-telemetry"
                    aria-selected=move || if active_tab.get() == HorizonTab::Live { "true" } else { "false" }
                    on:click=move |_| select_tab(HorizonTab::Live)
                    class=move || if active_tab.get() == HorizonTab::Live {
                        "inline-flex items-center gap-1.5 text-xs sm:text-sm font-semibold text-[#f7931a] border-b-2 border-[#f7931a] pb-2.5 whitespace-nowrap cursor-pointer transition-colors"
                    } else {
                        "inline-flex items-center gap-1.5 text-xs sm:text-sm font-medium text-white/70 hover:text-white border-b-2 border-transparent pb-2.5 whitespace-nowrap cursor-pointer focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 rounded-sm transition-colors"
                    }
                >
                    <span class="w-1.5 h-1.5 rounded-full bg-safe"></span>
                    "Live Chain Telemetry"
                </button>
                <button
                    id="horizon-tab-history"
                    type="button"
                    role="tab"
                    aria-controls="section-activation-history"
                    aria-selected=move || if active_tab.get() == HorizonTab::History { "true" } else { "false" }
                    on:click=move |_| select_tab(HorizonTab::History)
                    class=move || if active_tab.get() == HorizonTab::History {
                        "inline-flex items-center gap-1.5 text-xs sm:text-sm font-semibold text-[#f7931a] border-b-2 border-[#f7931a] pb-2.5 whitespace-nowrap cursor-pointer focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 rounded-sm transition-colors"
                    } else {
                        "inline-flex items-center gap-1.5 text-xs sm:text-sm font-medium text-white/70 hover:text-white border-b-2 border-transparent pb-2.5 whitespace-nowrap cursor-pointer focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 rounded-sm transition-colors"
                    }
                >
                    "Activation History"
                    <span class="text-[11px] font-mono text-white/60">
                        {move || {
                            history_res.with(|opt| {
                                opt.as_ref()
                                    .and_then(|r| r.as_ref().ok())
                                    .map(|v| v.len().to_string())
                                    .unwrap_or_else(|| "8".to_string())
                            })
                        }}
                    </span>
                </button>
                <button
                    id="horizon-tab-proposals"
                    type="button"
                    role="tab"
                    aria-controls="section-proposals"
                    aria-selected=move || if active_tab.get() == HorizonTab::Proposals { "true" } else { "false" }
                    on:click=move |_| select_tab(HorizonTab::Proposals)
                    class=move || if active_tab.get() == HorizonTab::Proposals {
                        "inline-flex items-center gap-1.5 text-xs sm:text-sm font-semibold text-[#f7931a] border-b-2 border-[#f7931a] pb-2.5 whitespace-nowrap cursor-pointer focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 rounded-sm transition-colors"
                    } else {
                        "inline-flex items-center gap-1.5 text-xs sm:text-sm font-medium text-white/70 hover:text-white border-b-2 border-transparent pb-2.5 whitespace-nowrap cursor-pointer focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 rounded-sm transition-colors"
                    }
                >
                    "Consensus Proposals"
                    <span class="text-[11px] font-mono text-white/60">{PROPOSALS.len()}</span>
                </button>
            </div>
            <span class="hidden sm:inline text-xs tabular-nums text-white/65 pb-2">
                {format!("BIP statuses reviewed {LAST_REVIEWED} \u{b7} ")}
                <a href="/observatory/learn/methodology" class="text-white/80 hover:text-[#f7931a] transition-colors">
                    "Methodology"
                </a>
            </span>
            <div
                class="sm:hidden pointer-events-none absolute inset-y-0 right-0 w-8 bg-gradient-to-l from-[#123c64] via-[#123c64]/80 to-transparent"
                aria-hidden="true"
            ></div>
        </div>

        // ===================================================================
        // TAB 1: LIVE CHAIN TELEMETRY (VERSION-BIT SCANNER + BIP-54)
        // ===================================================================
        <section
            id="section-live-telemetry"
            role="tabpanel"
            aria-labelledby="horizon-tab-live"
            class=move || if active_tab.get() == HorizonTab::Live { "mb-8" } else { "hidden" }
        >
            <div class="mb-4">
                <div class="flex items-center gap-2">
                    <h2 class="text-lg sm:text-xl font-bold text-white">"Live On-Chain Telemetry"</h2>
                    <MetricTip tip=HORIZON_LIVE_TELEMETRY label="Live On-Chain Telemetry"/>
                </div>
                <p class="text-xs sm:text-sm text-white/70 mt-1">
                    "Live scan of BIP-9 version bits across the current 2,016-block retarget window, followed by per-block BIP-54 coinbase compatibility tracking."
                </p>
            </div>

            // Automatic BIP-9 Version-Bit Scanner
            <div class="bg-[#0d2137] border border-white/10 rounded-2xl p-4 sm:p-5 lg:p-6 mb-6">
                <Suspense fallback=move || view! {
                    <div class="h-24 bg-white/5 rounded-xl animate-pulse"></div>
                }>
                    {move || match bit_scan_res.get() {
                        Some(Ok(scan)) => {
                            let none_active = scan.active_bits.is_empty();
                            view! {
                                <div>
                                    <div class="flex flex-col sm:flex-row sm:items-center justify-between gap-2 mb-3">
                                        <div>
                                            <div class="flex items-center gap-2">
                                                <h3 class="text-sm sm:text-base font-semibold text-white">
                                                    {if none_active {
                                                        "No BIP-9 Soft Fork Is Actively Signaling"
                                                    } else {
                                                        "Active BIP-9 Version-Bit Signaling Detected"
                                                    }}
                                                </h3>
                                                <MetricTip tip=HORIZON_BIP9_SCANNER label="BIP-9 Version-Bit Scanner"/>
                                            </div>
                                            <p class="text-xs text-white/70 mt-0.5 tabular-nums">
                                                {format!(
                                                    "Retarget period #{} \u{b7} Blocks #{}\u{2013}#{} ({} / 2,016 mined)",
                                                    format_number(scan.period),
                                                    format_number(scan.start_height),
                                                    format_number(scan.end_height),
                                                    format_number(scan.blocks_mined),
                                                )}
                                            </p>
                                        </div>
                                        <span
                                            tabindex="0"
                                            data-tip=HORIZON_ACTIVE_BITS_BADGE.tip_text()
                                            data-tip-href=HORIZON_ACTIVE_BITS_BADGE.href.unwrap_or("")
                                            data-tip-link=HORIZON_ACTIVE_BITS_BADGE.link_label.unwrap_or("")
                                            class=if none_active {
                                                "px-2.5 py-1 rounded-full text-[11px] font-semibold tabular-nums bg-white/10 text-white/80 self-start focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-[#f7931a]/70 cursor-help"
                                            } else {
                                                "px-2.5 py-1 rounded-full text-[11px] font-semibold tabular-nums bg-[#f7931a]/20 text-[#f7931a] border border-[#f7931a]/40 self-start focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-[#f7931a]/70 cursor-help"
                                            }
                                        >
                                            {if none_active {
                                                "0 active bits (>= 1%)".to_string()
                                            } else {
                                                format!("{} active bit(s)", scan.active_bits.len())
                                            }}
                                        </span>
                                    </div>

                                    // Compact 13-bit matrix (bits 0..=12; bits 13..=28 are BIP-320 Overt ASICBoost).
                                    // On mobile, show 4 tiles across in a single horizontally scrollable row
                                    // instead of 4 stacked rows with an orphaned Bit 12.
                                    <div class="flex overflow-x-auto gap-2 pb-2 mb-2.5 sm:grid sm:grid-cols-7 lg:grid-cols-13 sm:overflow-visible sm:pb-0 sm:mb-3">
                                        {scan.signaling_bits.iter().map(|b| {
                                            let hot = b.signaled_pct >= 1.0;
                                            let cls = if hot {
                                                "w-[calc((100%-1.5rem)/4)] min-w-[68px] shrink-0 sm:w-auto sm:min-w-0 bg-[#f7931a]/15 border border-[#f7931a]/50 rounded-lg p-2 text-center focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-[#f7931a]/70 cursor-help"
                                            } else {
                                                "w-[calc((100%-1.5rem)/4)] min-w-[68px] shrink-0 sm:w-auto sm:min-w-0 bg-[#0a1a2e] border border-white/10 rounded-lg p-2 text-center focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-[#f7931a]/70 cursor-help"
                                            };
                                            let bit_tip = format!(
                                                "Bit {}: {} of {} blocks ({:.2}%) \u{2014} BIP-9 signaling bit in block header nVersion (top three bits 001).\n\n2,016-block retarget window",
                                                b.bit,
                                                format_number(b.signaled_count),
                                                format_number(scan.blocks_mined),
                                                b.signaled_pct
                                            );
                                            view! {
                                                <div
                                                    tabindex="0"
                                                    class=cls
                                                    data-tip=bit_tip
                                                    data-tip-href=HORIZON_BIP9_BIT_HREF
                                                    data-tip-link=HORIZON_BIP9_BIT_LINK
                                                >
                                                    <div class="text-[11px] text-white/70">{format!("Bit {}", b.bit)}</div>
                                                    <div class=if hot { "text-xs font-mono tabular-nums font-bold text-[#f7931a]" } else { "text-xs font-mono tabular-nums text-white/85" }>
                                                        {format!("{:.1}%", b.signaled_pct)}
                                                    </div>
                                                </div>
                                            }
                                        }).collect::<Vec<_>>()}
                                    </div>
                                    <p class="text-[11px] text-white/60 leading-relaxed">
                                        "Scans BIP-9 signaling bits 0 through 12 on blocks with top-three version bits 001. Bits 13 through 28 are excluded because mining hardware flips them continuously as extra nonce space under BIP-320 (Overt ASICBoost)."
                                    </p>
                                </div>
                            }.into_any()
                        }
                        Some(Err(_)) => view! {
                            <p class="text-xs text-white/65">"Unable to scan current window version bits."</p>
                        }.into_any(),
                        None => view! {
                            <div class="h-24 bg-white/5 rounded-xl animate-pulse"></div>
                        }.into_any(),
                    }}
                </Suspense>
            </div>

            // BIP-54 tracker header + Period navigator
            <div class="flex flex-col sm:flex-row items-center justify-between gap-4 mb-5">
                <div class="inline-flex items-center gap-2 bg-[#0a1a2e] text-white/90 text-sm font-medium border border-white/15 rounded-xl px-3.5 py-2">
                    <span class="w-2 h-2 rounded-full bg-[#f7931a]"></span>
                    <span>"BIP-54: Consensus Cleanup (Coinbase Locktime)"</span>
                    <MetricTip tip=HORIZON_BIP54_TRACKER label="BIP-54 Consensus Cleanup"/>
                </div>

                <div class="flex items-center gap-3">
                    <button
                        type="button"
                        class=move || {
                            if period_offset.get() >= 11 {
                                "inline-flex items-center gap-1.5 px-3 py-1.5 text-xs rounded-lg text-white/30 border border-white/10 cursor-not-allowed"
                            } else {
                                "inline-flex items-center gap-1.5 px-3 py-1.5 text-xs rounded-lg text-white/80 border border-white/15 hover:text-white hover:border-white/35 hover:bg-white/10 transition-all cursor-pointer"
                            }
                        }
                        disabled=move || { period_offset.get() >= 11 }
                        on:click=move |_| {
                            if period_offset.get_untracked() < 11 {
                                set_period_offset.update(|o| *o += 1);
                            }
                        }
                    >
                        <svg class="w-3 h-3" fill="none" stroke="currentColor" viewBox="0 0 24 24">
                            <path stroke-linecap="round" stroke-linejoin="round" stroke-width="2" d="M15 19l-7-7 7-7"/>
                        </svg>
                        "Older"
                    </button>
                    <span class="text-xs text-white/80 font-medium min-w-[100px] text-center">
                        {move || {
                            let o = period_offset.get();
                            if o == 0 { "Current Period".to_string() } else { format!("{} periods ago", o) }
                        }}
                    </span>
                    <button
                        type="button"
                        class=move || {
                            if period_offset.get() == 0 {
                                "inline-flex items-center gap-1.5 px-3 py-1.5 text-xs rounded-lg text-white/30 border border-white/10 cursor-not-allowed"
                            } else {
                                "inline-flex items-center gap-1.5 px-3 py-1.5 text-xs rounded-lg text-white/80 border border-white/15 hover:text-white hover:border-white/35 hover:bg-white/10 transition-all cursor-pointer"
                            }
                        }
                        disabled=move || period_offset.get() == 0
                        on:click=move |_| set_period_offset.update(|o| *o = o.saturating_sub(1))
                    >
                        "Newer"
                        <svg class="w-3 h-3" fill="none" stroke="currentColor" viewBox="0 0 24 24">
                            <path stroke-linecap="round" stroke-linejoin="round" stroke-width="2" d="M9 5l7 7-7 7"/>
                        </svg>
                    </button>
                </div>
            </div>

            <Suspense fallback=move || view! { <SignalingSkeleton/> }>
                {move || {
                    signaling_data.get().map(|result| {
                        match result {
                            Ok(((ref blocks, ref period_stats), ref periods, p_start, p_end, _current_p, _target_p)) => {
                                let threshold = 95.0;
                                let mined = period_stats.total_blocks;
                                let is_current = period_offset.get() == 0;
                                let remaining = if is_current { 2016u64.saturating_sub(mined) } else { 0 };
                                let pct = period_stats.signaled_pct;
                                let bar_width = format!("{}%", (mined as f64 / 2016.0 * 100.0).min(100.0));
                                let activated = pct >= threshold;
                                let bar_color = if activated {
                                    "#6eaa8b"
                                } else if is_current || pct >= threshold * 0.7 {
                                    "#d99b43"
                                } else {
                                    "#d47878"
                                };
                                let status_text = if activated {
                                    "Threshold reached"
                                } else if is_current {
                                    "In progress"
                                } else {
                                    "Below 95% compatibility"
                                };
                                let status_color = if activated {
                                    "text-safe-text"
                                } else if is_current || pct >= threshold * 0.7 {
                                    "text-caution-text"
                                } else {
                                    "text-alert-text"
                                };

                                let bip_desc: (&str, &str, &str) = (
                                    "BIP-54 Coinbase Compatibility",
                                    "There is no formal activation bit for BIP-54 yet. This tracker measures pool readiness by checking whether each block's coinbase sets nLockTime = height - 1 with a non-final nSequence (anything other than 0xFFFFFFFF).",
                                    "https://github.com/bitcoin/bips/blob/master/bip-0054.md",
                                );

                                let mut miner_map: std::collections::BTreeMap<String, (u64, u64)> = std::collections::BTreeMap::new();
                                for b in blocks.iter() {
                                    let name = if b.miner.is_empty() { "Unknown".to_string() } else { b.miner.clone() };
                                    let entry = miner_map.entry(name).or_insert((0, 0));
                                    entry.1 += 1;
                                    if b.signaled {
                                        entry.0 += 1;
                                    }
                                }
                                let mut miner_list: Vec<(String, u64, u64)> = miner_map
                                    .into_iter()
                                    .map(|(name, (signaled, total))| (name, signaled, total))
                                    .collect();
                                miner_list.sort_by(|a, b| b.1.cmp(&a.1).then(b.2.cmp(&a.2)));

                                let grid_cells = blocks.iter().map(|b| {
                                    let signaled = b.signaled;
                                    let color = if signaled {
                                        "bg-safe/80 text-white/85"
                                    } else {
                                        "bg-white/[0.08] text-white/35"
                                    };
                                    let marker = if signaled { "\u{2713}" } else { "\u{2717}" };
                                    let sig_label = if signaled { "compatible" } else { "not compatible" };
                                    let miner_disp = if b.miner.is_empty() { "Unknown" } else { b.miner.as_str() };
                                    let label = format!("Block {} by {}, {}", b.height, miner_disp, sig_label);
                                    let cell_tip = format!(
                                        "#{} \u{b7} {}\n\nBIP-54 coinbase {}",
                                        format_number(b.height),
                                        miner_disp,
                                        sig_label
                                    );
                                    let h = b.height;
                                    view! {
                                        <div
                                            role="button"
                                            tabindex="0"
                                            aria-label=label
                                            class=format!("w-3.5 h-3.5 lg:w-4 lg:h-4 rounded-sm cursor-pointer hover:ring-1 hover:ring-white/70 flex items-center justify-center text-[6px] lg:text-[7px] {color}")
                                            data-tip=cell_tip
                                            on:click=move |_| { show_block_detail(h); }
                                            on:keydown=move |ev: leptos::ev::KeyboardEvent| {
                                                if ev.key() == "Enter" || ev.key() == " " {
                                                    ev.prevent_default();
                                                    show_block_detail(h);
                                                }
                                            }
                                        >{marker}</div>
                                    }
                                }).collect::<Vec<_>>();

                                let start_height = 940_000u64;
                                let filtered: Vec<_> = periods.iter()
                                    .filter(|p| p.end_height >= start_height)
                                    .cloned()
                                    .collect();
                                let periods_chart = serde_json::to_string(&crate::stats::charts::signaling_periods_chart(&filtered, threshold)).unwrap_or_default();

                                view! {
                                    <div class="space-y-6">
                                        // Status card
                                        <div class="bg-[#0d2137] border border-white/10 rounded-2xl p-5 lg:p-6">
                                            <div class="flex flex-col lg:flex-row lg:items-start lg:gap-8">
                                                <div class="flex-1 mb-4 lg:mb-0">
                                                    <div class="flex items-baseline gap-3 mb-3">
                                                        <span class="text-3xl font-bold text-white font-mono">{format!("{:.1}%", pct)}</span>
                                                        <span class=format!("text-sm font-medium {status_color}")>{status_text}</span>
                                                    </div>
                                                    <div class="mb-2">
                                                        <div class="flex items-center justify-between mb-1">
                                                            <span class="inline-flex items-center gap-1.5 text-[11px] text-white/70">
                                                                "Compatibility"
                                                                <MetricTip tip=HORIZON_BIP54_COMPAT label="BIP-54 Compatibility"/>
                                                            </span>
                                                            <span class="text-[11px] text-white/75 font-mono">{format!("{} / {} blocks", format_number(period_stats.signaled_count), format_number(mined))}</span>
                                                        </div>
                                                        <div class="h-2.5 bg-white/10 rounded-full overflow-hidden">
                                                            <div
                                                                class="h-full rounded-full transition-all duration-500"
                                                                style=format!("width: {}%; background: {bar_color}", pct.min(100.0))
                                                            ></div>
                                                        </div>
                                                    </div>
                                                    <div class="mb-3">
                                                        <div class="flex items-center justify-between mb-1">
                                                            <span class="inline-flex items-center gap-1.5 text-[11px] text-white/65">
                                                                "Period progress"
                                                                <MetricTip tip=HORIZON_RETARGET_PERIOD label="Retarget Period Progress"/>
                                                            </span>
                                                            <span class="text-[11px] text-white/70 font-mono">{format!("{} / 2,016", format_number(mined))}</span>
                                                        </div>
                                                        <div class="h-1.5 bg-white/10 rounded-full overflow-hidden">
                                                            <div
                                                                class="h-full rounded-full bg-white/35 transition-all duration-500"
                                                                style=format!("width: {bar_width}")
                                                            ></div>
                                                        </div>
                                                    </div>
                                                    <div class="flex flex-wrap gap-x-6 gap-y-1 text-xs text-white/75">
                                                        {if is_current {
                                                            Some(view! { <span>{format!("{} remaining", format_number(remaining))}</span> })
                                                        } else {
                                                            None
                                                        }}
                                                        <span class="inline-flex items-center gap-1.5">
                                                            {format!("reference threshold: {}%", threshold as u32)}
                                                            <MetricTip tip=HORIZON_THRESHOLD label="Reference Threshold"/>
                                                        </span>
                                                    </div>
                                                    <p class="text-xs text-white/65 mt-2 font-mono">
                                                        {format!("Blocks #{} \u{2013} #{}", format_number(p_start), format_number(p_end))}
                                                    </p>
                                                </div>
                                                <div class="lg:max-w-sm lg:border-l lg:border-white/15 lg:pl-8">
                                                    <h3 class="text-sm text-white font-semibold mb-1.5">{bip_desc.0}</h3>
                                                    <p class="text-xs text-white/75 leading-relaxed mb-2.5">{bip_desc.1}</p>
                                                    <div class="flex flex-wrap items-center gap-4">
                                                        <button
                                                            type="button"
                                                            on:click=move |_| jump_to_proposal("bip-54")
                                                            class="inline-flex items-center gap-1 text-xs font-medium text-white/80 hover:text-[#f7931a] cursor-pointer transition-colors"
                                                        >
                                                            "Read BIP-54 brief \u{2192}"
                                                        </button>
                                                        <a
                                                            href=bip_desc.2
                                                            target="_blank"
                                                            rel="noopener"
                                                            class="inline-flex items-center gap-1 text-xs text-[#f7931a] hover:text-[#f4a949] transition-colors"
                                                        >
                                                            "BIP-54 spec"
                                                            <svg class="w-3 h-3" fill="none" stroke="currentColor" viewBox="0 0 24 24" stroke-width="2">
                                                                <path stroke-linecap="round" stroke-linejoin="round" d="M10 6H6a2 2 0 00-2 2v10a2 2 0 002 2h10a2 2 0 002-2v-4M14 4h6m0 0v6m0-6L10 14"/>
                                                            </svg>
                                                        </a>
                                                    </div>
                                                </div>
                                            </div>
                                        </div>

                                        // Miner breakdown
                                        <div class="bg-[#0d2137] border border-white/10 rounded-2xl p-5 lg:p-6">
                                            <div class="flex items-center gap-2 mb-4">
                                                <h3 class="text-sm text-white font-semibold">"Mining Pool Compatibility"</h3>
                                                <MetricTip tip=HORIZON_POOL_COMPAT label="Mining Pool Compatibility"/>
                                            </div>
                                            <div class="grid grid-cols-1 sm:grid-cols-2 lg:grid-cols-3 gap-3">
                                                {miner_list.iter().map(|(name, signaled, total)| {
                                                    let pct = if *total > 0 { *signaled as f64 / *total as f64 * 100.0 } else { 0.0 };
                                                    let bar_w = format!("{}%", pct.min(100.0));
                                                    let color = if pct >= 90.0 { "#6eaa8b" } else if pct >= 50.0 { "#f7931a" } else if *signaled > 0 { "#d47878" } else { "#475569" };
                                                    let name_display = if name.len() > 22 { format!("{}...", &name[..20]) } else { name.clone() };
                                                    view! {
                                                        <div class="bg-white/[0.04] border border-white/10 rounded-lg px-3 py-2.5">
                                                            <div class="flex items-center justify-between mb-1.5">
                                                                <span class="text-xs text-white/90 font-medium truncate mr-2">{name_display}</span>
                                                                <span class="text-xs text-white/70 font-mono whitespace-nowrap">{format!("{}/{}", signaled, total)}</span>
                                                            </div>
                                                            <div class="h-1.5 bg-white/10 rounded-full overflow-hidden">
                                                                <div
                                                                    class="h-full rounded-full"
                                                                    style=format!("width: {bar_w}; background: {color}")
                                                                ></div>
                                                            </div>
                                                        </div>
                                                    }
                                                }).collect::<Vec<_>>()}
                                            </div>
                                        </div>

                                        // Block grid
                                        <div class="bg-[#0d2137] border border-white/10 rounded-2xl p-5 lg:p-6">
                                            <div class="flex flex-wrap items-center justify-between gap-2 mb-3">
                                                <div class="flex items-center gap-2">
                                                    <h3 class="text-sm text-white font-semibold">"Block Grid (click any block to inspect)"</h3>
                                                    <MetricTip tip=HORIZON_BLOCK_GRID label="Block Grid"/>
                                                </div>
                                                <div class="flex items-center gap-3 text-[11px] text-white/75">
                                                    <span class="flex items-center gap-1"><span class="w-2.5 h-2.5 rounded-sm bg-safe/80"></span>"Compatible"</span>
                                                    <span class="flex items-center gap-1"><span class="w-2.5 h-2.5 rounded-sm bg-white/[0.12] border border-white/15"></span>"Not compatible"</span>
                                                </div>
                                            </div>
                                            <div class="flex flex-wrap gap-1">
                                                {grid_cells}
                                            </div>
                                        </div>

                                        // Period History chart
                                        <div class="bg-[#0d2137] border border-white/10 rounded-2xl p-5 lg:p-6">
                                            <div class="flex items-center gap-2 mb-4">
                                                <h3 class="text-sm text-white font-semibold">"BIP-54 Period History"</h3>
                                                <MetricTip tip=HORIZON_PERIOD_HISTORY label="BIP-54 Period History"/>
                                            </div>
                                            <Chart id="chart-signaling-periods" option=Signal::derive(move || periods_chart.clone())/>
                                        </div>
                                    </div>
                                }.into_any()
                            }
                            Err(ref _e) => {
                                view! {
                                    <DataLoadError on_retry=Callback::new(move |_| signaling_data.refetch())/>
                                }.into_any()
                            }
                        }
                    })
                }}
            </Suspense>
        </section>

        // ===================================================================
        // TAB 2: HISTORICAL SOFT-FORK ACTIVATION CURVES
        // ===================================================================
        <section
            id="section-activation-history"
            role="tabpanel"
            aria-labelledby="horizon-tab-history"
            class=move || if active_tab.get() == HorizonTab::History { "mb-8" } else { "hidden" }
        >
            <div class="mb-4">
                <div class="flex items-center gap-2">
                    <h2 class="text-lg sm:text-xl font-bold text-white">"Soft-Fork Activation History"</h2>
                    <MetricTip tip=HORIZON_ACTIVATION_HISTORY label="Soft-Fork Activation History"/>
                </div>
                <p class="text-xs sm:text-sm text-white/70 mt-1">
                    "Consensus change in Bitcoin is rare by design. Compare how past soft forks locked in alongside contested proposals that failed or were called off."
                </p>
            </div>

            <div class="bg-[#0d2137] border border-white/10 rounded-2xl p-5 lg:p-6">
                <Suspense fallback=move || view! {
                    <div class="h-36 bg-white/5 rounded-xl animate-pulse"></div>
                }>
                    {move || match history_res.get() {
                        Some(Ok(curves)) if !curves.is_empty() => {
                            let active_id = selected_history_id.get();
                            let active = curves
                                .iter()
                                .find(|c| c.id == active_id)
                                .or_else(|| curves.first())
                                .cloned()
                                .unwrap();
                            let outcome_cls = if active.outcome == "Activated" {
                                "px-2.5 py-0.5 rounded-full text-[11px] font-semibold bg-safe-tint/10 text-safe-text border border-safe-tint/25"
                            } else {
                                "px-2.5 py-0.5 rounded-full text-[11px] font-semibold bg-alert-tint/10 text-alert-text border border-alert-tint/25"
                            };
                            let act_height = active.activation_height;
                            let periods_label = active
                                .periods_to_lockin
                                .map(|p| format!("{p} retarget period{}", if p == 1 { "" } else { "s" }))
                                .unwrap_or_else(|| "Never locked in".to_string());

                            view! {
                                <div>
                                    // Mobile: compact dropdown (avoids 8 vertically stacked pills)
                                    <div class="relative sm:hidden mb-4">
                                        <select
                                            aria-label="Select soft fork"
                                            class="w-full appearance-none [color-scheme:dark] bg-[#0a1a2e] text-white/90 text-xs font-medium border border-white/15 rounded-lg pl-3 pr-8 py-2 cursor-pointer focus:outline-none focus:border-[#f7931a]/60 focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 transition-colors"
                                            prop:value=move || selected_history_id.get()
                                            on:change=move |ev| {
                                                set_selected_history_id.set(event_target_value(&ev));
                                            }
                                        >
                                            {curves.iter().map(|c| {
                                                let cid = c.id.clone();
                                                let is_sel = cid == active.id;
                                                let suffix = if c.outcome == "Activated" {
                                                    ""
                                                } else {
                                                    " (Not activated)"
                                                };
                                                let label = format!("{} \u{b7} {}{}", c.bip, c.name, suffix);
                                                view! {
                                                    <option class="bg-[#0a1a2e] text-white" value=cid selected=is_sel>
                                                        {label}
                                                    </option>
                                                }
                                            }).collect::<Vec<_>>()}
                                        </select>
                                        <svg class="absolute right-2.5 top-1/2 -translate-y-1/2 pointer-events-none w-4 h-4 text-white/65" fill="none" stroke="currentColor" viewBox="0 0 24 24" aria-hidden="true">
                                            <path stroke-linecap="round" stroke-linejoin="round" stroke-width="2" d="M19 9l-7 7-7-7"/>
                                        </svg>
                                    </div>

                                    // Tablet / desktop: proposal selector pills
                                    <div class="hidden sm:flex flex-wrap items-center gap-2 mb-5">
                                        {curves.iter().map(|c| {
                                            let cid = c.id.clone();
                                            let cid_click = c.id.clone();
                                            let is_sel = cid == active.id;
                                            let is_failed = c.outcome != "Activated";
                                            let label = format!("{} \u{b7} {}", c.bip, c.name);
                                            let cls = if is_sel {
                                                "px-3 py-1.5 rounded-full text-xs font-semibold bg-[#f7931a] text-black cursor-pointer transition-colors"
                                            } else if is_failed {
                                                "px-3 py-1.5 rounded-full text-xs font-medium bg-alert-tint/10 text-alert-text hover:bg-alert-tint/20 border border-alert-tint/25 cursor-pointer transition-colors"
                                            } else {
                                                "px-3 py-1.5 rounded-full text-xs font-medium bg-white/[0.06] text-white/80 hover:bg-white/15 hover:text-white border border-white/10 cursor-pointer transition-colors"
                                            };
                                            view! {
                                                <button
                                                    type="button"
                                                    class=cls
                                                    on:click=move |_| set_selected_history_id.set(cid_click.clone())
                                                >{label}</button>
                                            }
                                        }).collect::<Vec<_>>()}
                                    </div>

                                    // Selected proposal summary header
                                    <div class="flex flex-col lg:flex-row lg:items-start justify-between gap-4 mb-5 pb-4 border-b border-white/10">
                                        <div class="max-w-2xl">
                                            <div class="flex flex-wrap items-center gap-2 mb-1.5">
                                                <h3 class="text-base sm:text-lg font-bold text-white">
                                                    {format!("{}: {}", active.bip, active.name)}
                                                </h3>
                                                <span class=outcome_cls>{active.outcome.clone()}</span>
                                            </div>
                                            <p class="text-xs sm:text-sm text-white/80 leading-relaxed">
                                                {active.summary.clone()}
                                            </p>
                                            {let spec_links = activation_spec_links(&active.id);
                                            (!spec_links.is_empty()).then(|| view! {
                                                <div class="flex flex-wrap items-center gap-3 mt-2.5">
                                                    {spec_links.iter().map(|(lbl, href)| view! {
                                                        <a
                                                            href=*href
                                                            target="_blank"
                                                            rel="noopener noreferrer"
                                                            class="inline-flex items-center gap-1 text-xs font-medium text-[#f7931a] hover:text-[#f4a949] transition-colors"
                                                        >
                                                            {*lbl}
                                                            <svg class="w-3 h-3" fill="none" stroke="currentColor" viewBox="0 0 24 24" stroke-width="2">
                                                                <path stroke-linecap="round" stroke-linejoin="round" d="M10 6H6a2 2 0 00-2 2v10a2 2 0 002 2h10a2 2 0 002-2v-4M14 4h6m0 0v6m0-6L10 14"/>
                                                            </svg>
                                                        </a>
                                                    }).collect::<Vec<_>>()}
                                                </div>
                                            })}
                                        </div>
                                        <div class="grid grid-cols-2 sm:grid-cols-4 lg:grid-cols-2 gap-2.5 sm:gap-3 shrink-0 lg:w-[290px]">
                                            <div class="bg-[#0a1a2e] border border-white/10 rounded-lg p-2.5">
                                                <div class="flex items-start justify-between gap-1.5 text-[10px] leading-tight uppercase tracking-wider text-white/60">
                                                    <span>"Mechanism"</span>
                                                    <MetricTip tip=horizon_mechanism_tip(&active.id) label="Activation Mechanism"/>
                                                </div>
                                                <div class="text-xs text-white font-semibold mt-1">{active.mechanism.clone()}</div>
                                            </div>
                                            <div class="bg-[#0a1a2e] border border-white/10 rounded-lg p-2.5">
                                                <div class="flex items-start justify-between gap-1.5 text-[10px] leading-tight uppercase tracking-wider text-white/60">
                                                    <span>"Lock-in Pace"</span>
                                                    <MetricTip tip=HORIZON_LOCKIN_PACE label="Lock-in Pace"/>
                                                </div>
                                                <div class="text-xs text-[#f7931a] font-semibold tabular-nums mt-1">{periods_label}</div>
                                            </div>
                                            <div class="bg-[#0a1a2e] border border-white/10 rounded-lg p-2.5">
                                                {let act_label = if act_height.is_some() { "Activation" } else { "Outcome Date" };
                                                let act_aria = if act_height.is_some() { "Activation Height" } else { "Outcome Date" };
                                                view! {
                                                    <div class="flex items-start justify-between gap-1.5 text-[10px] leading-tight uppercase tracking-wider text-white/60">
                                                        <span>{act_label}</span>
                                                        <MetricTip tip=HORIZON_ACTIVATION_HEIGHT label=act_aria/>
                                                    </div>
                                                }}
                                                <div class="text-xs font-mono tabular-nums text-white font-semibold mt-1">
                                                    {match act_height {
                                                        Some(h) => view! {
                                                            <button
                                                                type="button"
                                                                class="text-[#f7931a] hover:underline cursor-pointer"
                                                                on:click=move |_| show_block_detail(h)
                                                            >{format!("#{} ({})", format_number(h), active.activation_date)}</button>
                                                        }.into_any(),
                                                        None => view! { <span>{active.activation_date.clone()}</span> }.into_any(),
                                                    }}
                                                </div>
                                            </div>
                                            <div class="bg-[#0a1a2e] border border-white/10 rounded-lg p-2.5">
                                                <div class="flex items-start justify-between gap-1.5 text-[10px] leading-tight uppercase tracking-wider text-white/60">
                                                    <span>"Signaled Blocks"</span>
                                                    <MetricTip tip=HORIZON_SIGNALED_BLOCKS label="Signaled Blocks"/>
                                                </div>
                                                <div class="text-xs font-mono tabular-nums text-white font-semibold mt-1">{format_number(active.total_signaling_blocks)}</div>
                                            </div>
                                        </div>
                                    </div>
                                </div>
                            }.into_any()
                        }
                        Some(Ok(_)) => view! {
                            <p class="text-xs text-white/65">"No activation history available yet."</p>
                        }.into_any(),
                        Some(Err(_)) => view! {
                            <DataLoadError on_retry=Callback::new(move |_| history_res.refetch())/>
                        }.into_any(),
                        None => view! {
                            <div class="h-36 bg-white/5 rounded-xl animate-pulse"></div>
                        }.into_any(),
                    }}
                </Suspense>

                // Mounted once outside the reactive pill closure so switching
                // soft-fork pills updates the existing ECharts instance in place
                // without leaking DOM/observers or flashing blank.
                <Chart id="chart-horizon-history" option=selected_history_option/>
            </div>
        </section>

        // ===================================================================
        // TAB 3: CONSENSUS PROPOSALS REFERENCE
        // ===================================================================
        <section
            id="section-proposals"
            role="tabpanel"
            aria-labelledby="horizon-tab-proposals"
            class=move || if active_tab.get() == HorizonTab::Proposals { "mb-8" } else { "hidden" }
        >
            <div class="mb-4">
                <div class="flex items-center gap-2">
                    <h2 class="text-lg sm:text-xl font-bold text-white">"Active Consensus Proposals"</h2>
                    <MetricTip tip=HORIZON_PROPOSALS_SECTION label="Active Consensus Proposals"/>
                </div>
                <p class="text-xs sm:text-sm text-white/70 mt-1">
                    "Most Bitcoin protocol proposals spend years in review and are never activated. Each brief states what the proposal changes, what it enables, and what both sides argue without taking a position."
                </p>
            </div>

            <div class="space-y-4">
                {PROPOSALS.iter().enumerate().map(|(i, p)| view! {
                    <ProposalCard
                        proposal=p
                        default_open=i == 0
                        focused_slug=focused_proposal
                        on_jump_live=Callback::new(move |_| select_tab(HorizonTab::Live))
                    />
                }).collect::<Vec<_>>()}
            </div>
        </section>
    }
}
