//! Post-quantum exposure charts: which outputs published a public key.
//!
//! The editorial rule for this page, from `notes/post-quantum-scope.md`:
//! **state what is exposed, never state when it will break.** No qubit counts,
//! no timelines. The measurements are strong enough unaided, and the
//! discipline is what makes the page worth reading beside every other
//! post-quantum page.
//!
//! Organized into two focused tabs beneath a persistent headline strip so
//! readers immediately see actual unspent holdings before diving into ongoing
//! creation flows and key-hygiene signals (both panels remain in SSR HTML for
//! full SEO crawlability):
//! 1. **Current Holdings & Age** (default): live Core-verified unspent exposed
//!    BTC over time (`pq-exposed-stock`), exposed BTC by creation year, and
//!    count-vs-value UTXO composition.
//! 2. **Creation & Key Hygiene**: ongoing creation shares by value and count,
//!    same-tx address reuse & legacy 65-byte uncompressed keys, and raw P2PK
//!    creation counts.

use leptos::prelude::*;
use leptos_meta::*;

use super::components::*;
use super::helpers::{chart_desc, extended_chart_option, use_extended_series};
use super::shared::*;
use crate::chart_memo;
use crate::extras::schema::{static_docs, StaticJsonLd};

#[derive(Clone, Copy, PartialEq, Eq)]
enum PqTab {
    Holdings,
    Flows,
}

impl PqTab {
    fn from_search(search: &str) -> Self {
        let query = search.trim_start_matches('?');
        for pair in query.split('&') {
            if let Some(val) = pair.strip_prefix("tab=") {
                match val {
                    "flows" | "creation" => return Self::Flows,
                    "holdings" | "stock" => return Self::Holdings,
                    _ => {}
                }
            }
        }
        Self::Holdings
    }

    fn from_hash(hash: &str) -> Option<Self> {
        let h = hash.trim_start_matches('#');
        match h {
            "section-holdings"
            | "section-stock-history"
            | "section-snapshot"
            | "card-chart-pq-exposed-stock"
            | "chart-pq-exposed-stock"
            | "card-chart-snapshot-era"
            | "chart-snapshot-era"
            | "card-chart-snapshot-composition"
            | "chart-snapshot-composition" => Some(Self::Holdings),
            "section-flows"
            | "section-exposure"
            | "section-reuse"
            | "card-chart-pq-exposed-value"
            | "chart-pq-exposed-value"
            | "card-chart-pq-exposure"
            | "chart-pq-exposure"
            | "card-chart-same-tx-reuse"
            | "chart-same-tx-reuse"
            | "card-chart-pq-p2pk-creation"
            | "chart-pq-p2pk-creation" => Some(Self::Flows),
            _ => None,
        }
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
                if matches!(self, Self::Flows) {
                    kept.push("tab=flows".to_string());
                }
                let url = if kept.is_empty() {
                    "/observatory/charts/post-quantum".to_string()
                } else {
                    format!(
                        "/observatory/charts/post-quantum?{}",
                        kept.join("&")
                    )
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

/// Thousands separators, because every figure in this section is large enough
/// to be misread by an order of magnitude without them.
fn thousands(n: u64) -> String {
    n.to_string()
        .as_bytes()
        .rchunks(3)
        .rev()
        .map(|c| String::from_utf8_lossy(c).to_string())
        .collect::<Vec<_>>()
        .join(",")
}

/// Post-quantum exposure page.
#[component]
pub fn PostQuantumChartsPage() -> impl IntoView {
    use crate::stats::charts::utxo_snapshot_data as snap;

    let state = expect_context::<ObservatoryState>();
    let range = state.range;
    let overlay_flags = state.overlay_flags;
    let dashboard_data = state.dashboard_data;
    let extended_res = use_extended_series(&state, true);
    let pq_stock_option = extended_chart_option(
        extended_res,
        &state,
        crate::stats::charts::pq_exposed_stock_chart,
    );
    let reuse_option = extended_chart_option(
        extended_res,
        &state,
        crate::stats::charts::same_tx_reuse_chart,
    );
    let pq_spend_count = LocalResource::new(move || async move {
        crate::stats::server_fns::fetch_quantum_safe_count().await
    });

    // Initialize from `search` only so SSR and hydration always agree (servers
    // never receive URL fragments); `#hash` routing runs in the Effect below.
    let location = leptos_router::hooks::use_location();
    let initial_tab = PqTab::from_search(&location.search.get_untracked());
    let (active_tab, set_active_tab) = signal(initial_tab);
    let select_tab = move |tab: PqTab| {
        set_active_tab.set(tab);
        #[cfg(feature = "hydrate")]
        tab.sync_url();
    };

    // React to hash navigation (e.g., clicking a chart in the left Chart Drawer
    // that lives in the inactive tab, or arriving via a deep link).
    Effect::new(move |_| {
        let h = location.hash.get();
        if let Some(target) = PqTab::from_hash(&h) {
            if target != active_tab.get_untracked() {
                set_active_tab.set(target);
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

    // This section defaults to ALL, not to the observatory's 1Y.
    // Every chart here is a seventeen-year story: P2PK creation collapsed in
    // 2012 and Taproot arrived in 2021, so a one-year window opens on the
    // flattest part of each curve. An explicit `?range=` in the URL always wins.
    let set_range = state.set_range;
    Effect::new(move |ran_before: Option<()>| {
        if ran_before.is_some() {
            return;
        }
        let explicit = leptos_router::hooks::use_query_map()
            .read_untracked()
            .get("range")
            .is_some_and(|r| !r.is_empty());
        if !explicit {
            set_range.set("all".to_string());
        }
    });

    let exposed_utxos = snap::exposed_utxos();
    let exposed_btc = snap::exposed_sats() as f64 / 1e8;
    let pct_utxos = 100.0 * exposed_utxos as f64 / snap::TOTAL_UTXOS as f64;
    let pct_value =
        100.0 * snap::exposed_sats() as f64 / snap::TOTAL_SATS as f64;

    let era_option = Signal::derive(|| {
        serde_json::to_string(
            &crate::stats::charts::snapshot_exposed_by_year_chart(),
        )
        .unwrap_or_default()
    });
    let composition_option = Signal::derive(|| {
        serde_json::to_string(
            &crate::stats::charts::snapshot_composition_chart(),
        )
        .unwrap_or_default()
    });

    let value_option = chart_memo!(
        dashboard_data,
        range,
        overlay_flags,
        |blocks| crate::stats::charts::pq_exposed_value_chart(blocks),
        |days| crate::stats::charts::pq_exposed_value_chart_daily(days)
    );
    let exposure_option = chart_memo!(
        dashboard_data,
        range,
        overlay_flags,
        |blocks| crate::stats::charts::pq_exposure_chart(blocks),
        |days| crate::stats::charts::pq_exposure_chart_daily(days)
    );
    let p2pk_option = chart_memo!(
        dashboard_data,
        range,
        overlay_flags,
        |blocks| crate::stats::charts::pq_p2pk_creation_chart(blocks),
        |days| crate::stats::charts::pq_p2pk_creation_chart_daily(days)
    );

    view! {
        <Title text="Bitcoin Post-Quantum Exposure: Which Outputs Publish a Public Key | We Hodl BTC"/>
        <Meta name="description" content="Which Bitcoin outputs publish a public key on chain, measured from my own node. 55,611,217 unspent outputs hold 1,935,871 BTC with their key already exposed."/>
        <crate::extras::schema::SocialMeta
            title="Bitcoin Post-Quantum Exposure: Which Outputs Publish a Public Key | We Hodl BTC"
            description="Which Bitcoin outputs publish a public key on chain, measured from an archival Bitcoin Core node's UTXO set and live per-block deltas."
            url="https://www.wehodlbtc.com/observatory/charts/post-quantum"
        />
        <Link rel="canonical" href="https://www.wehodlbtc.com/observatory/charts/post-quantum"/>
        <StaticJsonLd doc=static_docs::DATASET_POST_QUANTUM/>
        <ChartPageLayout
            title="Post-Quantum"
            description="Public key exposure across unspent holdings, creation flows, and address reuse"
            hide_methodology=true
            seo_text="Quantum risk in Bitcoin is a question about public keys rather than addresses. An algorithm that recovers a private key from a public key only matters for coins whose public key has appeared on chain. Three output types publish one the moment they are created: P2PK and bare multisig carry keys in the output script, and a Taproot output is itself a tweaked public key. P2PKH, P2SH, P2WPKH and P2WSH publish only a hash, and reveal a key when they are spent. The holdings view tracks live unspent BTC in key-exposing outputs block by block from genesis alongside a full dumptxoutset snapshot taken at block 975,464 and reconciled to the satoshi against Bitcoin Core's own accounting: 55,611,217 unspent outputs carry a public key and hold 1,935,871 BTC between them, 88% of it placed there before 2013. The creation and key hygiene view tracks ongoing output creation shares by value and count alongside same-transaction address reuse and legacy 65-byte uncompressed public keys. Everything here is measured from my own Bitcoin node and says nothing about when or whether any of it becomes exploitable."
            intro=move || {
                let snapshot_explainer = format!(
                    "Full UTXO set snapshot taken on {} at block #{} ({} unspent outputs reconciled to the satoshi from my own node). The chart below tracks live holdings up to the latest block.",
                    snap::TAKEN,
                    thousands(snap::BASE_HEIGHT),
                    thousands(snap::TOTAL_UTXOS),
                );
                let snapshot_explainer_right = snapshot_explainer.clone();
                view! {
                // Unified headline summary + collapsible methodology card (compact on mobile)
                <div class="rounded-2xl border border-white/10 bg-[#0d2137] mb-4">
                    <div class="grid grid-cols-2 divide-x divide-white/[0.08]">
                        <div class="px-3.5 py-3 sm:px-5 sm:py-3.5 min-w-0">
                            <div class="flex flex-wrap items-baseline gap-x-2 gap-y-0.5">
                                <div class="text-base sm:text-xl font-bold font-mono tabular-nums text-[#f7931a]">
                                    <span class="sm:hidden">{format!("{:.2}M BTC", exposed_btc / 1_000_000.0)}</span>
                                    <span class="hidden sm:inline">{format!("{} BTC", thousands(exposed_btc as u64))}</span>
                                </div>
                                <span class="text-xs font-mono tabular-nums text-white/65">
                                    {format!("({pct_value:.1}%)")}
                                </span>
                                <span
                                    tabindex="0"
                                    class="group/snap relative hidden sm:inline-flex items-center gap-1 ml-auto shrink-0 text-[11px] uppercase tracking-wider text-white/55 hover:text-white/85 focus-visible:text-white/90 focus-visible:outline-none cursor-help transition-colors"
                                >
                                    <span class="border-b border-dotted border-white/30 group-hover/snap:border-[#f7931a]/70">
                                        "Snapshot \u{00b7} " {snap::taken_short()}
                                    </span>
                                    <svg class="w-3 h-3 text-white/45 group-hover/snap:text-[#f7931a] shrink-0 transition-colors" fill="none" stroke="currentColor" viewBox="0 0 24 24" stroke-width="2" aria-hidden="true">
                                        <path stroke-linecap="round" stroke-linejoin="round" d="M13 16h-1v-4h-1m1-4h.01M21 12a9 9 0 11-18 0 9 9 0 0118 0z"/>
                                    </svg>
                                    <span
                                        role="tooltip"
                                        class="pointer-events-none opacity-0 translate-y-0.5 group-hover/snap:opacity-100 group-hover/snap:translate-y-0 group-focus-visible/snap:opacity-100 group-focus-visible/snap:translate-y-0 transition-all duration-150 absolute right-0 top-full mt-2 z-30 w-72 rounded-xl bg-[#091829] border border-white/15 px-3 py-2.5 text-[11.5px] normal-case tracking-normal font-normal leading-relaxed text-white/80 shadow-2xl ring-1 ring-black/30 text-left"
                                    >
                                        {snapshot_explainer.clone()}
                                    </span>
                                </span>
                            </div>
                            <div class="text-xs text-white/70 mt-0.5">
                                <span class="sm:hidden">"key-publishing UTXOs"</span>
                                <span class="hidden sm:inline">"held in key-publishing UTXOs (88% created before 2013)"</span>
                            </div>
                        </div>
                        <div class="px-3.5 py-3 sm:px-5 sm:py-3.5 min-w-0">
                            <div class="flex flex-wrap items-baseline gap-x-2 gap-y-0.5">
                                <div class="text-base sm:text-xl font-bold font-mono tabular-nums text-white">
                                    <span class="sm:hidden">{format!("{:.1}M", exposed_utxos as f64 / 1_000_000.0)}</span>
                                    <span class="hidden sm:inline">{thousands(exposed_utxos)}</span>
                                </div>
                                <span class="text-xs font-mono tabular-nums text-white/65">
                                    {format!("({pct_utxos:.1}%)")}
                                </span>
                                <span
                                    tabindex="0"
                                    class="group/snap relative hidden sm:inline-flex items-center gap-1 ml-auto shrink-0 text-[11px] uppercase tracking-wider text-white/55 hover:text-white/85 focus-visible:text-white/90 focus-visible:outline-none cursor-help transition-colors"
                                >
                                    <span class="border-b border-dotted border-white/30 group-hover/snap:border-[#f7931a]/70">
                                        "Snapshot \u{00b7} " {snap::taken_short()}
                                    </span>
                                    <svg class="w-3 h-3 text-white/45 group-hover/snap:text-[#f7931a] shrink-0 transition-colors" fill="none" stroke="currentColor" viewBox="0 0 24 24" stroke-width="2" aria-hidden="true">
                                        <path stroke-linecap="round" stroke-linejoin="round" d="M13 16h-1v-4h-1m1-4h.01M21 12a9 9 0 11-18 0 9 9 0 0118 0z"/>
                                    </svg>
                                    <span
                                        role="tooltip"
                                        class="pointer-events-none opacity-0 translate-y-0.5 group-hover/snap:opacity-100 group-hover/snap:translate-y-0 group-focus-visible/snap:opacity-100 group-focus-visible/snap:translate-y-0 transition-all duration-150 absolute right-0 top-full mt-2 z-30 w-72 rounded-xl bg-[#091829] border border-white/15 px-3 py-2.5 text-[11.5px] normal-case tracking-normal font-normal leading-relaxed text-white/80 shadow-2xl ring-1 ring-black/30 text-left"
                                    >
                                        {snapshot_explainer_right.clone()}
                                    </span>
                                </span>
                            </div>
                            <div class="text-xs text-white/70 mt-0.5">
                                <span class="sm:hidden">"exposed outputs"</span>
                                <span class="hidden sm:inline">"unspent outputs with a public key already published on chain"</span>
                            </div>
                        </div>
                    </div>

                    <div class="border-t border-white/[0.08] px-3.5 sm:px-5 py-2.5 flex flex-wrap items-center justify-between gap-2 bg-white/[0.015]">
                        <div class="flex items-center gap-2 text-xs text-white/75 min-w-0">
                            <span class="inline-block w-2 h-2 rounded-full bg-cyan-400 shrink-0" aria-hidden="true"></span>
                            <span class="text-white/90 font-medium">"Experimental PQ script spends:"</span>
                            <span class="font-mono tabular-nums text-cyan-200">
                                {move || match pq_spend_count.get() {
                                    Some(Ok(n)) if n > 0 => format!("{} detected on chain", thousands(n)),
                                    Some(Ok(_)) | Some(Err(_)) => "live detection active".to_string(),
                                    None => "checking...".to_string(),
                                }}
                            </span>
                        </div>
                        <div class="flex flex-wrap items-center gap-3 sm:gap-4">
                            <a
                                href="/observatory/learn/post-quantum"
                                class="text-xs font-semibold text-white/90 hover:text-[#f7931a] focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 rounded px-1 -mx-1 whitespace-nowrap transition-colors"
                            >
                                "How SHRINCS & P2MR work \u{2192}"
                            </a>
                            <a
                                href="/observatory/lookout?type=quantum_safe&window=all"
                                class="text-xs font-medium text-[#f7931a] hover:text-[#f7931a]/85 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 rounded px-1 -mx-1 whitespace-nowrap transition-colors"
                            >
                                "View in The Lookout \u{2192}"
                            </a>
                        </div>
                    </div>

                    <details class="group border-t border-white/[0.08]">
                        <summary class="cursor-pointer list-none select-none rounded-b-2xl group-open:rounded-b-none px-3.5 sm:px-5 py-2.5 flex items-center justify-between gap-3 hover:bg-white/[0.03] focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-[#f7931a]/70 [&::-webkit-details-marker]:hidden">
                            <span class="hidden sm:inline text-xs text-white/70 leading-relaxed">
                                "Measures public keys published on chain ("
                                <strong class="text-white/90">"unspent holdings"</strong>
                                ", "
                                <strong class="text-white/90">"creation flows"</strong>
                                ", and "
                                <strong class="text-white/90">"same-tx reuse"</strong>
                                "). States what is exposed, never when or whether it becomes exploitable."
                            </span>
                            <span class="sm:hidden text-xs text-white/70 whitespace-nowrap truncate">
                                <span class="font-mono text-white/85">{snap::taken_short()}</span>
                                " \u{00b7} 88% pre-2013"
                            </span>
                            <span class="shrink-0 text-xs font-medium text-[#f7931a] whitespace-nowrap">
                                "Methodology & scope"
                                <span class="inline-block ml-1 transition-transform group-open:rotate-180" aria-hidden="true">
                                    "\u{25be}"
                                </span>
                            </span>
                        </summary>
                        <div class="px-3.5 sm:px-5 pb-4 pt-3 border-t border-white/[0.08] text-xs sm:text-sm text-white/75 leading-relaxed space-y-2.5">
                            <p>
                                <strong class="text-white/90">"Exposure by construction: "</strong>
                                "Three output types publish a public key the moment they are created: P2PK, bare multisig, and Taproot (P2TR, whose output is a tweaked x-only public key). Hash-based formats (P2PKH, P2SH, P2WPKH, P2WSH) publish only a hash and reveal a key only when spent."
                            </p>
                            <p>
                                <strong class="text-white/90">"Holdings vs. creation flows: "</strong>
                                "Current Holdings & Age tracks actual unspent coins still sitting in the UTXO set, reconstructed block by block from genesis and paired with a full Bitcoin Core "
                                <code class="text-white/85">"dumptxoutset"</code>
                                " snapshot taken on "{snap::TAKEN}" at block "{thousands(snap::BASE_HEIGHT)}
                                " ("{thousands(snap::TOTAL_UTXOS)}" outputs reconciled to the satoshi). Creation & Key Hygiene measures newly created outputs and same-transaction address reuse."
                            </p>
                            <p>
                                <strong class="text-white/90">"Not a count of bitcoin at risk: "</strong>
                                "Cross-transaction address reuse (receiving again to a hash-based address after a prior spend) is not counted in the construction figures, so those numbers are a floor for total key exposure. Creation-year bars show when an output was created, not whether its owner still holds the key. Nothing on this page predicts quantum timelines."
                            </p>
                        </div>
                    </details>
                </div>

                // Sleek underline 2-tab bar (matches ObservatoryNav) with ARIA & arrow-key support
                <div class="flex flex-col sm:flex-row sm:items-end justify-between gap-2 border-b border-white/10 mb-4">
                    <div
                        role="tablist"
                        aria-label="Post-Quantum views"
                        class="flex items-center gap-5 sm:gap-6 overflow-x-auto scrollbar-hide -mb-px"
                        on:keydown=move |ev: leptos::ev::KeyboardEvent| {
                            if matches!(ev.key().as_str(), "ArrowLeft" | "ArrowRight") {
                                ev.prevent_default();
                                let next = match active_tab.get_untracked() {
                                    PqTab::Holdings => PqTab::Flows,
                                    PqTab::Flows => PqTab::Holdings,
                                };
                                select_tab(next);
                            }
                        }
                    >
                        <button
                            id="pq-tab-holdings"
                            type="button"
                            role="tab"
                            aria-controls="section-holdings"
                            aria-selected=move || if active_tab.get() == PqTab::Holdings { "true" } else { "false" }
                            on:click=move |_| select_tab(PqTab::Holdings)
                            class=move || if active_tab.get() == PqTab::Holdings {
                                "inline-flex items-center gap-1.5 text-xs sm:text-sm font-semibold text-[#f7931a] border-b-2 border-[#f7931a] pb-2.5 whitespace-nowrap cursor-pointer focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 rounded-sm transition-colors"
                            } else {
                                "inline-flex items-center gap-1.5 text-xs sm:text-sm font-medium text-white/70 hover:text-white border-b-2 border-transparent pb-2.5 whitespace-nowrap cursor-pointer focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 rounded-sm transition-colors"
                            }
                        >
                            "Current Holdings & Age"
                            <span class="text-[11px] font-mono text-white/60">"3"</span>
                        </button>
                        <button
                            id="pq-tab-flows"
                            type="button"
                            role="tab"
                            aria-controls="section-flows"
                            aria-selected=move || if active_tab.get() == PqTab::Flows { "true" } else { "false" }
                            on:click=move |_| select_tab(PqTab::Flows)
                            class=move || if active_tab.get() == PqTab::Flows {
                                "inline-flex items-center gap-1.5 text-xs sm:text-sm font-semibold text-[#f7931a] border-b-2 border-[#f7931a] pb-2.5 whitespace-nowrap cursor-pointer focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 rounded-sm transition-colors"
                            } else {
                                "inline-flex items-center gap-1.5 text-xs sm:text-sm font-medium text-white/70 hover:text-white border-b-2 border-transparent pb-2.5 whitespace-nowrap cursor-pointer focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 rounded-sm transition-colors"
                            }
                        >
                            "Creation & Key Hygiene"
                            <span class="text-[11px] font-mono text-white/60">"4"</span>
                        </button>
                    </div>
                    <span class="hidden sm:inline text-xs text-white/65 pb-2">
                        "Full-supply UTXO value: "
                        <a href="/observatory/chart/utxo-value-by-type" class="text-[#f7931a] hover:underline">
                            "UTXO Set Value by Script Type \u{2192}"
                        </a>
                    </span>
                </div>
                }
            }
        >
            {move || {
                let dash_err = matches!(dashboard_data.get(), Some((_, Err(_))));
                let ext_err = matches!(extended_res.get(), Some((_, Err(_))));
                if dash_err || ext_err {
                    Some(view! {
                        <DataLoadError on_retry=Callback::new(move |_| {
                            dashboard_data.refetch();
                            extended_res.refetch();
                        })/>
                    })
                } else {
                    None
                }
            }}

            // =================================================================
            // TAB 1: CURRENT HOLDINGS & AGE (UNSPENT STOCK + SNAPSHOT COHORTS)
            // =================================================================
            <section
                id="section-holdings"
                role="tabpanel"
                aria-labelledby="pq-tab-holdings"
                class=move || if active_tab.get() == PqTab::Holdings { "space-y-8" } else { "hidden" }
            >
                <ChartCard
                    title="Quantum-Exposed BTC Over Time"
                    description=chart_desc(
                        range,
                        "Unspent BTC held in output types that publish a public key at creation (P2PK, Taproot, bare multisig), tracked block by block",
                        "Unspent BTC held in key-exposed output types (P2PK, Taproot, bare multisig) at the close of each UTC day",
                    )
                    chart_id="chart-pq-exposed-stock"
                    option=pq_stock_option
                />

                <div id="card-chart-snapshot-era" class="rounded-2xl border border-white/10 bg-[#0d2137] p-5 lg:p-6">
                    <div class="flex flex-wrap items-baseline gap-x-3 gap-y-1">
                        <h3 class="text-base sm:text-lg font-semibold text-white">
                            "Exposed Bitcoin by the Year It Was Created"
                        </h3>
                        <span class="sm:ml-auto shrink-0 text-[10px] uppercase tracking-wider tabular-nums text-white/60 border border-white/15 rounded-md px-2 py-0.5">
                            {format!("Snapshot \u{b7} Block {} ({})", thousands(snap::BASE_HEIGHT), snap::taken_short())}
                        </span>
                    </div>
                    <p class="text-xs sm:text-sm text-white/65 mt-1 mb-3 text-pretty">
                        "Unspent bitcoin sitting in key-publishing outputs, grouped by the year the output was created."
                    </p>
                    <Chart id="chart-snapshot-era" option=era_option class="w-full h-[380px]"/>
                    <ChartNote>
                        "34,178 outputs created in Bitcoin's first four years hold 1.71 million BTC between them: 88% of all the exposed bitcoin, and 8.5% of every bitcoin that exists. The dashed line is a running total, measured against all the exposed bitcoin: 60% of it was already sitting in its output by the end of 2009, 88% by 2011, and then it barely moves for a decade. Almost all of it is P2PK, block rewards paid straight to a raw public key, which is simply how mined coins were paid out in the earliest years."
                    </ChartNote>
                </div>

                <div id="card-chart-snapshot-composition" class="rounded-2xl border border-white/10 bg-[#0d2137] p-5 lg:p-6">
                    <div class="flex flex-wrap items-baseline gap-x-3 gap-y-1">
                        <h3 class="text-base sm:text-lg font-semibold text-white">
                            "The UTXO Set by Output Type"
                        </h3>
                        <span class="sm:ml-auto shrink-0 text-[10px] uppercase tracking-wider tabular-nums text-white/60 border border-white/15 rounded-md px-2 py-0.5">
                            {format!("Snapshot \u{b7} Block {} ({})", thousands(snap::BASE_HEIGHT), snap::taken_short())}
                        </span>
                    </div>
                    <p class="text-xs sm:text-sm text-white/65 mt-1 mb-3 text-pretty">
                        "Every output type in the UTXO set, comparing share of output count against share of bitcoin value. Orange bars publish a public key at creation; gray bars publish only a hash."
                    </p>
                    <Chart id="chart-snapshot-composition" option=composition_option class="w-full h-[360px]"/>
                    <ChartNote>
                        "Counting outputs and weighing them give opposite answers, and the two types that publish a key are where they diverge most. P2PK, the original format that pays straight to a public key with no address in between, is 0.03% of unspent outputs and 8.5% of the bitcoin in them: 44,513 outputs averaging 38.5 BTC each. Taproot runs the other way, holding a third of the outputs and roughly one percent of the value, averaging 0.004 BTC apiece, which is the size of a typical inscription or dust output rather than a stored balance."
                    </ChartNote>
                </div>
            </section>

            // =================================================================
            // TAB 2: CREATION FLOWS & KEY HYGIENE
            // =================================================================
            <section
                id="section-flows"
                role="tabpanel"
                aria-labelledby="pq-tab-flows"
                class=move || if active_tab.get() == PqTab::Flows { "space-y-8" } else { "hidden" }
            >
                <ChartCard
                    title="Value Exposed by Construction"
                    description=chart_desc(
                        range,
                        "Share of the bitcoin each block creates that lands in outputs publishing a public key",
                        "Share of the bitcoin created each day that lands in outputs publishing a public key",
                    )
                    chart_id="chart-pq-exposed-value"
                    option=value_option
                />
                <ChartCard
                    title="Exposure by Construction"
                    description=chart_desc(
                        range,
                        "Share of outputs created whose public key is on chain from the moment they exist",
                        "Share of outputs created whose public key is on chain, totaled over each day",
                    )
                    chart_id="chart-pq-exposure"
                    option=exposure_option
                />
                <ChartCard
                    title="Same-TX Address Reuse & Uncompressed Keys"
                    description=chart_desc(
                        range,
                        "Transactions paying back to one of their own input scripts, alongside legacy uncompressed 65-byte public keys in P2PK outputs and P2PKH inputs",
                        "Daily totals of same-transaction address reuse and legacy uncompressed 65-byte public keys",
                    )
                    chart_id="chart-same-tx-reuse"
                    option=reuse_option
                />
                <ChartCard
                    title="P2PK Outputs Created"
                    description=chart_desc(
                        range,
                        "Outputs paying a raw public key, the oldest exposed form, still created today",
                        "Outputs paying a raw public key, averaged per block over each day",
                    )
                    chart_id="chart-pq-p2pk-creation"
                    option=p2pk_option
                />

                <div class="rounded-xl border border-white/10 bg-[#0d2137] px-5 py-3.5 text-xs sm:text-sm text-white/70 leading-relaxed">
                    "Taproot is the largest exposed-by-construction type by output count, and its exposure is structural rather than a flaw: putting a tweaked key in the output is what keeps Taproot compact and makes cooperative spends look like single-signature payments. See also "
                    <a href="/observatory/chart/taproot" class="text-[#f7931a] hover:underline">
                        "Taproot Outputs"
                    </a>
                    " and "
                    <a href="/observatory/chart/utxo-value-by-type" class="text-[#f7931a] hover:underline">
                        "UTXO Set Value by Script Type"
                    </a>
                    ". For practical wallet hygiene around address formats and avoiding reuse, see the "
                    <a href="/faq#bitcoin-address-formats" class="text-[#f7931a] hover:underline">
                        "Address Formats FAQ"
                    </a>
                    "."
                </div>
            </section>
        </ChartPageLayout>
    }
}

/// The paragraph under a chart: collapsed on a phone, open on a desktop.
///
/// See `style/tailwind.css` for the half of this that decides which.
#[component]
fn ChartNote(children: Children) -> impl IntoView {
    view! {
        <details class="note group mt-3">
            <summary class="cursor-pointer list-none select-none text-xs text-[#f7931a] py-1 [&::-webkit-details-marker]:hidden">
                "What this shows"
                <span class="inline-block ml-1 transition-transform group-open:rotate-180">
                    "\u{25be}"
                </span>
            </summary>
            <div class="note-body text-xs sm:text-sm text-white/75 leading-relaxed">
                {children()}
            </div>
        </details>
    }
}
