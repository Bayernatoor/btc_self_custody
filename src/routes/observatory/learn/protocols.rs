//! Protocol Guide: technical reference for Bitcoin data embedding protocols.
//! Route: /observatory/learn/protocols

use crate::extras::schema::{static_docs, StaticJsonLd};
use leptos::prelude::*;
use leptos_meta::*;

// ---------------------------------------------------------------------------
// Protocol data (strict chronological order)
// ---------------------------------------------------------------------------

struct Protocol {
    id: &'static str,
    name: &'static str,
    date: &'static str,
    start_height: Option<&'static str>,
    storage: &'static str,
    signature: &'static str,
    color: &'static str,
    summary: &'static str,
    mechanism: &'static str,
    chain_note: &'static str,
    status: &'static str,
    utxo_prunable: bool,
    witness_discount: bool,
    asset_model: &'static str,
}

const PROTOCOLS: &[Protocol] = &[
    Protocol {
        id: "omni",
        name: "Omni Layer",
        date: "2013-07",
        start_height: None,
        storage: "OP_RETURN",
        signature: "OP_RETURN ... 6f6d6e69 (\"omni\")",
        color: "#6897b8",
        summary: "One of the earliest token protocols on Bitcoin, originally launched as Mastercoin in 2013. Tether (USDT) first launched on Omni in 2014 before volume migrated primarily to Ethereum and Tron.",
        mechanism: "Encodes binary token commands (send, issue, trade) inside OP_RETURN outputs prefixed by the 4-byte ASCII marker \"omni\". Early pre-OP_RETURN versions used Class A/B bare multisig encodings. Omni-aware indexers replay these messages to derive balances.",
        chain_note: "During 2017–2018, Omni accounted for a large share of all Bitcoin OP_RETURN traffic, driven predominantly by Tether settlements.",
        status: "Low activity",
        utxo_prunable: true,
        witness_discount: false,
        asset_model: "Fungible",
    },
    Protocol {
        id: "counterparty",
        name: "Counterparty",
        date: "2014-01",
        start_height: None,
        storage: "OP_RETURN",
        signature: "OP_RETURN: cleartext or RC4(vin[0].txid) -> \"CNTRPRTY\"",
        color: "#d99b43",
        summary: "Bootstrapped XCP via proof-of-burn (~2,100 BTC sent to a provably unspendable address) and enabled user-issued assets, a built-in decentralized exchange, and early digital collectibles on Bitcoin.",
        mechanism: "Embeds protocol payloads prefixed with \"CNTRPRTY\" inside OP_RETURN outputs (and historically bare multisig or pubkeyhash encodings). Since 2014, mainnet payloads are typically RC4-obfuscated using vin[0].txid as the decryption key.",
        chain_note: "The ~2,100 BTC burned to create XCP was worth roughly $1.8M in early 2014. The Observatory detects both cleartext and RC4-encrypted OP_RETURN payloads.",
        status: "Some activity",
        utxo_prunable: true,
        witness_discount: false,
        asset_model: "Fungible & NFTs",
    },
    Protocol {
        id: "ordinals",
        name: "Ordinals (Inscriptions)",
        date: "2023-01",
        start_height: Some("#767,430"),
        storage: "Witness Data",
        signature: "OP_FALSE OP_IF OP_PUSH3 \"ord\" [mime] OP_0 [data] OP_ENDIF",
        color: "#9d8ec4",
        summary: "Created by Casey Rodarmor. Pairs ordinal numbering of individual satoshis with arbitrary payloads (images, text, HTML, audio) inscribed inside Taproot witness scripts.",
        mechanism: "A commit transaction funds a Taproot script-path output; the reveal transaction spends it, placing the payload inside an unexecuted OP_FALSE OP_IF ... OP_ENDIF witness envelope. Because witness bytes count at 1/4 weight, inscriptions receive the 75% SegWit weight discount.",
        chain_note: "The earliest inscription detected on this node sits in block #767,430 (14 Dec 2022, 833 bytes). Seven weeks later, block #774,628 carried a single 3,938,161-byte inscription filling nearly the entire block.",
        status: "Active",
        utxo_prunable: true,
        witness_discount: true,
        asset_model: "Non-fungible / data",
    },
    Protocol {
        id: "brc20",
        name: "BRC-20",
        date: "2023-03",
        start_height: None,
        storage: "Witness (JSON)",
        signature: "Ordinals envelope containing {\"p\":\"brc-20\",\"op\":...}",
        color: "#6eaa8b",
        summary: "An experimental fungible-token convention layered on top of Ordinals inscriptions using plain-text JSON messages for deploy, mint, and transfer operations.",
        mechanism: "Each operation is a standard Ordinals inscription carrying JSON text (e.g., {\"p\":\"brc-20\",\"op\":\"mint\",\"tick\":\"ordi\",\"amt\":\"1000\"}). Bitcoin consensus does not validate BRC-20 state; off-chain indexers interpret inscription order to compute account balances.",
        chain_note: "BRC-20 is a strict subset of Inscriptions and was a primary driver of mempool congestion and elevated fee rates in mid-2023. Indexer rule divergence can produce conflicting balance views.",
        status: "Active",
        utxo_prunable: true,
        witness_discount: true,
        asset_model: "Fungible",
    },
    Protocol {
        id: "stamps",
        name: "Bitcoin Stamps / SRC-20",
        date: "2023-03",
        start_height: Some("#779,652"),
        storage: "Bare Multisig",
        signature: "1-of-3 bare multisig: RC4(vin[0].txid, pk0[1..32])[2..8] == \"stamp:\"",
        color: "#94a3b8",
        summary: "Embeds image and SRC-20 token payloads inside unspent bare multisig output scripts rather than witness data, deliberately placing data in the live UTXO set instead of prunable witness fields.",
        mechanism: "Creates 1-of-3 bare multisig outputs where fake 33-byte public keys carry RC4-encrypted payload chunks keyed by vin[0].txid, preceded by a 2-byte big-endian length and \"stamp:\" header. Because these fake keys have no known private key, the outputs remain unspent in every node's UTXO set indefinitely.",
        chain_note: "Emerged in March 2023 in response to debates around pruning witness data. Unlike OP_RETURN or witness inscriptions, Stamps outputs directly expand the permanent UTXO set.",
        status: "Active",
        utxo_prunable: false,
        witness_discount: false,
        asset_model: "NFTs & SRC-20",
    },
    Protocol {
        id: "runes",
        name: "Runes",
        date: "2024-04",
        start_height: Some("#840,000"),
        storage: "OP_RETURN",
        signature: "OP_RETURN OP_13 (0x6a 0x5d) [LEB128 runestone payload]",
        color: "#d47878",
        summary: "A UTXO-native fungible token protocol created by Casey Rodarmor as a lighter-footprint alternative to BRC-20, activating at Bitcoin's fourth halving (block #840,000).",
        mechanism: "Stores a compact varint-encoded \"runestone\" message in an OP_RETURN OP_13 output specifying etchings, mints, and edicts. Balances live directly on UTXOs and move through standard UTXO spending rather than account-style inscription parsing.",
        chain_note: "The simultaneous fourth halving and Runes launch at block #840,000 triggered a historic fee spike above 1,000 sat/vB as users competed to etch the earliest token tickers.",
        status: "Active",
        utxo_prunable: true,
        witness_discount: false,
        asset_model: "Fungible",
    },
];

// ---------------------------------------------------------------------------
// Page component
// ---------------------------------------------------------------------------

#[component]
pub fn ProtocolGuidePage() -> impl IntoView {
    view! {
        <Title text="Bitcoin Embedding Protocols Technical Guide | We Hodl BTC"/>
        <Meta name="description" content="Technical guide to Bitcoin data-embedding protocols: Omni Layer, Counterparty, Ordinals inscriptions, BRC-20, Stamps, and Runes."/>
        <crate::extras::schema::SocialMeta
            title="Bitcoin Embedding Protocols Technical Guide | We Hodl BTC"
            description="Technical guide to data embedding protocols on Bitcoin: Omni Layer, Counterparty, Ordinals inscriptions, BRC-20, Stamps, and Runes."
            url="https://www.wehodlbtc.com/observatory/learn/protocols"
            image="https://www.wehodlbtc.com/api/stats/og/page/learn-protocols.png"
            og_type="article"
        />
        <Link rel="canonical" href="https://www.wehodlbtc.com/observatory/learn/protocols"/>
        <StaticJsonLd doc=static_docs::ARTICLE_PROTOCOLS/>
        <crate::extras::schema::JsonLd data=crate::extras::schema::observatory_breadcrumbs(&[
            ("Learn", "/observatory/learn"),
            ("Bitcoin Embedding Protocols", ""),
        ])/>

        <crate::routes::observatory::shared::ObservatoryPageHeader
            title="Bitcoin Embedding Protocols"
            description="Technical comparison of how non-payment protocols store data inside Bitcoin transactions"
        />

        <div class="pb-16 space-y-6">

            // ── At-a-Glance Strip ────────────────────────────────
            <div class="grid grid-cols-2 lg:grid-cols-4 gap-3">
                <SpecStat
                    label="Cataloged Protocols"
                    value="6 Protocols"
                    sub="Omni · Counterparty · Ordinals · BRC-20 · Stamps · Runes"
                />
                <SpecStat
                    label="Storage Surfaces"
                    value="3 Layers"
                    sub="OP_RETURN · Witness Data · Bare Multisig"
                />
                <SpecStat
                    label="UTXO-Set Safe"
                    value="5 of 6"
                    sub="Only bare multisig Stamps bloat the live UTXO set"
                />
                <SpecStat
                    label="Witness Discount"
                    value="2 of 6"
                    sub="Ordinals & BRC-20 pay 1/4 weight per byte"
                />
            </div>

            // ── Mobile / Tablet Jump Bar ─────────────────────────
            <nav
                aria-label="Protocol guide sections"
                class="lg:hidden flex items-center gap-2 overflow-x-auto scrollbar-hide pb-1"
            >
                <a
                    href="#comparison"
                    class="shrink-0 px-3 py-1.5 rounded-full text-xs font-medium bg-[#0d2137] border border-white/10 text-white/75 hover:text-[#f7931a] hover:border-[#f7931a]/40 transition-colors"
                >
                    "Comparison"
                </a>
                <a
                    href="#timeline"
                    class="shrink-0 px-3 py-1.5 rounded-full text-xs font-medium bg-[#0d2137] border border-white/10 text-white/75 hover:text-[#f7931a] hover:border-[#f7931a]/40 transition-colors"
                >
                    "Timeline"
                </a>
                {PROTOCOLS.iter().map(|p| view! {
                    <a
                        href=format!("#protocol-{}", p.id)
                        class="shrink-0 px-3 py-1.5 rounded-full text-xs font-medium bg-[#0d2137] border border-white/10 text-white/75 hover:text-[#f7931a] hover:border-[#f7931a]/40 transition-colors"
                    >
                        {p.name}
                    </a>
                }).collect_view()}
            </nav>

            // ── Main Content + Sticky Desktop Sidebar ────────────
            <div class="grid grid-cols-1 lg:grid-cols-[13.5rem_1fr] gap-6 items-start">

                <aside class="hidden lg:block sticky top-20 bg-[#0d2137] border border-white/10 rounded-2xl p-4">
                    <p class="text-[11px] font-semibold uppercase tracking-wider text-[#f7931a] mb-3 px-2">
                        "On This Page"
                    </p>
                    <nav aria-label="Protocol guide contents" class="space-y-1">
                        <a
                            href="#comparison"
                            class="block px-2.5 py-1.5 rounded-lg text-[13px] text-white/65 hover:text-white hover:bg-white/[0.05] transition-colors"
                        >
                            "Comparison Matrix"
                        </a>
                        <a
                            href="#timeline"
                            class="block px-2.5 py-1.5 rounded-lg text-[13px] text-white/65 hover:text-white hover:bg-white/[0.05] transition-colors"
                        >
                            "Chronological Timeline"
                        </a>
                        <div class="my-2 border-t border-white/10"></div>
                        {PROTOCOLS.iter().map(|p| view! {
                            <a
                                href=format!("#protocol-{}", p.id)
                                class="flex items-center gap-2 px-2.5 py-1.5 rounded-lg text-[13px] text-white/65 hover:text-white hover:bg-white/[0.05] transition-colors"
                            >
                                <span class="w-2 h-2 rounded-full shrink-0" style=format!("background: {}", p.color)></span>
                                <span class="truncate">{p.name}</span>
                            </a>
                        }).collect_view()}
                        <div class="my-2 border-t border-white/10"></div>
                        <a
                            href="#colored-coins"
                            class="block px-2.5 py-1.5 rounded-lg text-[13px] text-white/55 hover:text-white hover:bg-white/[0.05] transition-colors"
                        >
                            "Colored Coins (2012)"
                        </a>
                    </nav>
                    <div class="mt-4 pt-4 border-t border-white/10 px-2 space-y-2">
                        <a
                            href="/observatory/charts/embedded"
                            class="block text-xs text-[#f7931a] hover:text-[#f4a949] transition-colors"
                        >
                            "Embedded Data Charts →"
                        </a>
                        <a
                            href="/observatory/learn/methodology"
                            class="block text-xs text-white/55 hover:text-[#f7931a] transition-colors"
                        >
                            "Data Methodology →"
                        </a>
                        <a
                            href="/observatory/learn"
                            class="block text-xs text-white/45 hover:text-white/80 transition-colors"
                        >
                            "← Back to Learn"
                        </a>
                    </div>
                </aside>

                <div class="space-y-6 min-w-0">

                    // ── Overview + Comparison Matrix ─────────────
                    <section id="comparison" class="scroll-mt-20 bg-[#0d2137] border border-white/10 rounded-2xl p-5 sm:p-6">
                        <p class="text-[11px] font-mono uppercase tracking-wider text-[#f7931a]/90 mb-1">"01 · At a Glance"</p>
                        <h2 class="text-lg sm:text-xl text-white font-semibold mb-2">"Protocol Comparison Matrix"</h2>
                        <p class="text-sm text-white/70 leading-relaxed mb-4">
                            "Since 2013, developers have embedded non-payment metadata into Bitcoin transactions across three distinct surfaces, each carrying different weight costs, UTXO-set impact, and pruning behavior."
                        </p>
                        <div class="overflow-x-auto -mx-2 px-2">
                            <table class="w-full text-sm">
                                <thead>
                                    <tr class="text-left text-white/45 text-[11px] font-mono uppercase tracking-wider border-b border-white/10">
                                        <th class="pb-2.5 pr-4">"Protocol"</th>
                                        <th class="pb-2.5 pr-4">"Launch"</th>
                                        <th class="pb-2.5 pr-4">"Storage"</th>
                                        <th class="pb-2.5 pr-4">"UTXO Impact"</th>
                                        <th class="pb-2.5 pr-4">"Weight"</th>
                                        <th class="pb-2.5 pr-4">"Assets"</th>
                                        <th class="pb-2.5">"Status"</th>
                                    </tr>
                                </thead>
                                <tbody class="divide-y divide-white/5 text-white/75">
                                    {PROTOCOLS.iter().map(|p| {
                                        let utxo_cls = if p.utxo_prunable {
                                            "text-safe-text bg-safe-tint/10 border-safe-tint/25"
                                        } else {
                                            "text-alert-text bg-alert-tint/10 border-alert-tint/25"
                                        };
                                        view! {
                                            <tr class="hover:bg-white/[0.03] transition-colors">
                                                <td class="py-2.5 pr-4 font-medium whitespace-nowrap">
                                                    <a
                                                        href=format!("#protocol-{}", p.id)
                                                        class="inline-flex items-center gap-2 text-white/90 hover:text-[#f7931a] transition-colors"
                                                    >
                                                        <span class="w-2 h-2 rounded-full shrink-0" style=format!("background: {}", p.color)></span>
                                                        {p.name}
                                                    </a>
                                                </td>
                                                <td class="py-2.5 pr-4 font-mono text-xs text-white/55 whitespace-nowrap">{p.date}</td>
                                                <td class="py-2.5 pr-4 text-xs whitespace-nowrap">{p.storage}</td>
                                                <td class="py-2.5 pr-4 whitespace-nowrap">
                                                    <span class=format!("text-[11px] font-mono px-2 py-0.5 rounded-full border {}", utxo_cls)>
                                                        {if p.utxo_prunable { "Prunable" } else { "Permanent UTXO" }}
                                                    </span>
                                                </td>
                                                <td class="py-2.5 pr-4 font-mono text-xs text-white/60 whitespace-nowrap">
                                                    {if p.witness_discount { "1/4 (SegWit)" } else { "Full (4 WU/B)" }}
                                                </td>
                                                <td class="py-2.5 pr-4 text-xs text-white/65 whitespace-nowrap">{p.asset_model}</td>
                                                <td class="py-2.5 text-xs text-white/55 whitespace-nowrap">{p.status}</td>
                                            </tr>
                                        }
                                    }).collect_view()}
                                </tbody>
                            </table>
                        </div>
                    </section>

                    // ── Chronological Timeline ───────────────────
                    <section id="timeline" class="scroll-mt-20 bg-[#0d2137] border border-white/10 rounded-2xl p-5 sm:p-6">
                        <p class="text-[11px] font-mono uppercase tracking-wider text-[#f7931a]/90 mb-1">"02 · Evolution"</p>
                        <h2 class="text-lg sm:text-xl text-white font-semibold mb-4">"Chronological Timeline"</h2>
                        <div class="relative pl-6 space-y-1">
                            <div class="absolute left-2 top-2 bottom-2 w-px bg-white/10"></div>
                            {PROTOCOLS.iter().map(|p| view! {
                                <a
                                    href=format!("#protocol-{}", p.id)
                                    class="relative flex items-center gap-3 py-2 px-3 -ml-2 rounded-xl hover:bg-white/[0.05] transition-colors group"
                                >
                                    <span
                                        class="absolute left-[-1.28rem] w-2.5 h-2.5 rounded-full border-2 border-[#0d2137] shrink-0"
                                        style=format!("background: {}", p.color)
                                    ></span>
                                    <span class="text-xs font-mono text-white/45 w-16 shrink-0">{p.date}</span>
                                    <span class="text-sm font-semibold text-white/90 group-hover:text-[#f7931a] transition-colors">
                                        {p.name}
                                    </span>
                                    <span
                                        class="text-[11px] font-mono px-2 py-0.5 rounded-full border border-white/10 bg-white/[0.04] text-white/70 shrink-0"
                                    >
                                        {p.storage}
                                    </span>
                                    {p.start_height.map(|h| view! {
                                        <span class="hidden sm:inline text-xs font-mono text-white/40">{h}</span>
                                    })}
                                    <span class="ml-auto text-xs text-white/40 group-hover:text-white/75 transition-colors shrink-0">
                                        "Details ↓"
                                    </span>
                                </a>
                            }).collect_view()}
                        </div>
                    </section>

                    // ── Protocol Dossiers ────────────────────────
                    <div class="space-y-5">
                        {PROTOCOLS.iter().map(|p| {
                            let utxo_badge = if p.utxo_prunable {
                                "bg-safe-tint/10 text-safe-text border-safe-tint/25"
                            } else {
                                "bg-alert-tint/10 text-alert-text border-alert-tint/25"
                            };
                            view! {
                                <article
                                    id=format!("protocol-{}", p.id)
                                    class="scroll-mt-20 bg-[#0d2137] border border-white/10 rounded-2xl overflow-hidden"
                                >
                                    // Header
                                    <div class="p-5 sm:p-6">
                                        <div class="flex items-start gap-3.5">
                                            <div
                                                class="w-1.5 self-stretch rounded-full shrink-0"
                                                style=format!("background: {}", p.color)
                                            ></div>
                                            <div class="flex-1 min-w-0">
                                                <div class="flex flex-wrap items-center gap-2 mb-2">
                                                    <h3 class="text-lg sm:text-xl text-white font-semibold">{p.name}</h3>
                                                    <span class="text-xs font-mono text-white/50">{p.date}</span>
                                                    {p.start_height.map(|h| view! {
                                                        <span class="text-xs font-mono text-white/40">"· " {h}</span>
                                                    })}
                                                    <span
                                                        class="text-[11px] font-mono px-2 py-0.5 rounded-full border text-white/75"
                                                        style=format!("border-color: {}55", p.color)
                                                    >
                                                        {p.storage}
                                                    </span>
                                                    <span class="text-[11px] px-2 py-0.5 rounded-full bg-white/[0.06] text-white/60">
                                                        {p.status}
                                                    </span>
                                                </div>
                                                <p class="text-sm text-white/75 leading-relaxed">{p.summary}</p>
                                            </div>
                                        </div>
                                    </div>

                                    // Mechanism & On-Chain Signature
                                    <div class="border-t border-white/5 px-5 sm:px-6 py-4 bg-[#0a1a2e]/85 space-y-2.5">
                                        <p class="text-[11px] font-mono uppercase tracking-wider text-white/45">"Mechanism & On-Chain Signature"</p>
                                        <p class="text-xs sm:text-[13.5px] text-white/70 leading-relaxed">{p.mechanism}</p>
                                        <div class="bg-[#071322] border border-white/10 rounded-lg px-3 py-2 font-mono text-xs text-[#f7931a]/90 break-words">
                                            {p.signature}
                                        </div>
                                    </div>

                                    // Footer: Chain Note + Property Badges
                                    <div class="border-t border-white/5 px-5 sm:px-6 py-4 flex flex-col sm:flex-row sm:items-center justify-between gap-3">
                                        <p class="text-xs text-white/55 leading-relaxed flex-1">
                                            <span class="font-semibold text-white/75 not-italic">"Chain note: "</span>
                                            {p.chain_note}
                                        </p>
                                        <div class="flex flex-wrap gap-1.5 shrink-0">
                                            <span class=format!("text-[11px] font-mono px-2 py-0.5 rounded-full border {}", utxo_badge)>
                                                {if p.utxo_prunable { "Prunable" } else { "Permanent UTXO" }}
                                            </span>
                                            <span class="text-[11px] font-mono px-2 py-0.5 rounded-full border border-white/15 text-white/60">
                                                {p.asset_model}
                                            </span>
                                        </div>
                                    </div>
                                </article>
                            }
                        }).collect_view()}
                    </div>

                    // ── Historical Predecessor: Colored Coins ────
                    <section id="colored-coins" class="scroll-mt-20 bg-[#0a1a2e] border border-white/10 rounded-2xl p-5 sm:p-6">
                        <p class="text-[11px] font-mono uppercase tracking-wider text-white/45 mb-1">"Historical Predecessor · 2012–2015"</p>
                        <h3 class="text-base text-white/90 font-semibold mb-2">"Colored Coins"</h3>
                        <p class="text-xs sm:text-sm text-white/60 leading-relaxed">
                            "Colored Coins was the earliest family of proposals for representing external assets on Bitcoin (Open Assets, EPOBC, ChromaWay), predating Omni and Counterparty. Implementations tagged specific satoshis using OP_RETURN markers or output ordering and relied on external metadata servers. Because of their incompatible formats, low volume, and ambiguous on-chain footprint, Colored Coins are not tracked as a separate series in Observatory charts."
                        </p>
                    </section>

                    // ── Bottom Cross-Links ───────────────────────
                    <div class="flex flex-wrap items-center justify-between gap-3 pt-2">
                        <a
                            href="/observatory/learn/methodology"
                            class="inline-flex items-center gap-2 px-4 py-2.5 bg-[#0d2137] border border-white/15 hover:border-[#f7931a]/50 text-white/80 hover:text-white text-sm font-medium rounded-xl transition-colors"
                        >
                            "Read Detection Methodology"
                        </a>
                        <a
                            href="/observatory/charts/embedded"
                            class="inline-flex items-center gap-2 px-5 py-2.5 bg-[#f7931a] hover:bg-[#f4a949] text-white text-sm font-semibold rounded-xl transition-colors"
                        >
                            "Explore Embedded Data Charts"
                            <svg class="w-4 h-4" fill="none" stroke="currentColor" viewBox="0 0 24 24" aria-hidden="true">
                                <path stroke-linecap="round" stroke-linejoin="round" stroke-width="2" d="M9 5l7 7-7 7"/>
                            </svg>
                        </a>
                    </div>

                </div>
            </div>
        </div>
    }
}

#[component]
fn SpecStat(
    label: &'static str,
    value: &'static str,
    sub: &'static str,
) -> impl IntoView {
    view! {
        <div class="bg-[#0d2137] border border-white/10 rounded-xl p-3.5 sm:p-4">
            <p class="text-[11px] font-semibold uppercase tracking-wider text-white/45">{label}</p>
            <p class="text-lg sm:text-xl font-semibold text-white font-mono mt-0.5">{value}</p>
            <p class="text-xs text-white/55 mt-1 leading-snug">{sub}</p>
        </div>
    }
}
