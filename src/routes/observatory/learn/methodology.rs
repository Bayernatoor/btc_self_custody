//! Data Methodology: technical specification of how The Bitcoin Observatory
//! sources, parses, classifies, and aggregates every metric.
//! Route: /observatory/learn/methodology

use crate::extras::schema::{static_docs, StaticJsonLd};
use leptos::prelude::*;
use leptos_meta::*;

const TOC_ITEMS: &[(&str, &str)] = &[
    ("pipeline", "Data Source & Pipeline"),
    ("fees", "Blocks & Fees"),
    ("embedded", "Embedded Data & Detection"),
    ("addresses", "Script & Address Types"),
    ("lookout", "The Lookout (v3)"),
    ("post-quantum", "Post-Quantum Stock"),
    ("mining-horizon", "Mining & Horizon"),
    ("prices-rollups", "Prices & Daily Rollups"),
];

#[component]
pub fn MethodologyPage() -> impl IntoView {
    view! {
        <Title text="Bitcoin Observatory Data Methodology | We Hodl BTC"/>
        <Meta name="description" content="How The Bitcoin Observatory sources, parses, classifies, and aggregates Bitcoin blockchain data directly from an archival Bitcoin Core node."/>
        <crate::extras::schema::SocialMeta
            title="Bitcoin Observatory Data Methodology | We Hodl BTC"
            description="How The Bitcoin Observatory sources, parses, classifies, and aggregates Bitcoin blockchain data directly from an archival Bitcoin Core node."
            url="https://www.wehodlbtc.com/observatory/learn/methodology"
            image="https://www.wehodlbtc.com/api/stats/og/page/learn-methodology.png"
            og_type="article"
        />
        <Link rel="canonical" href="https://www.wehodlbtc.com/observatory/learn/methodology"/>
        <StaticJsonLd doc=static_docs::ARTICLE_METHODOLOGY/>
        <crate::extras::schema::JsonLd data=crate::extras::schema::observatory_breadcrumbs(&[
            ("Learn", "/observatory/learn"),
            ("Data Methodology", ""),
        ])/>

        <crate::routes::observatory::shared::ObservatoryPageHeader
            title="Data Methodology"
            description="Technical specification of how metrics are sourced from Bitcoin Core, parsed, classified, and aggregated"
        />

        <div class="pb-16 space-y-6">

            // ── At-a-Glance Specification Strip ──────────────────
            <div class="grid grid-cols-2 lg:grid-cols-4 gap-3">
                <SpecStat
                    label="Primary Source"
                    value="Bitcoin Core"
                    sub="Raw v0 + v3 blocks · WireGuard RPC"
                />
                <SpecStat
                    label="Sync & Reorgs"
                    value="15s + ZMQ"
                    sub="6-block reorg detection & recovery"
                />
                <SpecStat
                    label="Pool Attribution"
                    value="173 Pools"
                    sub="208 tags · 220 addresses · OCEAN"
                />
                <SpecStat
                    label="UTXO Baseline"
                    value="163.37M UTXOs"
                    sub="dumptxoutset #975,464 + live deltas"
                />
            </div>

            // ── Mobile / Tablet Jump Bar ─────────────────────────
            <nav
                aria-label="Methodology sections"
                class="lg:hidden flex items-center gap-2 overflow-x-auto scrollbar-hide pb-1"
            >
                {TOC_ITEMS.iter().map(|(id, label)| view! {
                    <a
                        href=format!("#{id}")
                        class="shrink-0 px-3 py-1.5 rounded-full text-xs font-medium bg-[#0d2137] border border-white/10 text-white/75 hover:text-[#f7931a] hover:border-[#f7931a]/40 transition-colors"
                    >
                        {*label}
                    </a>
                }).collect_view()}
            </nav>

            // ── Main Content + Sticky Desktop Sidebar ────────────
            <div class="grid grid-cols-1 lg:grid-cols-[13.5rem_1fr] gap-6 items-start">

                <aside class="hidden lg:block sticky top-20 bg-[#0d2137] border border-white/10 rounded-2xl p-4">
                    <p class="text-[11px] font-semibold uppercase tracking-wider text-[#f7931a] mb-3 px-2">
                        "On This Page"
                    </p>
                    <nav aria-label="Methodology contents" class="space-y-1">
                        {TOC_ITEMS.iter().map(|(id, label)| view! {
                            <a
                                href=format!("#{id}")
                                class="block px-2.5 py-1.5 rounded-lg text-[13px] text-white/65 hover:text-white hover:bg-white/[0.05] transition-colors"
                            >
                                {*label}
                            </a>
                        }).collect_view()}
                    </nav>
                    <div class="mt-4 pt-4 border-t border-white/10 px-2 space-y-2">
                        <a
                            href="/observatory/learn/protocols"
                            class="block text-xs text-white/55 hover:text-[#f7931a] transition-colors"
                        >
                            "Protocol Guide →"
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

                    // ── 1. Data Source & Ingestion Pipeline ──────
                    <Section id="pipeline" eyebrow="01 · Architecture" title="Data Source & Ingestion Pipeline">
                        <p class="text-white/75">
                            "Every on-chain metric is computed from a self-hosted archival Bitcoin Core node reachable over WireGuard. No third-party chain indexer is used for block or transaction metrics."
                        </p>
                        <div class="grid sm:grid-cols-3 gap-3 mt-4">
                            <StageCard
                                step="1"
                                title="Consensus Bytes"
                                badge="getblock(hash, 0)"
                                body="Raw serialized blocks are parsed deterministically for header fields, scripts, witness envelopes, coinbase tags, and RC4-encoded protocols."
                            />
                            <StageCard
                                step="2"
                                title="Prevout Forensics"
                                badge="getblock(hash, 3)"
                                body="Verbosity 3 embeds vin.prevout inline, enabling exact per-TX fees, spent script-type deltas, and Lookout v3 classification without per-TX RPC fan-out."
                            />
                            <StageCard
                                step="3"
                                title="Live Stream & Storage"
                                badge="ZMQ + SQLite WAL"
                                body="Blocks poll every 15s alongside real-time ZMQ (hashblock, rawtx, sequence). Reorgs within 6 blocks revoke stale rows, confirmation claims, and caches automatically."
                            />
                        </div>
                    </Section>

                    // ── 2. Block Metrics & Fee Calculations ──────
                    <Section id="fees" eyebrow="02 · Consensus & Economics" title="Block Metrics & Fee Calculations">
                        <p class="text-white/75">
                            "Fees are calculated directly from input prevouts minus outputs rather than external fee-estimation APIs. Both vbyte-weighted and equal-weight fee distributions are stored per block."
                        </p>
                        <div class="grid sm:grid-cols-2 gap-3 mt-4">
                            <div class="bg-[#0a1a2e] border border-[#f7931a]/25 rounded-xl p-4">
                                <div class="flex items-center justify-between gap-2 mb-1.5">
                                    <span class="text-sm font-semibold text-white">"Vbyte-Weighted Fee Rate"</span>
                                    <span class="text-[11px] font-mono px-2 py-0.5 rounded bg-[#f7931a]/15 text-[#f7931a]">"Default"</span>
                                </div>
                                <p class="text-xs text-white/65 leading-relaxed">
                                    "Percentiles (p10, p25, median, p75, p90) where each transaction's fee rate is weighted by its virtual size (ceil(weight / 4)). Matches Bitcoin Core's getblockstats feerate_percentiles and reflects what blockspace actually cleared at."
                                </p>
                            </div>
                            <div class="bg-[#0a1a2e] border border-white/10 rounded-xl p-4">
                                <div class="flex items-center justify-between gap-2 mb-1.5">
                                    <span class="text-sm font-semibold text-white">"Equal-Weight Fee Rate"</span>
                                    <span class="text-[11px] font-mono px-2 py-0.5 rounded bg-white/10 text-white/65">"Per-TX"</span>
                                </div>
                                <p class="text-xs text-white/65 leading-relaxed">
                                    "Unweighted median and percentiles (p10, p25, p75, p90) where every non-coinbase transaction counts equally regardless of size. Useful for spotting small-tx spam skews vs. heavy batch payouts."
                                </p>
                            </div>
                        </div>

                        <div class="mt-4 divide-y divide-white/5 border-t border-white/5">
                            <MetricRow name="Block Size & Weight" unit="bytes / WU" desc="Raw serialized block size and BIP-141 weight (base_size * 3 + total_size). Consensus limit is 4,000,000 WU; fullness is weight / 4,000,000."/>
                            <MetricRow name="Transaction Count & Interval" unit="txs / secs" desc="Total transactions including coinbase, and elapsed seconds between consecutive block header timestamps (target: 600s)."/>
                            <MetricRow name="Total & Per-TX Fees" unit="satoshis" desc="Sum of (vin.prevout - vout) across all non-coinbase transactions. Matches coinbase output minus consensus subsidy (50 BTC halved every 210,000 blocks, reaching 0 after halving 33)."/>
                            <MetricRow name="Protocol & Overlap Fees" unit="satoshis" desc="Transactions carrying an inscription or Runes output attribute their fee to that protocol. Transactions carrying both are tracked separately in protocol_overlap_fees so combined totals never double-count."/>
                        </div>
                    </Section>

                    // ── 3. Embedded Data & Detection Rules ───────
                    <Section id="embedded" eyebrow="03 · Embedded Protocols" title="Embedded Data Taxonomy & Detection">
                        <p class="text-white/75">
                            "Non-financial embedded data sits in three disjoint parts of a Bitcoin transaction:"
                        </p>

                        <div class="grid sm:grid-cols-3 gap-3 mt-4">
                            <div class="bg-[#0a1a2e] border border-white/10 rounded-xl p-4">
                                <p class="text-xs font-mono uppercase tracking-wide text-[#f7931a] mb-1">"Witness Data"</p>
                                <p class="text-sm font-medium text-white">"Inscriptions (Ordinals)"</p>
                                <p class="text-xs text-white/55 mt-1">"BRC-20 is a strict subset of Inscriptions. Benefits from the 75% SegWit witness discount."</p>
                            </div>
                            <div class="bg-[#0a1a2e] border border-white/10 rounded-xl p-4">
                                <p class="text-xs font-mono uppercase tracking-wide text-[#f7931a] mb-1">"OP_RETURN Outputs"</p>
                                <p class="text-sm font-medium text-white">"Runes · Omni · Counterparty · Other"</p>
                                <p class="text-xs text-white/55 mt-1">"Mutually exclusive subsets of nulldata outputs (0x6a). Coinbase SegWit commitments (6a24aa21a9ed) are excluded."</p>
                            </div>
                            <div class="bg-[#0a1a2e] border border-white/10 rounded-xl p-4">
                                <p class="text-xs font-mono uppercase tracking-wide text-[#f7931a] mb-1">"Bare Multisig"</p>
                                <p class="text-sm font-medium text-white">"Bitcoin Stamps / SRC-20"</p>
                                <p class="text-xs text-white/55 mt-1">"RC4-encrypted 1-of-3 bare multisig outputs tracked from block 779,652 (March 2023). Stored in the UTXO set."</p>
                            </div>
                        </div>

                        <div class="grid sm:grid-cols-2 gap-3 mt-4">
                            <div class="bg-[#0a1a2e] border border-white/10 rounded-xl p-4">
                                <p class="text-xs uppercase tracking-wider text-white/45 font-semibold mb-2">"Non-Overlapping Totals"</p>
                                <div class="font-mono text-xs sm:text-sm text-[#f7931a] space-y-1">
                                    <p>"total_bytes = inscription_envelope_bytes + op_return_bytes"</p>
                                    <p>"total_count = inscription_count + op_return_count"</p>
                                </div>
                                <p class="text-xs text-white/50 mt-2">
                                    "Do not add BRC-20 to Inscriptions or Runes to OP_RETURN (they are subsets). Stamps are tracked separately per transaction."
                                </p>
                            </div>
                            <div class="bg-[#0a1a2e] border border-white/10 rounded-xl p-4 space-y-1.5">
                                <p class="text-xs uppercase tracking-wider text-white/45 font-semibold mb-1.5">"Byte Accounting"</p>
                                <p class="text-xs text-white/65"><code class="text-white/85">"inscription_bytes"</code> ": content payload only (8–20B envelope opcodes stripped)."</p>
                                <p class="text-xs text-white/65"><code class="text-white/85">"inscription_envelope_bytes"</code> ": full witness item bytes; comparable to OP_RETURN bytes."</p>
                                <p class="text-xs text-white/65"><code class="text-white/85">"op_return_bytes"</code> ": full scriptPubKey serialized length (opcode + pushes + payload)."</p>
                            </div>
                        </div>

                        <div class="mt-5">
                            <h3 class="text-xs font-semibold uppercase tracking-wider text-white/50 mb-2">"Detection Heuristics"</h3>
                            <div class="divide-y divide-white/5 border-t border-white/5">
                                <DetectionRow
                                    name="Inscriptions"
                                    rule="0063036f7264 in witness data (OP_FALSE OP_IF OP_PUSH3 'ord')"
                                    confidence="High"
                                    note="Standard Ordinals envelopes only. Cursed, unbound, and malformed envelopes are excluded."
                                />
                                <DetectionRow
                                    name="BRC-20"
                                    rule="7b2270223a226272632d3230 inside an inscription payload"
                                    confidence="Medium"
                                    note="Matches the {\"p\":\"brc-20 JSON fragment without full JSON schema validation."
                                />
                                <DetectionRow
                                    name="Runes"
                                    rule="OP_RETURN OP_13 (0x6a 0x5d) at height >= 840,000"
                                    confidence="High"
                                    note="Matches the Runestone specification strictly. Identical scripts before block 840,000 count as generic OP_RETURN."
                                />
                                <DetectionRow
                                    name="Omni Layer"
                                    rule="OP_RETURN payload contains ASCII 'omni' (6f6d6e69)"
                                    confidence="Medium"
                                    note="OP_RETURN encoding only; legacy pre-OP_RETURN bare multisig Class A/B encodings are excluded."
                                />
                                <DetectionRow
                                    name="Counterparty"
                                    rule="Cleartext 'CNTRPRTY' or RC4(key=vin[0].txid) prefix == 'CNTRPRTY'"
                                    confidence="High"
                                    note="Covers both cleartext and RC4-obfuscated OP_RETURN Counterparty payloads (used on mainnet since 2014)."
                                />
                                <DetectionRow
                                    name="Bitcoin Stamps"
                                    rule="1-of-3 bare multisig (height >= 779,652) where RC4(vin[0].txid, pk0[1..32])[2..8] == 'stamp:'"
                                    confidence="High"
                                    note="Case-insensitive header check directly on raw consensus bytes without needing full payload decryption."
                                />
                            </div>
                        </div>

                        <div class="mt-4 bg-white/[0.025] border border-white/10 rounded-xl p-4">
                            <p class="text-xs font-semibold uppercase tracking-wider text-white/55 mb-2">"Known Exclusions (Conservative Lower Bounds)"</p>
                            <ul class="grid sm:grid-cols-2 gap-x-6 gap-y-1 text-xs text-white/60 list-disc list-inside">
                                <li>"Legacy bare multisig Omni (Class A) & Counterparty encodings"</li>
                                <li>"Cursed, unbound, or malformed inscription envelopes"</li>
                                <li>"Non-Ordinals witness stuffing & P2SH redeemScript stuffing"</li>
                                <li>"BIP-341 Taproot annex payloads & novel uncatalogued schemes"</li>
                            </ul>
                        </div>
                    </Section>

                    // ── 4. Script & Address Types ────────────────
                    <Section id="addresses" eyebrow="04 · Outputs & Scripts" title="Script & Address Type Classification">
                        <p class="text-white/75">
                            "Output types are matched directly against raw " <code class="text-white/80 text-xs">"scriptPubKey"</code> " byte templates matching Bitcoin Core's standard script definitions:"
                        </p>
                        <div class="grid sm:grid-cols-2 gap-2.5 mt-4">
                            <ScriptCard name="P2PK" badge="raw pubkey" desc="33-byte or 65-byte public key + OP_CHECKSIG. Used in early 2009–2010 coinbases; rare today."/>
                            <ScriptCard name="P2PKH" badge="1..." desc="Pay-to-Public-Key-Hash (20-byte hash160). Legacy Bitcoin addresses."/>
                            <ScriptCard name="P2SH" badge="3..." desc="Pay-to-Script-Hash. Legacy multisig and wrapped SegWit (P2SH-P2WPKH / P2WSH)."/>
                            <ScriptCard name="P2WPKH" badge="bc1q (20B)" desc="Native SegWit v0 key-hash outputs. Lower weight and signature malleability fix."/>
                            <ScriptCard name="P2WSH" badge="bc1q (32B)" desc="Native SegWit v0 script-hash outputs. Modern multisig, Lightning channels, and vaults."/>
                            <ScriptCard name="P2TR" badge="bc1p (32B)" desc="Pay-to-Taproot (SegWit v1 x-only pubkey, active since #709,632). Key-path vs. script-path spends detected from witness stacks."/>
                            <ScriptCard name="P2A" badge="bc1pfeessrawgf" desc="Pay-to-Anchor (OP_1 OP_PUSH2 0x4e73). Anyone-can-spend ephemeral anchor for BIP-431 (TRUC) and package relay."/>
                        </div>
                        <p class="mt-3 text-xs text-white/55">
                            "SegWit adoption % measures the share of non-coinbase transactions spending at least one witness input."
                        </p>
                    </Section>

                    // ── 5. The Lookout (Notable Transactions v3) ─
                    <Section id="lookout" eyebrow="05 · Full-Chain Forensics" title="The Lookout (Notable Transactions v3)">
                        <p class="text-white/75">
                            "The Lookout indexes high-signal transactions across the entire chain since genesis alongside live unconfirmed mempool activity. Mempool entries arrive tentatively via ZMQ and are deterministically reconciled against "
                            <code class="text-white/80 text-xs">"getblock(hash, 3)"</code>
                            " upon confirmation."
                        </p>
                        <div class="grid sm:grid-cols-2 gap-3 mt-4">
                            <FeatureCard
                                title="Self-Change & HD Peel Suppression"
                                badge="effective_value"
                                desc="Outputs returning to any input's scriptPubKey hash are excluded as provable self-change. A 50,000-outpoint FIFO PeelTracker detects rotating-address peel chains (>= 100 BTC or >= $5M continuing >= 90% across >= 2 hops) so whale volume measures the actual peeled transfer rather than recounting remaining change."
                            />
                            <FeatureCard
                                title="Whale Transfers"
                                badge=">= $10M"
                                desc="Flags effective value transfers >= $10M USD (or >= 1,000 BTC pre-market) after provable self-change subtraction and rotating peel-chain adjustment."
                            />
                            <FeatureCard
                                title="Dormant Coins"
                                badge="10y+ / Satoshi Era"
                                desc="Flags spends of UTXOs untouched for at least 525,600 blocks (~10 years) holding >= 1 BTC, plus >= 1 BTC Satoshi-era P2PK outputs mined before block 210,000."
                            />
                            <FeatureCard
                                title="Non-Standard Policy"
                                badge="Confirmed Only"
                                desc="Confirmed transactions violating Bitcoin Core's default IsStandardTx() relay policy (non-standard version, weight > 400,000 WU, stripped size < 65B, bare multisig/non-standard scripts, Taproot annex, or solo zero-fee). Unconfirmed mempool txs are never flagged."
                            />
                            <FeatureCard
                                title="PQ Scripts & BitVM / Tapscript"
                                badge="Script Level"
                                desc="Separates non-Taproot post-quantum custody spends (Grind-PQ P2WSH / PQSB, PQB v1, and P2WSH/legacy hash-based signatures) from Taproot script-path hash-ladder verifiers (BitVM2 / Winternitz state commitments and ZK leaves, which still expose a P2TR key-path)."
                            />
                            <FeatureCard
                                title="Fee Outliers, Structural & OP_RETURN"
                                badge="Multi-Flag"
                                desc="Flags extreme fee blunders (>= 500 sat/vB and >= 20x rolling 144-block median, or >= 1 BTC absolute fee), consolidations (>= 100 inputs, <= 5 outputs), fan-outs (>= 150 outputs), large inscriptions (>= 100 KB), and filtered human-readable OP_RETURN messages."
                            />
                        </div>
                    </Section>

                    // ── 6. Post-Quantum Exposure Stock ──────────
                    <Section id="post-quantum" eyebrow="06 · Cryptographic Exposure" title="Post-Quantum Exposure Stock">
                        <p class="text-white/75">
                            "Separates unspent outputs whose raw elliptic-curve public key is already visible on-chain from hashed outputs whose public key stays concealed until first spend."
                        </p>
                        <div class="grid sm:grid-cols-3 gap-3 mt-4">
                            <StageCard
                                step="A"
                                title="UTXO Snapshot"
                                badge="dumptxoutset #975,464"
                                body="Anchored to a full Bitcoin Core UTXO dump (163,370,361 outputs on 11 November 2026), reconciled to the exact satoshi against consensus supply."
                            />
                            <StageCard
                                step="B"
                                title="Exposed vs. Hashed"
                                badge="P2PK · Bare MS · P2TR"
                                body="P2PK, Bare Multisig, and P2TR publish a raw pubkey in the locking script before spending. P2PKH, P2SH, P2WPKH, and P2WSH hide the key behind a hash unless the address is reused."
                            />
                            <StageCard
                                step="C"
                                title="Live Per-Block Deltas"
                                badge="Continuous"
                                body="Every block after the snapshot adds created outputs and subtracts spent prevouts per script type so the stock curve stays current automatically."
                            />
                        </div>
                    </Section>

                    // ── 7. Mining Pools & Horizon Signaling ─────
                    <Section id="mining-horizon" eyebrow="07 · Miners & Consensus" title="Mining Pools & Horizon Signaling">
                        <div class="grid sm:grid-cols-2 gap-4">
                            <div class="space-y-2">
                                <h3 class="text-xs font-semibold uppercase tracking-wider text-[#f7931a]">"Mining Pool Identification"</h3>
                                <p class="text-xs text-white/65 leading-relaxed">
                                    "Uses a vendored snapshot of " <code class="text-white/80">"mempool/mining-pools"</code> " (" <code class="text-white/80">"pools-v2.json"</code> ", MIT licensed: 173 pools, 208 coinbase tags, 220 payout addresses)."
                                </p>
                                <ul class="text-xs text-white/65 space-y-1.5 list-disc list-inside">
                                    <li><strong class="text-white/85">"Primary:"</strong> " case-insensitive coinbase scriptSig tag match."</li>
                                    <li><strong class="text-white/85">"Fallback:"</strong> " coinbase payout address & OP_RETURN identifier match."</li>
                                    <li><strong class="text-white/85">"OCEAN:"</strong> " dynamic extraction of individual OCEAN template sub-miners."</li>
                                    <li><strong class="text-white/85">"Unknown:"</strong> " excluded from HHI concentration so unattributed miners are never merged into one pool."</li>
                                </ul>
                            </div>
                            <div class="space-y-2">
                                <h3 class="text-xs font-semibold uppercase tracking-wider text-[#f7931a]">"Horizon Consensus Telemetry"</h3>
                                <p class="text-xs text-white/65 leading-relaxed">
                                    "Strictly separates live node-verified telemetry from historical reconstruction and editorial reference:"
                                </p>
                                <ul class="text-xs text-white/65 space-y-1.5 list-disc list-inside">
                                    <li><strong class="text-white/85">"Live version bits:"</strong> " BIP-9 bits 0–12 across the 2,016-block window (bits 13–28 excluded due to BIP-320 Overt ASICBoost)."</li>
                                    <li><strong class="text-white/85">"BIP-54:"</strong> " coinbase nLockTime and nSequence compatibility per block."</li>
                                    <li><strong class="text-white/85">"Activation history:"</strong> " BIP-34 through Taproot & BIP-110 curves rebuilt directly from stored headers."</li>
                                    <li><strong class="text-white/85">"Proposals reference:"</strong> " neutral briefs from bitcoin/bips stamped with their last review date."</li>
                                </ul>
                            </div>
                        </div>
                    </Section>

                    // ── 8. Price Data & Daily Aggregates ────────
                    <Section id="prices-rollups" eyebrow="08 · Pricing & Performance" title="Price Data & Daily Aggregates">
                        <div class="divide-y divide-white/5">
                            <MetricRow name="Historical Daily Prices" unit="SQLite" desc="Stored locally in daily_prices from blockchain.info's daily market series (2010-08-18 to present) and updated daily. Early 2010–2011 gaps fall back to a documented carry-forward table; pre-market dates return $0 (unavailable)."/>
                            <MetricRow name="Live Spot Price" unit="mempool.space" desc="Cached for 60 seconds with stale-while-revalidate fallback and a 5-second upstream timeout so third-party hiccups never stall live views."/>
                            <MetricRow name="Chart Price Overlay" unit="4-day pad" desc="Queries a 4-day padded window around the visible date range so linear interpolation between surrounding daily closes stays exact at window edges."/>
                            <MetricRow name="Daily Rollups" unit="> 5,000 blocks" desc="Ranges above 5,000 blocks (~35 days) switch automatically from per-block rows to daily_blocks and daily_extended_stats (averaged for rates, summed for totals)."/>
                            <MetricRow name="UTC Day Refresh" unit="per-block" desc="Every ingested, backfilled, or reorged block atomically refreshes its own UTC day's rollup row, and removes emptied rows if a cross-midnight reorg clears a day."/>
                        </div>
                    </Section>

                </div>
            </div>
        </div>
    }
}

// ── Helper components ────────────────────────────────────────────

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

#[component]
fn Section(
    id: &'static str,
    eyebrow: &'static str,
    title: &'static str,
    children: Children,
) -> impl IntoView {
    view! {
        <section id=id class="scroll-mt-20 bg-[#0d2137] border border-white/10 rounded-2xl p-5 sm:p-6">
            <p class="text-[11px] font-mono uppercase tracking-wider text-[#f7931a]/90 mb-1">{eyebrow}</p>
            <h2 class="text-lg sm:text-xl text-white font-semibold mb-3">{title}</h2>
            <div class="text-[14.5px] text-white/75 leading-relaxed">
                {children()}
            </div>
        </section>
    }
}

#[component]
fn StageCard(
    step: &'static str,
    title: &'static str,
    badge: &'static str,
    body: &'static str,
) -> impl IntoView {
    view! {
        <div class="bg-[#0a1a2e] border border-white/10 rounded-xl p-4 flex flex-col gap-1.5">
            <div class="flex items-center justify-between gap-2">
                <span class="inline-flex items-center gap-2 text-sm font-semibold text-white">
                    <span class="w-5 h-5 rounded-full bg-[#f7931a]/15 border border-[#f7931a]/40 text-[#f7931a] font-mono text-[11px] inline-flex items-center justify-center shrink-0">
                        {step}
                    </span>
                    {title}
                </span>
            </div>
            <span class="text-[11px] font-mono text-white/50">{badge}</span>
            <p class="text-xs text-white/65 leading-relaxed mt-0.5">{body}</p>
        </div>
    }
}

#[component]
fn ScriptCard(
    name: &'static str,
    badge: &'static str,
    desc: &'static str,
) -> impl IntoView {
    view! {
        <div class="bg-[#0a1a2e] border border-white/10 rounded-xl p-3.5">
            <div class="flex items-center justify-between gap-2 mb-1">
                <span class="text-sm font-semibold text-white font-mono">{name}</span>
                <span class="text-[11px] font-mono px-2 py-0.5 rounded bg-white/[0.06] text-white/60">{badge}</span>
            </div>
            <p class="text-xs text-white/65 leading-relaxed">{desc}</p>
        </div>
    }
}

#[component]
fn FeatureCard(
    title: &'static str,
    badge: &'static str,
    desc: &'static str,
) -> impl IntoView {
    view! {
        <div class="bg-[#0a1a2e] border border-white/10 rounded-xl p-4">
            <div class="flex items-center justify-between gap-2 mb-1.5">
                <span class="text-sm font-semibold text-white">{title}</span>
                <span class="text-[11px] font-mono px-2 py-0.5 rounded bg-[#f7931a]/12 text-[#f7931a] shrink-0">{badge}</span>
            </div>
            <p class="text-xs text-white/65 leading-relaxed">{desc}</p>
        </div>
    }
}

#[component]
fn MetricRow(
    #[prop(into)] name: &'static str,
    #[prop(into)] unit: &'static str,
    #[prop(into)] desc: &'static str,
) -> impl IntoView {
    view! {
        <div class="flex flex-col sm:flex-row gap-1 sm:gap-4 py-2.5">
            <div class="sm:w-48 shrink-0">
                <span class="text-white/90 font-medium text-sm">{name}</span>
                <span class="text-white/40 text-xs font-mono ml-1.5">"("{unit}")"</span>
            </div>
            <p class="text-xs sm:text-[13.5px] text-white/65 leading-relaxed">{desc}</p>
        </div>
    }
}

#[component]
fn DetectionRow(
    #[prop(into)] name: &'static str,
    #[prop(into)] rule: &'static str,
    #[prop(into)] confidence: &'static str,
    #[prop(into)] note: &'static str,
) -> impl IntoView {
    let badge_color = match confidence {
        "High" => "bg-safe-tint/10 text-safe-text border border-safe-tint/25",
        "Medium" => {
            "bg-caution-tint/10 text-caution-text border border-caution-tint/25"
        }
        _ => "bg-alert-tint/10 text-alert-text border border-alert-tint/25",
    };
    view! {
        <div class="py-3">
            <div class="flex flex-wrap items-center justify-between gap-2 mb-1">
                <span class="text-sm text-white/95 font-medium">{name}</span>
                <span class=format!("text-[11px] font-medium px-2 py-0.5 rounded-full {}", badge_color)>{confidence}" confidence"</span>
            </div>
            <p class="text-xs text-[#f7931a]/85 font-mono mb-1 break-words">{rule}</p>
            <p class="text-xs text-white/55 leading-relaxed">{note}</p>
        </div>
    }
}
