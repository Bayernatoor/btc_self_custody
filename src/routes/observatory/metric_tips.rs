//! Canonical educational tooltip definitions and reusable `?` trigger components
//! for The Bitcoin Observatory.
//!
//! Keeping metric explanations in one pure module guarantees consistent wording
//! across Readings, Logbook, Heartbeat, Charts, Lookout, and Horizon, while
//! allowing unit tests to verify that every `/faq#...` and `/observatory/learn/...`
//! deep-link target exists.

use leptos::prelude::*;

/// Single source of truth for an educational metric tooltip.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MetricTipDef {
    /// Concise plain-English explanation (1-2 sentences).
    pub body: &'static str,
    /// Optional technical note, unit, or caveat rendered in the subtle
    /// monospace footer inside `#btc-tooltip`.
    pub meta: Option<&'static str>,
    /// Optional relative deep-dive link (`/faq#...` or `/observatory/learn/...`).
    pub href: Option<&'static str>,
    /// Label shown for `href` inside `#btc-tooltip`.
    pub link_label: Option<&'static str>,
}

impl MetricTipDef {
    /// Format `body` and optional `meta` using `#btc-tooltip`'s `\n\n` two-tier convention.
    pub fn tip_text(&self) -> String {
        match self.meta {
            Some(meta) if !meta.is_empty() => {
                format!("{}\n\n{meta}", self.body)
            }
            _ => self.body.to_string(),
        }
    }
}

/// Subtle circular `?` tooltip trigger button.
///
/// Uses `data-tip-click=""` so desktop users can hover or click, keyboard users
/// can tab/focus, and mobile users can tap directly to open `#btc-tooltip`
/// (with an optional tappable `Read in FAQ ->` link) without accidentally
/// activating a parent card's navigation link.
#[component]
pub fn MetricTip(
    tip: MetricTipDef,
    /// Accessible name describing which metric this button explains.
    #[prop(into)]
    label: String,
) -> impl IntoView {
    let tip_str = tip.tip_text();
    let href = tip.href.unwrap_or("");
    let link_label = tip.link_label.unwrap_or("");
    let aria = format!("About {label}: {}", tip.body);
    view! {
        <button
            type="button"
            aria-label=aria
            data-tip=tip_str
            data-tip-href=href
            data-tip-link=link_label
            data-tip-click=""
            class="pointer-events-auto relative z-10 inline-flex items-center justify-center w-3.5 h-3.5 rounded-full border border-white/15 bg-white/[0.04] text-[9.5px] font-semibold leading-none tracking-normal text-white/45 hover:text-[#f7931a] hover:border-[#f7931a]/55 hover:bg-[#f7931a]/10 focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-[#f7931a]/70 transition-colors cursor-help shrink-0 select-none after:content-[''] after:absolute after:-inset-2"
        >
            "?"
        </button>
    }
}

/// Dynamic variant of [`MetricTip`] for live readings whose tooltip text updates
/// with chain state (e.g. Next Block wait timer or individual confirmed blocks).
#[component]
pub fn DynamicMetricTip(
    #[prop(into)] tip: Signal<String>,
    #[prop(into)] label: String,
    #[prop(optional)] href: Option<&'static str>,
    #[prop(optional)] link_label: Option<&'static str>,
) -> impl IntoView {
    let href_str = href.unwrap_or("");
    let link_str = link_label.unwrap_or("");
    let aria = move || {
        let raw = tip.get();
        let summary = raw.split("\n\n").next().unwrap_or("");
        if summary.is_empty() {
            format!("About {label}")
        } else {
            format!("About {label}: {summary}")
        }
    };
    view! {
        <button
            type="button"
            aria-label=aria
            data-tip=move || tip.get()
            data-tip-href=href_str
            data-tip-link=link_str
            data-tip-click=""
            class="pointer-events-auto relative z-10 inline-flex items-center justify-center w-3.5 h-3.5 rounded-full border border-white/15 bg-white/[0.04] text-[9.5px] font-semibold leading-none tracking-normal text-white/45 hover:text-[#f7931a] hover:border-[#f7931a]/55 hover:bg-[#f7931a]/10 focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-[#f7931a]/70 transition-colors cursor-help shrink-0 select-none after:content-[''] after:absolute after:-inset-2"
        >
            "?"
        </button>
    }
}

// ---------------------------------------------------------------------------
// Canonical Observatory metric tooltips (Readings & shared instruments)
// ---------------------------------------------------------------------------

pub const LIVE_NODE_READINGS: MetricTipDef = MetricTipDef {
    body: "Live readings pulled directly from an archival Bitcoin Core node, verified locally with no third-party data APIs.",
    meta: Some("Tip & mempool refresh ~6s \u{00b7} 24h chain metrics refresh ~30s or on new blocks"),
    href: Some("/observatory/learn/methodology"),
    link_label: Some("Data Methodology \u{2192}"),
};

pub const BLOCK_HEIGHT: MetricTipDef = MetricTipDef {
    body: "The total number of blocks mined since Bitcoin's Genesis block (#0) on Jan 3, 2009. Each block permanently settles a batch of transactions onto the ledger.",
    meta: Some("% full measures block weight out of the 4,000,000 WU consensus limit"),
    href: Some("/faq#blocks-and-weight"),
    link_label: Some("Blocks & weight in FAQ \u{2192}"),
};

pub const NEXT_BLOCK_FEE: MetricTipDef = MetricTipDef {
    body: "Estimated fee rate needed for confirmation in the next block, measured in satoshis per virtual byte (sat/vB). Miners prioritize higher fee rates within each block's weight limit.",
    meta: Some("6-block est. targets ~1 hour \u{00b7} min relay is this node's mempool entry floor"),
    href: Some("/faq#what-are-transaction-fees"),
    link_label: Some("Transaction fees in FAQ \u{2192}"),
};

pub const MEMPOOL_QUEUE: MetricTipDef = MetricTipDef {
    body: "Unconfirmed transactions waiting in this node's memory pool to be mined. Roughly 1 vMB of transactions fits into a single block.",
    meta: Some("tx/s = recent arrival pace \u{00b7} % RAM = usage toward node maxmempool eviction cap"),
    href: Some("/faq#what-is-a-bitcoin-mempool"),
    link_label: Some("How the mempool works \u{2192}"),
};

pub const BITCOIN_PRICE: MetricTipDef = MetricTipDef {
    body: "Spot BTC/USD market price and how many satoshis (sats) one US dollar buys. One bitcoin divides into 100,000,000 satoshis.",
    meta: Some("Market cap = spot price \u{00d7} circulating supply"),
    href: None,
    link_label: None,
};

pub const CONFIRMED_BLOCKS_STRIP: MetricTipDef = MetricTipDef {
    body: "Recent blocks permanently mined onto the chain, newest on the left. Each card shows block height, attributed mining pool, transaction count, total reward (subsidy + fees), and an orange weight-fill bar.",
    meta: Some("Click any block to inspect its full metrics \u{00b7} Drag or use arrows to browse older blocks"),
    href: Some("/faq#blocks-and-weight"),
    link_label: Some("Blocks & weight in FAQ \u{2192}"),
};

pub const NETWORK_HASHRATE: MetricTipDef = MetricTipDef {
    body: "Estimated total SHA-256 computing power securing Bitcoin, inferred from the current mining difficulty and recent block pace.",
    meta: Some("1 EH/s = 10\u{00b9}\u{2078} hashes/sec \u{00b7} Difficulty (T) scales the target miners must beat"),
    href: Some("/faq#how-does-bitcoin-mining-work"),
    link_label: Some("Mining & hashrate in FAQ \u{2192}"),
};

pub const AVG_BLOCK_TIME: MetricTipDef = MetricTipDef {
    body: "Average spacing between blocks so far in the current 2,016-block epoch. Faster than 10:00 pushes the next difficulty adjustment upward; slower pushes it downward.",
    meta: Some("Consensus target: 10:00 per block \u{00b7} Last retarget shows the prior epoch's shift"),
    href: Some("/faq#how-does-bitcoin-mining-work"),
    link_label: Some("Difficulty & block time in FAQ \u{2192}"),
};

pub const CIRCULATING_SUPPLY: MetricTipDef = MetricTipDef {
    body: "Total bitcoin issued through block subsidies since Genesis #0 toward Bitcoin's 21,000,000 cap. UTXOs are the individual unspent coin outputs currently holding that supply.",
    meta: Some("New issuance enters only via block subsidies, halving every 210,000 blocks"),
    href: Some("/faq#21-million-supply-cap"),
    link_label: Some("21M supply cap in FAQ \u{2192}"),
};

pub const CHAIN_SIZE: MetricTipDef = MetricTipDef {
    body: "Disk space required by a full archival Bitcoin Core node to store every block and undo file since Jan 3, 2009. Pruned nodes enforce the same consensus rules with far less disk.",
    meta: Some("Measured directly from the Observatory's archival Bitcoin Core node"),
    href: Some("/faq#why-run-a-node"),
    link_label: Some("Running a node in FAQ \u{2192}"),
};

pub const KEY_EXPOSED_UTXO_STOCK: MetricTipDef = MetricTipDef {
    body: "Bitcoin held in outputs whose raw public key is already visible on-chain (P2PK, Taproot key-path, bare multisig, and reused addresses). Tracked for long-term post-quantum readiness, not current exploitability.",
    meta: Some("Outputs whose public key is readable on-chain without waiting for a spend"),
    href: Some("/observatory/learn/post-quantum"),
    link_label: Some("Post-Quantum Guide \u{2192}"),
};

pub const TXS_CONFIRMED_24H: MetricTipDef = MetricTipDef {
    body: "Total transactions permanently confirmed in blocks over the last 24 hours, including one coinbase reward transaction per block.",
    meta: Some("Avg weight % = average block utilization of the 4,000,000 WU limit"),
    href: Some("/faq#what-is-a-bitcoin-transaction"),
    link_label: Some("Transactions in FAQ \u{2192}"),
};

pub const TOTAL_MINER_FEES_24H: MetricTipDef = MetricTipDef {
    body: "Sum of transaction fees paid to miners over the last 24 hours, with the vbyte-weighted median fee rate and fees' share of total miner reward (subsidy + fees).",
    meta: Some("Fee share tracks miner revenue from block-space demand vs. new issuance"),
    href: Some("/faq#what-are-transaction-fees"),
    link_label: Some("Transaction fees in FAQ \u{2192}"),
};

pub const LEADING_MINING_POOL_24H: MetricTipDef = MetricTipDef {
    body: "Mining pool that found the largest share of blocks over the last 24 hours, identified from coinbase transaction tags. Short 24-hour windows swing naturally with mining variance.",
    meta: Some("Click row to view longer-term pool distribution across months or years"),
    href: Some("/faq#how-does-bitcoin-mining-work"),
    link_label: Some("Mining & pools in FAQ \u{2192}"),
};

pub const SEGWIT_RBF_SHARE_24H: MetricTipDef = MetricTipDef {
    body: "Share of last-24h transactions using SegWit (separating witness signatures to lower weight), Taproot (P2TR) outputs created, and transactions signaling Replace-By-Fee (RBF).",
    meta: Some("RBF lets senders bump an unconfirmed transaction's fee if demand spikes"),
    href: Some("/faq#stuck-transaction-rbf-cpfp"),
    link_label: Some("RBF & stuck txs in FAQ \u{2192}"),
};

pub const EMBEDDED_DATA_24H: MetricTipDef = MetricTipDef {
    body: "Provably unspendable OP_RETURN data outputs confirmed in the last 24 hours (including Runes protocol messages), paired with Taproot witness-based Ordinals inscriptions.",
    meta: Some("OP_RETURN outputs are pruned from the UTXO set; witness data gets a 75% weight discount"),
    href: Some("/observatory/learn/protocols"),
    link_label: Some("Protocol Guide \u{2192}"),
};

pub const NEXT_DIFFICULTY_ADJUSTMENT: MetricTipDef = MetricTipDef {
    body: "Every 2,016 blocks (~2 weeks at 10 min/block), every node independently recalculates mining difficulty to steer average block times back toward 10 minutes.",
    meta: Some("Est. % projects the upcoming retarget from the current epoch's block pace"),
    href: Some("/faq#how-does-bitcoin-mining-work"),
    link_label: Some("Difficulty adjustment in FAQ \u{2192}"),
};

pub const NEXT_HALVING: MetricTipDef = MetricTipDef {
    body: "Every 210,000 blocks (~4 years), the new-bitcoin subsidy paid per mined block cuts in half, enforcing Bitcoin's fixed 21,000,000 supply schedule.",
    meta: Some("Date estimate uses the 10-minute consensus target across remaining blocks"),
    href: Some("/faq#21-million-supply-cap"),
    link_label: Some("Halving & 21M cap in FAQ \u{2192}"),
};

pub const RECENT_NOTABLE_ACTIVITY: MetricTipDef = MetricTipDef {
    body: "High-signal transactions detected by The Lookout across the live mempool and recent blocks \u{2014} whales, dormant coins waking, fee outliers, embedded data, and unusual scripts.",
    meta: Some("Click any row to inspect full transaction anatomy"),
    href: Some("/observatory/learn/methodology"),
    link_label: Some("Lookout methodology \u{2192}"),
};

// ---------------------------------------------------------------------------
// Canonical Heartbeat tooltips (EKG header, vitals, telemetry & pinned tx)
// ---------------------------------------------------------------------------

pub const HEARTBEAT_PAGE: MetricTipDef = MetricTipDef {
    body: "Real-time EKG of Bitcoin's confirmed blocks (spikes) and live unconfirmed mempool transactions (bricks), streamed straight from an archival Bitcoin Core node via ZMQ.",
    meta: Some("Click any spike for block metrics \u{00b7} Click any brick for tx & package lineage"),
    href: Some("/observatory/learn/methodology"),
    link_label: Some("Data Methodology \u{2192}"),
};

pub const HB_LAST_BLOCK_WAIT: MetricTipDef = MetricTipDef {
    body: "Elapsed time since the most recent confirmed block's timestamp. Bitcoin targets a 10-minute average, but mining is memoryless so individual waits vary widely.",
    meta: Some("Flatline color shifts smoothly along the 7-stop wait ramp as minutes pass"),
    href: Some("/faq#how-does-bitcoin-mining-work"),
    link_label: Some("Block timing in FAQ \u{2192}"),
};

pub const HB_MEMPOOL_SUMMARY: MetricTipDef = MetricTipDef {
    body: "Total unconfirmed transactions currently held in this node's mempool and their combined virtual size (vMB). Roughly 1 vMB fits into each mined block.",
    meta: Some("Each node runs its own mempool; counts may differ slightly across peers"),
    href: Some("/faq#what-is-a-bitcoin-mempool"),
    link_label: Some("How the mempool works \u{2192}"),
};

pub const HB_ARRIVAL_RATE: MetricTipDef = MetricTipDef {
    body: "Rolling 60-second pace of new transactions entering this node's mempool (tx/s).",
    meta: Some("Measured directly from live ZMQ rawtx broadcasts"),
    href: Some("/faq#what-is-a-bitcoin-mempool"),
    link_label: Some("How the mempool works \u{2192}"),
};

pub const HB_MEMPOOL_XRAY: MetricTipDef = MetricTipDef {
    body: "Filter live mempool bricks by transaction type, script feature, package structure, or notable activity. Combine multiple X-Ray pills (AND) with Projected Blocks and Fee Bands.",
    meta: Some("Hover any pill for live counts and definitions \u{00b7} Step through matches with \u{2039} / \u{203a}"),
    href: Some("/observatory/learn/methodology"),
    link_label: Some("Detection methodology \u{2192}"),
};

pub const HB_HEART_RATE: MetricTipDef = MetricTipDef {
    body: "Average time between blocks in the current 2,016-block difficulty epoch (target: 10:00). Running well faster than target shows Tachycardia and pushes the next retarget up; running slower shows Bradycardia and pushes it down.",
    meta: Some("Difficulty adjusts automatically every 2,016 blocks (~2 weeks)"),
    href: Some("/faq#how-does-bitcoin-mining-work"),
    link_label: Some("Difficulty & mining in FAQ \u{2192}"),
};

pub const HB_BLOOD_PRESSURE: MetricTipDef = MetricTipDef {
    body: "Fee-market pressure read like blood pressure from Bitcoin Core estimatesmartfee: systolic (left) targets next-block confirmation (~10 min); diastolic (right) targets 6 blocks (~1 hour).",
    meta: Some("Measured in satoshis per virtual byte (sat/vB)"),
    href: Some("/faq#what-are-transaction-fees"),
    link_label: Some("Transaction fees in FAQ \u{2192}"),
};

pub const HB_TEMPERATURE: MetricTipDef = MetricTipDef {
    body: "Current mempool backlog in virtual megabytes (vMB) paired with this node's RAM usage toward its maxmempool ceiling. Roughly 1 vMB clears per mined block.",
    meta: Some("When RAM fills, nodes evict the lowest-fee txs and raise mempoolminfee"),
    href: Some("/faq#what-is-a-bitcoin-mempool"),
    link_label: Some("Mempool & eviction in FAQ \u{2192}"),
};

pub const HB_IMMUNE_SYSTEM: MetricTipDef = MetricTipDef {
    body: "Estimated total SHA-256 hashpower securing the network, inferred from current mining difficulty and recent block pace. Higher hashrate raises the physical energy cost of attacking Bitcoin.",
    meta: Some("1 EH/s = 10\u{00b9}\u{2078} hashes per second"),
    href: Some("/faq#how-does-bitcoin-mining-work"),
    link_label: Some("Mining & hashrate in FAQ \u{2192}"),
};

pub const HB_RHYTHM_STRIP: MetricTipDef = MetricTipDef {
    body: "Timeline of the last 144 confirmed blocks (roughly one day at the 10-minute target). Each vertical pulse shows actual wait spacing and color-codes long droughts vs. fast bursts.",
    meta: Some("Drag the slider or click any bar to inspect a block's height, miner, and fee total"),
    href: Some("/faq#blocks-and-weight"),
    link_label: Some("Blocks & weight in FAQ \u{2192}"),
};

pub const HB_NETWORK_PULSE: MetricTipDef = MetricTipDef {
    body: "Live snapshot of current network conditions combining mempool depth, fee pressure, time since the last block, and recent 20-block mining pace.",
    meta: Some("Updates automatically from live node RPC and ZMQ telemetry"),
    href: Some("/observatory/learn/methodology"),
    link_label: Some("Data Methodology \u{2192}"),
};

pub const HB_PULSE_DEPTH: MetricTipDef = MetricTipDef {
    body: "Estimated number of full blocks (~1 vMB each) needed to clear every transaction currently waiting in this node's mempool.",
    meta: Some("Under 1 blk means the entire mempool fits into the next block"),
    href: Some("/faq#what-is-a-bitcoin-mempool"),
    link_label: Some("How the mempool works \u{2192}"),
};

pub const HB_PULSE_CADENCE: MetricTipDef = MetricTipDef {
    body: "Rolling average interval across the last 20 consecutive blocks. Shows short-term block arrival speed compared to Bitcoin's 10.0-minute target.",
    meta: Some("Short 20-block windows swing naturally due to Proof-of-Work variance"),
    href: Some("/faq#how-does-bitcoin-mining-work"),
    link_label: Some("Mining & cadence in FAQ \u{2192}"),
};

pub const HB_PULSE_NEXT_FEE: MetricTipDef = MetricTipDef {
    body: "Current fee rate estimate (sat/vB) needed to compete for inclusion in the next mined block.",
    meta: Some("Higher fee rates take priority within each block's 4,000,000 WU cap"),
    href: Some("/faq#what-are-transaction-fees"),
    link_label: Some("Transaction fees in FAQ \u{2192}"),
};

pub const HB_WAIT_INTERVAL: MetricTipDef = MetricTipDef {
    body: "Because mining is a random, memoryless Poisson process averaging 10 minutes per block, both back-to-back 1-minute blocks and 45\u{2013}60+ minute droughts occur naturally. Brick height scales with virtual size (vsize).",
    meta: Some("White-framed bricks flag notable activity; click any brick to inspect"),
    href: Some("/faq#how-does-bitcoin-mining-work"),
    link_label: Some("Why block times vary \u{2192}"),
};

pub const HB_TX_QUEUE: MetricTipDef = MetricTipDef {
    body: "Estimated confirmation slot from this node's live package-aware 4-block template (3.992 MWU/block) and observed mempool queue.",
    meta: Some("Miner policy or late higher-fee arrivals can still shift final ordering"),
    href: Some("/faq#what-is-a-bitcoin-mempool"),
    link_label: Some("How the mempool works \u{2192}"),
};

pub const HB_TX_FEE_PAID: MetricTipDef = MetricTipDef {
    body: "Total miner fee paid by this transaction (fee rate \u{00d7} virtual size). In Bitcoin, the fee is the implicit difference between total input value and total output value.",
    meta: Some("Collected by whichever miner includes the transaction in a block"),
    href: Some("/faq#what-are-transaction-fees"),
    link_label: Some("Transaction fees in FAQ \u{2192}"),
};

pub const HB_TX_OUTPUT_VALUE: MetricTipDef = MetricTipDef {
    body: "Sum of all outputs created by this transaction. Most payments include a change output returning leftover funds to the sender, so total output value often exceeds the payment itself.",
    meta: Some("On-chain observers cannot distinguish payment from change with certainty"),
    href: Some("/faq#what-is-a-bitcoin-transaction"),
    link_label: Some("How transactions work \u{2192}"),
};

pub const HB_TX_SIZE_WEIGHT: MetricTipDef = MetricTipDef {
    body: "Virtual size (vB) is consensus weight divided by 4 (rounded up), setting how much block space this transaction uses and its fee rate. SegWit and Taproot witness bytes count as 1 WU instead of 4 WU (a 75% discount).",
    meta: Some("1 block = 4,000,000 WU = 1,000,000 vB (1 vMB)"),
    href: Some("/faq#blocks-and-weight"),
    link_label: Some("Weight & vB in FAQ \u{2192}"),
};

pub const HB_TX_INPUTS_OUTPUTS: MetricTipDef = MetricTipDef {
    body: "Inputs spend existing unspent coins (UTXOs) and outputs create new ones. More inputs and outputs add transaction bytes and increase total fees.",
    meta: Some("Click the I/O button to expand individual input and output scripts"),
    href: Some("/faq#utxo-management"),
    link_label: Some("UTXOs in FAQ \u{2192}"),
};

pub const HB_TX_PACKAGE: MetricTipDef = MetricTipDef {
    body: "Miners must confirm all unconfirmed parents before a child can confirm. A higher-fee child can lift a low-fee parent at their combined effective fee rate (CPFP).",
    meta: Some("Cyan arcs: parents (-1) \u{00b7} Emerald arcs: children (+1) \u{00b7} Click pills below to walk chain"),
    href: Some("/faq#package-relay-truc-p2a"),
    link_label: Some("Packages, TRUC & P2A in FAQ \u{2192}"),
};

// ---------------------------------------------------------------------------
// Canonical Logbook & Package Inspector tooltips
// ---------------------------------------------------------------------------

pub const LB_ABOUT_DATES: MetricTipDef = MetricTipDef {
    body: "Timestamps reflect the actual first and last block mined in this range, not exact midnight clock boundaries, because Bitcoin blocks arrive at irregular intervals.",
    meta: Some("All block timestamps are displayed in UTC"),
    href: Some("/faq#how-does-bitcoin-mining-work"),
    link_label: Some("Why block times vary \u{2192}"),
};

pub const LB_NOTABLE_RECORDS: MetricTipDef = MetricTipDef {
    body: "Single-block extremes recorded within the selected time range — largest blocks, peak fee rates, highest output counts, and unusual reward or policy outliers.",
    meta: Some("Click any card to inspect the full block or transaction"),
    href: Some("/faq#blocks-and-weight"),
    link_label: Some("Blocks & weight in FAQ \u{2192}"),
};

pub const LB_BLOCKS: MetricTipDef = MetricTipDef {
    body: "Total blocks mined in the selected range alongside the average spacing between blocks.",
    meta: Some("Consensus target: 10:00 per block (~144 blocks/day)"),
    href: Some("/faq#blocks-and-weight"),
    link_label: Some("Blocks & weight in FAQ \u{2192}"),
};

pub const LB_TRANSACTIONS: MetricTipDef = MetricTipDef {
    body: "Total confirmed transactions in this range, including one coinbase reward transaction per block, paired with average throughput.",
    meta: Some("Each transaction can settle many payments via batched outputs"),
    href: Some("/faq#what-is-a-bitcoin-transaction"),
    link_label: Some("Transactions in FAQ \u{2192}"),
};

pub const LB_TOTAL_FEES: MetricTipDef = MetricTipDef {
    body: "Sum of all transaction fees paid to miners across every block in the selected range.",
    meta: Some("1 BTC = 100,000,000 satoshis (sats)"),
    href: Some("/faq#what-are-transaction-fees"),
    link_label: Some("Transaction fees in FAQ \u{2192}"),
};

pub const LB_AVG_FEE_RATE: MetricTipDef = MetricTipDef {
    body: "Average of per-block vbyte-weighted median fee rates across non-empty blocks in this range, measured in satoshis per virtual byte (sat/vB).",
    meta: Some("Subtitle shows average total fee paid per non-coinbase transaction"),
    href: Some("/faq#what-are-transaction-fees"),
    link_label: Some("Transaction fees in FAQ \u{2192}"),
};

pub const LB_OUTPUT_VOLUME: MetricTipDef = MetricTipDef {
    body: "Sum of all non-coinbase output values created in this range. Because most transactions return leftover change to the sender, total output volume exceeds net economic transfer.",
    meta: Some("Historical USD values each block at that UTC day's BTC/USD close (from Aug 2010)"),
    href: Some("/faq#what-is-a-bitcoin-transaction"),
    link_label: Some("How transactions work \u{2192}"),
};

pub const LB_BTC_PRICE: MetricTipDef = MetricTipDef {
    body: "BTC/USD daily UTC close at the end of the selected range and percentage (or multiplier) change since the range start.",
    meta: Some("Historical daily closes begin Aug 18, 2010"),
    href: None,
    link_label: None,
};

pub const LB_AVG_BLOCK_SIZE: MetricTipDef = MetricTipDef {
    body: "Average raw serialized size per block in megabytes, including SegWit and Taproot witness bytes (not weight-adjusted).",
    meta: Some("Witness-heavy blocks can exceed 1 MB raw while staying within 4,000,000 WU"),
    href: Some("/faq#blocks-and-weight"),
    link_label: Some("Size vs. weight in FAQ \u{2192}"),
};

pub const LB_WEIGHT_UTIL: MetricTipDef = MetricTipDef {
    body: "Average share of Bitcoin's 4,000,000 weight-unit (4 MWU) per-block consensus cap filled across this range.",
    meta: Some("Base bytes count as 4 WU/B; witness bytes count as 1 WU/B"),
    href: Some("/faq#blocks-and-weight"),
    link_label: Some("Blocks & weight in FAQ \u{2192}"),
};

pub const LB_CHAIN_GROWTH: MetricTipDef = MetricTipDef {
    body: "Total raw serialized block data appended to the blockchain during this range.",
    meta: Some("Pruned nodes verify the same consensus rules without storing old blocks"),
    href: Some("/faq#why-run-a-node"),
    link_label: Some("Running a node in FAQ \u{2192}"),
};

pub const LB_AVG_FEES_PER_BLOCK: MetricTipDef = MetricTipDef {
    body: "Total transaction fees divided by block count, paired with the average per-block median fee paid per transaction.",
    meta: Some("Fees supplement the block subsidy and rise when block space is contested"),
    href: Some("/faq#what-are-transaction-fees"),
    link_label: Some("Transaction fees in FAQ \u{2192}"),
};

pub const LB_SEGWIT_TXS: MetricTipDef = MetricTipDef {
    body: "Share of non-coinbase transactions spending at least one SegWit (v0 or Taproot v1) input, separating signature witness data for a 75% weight discount.",
    meta: Some("Activated at block #481,824 in August 2017"),
    href: Some("/faq#blocks-and-weight"),
    link_label: Some("SegWit & weight in FAQ \u{2192}"),
};

pub const LB_TAPROOT_OUTPUTS: MetricTipDef = MetricTipDef {
    body: "Total Pay-to-Taproot (P2TR, bc1p...) outputs created in this range, paired with key-path vs. script-path spend counts.",
    meta: Some("Key-path spends look like single-sig; script-path reveals only the executed branch"),
    href: Some("/faq#bitcoin-address-formats"),
    link_label: Some("Address formats in FAQ \u{2192}"),
};

pub const LB_WITNESS_DATA: MetricTipDef = MetricTipDef {
    body: "SegWit and Taproot witness bytes as a percentage of total raw block data, split between Taproot (SegWit v1) and SegWit v0.",
    meta: Some("Witness bytes carry signatures, scripts, and Ordinals envelopes at 1 WU/byte"),
    href: Some("/faq#blocks-and-weight"),
    link_label: Some("Weight & witness in FAQ \u{2192}"),
};

pub const LB_RBF_USAGE: MetricTipDef = MetricTipDef {
    body: "Percentage of non-coinbase transactions signaling opt-in Replace-By-Fee (BIP-125, nSequence < 0xFFFFFFFE) so the sender can bump fees while unconfirmed.",
    meta: Some("Bitcoin Core 28.0+ relays replacements regardless of BIP-125 signaling"),
    href: Some("/faq#stuck-transaction-rbf-cpfp"),
    link_label: Some("RBF & CPFP in FAQ \u{2192}"),
};

pub const LB_TOTAL_INPUTS: MetricTipDef = MetricTipDef {
    body: "Total transaction inputs spent in this range — each input consumes one previously unspent coin output (UTXO).",
    meta: Some("More inputs per transaction increase virtual size and fees"),
    href: Some("/faq#utxo-management"),
    link_label: Some("UTXOs in FAQ \u{2192}"),
};

pub const LB_TOTAL_OUTPUTS: MetricTipDef = MetricTipDef {
    body: "Total transaction outputs created in this range, including recipient payments, change outputs, and OP_RETURN data outputs.",
    meta: Some("Spendable outputs join the global UTXO set until later spent"),
    href: Some("/faq#utxo-management"),
    link_label: Some("UTXOs in FAQ \u{2192}"),
};

pub const LB_NET_UTXO_CHANGE: MetricTipDef = MetricTipDef {
    body: "Net growth or shrinkage of the spendable UTXO set across this range (spendable outputs created minus inputs spent).",
    meta: Some("Positive means more unspent coins exist; negative reflects UTXO consolidation"),
    href: Some("/faq#utxo-management"),
    link_label: Some("UTXO management in FAQ \u{2192}"),
};

pub const LB_TIMELOCKS_CSV: MetricTipDef = MetricTipDef {
    body: "Transactions setting a non-zero nLockTime (often anti-fee-sniping set to tip height) plus inputs carrying BIP-68 relative timelocks (nSequence).",
    meta: Some("Relative timelocks underpin Lightning channels and vault dispute windows"),
    href: Some("/faq#what-are-timelocks"),
    link_label: Some("Timelocks in FAQ \u{2192}"),
};

pub const LB_SAME_TX_REUSE: MetricTipDef = MetricTipDef {
    body: "Transactions sending change or funds directly back to an address/script already spent in an input of the same transaction.",
    meta: Some("Reusing addresses weakens privacy and re-exposes spent public keys on-chain"),
    href: Some("/faq#bitcoin-address-formats"),
    link_label: Some("Addresses & privacy in FAQ \u{2192}"),
};

pub const LB_COINJOIN_VOLUME: MetricTipDef = MetricTipDef {
    body: "Equal-output collaborative CoinJoin transactions detected in this range and the combined value of their equal-denomination outputs.",
    meta: Some("Heuristic count of multi-input, equal-output, non-reusing transactions"),
    href: Some("/faq#what-is-coinjoin"),
    link_label: Some("What is CoinJoin in FAQ \u{2192}"),
};

pub const LB_UNCOMPRESSED_PUBKEYS: MetricTipDef = MetricTipDef {
    body: "Inputs revealing legacy 65-byte uncompressed secp256k1 public keys instead of modern 33-byte compressed keys (standard since 2012).",
    meta: Some("Uncompressed keys add 32 extra bytes per legacy input"),
    href: Some("/faq#what-are-bitcoin-private-public-keys"),
    link_label: Some("Public & private keys in FAQ \u{2192}"),
};

pub const LB_P2A_SPENDS: MetricTipDef = MetricTipDef {
    body: "Inputs spending Pay-to-Anchor (OP_1 0x4e73) keyless anchor outputs standardized in Bitcoin Core 28.0 for CPFP fee bumping (with zero-value ephemeral dust added in Core 29.0).",
    meta: Some("Used with v3/TRUC and 1P1C package relay in Lightning and Layer 2 protocols"),
    href: Some("/faq#package-relay-truc-p2a"),
    link_label: Some("Packages, TRUC & P2A in FAQ \u{2192}"),
};

pub const LB_TOTAL_EMBEDDED_DATA: MetricTipDef = MetricTipDef {
    body: "Combined Ordinals inscription witness envelopes and non-coinbase OP_RETURN payload bytes, plus their share of raw chain growth in this range.",
    meta: Some("OP_RETURN outputs are never added to the UTXO set; witness envelopes sit in discounted witness space"),
    href: Some("/observatory/learn/protocols"),
    link_label: Some("Protocol Guide \u{2192}"),
};

pub const LB_INSCRIPTIONS: MetricTipDef = MetricTipDef {
    body: "Ordinals inscriptions parsed from Taproot witness script envelopes (OP_FALSE OP_IF \"ord\" ... OP_ENDIF), including multi-envelope witnesses.",
    meta: Some("Witness data receives the 75% SegWit/Taproot weight discount"),
    href: Some("/observatory/learn/protocols"),
    link_label: Some("Protocol Guide \u{2192}"),
};

pub const LB_BRC20: MetricTipDef = MetricTipDef {
    body: "BRC-20 token deploy, mint, and transfer operations — a subset of Ordinals inscriptions carrying small JSON payloads.",
    meta: Some("Tracked off-chain by indexers reading inscription envelopes"),
    href: Some("/observatory/learn/protocols"),
    link_label: Some("Protocol Guide \u{2192}"),
};

pub const LB_RUNES: MetricTipDef = MetricTipDef {
    body: "Runes protocol outputs (OP_RETURN OP_13 runestones), a UTXO-based fungible token standard active since block #840,000.",
    meta: Some("Uses provably unspendable OP_RETURN outputs rather than Taproot witness envelopes"),
    href: Some("/observatory/learn/protocols"),
    link_label: Some("Protocol Guide \u{2192}"),
};

pub const LB_OP_RETURN_OUTPUTS: MetricTipDef = MetricTipDef {
    body: "All non-coinbase OP_RETURN data outputs across every protocol (Runes, Omni, Counterparty, and arbitrary text/hashes).",
    meta: Some("OP_RETURN outputs are provably unspendable and never bloat the UTXO set"),
    href: Some("/observatory/learn/protocols"),
    link_label: Some("Protocol Guide \u{2192}"),
};

pub const LB_OMNI: MetricTipDef = MetricTipDef {
    body: "Omni Layer OP_RETURN (Class C) transactions on Bitcoin.",
    meta: Some(
        "Earlier bare-multisig (Class B) Omni transactions are not counted",
    ),
    href: Some("/observatory/learn/protocols"),
    link_label: Some("Protocol Guide \u{2192}"),
};

pub const LB_COUNTERPARTY: MetricTipDef = MetricTipDef {
    body: "Counterparty (XCP) protocol transactions carrying CNTRPRTY markers (cleartext or ARC4-obfuscated) across OP_RETURN and multisig outputs.",
    meta: Some("One of Bitcoin's earliest metaprotocols, launched in 2014"),
    href: Some("/observatory/learn/protocols"),
    link_label: Some("Protocol Guide \u{2192}"),
};

pub const LB_STAMPS: MetricTipDef = MetricTipDef {
    body: "Bitcoin Stamps and SRC-20 transactions storing STAMP: image and token payloads inside bare-multisig outputs.",
    meta: Some("Unlike OP_RETURN, bare-multisig outputs remain in the UTXO set permanently"),
    href: Some("/observatory/learn/protocols"),
    link_label: Some("Protocol Guide \u{2192}"),
};

pub const LB_TOP_POOL: MetricTipDef = MetricTipDef {
    body: "Mining pool that found the largest share of blocks in this range, identified from coinbase tags and payout addresses (OCEAN sub-miners grouped under OCEAN).",
    meta: Some("Short time ranges fluctuate naturally with mining variance"),
    href: Some("/faq#how-does-bitcoin-mining-work"),
    link_label: Some("Mining & pools in FAQ \u{2192}"),
};

pub const LB_UNIQUE_POOLS: MetricTipDef = MetricTipDef {
    body: "Number of distinct named mining pools that found at least one block in this range, identified from payout addresses and coinbase signatures.",
    meta: Some("Blocks without recognizable tags are grouped under Unknown"),
    href: Some("/faq#how-does-bitcoin-mining-work"),
    link_label: Some("Mining & pools in FAQ \u{2192}"),
};

pub const LB_MERGED_MINING: MetricTipDef = MetricTipDef {
    body: "Percentage of blocks carrying a coinbase OP_RETURN merged-mining or hashpower-attestation tag (Rootstock, CoreDAO, exSat, Hathor, or Syscoin).",
    meta: Some("Counts coinbase OP_RETURN commitments across both AuxPoW and delegated-hashpower protocols"),
    href: Some("/faq#how-does-bitcoin-mining-work"),
    link_label: Some("Mining & merged mining in FAQ \u{2192}"),
};

pub const LB_BOUNDARY_PRICES: MetricTipDef = MetricTipDef {
    body: "BTC/USD daily UTC close at the start and end of the selected range.",
    meta: Some("Ranges starting before Aug 18, 2010 use the first recorded market close"),
    href: None,
    link_label: None,
};

pub const LB_REC_EMPTY_BLOCKS: MetricTipDef = MetricTipDef {
    body: "Blocks containing only the miner's coinbase reward transaction (zero user transactions). Usually mined seconds after the previous block before a full template finishes assembling.",
    meta: Some("Click card to browse up to 50 recent empty blocks in this range"),
    href: Some("/faq#how-does-bitcoin-mining-work"),
    link_label: Some("Empty blocks & mining in FAQ \u{2192}"),
};

pub const LB_REC_OLDEST_DORMANT: MetricTipDef = MetricTipDef {
    body: "Oldest 10y+ dormant coin output spent within this range, shown in years from blocks elapsed since the original output confirmed.",
    meta: Some("Click strip to inspect full Transaction Anatomy"),
    href: Some("/faq#utxo-management"),
    link_label: Some("UTXOs in FAQ \u{2192}"),
};

pub const PKG_INSPECTOR_TITLE: MetricTipDef = MetricTipDef {
    body: "Interactive directed graph of an unconfirmed parent/child transaction package in this node's mempool. Miners must confirm every ancestor before or alongside its descendants.",
    meta: Some("Drag to pan graph \u{00b7} Click any node or row to focus it"),
    href: Some("/faq#package-relay-truc-p2a"),
    link_label: Some("Packages, TRUC & P2A in FAQ \u{2192}"),
};

pub const PKG_ANCESTORS: MetricTipDef = MetricTipDef {
    body: "This transaction plus every unconfirmed parent it depends on. All unconfirmed ancestors must be mined before or in the same block.",
    meta: Some("Bitcoin Core default mempool limit: 25 txs or 101 kvB per ancestor set"),
    href: Some("/faq#package-relay-truc-p2a"),
    link_label: Some("Packages & limits in FAQ \u{2192}"),
};

pub const PKG_DESCENDANTS: MetricTipDef = MetricTipDef {
    body: "This transaction plus every unconfirmed child spending its outputs. A high-fee descendant can lift a low-fee parent via Child-Pays-for-Parent (CPFP).",
    meta: Some("Bitcoin Core default mempool limit: 25 txs or 101 kvB per descendant set"),
    href: Some("/faq#stuck-transaction-rbf-cpfp"),
    link_label: Some("RBF & CPFP in FAQ \u{2192}"),
};

/// Concise explanation and deep-link for each Logbook single-block extreme card.
pub fn logbook_record_tip(label: &str) -> MetricTipDef {
    match label {
        "Largest Block" => MetricTipDef {
            body: "Largest single block by raw serialized byte size (including discounted SegWit and Taproot witness data).",
            meta: Some("Click card to inspect full block details"),
            href: Some("/faq#blocks-and-weight"),
            link_label: Some("Blocks & weight in FAQ \u{2192}"),
        },
        "Most Transactions" => MetricTipDef {
            body: "Single block containing the highest count of confirmed transactions (including its coinbase).",
            meta: Some("Click card to inspect full block details"),
            href: Some("/faq#what-is-a-bitcoin-transaction"),
            link_label: Some("Transactions in FAQ \u{2192}"),
        },
        "Highest Fee Block" => MetricTipDef {
            body: "Single block that collected the largest total transaction fees paid to its miner.",
            meta: Some("Click card to inspect full block details"),
            href: Some("/faq#what-are-transaction-fees"),
            link_label: Some("Transaction fees in FAQ \u{2192}"),
        },
        "Peak Median Fee Rate" => MetricTipDef {
            body: "Highest vbyte-weighted median fee rate recorded in any single block within this range.",
            meta: Some("Click card to inspect full block details"),
            href: Some("/faq#what-are-transaction-fees"),
            link_label: Some("Transaction fees in FAQ \u{2192}"),
        },
        "Largest Transaction" => MetricTipDef {
            body: "Block containing the single largest transaction by raw serialized byte size in this range.",
            meta: Some("Click card to inspect full block details"),
            href: Some("/faq#blocks-and-weight"),
            link_label: Some("Size & weight in FAQ \u{2192}"),
        },
        "Most Outputs" => MetricTipDef {
            body: "Single block that created the most transaction outputs (new UTXOs and data outputs).",
            meta: Some("Click card to inspect full block details"),
            href: Some("/faq#utxo-management"),
            link_label: Some("UTXOs in FAQ \u{2192}"),
        },
        "Highest Value Block" => MetricTipDef {
            body: "Single block with the highest sum of non-coinbase output values (includes change outputs).",
            meta: Some("Click card to inspect full block details"),
            href: Some("/faq#what-is-a-bitcoin-transaction"),
            link_label: Some("Transactions in FAQ \u{2192}"),
        },
        "Highest Fee Rate (P90)" => MetricTipDef {
            body: "Highest vbyte-weighted 90th-percentile fee rate in any single block — reflects peak priority bidding.",
            meta: Some("Click card to inspect full block details"),
            href: Some("/faq#what-are-transaction-fees"),
            link_label: Some("Transaction fees in FAQ \u{2192}"),
        },
        "Most Inputs" => MetricTipDef {
            body: "Single block that consumed the most transaction inputs (often driven by heavy UTXO consolidation).",
            meta: Some("Click card to inspect full block details"),
            href: Some("/faq#utxo-management"),
            link_label: Some("UTXO consolidation in FAQ \u{2192}"),
        },
        "Most RBF" => MetricTipDef {
            body: "Single block containing the most transactions signaling BIP-125 Replace-By-Fee.",
            meta: Some("Click card to inspect full block details"),
            href: Some("/faq#stuck-transaction-rbf-cpfp"),
            link_label: Some("RBF & CPFP in FAQ \u{2192}"),
        },
        "Most Taproot Outputs" => MetricTipDef {
            body: "Single block that created the most Taproot (P2TR, bc1p...) outputs. Counts outputs created, not spends.",
            meta: Some("Click card to inspect full block details"),
            href: Some("/faq#bitcoin-address-formats"),
            link_label: Some("Address formats in FAQ \u{2192}"),
        },
        "Most OP_RETURNs" => MetricTipDef {
            body: "Single block containing the most provably unspendable OP_RETURN data outputs.",
            meta: Some("Click card to inspect full block details"),
            href: Some("/observatory/learn/protocols"),
            link_label: Some("Protocol Guide \u{2192}"),
        },
        "Most Inscriptions" => MetricTipDef {
            body: "Single block containing the most Ordinals inscriptions inside Taproot witness envelopes.",
            meta: Some("Click card to inspect full block details"),
            href: Some("/observatory/learn/protocols"),
            link_label: Some("Protocol Guide \u{2192}"),
        },
        "Most Runes" => MetricTipDef {
            body: "Single block containing the most Runes protocol runestone (OP_RETURN OP_13) outputs.",
            meta: Some("Click card to inspect full block details"),
            href: Some("/observatory/learn/protocols"),
            link_label: Some("Protocol Guide \u{2192}"),
        },
        "Highest Unclaimed Reward" => MetricTipDef {
            body: "Block where the miner's coinbase claimed less than the allowed block subsidy plus fees, permanently reducing total BTC supply by the unclaimed difference.",
            meta: Some("Consensus caps coinbase rewards at subsidy + fees, but does not require claiming the full amount"),
            href: Some("/faq#21-million-supply-cap"),
            link_label: Some("21M supply cap in FAQ \u{2192}"),
        },
        "Most Sub-1 sat/vB Txs" => MetricTipDef {
            body: "Single block containing the most non-zero-fee transactions paying strictly under 1 sat/vB.",
            meta: Some("Click card to inspect full block details"),
            href: Some("/faq#what-are-transaction-fees"),
            link_label: Some("Transaction fees in FAQ \u{2192}"),
        },
        "Most Zero-Fee Txs" => MetricTipDef {
            body: "Single block containing the most non-coinbase transactions paying 0 sats in fees (mined via CPFP, 1P1C, or directly by a pool).",
            meta: Some("Click card to inspect full block details"),
            href: Some("/faq#package-relay-truc-p2a"),
            link_label: Some("1P1C & packages in FAQ \u{2192}"),
        },
        "Highest CoinJoin Block" => MetricTipDef {
            body: "Single block containing the most equal-output collaborative CoinJoin transactions.",
            meta: Some("Click card to inspect full block details"),
            href: Some("/faq#what-is-coinjoin"),
            link_label: Some("What is CoinJoin in FAQ \u{2192}"),
        },
        "Most Dust Outputs" => MetricTipDef {
            body: "Single block creating the most spendable outputs of 546 sats or less (excluding OP_RETURN) \u{2014} Bitcoin Core's P2PKH dust threshold, below which tiny UTXOs can become uneconomical to spend when fees rise.",
            meta: Some("Click card to inspect full block details"),
            href: Some("/faq#utxo-management"),
            link_label: Some("UTXOs & dust in FAQ \u{2192}"),
        },
        _ => LB_NOTABLE_RECORDS,
    }
}

/// Concise explanation for each Lookout notable-transaction category shown in
/// the Recent Notable Activity wire.
pub fn notable_kind_tip(slug: &str) -> MetricTipDef {
    match slug {
        "quantum_safe" => MetricTipDef {
            body: "Transaction using an experimental post-quantum or hash-based signature script construction on mainnet.",
            meta: Some("Click row to inspect script anatomy"),
            href: Some("/observatory/learn/post-quantum"),
            link_label: Some("Post-Quantum Guide \u{2192}"),
        },
        "tapscript_vm" => MetricTipDef {
            body: "Transaction executing a hash-ladder or BitVM-style verification script inside a Taproot script-path spend.",
            meta: Some("Click row to inspect script anatomy"),
            href: Some("/observatory/learn/methodology"),
            link_label: Some("Lookout methodology \u{2192}"),
        },
        "dormant_coin" => MetricTipDef {
            body: "Spends bitcoin outputs that sat untouched on-chain for years before moving.",
            meta: Some("Coin age is measured in blocks since the spent output originally confirmed"),
            href: Some("/faq#utxo-management"),
            link_label: Some("UTXOs in FAQ \u{2192}"),
        },
        "non_standard" => MetricTipDef {
            body: "Valid under Bitcoin consensus rules, but falls outside Bitcoin Core's default standardness (relay) policy (often mined directly by a pool).",
            meta: Some("Click row to inspect the exact policy rule triggered"),
            href: Some("/faq#consensus-vs-policy"),
            link_label: Some("Consensus vs. policy in FAQ \u{2192}"),
        },
        "whale" => MetricTipDef {
            body: "High-value transaction moving a large amount of bitcoin (net of obvious self-change outputs where identifiable).",
            meta: Some("Click row to inspect inputs, outputs, and fee rate"),
            href: None,
            link_label: None,
        },
        "op_return_msg" => MetricTipDef {
            body: "Transaction embedding readable UTF-8 text inside a provably unspendable OP_RETURN output.",
            meta: Some("Click row to inspect raw OP_RETURN payload"),
            href: Some("/observatory/learn/protocols"),
            link_label: Some("Protocol Guide \u{2192}"),
        },
        "fee_outlier" => MetricTipDef {
            body: "Transaction paying an unusually high fee rate or total fee relative to surrounding block-space demand.",
            meta: Some("Click row to inspect fee rate and vsize"),
            href: Some("/faq#what-are-transaction-fees"),
            link_label: Some("Transaction fees in FAQ \u{2192}"),
        },
        "large_inscription" => MetricTipDef {
            body: "Large Ordinals inscription carrying arbitrary media or data inside a Taproot witness script envelope.",
            meta: Some("Click row to inspect MIME type and witness size"),
            href: Some("/observatory/learn/protocols"),
            link_label: Some("Protocol Guide \u{2192}"),
        },
        "fan_out" => MetricTipDef {
            body: "Batched payout transaction splitting a small number of inputs into many outputs (commonly used by exchanges or payroll batching).",
            meta: Some("Click row to inspect input/output structure"),
            href: Some("/faq#utxo-management"),
            link_label: Some("UTXOs in FAQ \u{2192}"),
        },
        "consolidation" => MetricTipDef {
            body: "UTXO sweep combining many smaller unspent outputs into one or a few larger outputs, typically during low-fee periods to lower future spend costs.",
            meta: Some("Click row to inspect input/output structure"),
            href: Some("/faq#utxo-management"),
            link_label: Some("UTXO consolidation in FAQ \u{2192}"),
        },
        _ => RECENT_NOTABLE_ACTIVITY,
    }
}

// ---------------------------------------------------------------------------
// Canonical Lookout tooltips (/observatory/lookout)
// ---------------------------------------------------------------------------

pub const LOOKOUT_PAGE: MetricTipDef = MetricTipDef {
    body: "Live and historical archive of notable Bitcoin transactions since 2009: whale moves, 10y+ dormant coins waking, post-quantum scripts, BitVM / Tapscript verifiers, non-standard policy transactions, fee outliers, and embedded data.",
    meta: Some("Flagged tentatively in mempool via ZMQ and canonically reconciled on block confirmation"),
    href: Some("/observatory/learn/methodology"),
    link_label: Some("Lookout methodology \u{2192}"),
};

pub const LOOKOUT_STATUS_CONFIRMED: MetricTipDef = MetricTipDef {
    body: "Transactions already confirmed inside a mined block and canonically classified from confirmed block data.",
    meta: Some("Confirmed records include full prevout script and block-height context"),
    href: Some("/faq#blocks-and-weight"),
    link_label: Some("Blocks & confirmation in FAQ \u{2192}"),
};

pub const LOOKOUT_STATUS_MEMPOOL: MetricTipDef = MetricTipDef {
    body: "Unconfirmed transactions waiting in this node's mempool, tentatively classified before they are mined into a block.",
    meta: Some("Mempool transactions can still be fee-bumped (RBF) or evicted if demand spikes"),
    href: Some("/faq#what-is-a-bitcoin-mempool"),
    link_label: Some("Mempool in FAQ \u{2192}"),
};

pub const LOOKOUT_DETECTED: MetricTipDef = MetricTipDef {
    body: "Total notable transactions flagged across all 10 Lookout categories within the selected time window.",
    meta: Some("Transactions matching multiple categories are counted once and carry all matching tags"),
    href: Some("/observatory/learn/methodology"),
    link_label: Some("Lookout methodology \u{2192}"),
};

pub const LOOKOUT_COMBINED_VALUE: MetricTipDef = MetricTipDef {
    body: "Sum of effective USD transfer values across detected notable transactions in this window, excluding obvious self-change and multi-hop peel-chain churn.",
    meta: Some("Priced at each block's UTC daily BTC/USD close historically or live spot in mempool"),
    href: Some("/faq#what-is-a-bitcoin-transaction"),
    link_label: Some("Transactions & change in FAQ \u{2192}"),
};

pub const LOOKOUT_LARGEST: MetricTipDef = MetricTipDef {
    body: "Single notable transaction with the highest change-adjusted effective USD transfer value in the selected time window.",
    meta: Some("Click card to open full Transaction Anatomy"),
    href: Some("/faq#what-is-a-bitcoin-transaction"),
    link_label: Some("Transactions & change in FAQ \u{2192}"),
};

pub const LOOKOUT_TOP_CATEGORY: MetricTipDef = MetricTipDef {
    body: "Lookout category with the highest number of matching transactions in the selected time window.",
    meta: Some("Click card to filter the feed by this category"),
    href: Some("/observatory/learn/methodology"),
    link_label: Some("Lookout methodology \u{2192}"),
};

pub const LOOKOUT_LEADERBOARD: MetricTipDef = MetricTipDef {
    body: "Ranks the top 10 transactions in the active category and window by that category's primary metric — effective USD value, coin age, payload size, input/output count, or fee paid.",
    meta: Some("Click any row to inspect inputs, outputs, scripts, and fee details"),
    href: Some("/observatory/learn/methodology"),
    link_label: Some("Lookout methodology \u{2192}"),
};

pub const LOOKOUT_COL_VALUE: MetricTipDef = MetricTipDef {
    body: "Effective USD transfer value after subtracting exact same-address self-change and multi-hop rotating-address peel-chain change.",
    meta: Some("Hover Amount / Detail when adjusted to compare effective vs. raw total BTC"),
    href: Some("/faq#what-is-a-bitcoin-transaction"),
    link_label: Some("Transactions & change in FAQ \u{2192}"),
};

pub const LOOKOUT_COL_IO: MetricTipDef = MetricTipDef {
    body: "Number of inputs spent (existing UTXOs consumed) and outputs created (recipient payments, change, or OP_RETURN data).",
    meta: Some("Many inputs to few outputs indicates consolidation; few to many indicates batched payout"),
    href: Some("/faq#utxo-management"),
    link_label: Some("UTXOs in FAQ \u{2192}"),
};

pub const LOOKOUT_COL_FEE: MetricTipDef = MetricTipDef {
    body: "Miner fee rate in satoshis per virtual byte (sat/vB). For Fee Outliers, shows total BTC paid, share of input value burned as fee, and fee rate.",
    meta: Some("Miners prioritize higher sat/vB rates within each block's 4,000,000 WU limit"),
    href: Some("/faq#what-are-transaction-fees"),
    link_label: Some("Transaction fees in FAQ \u{2192}"),
};

pub const LOOKOUT_UNIQUE_TEMPLATES: MetricTipDef = MetricTipDef {
    body: "Groups PQ Script and BitVM / Tapscript transactions by their normalized opcode structure so repeated boilerplate spends collapse into one entry.",
    meta: Some("Tracks first sighting, recurrence count, and structural novelty across chain history"),
    href: Some("/observatory/learn/post-quantum"),
    link_label: Some("Post-Quantum Guide \u{2192}"),
};

pub const LOOKOUT_TEMPLATE_HASH: MetricTipDef = MetricTipDef {
    body: "Short prefix of a deterministic 128-bit domain-separated SHA-256 hash over the script's canonicalized opcodes and spending context (P2WSH, Tapscript, P2SH, or Bare).",
    meta: Some("NEW = 1 sighting \u{00b7} RARE = 2\u{2013}5 sightings across indexed history"),
    href: Some("/observatory/learn/methodology"),
    link_label: Some("Lookout methodology \u{2192}"),
};

pub const LOOKOUT_OPCODE_SKELETON: MetricTipDef = MetricTipDef {
    body: "Run-length-folded sequence of opcodes with multi-byte data pushes (keys, hashes, timelocks) normalized by byte length while keeping 1-byte parameter values literal.",
    meta: Some("Unexecuted Ordinals envelopes collapse so varying payloads share one template"),
    href: Some("/observatory/learn/methodology"),
    link_label: Some("Lookout methodology \u{2192}"),
};

/// Detailed two-tier tooltip + deep link for each Lookout category filter pill.
pub fn lookout_filter_tip(slug: &str) -> MetricTipDef {
    match slug {
        "all" => MetricTipDef {
            body: "Show every notable transaction across all 10 Lookout categories in the selected time window.",
            meta: Some("Multi-category transactions show their rarest badge first with clickable secondary tags"),
            href: Some("/observatory/learn/methodology"),
            link_label: Some("Lookout methodology \u{2192}"),
        },
        "whale" => MetricTipDef {
            body: "Large value transfers adjusted for same-address self-change and multi-hop rotating-address peel chains so hot-wallet churn does not inflate volume.",
            meta: Some("Threshold: >= $10M USD or >= 1,000 BTC effective transfer"),
            href: Some("/faq#what-is-a-bitcoin-transaction"),
            link_label: Some("Transactions & change in FAQ \u{2192}"),
        },
        "dormant_coin" => MetricTipDef {
            body: "Coins spent after sitting untouched on-chain for at least 10 years (~525,600 blocks).",
            meta: Some("Includes Satoshi-era/P2PK coinbases (any value), 10y+ P2PK spends >= 1 BTC, and any 10y+ spend >= 1 BTC"),
            href: Some("/faq#utxo-management"),
            link_label: Some("UTXOs in FAQ \u{2192}"),
        },
        "quantum_safe" => MetricTipDef {
            body: "Non-Taproot post-quantum custody script spends (Grind-PQ P2WSH / PQSB, PQB v1, and P2WSH/legacy hash-based signature locks) without an exposed secp256k1 Taproot key-path.",
            meta: Some("Switch to Unique Templates to browse distinct opcode constructions"),
            href: Some("/observatory/learn/post-quantum"),
            link_label: Some("Post-Quantum Guide \u{2192}"),
        },
        "tapscript_vm" => MetricTipDef {
            body: "Taproot script-path hash-ladder spends such as BitVM2 / Winternitz state commitments and ZK verifier leaves.",
            meta: Some("Separated from PQ Scripts because the parent P2TR output exposes a secp256k1 key-path"),
            href: Some("/observatory/learn/post-quantum"),
            link_label: Some("Post-Quantum Guide \u{2192}"),
        },
        "non_standard" => MetricTipDef {
            body: "Confirmed transactions that obey Bitcoin consensus rules yet fall outside Bitcoin Core's default standardness (relay) policy \u{2014} typically mined directly by a pool.",
            meta: Some("Covers Taproot annex, unknown versions, OP_SUCCESS, bare multisig >3, >400k WU, out-of-band 0-fee, and more"),
            href: Some("/faq#consensus-vs-policy"),
            link_label: Some("Consensus vs. policy in FAQ \u{2192}"),
        },
        "large_inscription" => MetricTipDef {
            body: "Transactions embedding a large Ordinals inscription payload inside a single Taproot witness envelope (OP_FALSE OP_IF \"ord\" ... OP_ENDIF).",
            meta: Some("Threshold: single envelope >= 100 KB (post-Taproot, height >= 709,632)"),
            href: Some("/observatory/learn/protocols"),
            link_label: Some("Protocol Guide \u{2192}"),
        },
        "consolidation" => MetricTipDef {
            body: "UTXO sweep merging many smaller unspent outputs into a few outputs \u{2014} typically run during low-fee windows to cut future spend costs.",
            meta: Some("Threshold: >= 100 inputs into <= 5 outputs (>= 25x ratio, >= $10k or 1 BTC or 500+ inputs)"),
            href: Some("/faq#utxo-management"),
            link_label: Some("UTXO consolidation in FAQ \u{2192}"),
        },
        "fan_out" => MetricTipDef {
            body: "Batched payout transaction splitting a handful of inputs across 150 or more spendable outputs, common for exchange withdrawals and mining pool payouts.",
            meta: Some("Threshold: <= 15 inputs to >= 150 non-dust outputs (>= 10,000 sats each, >= 20x ratio)"),
            href: Some("/faq#utxo-management"),
            link_label: Some("UTXOs in FAQ \u{2192}"),
        },
        "fee_outlier" => MetricTipDef {
            body: "Transactions paying an extreme fee rate relative to the rolling 144-block fee regime, a fat-finger fee (>= 25% of input value), or a >= 1 BTC overpayment blunder.",
            meta: Some(">= $500 (or 10 BTC pre-market); >= max(500 sat/vB, 20x base), >= 25% fat-finger (>= max(50, 5x)), or >= 1 BTC (>= 5x)"),
            href: Some("/faq#what-are-transaction-fees"),
            link_label: Some("Transaction fees in FAQ \u{2192}"),
        },
        "op_return_msg" => MetricTipDef {
            body: "Transactions storing readable UTF-8 human text inside a provably unspendable OP_RETURN output, with automated metaprotocol payloads filtered out.",
            meta: Some("OP_RETURN outputs are never added to the UTXO set"),
            href: Some("/observatory/learn/protocols"),
            link_label: Some("Protocol Guide \u{2192}"),
        },
        _ => LOOKOUT_PAGE,
    }
}

/// Explanation + FAQ deep link for each confirmed non-standard policy chip.
pub fn nonstandard_reason_tip(code: &str) -> MetricTipDef {
    let body = match code {
        "taproot_annex" => "Taproot Annex (BIP-341): witness carries a final item starting with 0x50. Consensus-valid, but rejected by default Bitcoin Core mempool relay policy (reserved for future soft forks).",
        "unknown_tapleaf" => "Unknown Tapleaf Version: spends a Tapscript leaf with a version byte other than 0xc0. Consensus-valid (reserved for future upgrades), but rejected by default Bitcoin Core relay policy.",
        "op_success" => "OP_SUCCESSx (BIP-342): Tapscript contains an upgrade-hook opcode that makes the leaf succeed unconditionally. Consensus-valid, but rejected by default Bitcoin Core relay policy.",
        "unknown_witness_v" => "Unknown Witness Version: spends an undefined SegWit witness program (v2\u{2013}v16 or non-standard v1 length). Consensus-valid, but spending it is rejected by default Bitcoin Core relay policy.",
        "nonstandard_script" => "Non-Standard Script: creates an output scriptPubKey outside Bitcoin Core standard templates (P2PK, P2PKH, P2SH, P2WPKH, P2WSH, P2TR, P2A, future witness versions, OP_RETURN, bare multisig \u{2264}3 keys).",
        "bare_multisig_gt3" => "Bare Multisig >3 Keys: output uses an unwrapped multisig script with more than 3 public keys, exceeding Bitcoin Core default relay policy.",
        "oversized_weight" => "Oversized Weight: exceeds Bitcoin Core standard transaction weight cap (400,000 WU / 100 kvB for all transactions, plus a 10,000 vB cap for v3 TRUC transactions).",
        "p2wsh_policy" => "P2WSH Policy Limit: witness script or stack exceeds Bitcoin Core P2WSH standardness caps (script > 3,600 B, stack item > 80 B, or > 100 stack items).",
        "invalid_version" => "Unusual nVersion: transaction version sits outside Bitcoin Core's standard range (v1, v2, or v3 TRUC).",
        "undersized_tx" => "Undersized Transaction (<65 B stripped): non-witness serialized size is under 65 bytes, rejected by default relay policy to prevent Merkle-tree leaf/node ambiguity (CVE-2017-12842).",
        "scriptsig_policy" => "ScriptSig Policy: legacy input scriptSig exceeds 1,650 bytes or contains non-push opcodes, violating Bitcoin Core push-only relay policy.",
        "zero_fee_solo" => "0-Fee Out-of-Band: confirmed paying 0 sats with no in-block CPFP child sponsor (typically mined directly by a pool or via an out-of-band accelerator).",
        _ => "Violates Bitcoin Core default standardness (relay) policy while remaining consensus-valid.",
    };
    MetricTipDef {
        body,
        meta: Some("Consensus-valid on-chain, but not relayed by default Bitcoin Core nodes"),
        href: Some("/faq#consensus-vs-policy"),
        link_label: Some("Consensus vs. policy in FAQ \u{2192}"),
    }
}

/// Explanation + guide link for each script-level PQ / Tapscript-VM family chip.
pub fn pq_family_tip(slug: &str) -> MetricTipDef {
    match slug {
        "grind_pq_p2wsh" => MetricTipDef {
            body: "Grind-PQ P2WSH: non-Taproot P2WSH short-signature grinding lock using a table of 20B/32B hash commitments, OP_CODESEPARATOR, OP_SIZE, and repeated OP_CHECKSIG checks.",
            meta: Some("No exposed secp256k1 Taproot key-path"),
            href: Some("/observatory/learn/post-quantum"),
            link_label: Some("Post-Quantum Guide \u{2192}"),
        },
        "pqb_v1" => MetricTipDef {
            body: "PQB v1 (Post-Quantum Bitcoin v1): large bare or witness hash-table lock indexing dozens of 20B/32B hash commitments via OP_ROLL / OP_PICK and hash equality checks.",
            meta: Some("Non-Taproot hash-based custody construction"),
            href: Some("/observatory/learn/post-quantum"),
            link_label: Some("Post-Quantum Guide \u{2192}"),
        },
        "hash_sig_pq" => MetricTipDef {
            body: "Hash-Sig PQ: non-Taproot hash-based signature scheme in Bitcoin Script (such as QSB, Winternitz OTS, or Lamport) combining dense hash opcodes with preimage size or ladder checks.",
            meta: Some("Relies on hash preimages rather than elliptic-curve signatures"),
            href: Some("/observatory/learn/post-quantum"),
            link_label: Some("Post-Quantum Guide \u{2192}"),
        },
        "tapscript_hash_ladder" => MetricTipDef {
            body: "Tapscript Hash-Ladder: P2TR script-path leaf running Winternitz, BitVM2, or ZK verifier state commitments inside Tapscript.",
            meta: Some("Uses hash commitments for state passing; parent P2TR output still carries a secp256k1 key-path"),
            href: Some("/observatory/learn/post-quantum"),
            link_label: Some("Post-Quantum Guide \u{2192}"),
        },
        _ => MetricTipDef {
            body: "Experimental script-level post-quantum or hash-based signature construction detected on mainnet.",
            meta: Some("Click row to inspect full script anatomy"),
            href: Some("/observatory/learn/post-quantum"),
            link_label: Some("Post-Quantum Guide \u{2192}"),
        },
    }
}

// ---------------------------------------------------------------------------
// Canonical Horizon tooltips (/observatory/horizon)
// ---------------------------------------------------------------------------

pub const HORIZON_PAGE: MetricTipDef = MetricTipDef {
    body: "On-chain signaling telemetry from our archival Bitcoin Core node, historical soft-fork activation curves, and reference briefs on active consensus proposals.",
    meta: Some("Miners signal readiness in block headers; full nodes enforce consensus rules"),
    href: Some("/faq#how-do-bitcoin-soft-forks-work"),
    link_label: Some("Soft forks & signaling in FAQ \u{2192}"),
};

pub const HORIZON_PQ_SPOTLIGHT: MetricTipDef = MetricTipDef {
    body: "Bitcoin protocol researchers are comparing opt-in hash-committed outputs (BIP-360 P2MR) and hash-based SHRINCS signatures, alongside a larger classical P-521 Schnorr bridge, well ahead of any cryptographically relevant quantum computer.",
    meta: Some("All entries here are pre-BIP or Draft specs \u{2014} none are active on mainnet"),
    href: Some("/observatory/learn/post-quantum"),
    link_label: Some("Interactive PQ & SHRINCS Guide \u{2192}"),
};

pub const HORIZON_LIVE_TELEMETRY: MetricTipDef = MetricTipDef {
    body: "Scan of block headers and coinbase transactions mined in the current 2,016-block difficulty retarget window as of page load, read straight from our local Bitcoin Core node.",
    meta: Some("Reload the page to pull newly confirmed blocks"),
    href: Some("/faq#how-do-bitcoin-soft-forks-work"),
    link_label: Some("Soft forks & signaling in FAQ \u{2192}"),
};

pub const HORIZON_BIP9_BIT_HREF: &str = "/faq#how-do-bitcoin-soft-forks-work";
pub const HORIZON_BIP9_BIT_LINK: &str = "BIP-9 version bits in FAQ \u{2192}";

pub const HORIZON_BIP9_SCANNER: MetricTipDef = MetricTipDef {
    body: "Scans block header nVersion bits 0 through 12 (when top three bits are 001 / 0x20000000) across the current 2,016-block window to detect any active BIP-9 soft-fork signaling.",
    meta: Some("Bits 13\u{2013}28 are excluded because ASIC miners roll them continuously under BIP-320 (Overt ASICBoost)"),
    href: Some("/faq#how-do-bitcoin-soft-forks-work"),
    link_label: Some("BIP-9 version bits in FAQ \u{2192}"),
};

pub const HORIZON_ACTIVE_BITS_BADGE: MetricTipDef = MetricTipDef {
    body: "Count of BIP-9 signaling bits (0\u{2013}12) set in at least 1% of blocks mined so far in this 2,016-block window.",
    meta: Some("The 1% floor filters out isolated stray bits from real coordinated pool signaling"),
    href: Some("/faq#how-do-bitcoin-soft-forks-work"),
    link_label: Some("Miner signaling in FAQ \u{2192}"),
};

pub const HORIZON_BIP54_TRACKER: MetricTipDef = MetricTipDef {
    body: "BIP-54 (Consensus Cleanup) proposes four targeted consensus fixes, including requiring every block's coinbase transaction to set nLockTime = height - 1 and a non-final nSequence to permanently eliminate duplicate coinbase TXIDs.",
    meta: Some("Tracks pool software readiness today \u{2014} no mainnet activation bit is assigned yet"),
    href: Some("/faq#how-do-bitcoin-soft-forks-work"),
    link_label: Some("Soft forks & BIPs in FAQ \u{2192}"),
};

pub const HORIZON_BIP54_COMPAT: MetricTipDef = MetricTipDef {
    body: "Percentage of blocks in this 2,016-block period whose coinbase sets nLockTime = height - 1 with nSequence != 0xFFFFFFFF.",
    meta: Some("Measures mining-pool coinbase compatibility rather than a formal BIP-9 activation vote"),
    href: Some("/faq#what-are-timelocks"),
    link_label: Some("nLockTime & timelocks in FAQ \u{2192}"),
};

pub const HORIZON_RETARGET_PERIOD: MetricTipDef = MetricTipDef {
    body: "How many blocks have been mined out of this 2,016-block difficulty retarget window (~2 weeks at Bitcoin's 10-minute target).",
    meta: Some("BIP-9 and Speedy Trial signaling windows align with 2,016-block difficulty periods"),
    href: Some("/faq#how-do-bitcoin-soft-forks-work"),
    link_label: Some("Signaling windows in FAQ \u{2192}"),
};

pub const HORIZON_THRESHOLD: MetricTipDef = MetricTipDef {
    body: "Historical BIP-9 soft forks commonly required 95% of blocks (1,916 of 2,016) in a retarget period to lock in. Shown here as a readiness benchmark since BIP-54 has no formal activation schedule yet.",
    meta: Some("Taproot's Speedy Trial used a 90% threshold (1,815 of 2,016 blocks)"),
    href: Some("/faq#how-do-bitcoin-soft-forks-work"),
    link_label: Some("Activation thresholds in FAQ \u{2192}"),
};

pub const HORIZON_POOL_COMPAT: MetricTipDef = MetricTipDef {
    body: "Per-pool breakdown of BIP-54-compatible blocks vs. total blocks mined in this 2,016-block window. Pool attribution comes from coinbase tags and payout addresses.",
    meta: Some("Green >= 90% \u{00b7} Orange 50\u{2013}89% \u{00b7} Red < 50% \u{00b7} Slate 0%"),
    href: Some("/faq#how-does-bitcoin-mining-work"),
    link_label: Some("Mining pools in FAQ \u{2192}"),
};

pub const HORIZON_BLOCK_GRID: MetricTipDef = MetricTipDef {
    body: "Every block in this 2,016-block window laid out in chronological order. Green (\u{2713}) blocks carry a BIP-54-compatible coinbase locktime and sequence; muted (\u{2717}) blocks do not.",
    meta: Some("Select any square to open Block Detail (hover on desktop for height & miner)"),
    href: Some("/faq#blocks-and-weight"),
    link_label: Some("Blocks & weight in FAQ \u{2192}"),
};

pub const HORIZON_PERIOD_HISTORY: MetricTipDef = MetricTipDef {
    body: "Period-by-period trend of BIP-54 coinbase compatibility across 2,016-block retarget windows ending at or after block #940,000 (from period #466 / block #939,456), plotted against the 95% reference line.",
    meta: Some("Shows how quickly mining pool software adopts the BIP-54 coinbase pattern over time"),
    href: Some("/faq#how-do-bitcoin-soft-forks-work"),
    link_label: Some("Soft forks & signaling in FAQ \u{2192}"),
};

pub const HORIZON_ACTIVATION_HISTORY: MetricTipDef = MetricTipDef {
    body: "Node-verified signaling curves reconstructed from archival block headers and coinbase strings across past Bitcoin soft forks alongside notable proposals that were cancelled or failed.",
    meta: Some("Grouped by 2,016-block retarget periods for apples-to-apples comparison"),
    href: Some("/faq#how-do-bitcoin-soft-forks-work"),
    link_label: Some("Soft forks & history in FAQ \u{2192}"),
};

pub const HORIZON_LOCKIN_PACE: MetricTipDef = MetricTipDef {
    body: "Number of 2,016-block retarget periods elapsed from signaling start until the activation threshold was met, or \"Never locked in\" if the proposal failed or was called off.",
    meta: Some("1 retarget period \u{2248} 2 weeks at 10 minutes per block"),
    href: Some("/faq#how-do-bitcoin-soft-forks-work"),
    link_label: Some("Soft forks & signaling in FAQ \u{2192}"),
};

pub const HORIZON_ACTIVATION_HEIGHT: MetricTipDef = MetricTipDef {
    body: "First block height where full nodes began enforcing the new soft-fork rules (click to inspect the activation block), or the date a failed/cancelled proposal ended.",
    meta: Some("BIP-9 and Speedy Trial add a grace period after lock-in; early IsSuperMajority forks activated at threshold"),
    href: Some("/faq#how-do-bitcoin-soft-forks-work"),
    link_label: Some("Soft forks & activation in FAQ \u{2192}"),
};

pub const HORIZON_SIGNALED_BLOCKS: MetricTipDef = MetricTipDef {
    body: "Total blocks across the plotted historical window that carried this proposal's signaling version number, BIP-9 version bit, or coinbase string.",
    meta: Some("Computed directly from stored block headers and coinbase transactions"),
    href: Some("/faq#how-do-bitcoin-soft-forks-work"),
    link_label: Some("Miner signaling in FAQ \u{2192}"),
};

pub const HORIZON_PROPOSALS_SECTION: MetricTipDef = MetricTipDef {
    body: "Reference briefs covering active Bitcoin consensus proposals. Editorial BIP statuses reflect specification review only \u{2014} separate from live on-chain signaling.",
    meta: Some("Under BIP-3, \"Complete\" means the written spec is finished, not that it activated on mainnet"),
    href: Some("/faq#how-do-bitcoin-soft-forks-work"),
    link_label: Some("BIPs & soft forks in FAQ \u{2192}"),
};

/// Context-specific tooltip explaining each historical soft fork's activation mechanism.
pub fn horizon_mechanism_tip(curve_id: &str) -> MetricTipDef {
    let (body, meta) = match curve_id {
        "bip34" | "bip66" | "bip65" => (
            "IsSuperMajority (ISM) counted a rolling 1,000-block window: at 750/1,000 blocks new rules became enforced for new-version blocks, and at 950/1,000 older block versions were rejected.",
            "Only one ISM upgrade could run at a time; later replaced by BIP-9 version bits",
        ),
        "csv" | "segwit" => (
            "BIP-9 Version Bits let miners signal readiness for multiple independent soft forks in parallel by setting a dedicated bit in block header nVersion across 2,016-block windows (95% = 1,916 blocks to lock in).",
            "Upgrades either locked in before timeout or expired cleanly without splitting the chain",
        ),
        "segwit2x" => (
            "Tracked here via the \"NYA\" coinbase string (miners also ran BIP-91 bit-4 signaling at 80%). Called off in Nov 2017 after full-node operators rejected the proposed 2 MB base-block hard fork.",
            "Full nodes reject blocks that break existing consensus rules, regardless of miner signaling",
        ),
        "taproot" => (
            "Speedy Trial (modified BIP-9 with a minimum activation height, per BIP-341's deployment section) used bit 2 with a 90% threshold (1,815 of 2,016 blocks) over a 3-month window, locking in on period 3 for activation at block #709,632.",
            "Designed to resolve quickly if uncontroversial, leaving time for alternatives if stalled",
        ),
        "bip110" => (
            "Used modified BIP-9 bit-4 signaling with a 55% threshold and mandatory bit-4 signaling from block #961,632. Support peaked near 2.5%, so enforcing nodes split onto a minority chain.",
            "Bit 4 signaling peaked near 2.5% against the 55% threshold",
        ),
        _ => (
            "Activation mechanism used to coordinate node enforcement and miner readiness for this proposal.",
            "Compare how different mechanisms affected lock-in speed and consensus outcomes",
        ),
    };
    MetricTipDef {
        body,
        meta: Some(meta),
        href: Some("/faq#how-do-bitcoin-soft-forks-work"),
        link_label: Some("Activation mechanisms in FAQ \u{2192}"),
    }
}

/// Explanation for BIP-3 / pre-BIP editorial status badges on Horizon proposal cards.
pub fn horizon_bip_status_tip(status: &str) -> MetricTipDef {
    let body = if status.starts_with("Complete") {
        "Under BIP-3, Complete means the written technical specification is finished and stable \u{2014} it does NOT mean the proposal has been activated or is signaling on Bitcoin mainnet."
    } else if status.contains("Informational") {
        "Informational Draft BIP: outlines a roadmap or guidelines for community discussion rather than deployable consensus activation code."
    } else if status.starts_with("Draft") {
        "Draft BIP: formal specification under active open review and revision. No mainnet activation bit or deployment schedule exists."
    } else if status.contains("Impls") {
        "Pre-BIP with draft specifications and prototype code: discussed on Delving Bitcoin with draft BIPs and experimental branches, but not yet assigned an official BIP number or mainnet activation path."
    } else if status.starts_with("Pre-BIP") {
        "Pre-BIP design proposal: actively debated on Delving Bitcoin and the mailing list, prior to receiving a formal BIP number or activation schedule."
    } else {
        "Editorial specification status from the Bitcoin BIPs repository or Delving Bitcoin \u{2014} separate from live on-chain signaling."
    };
    MetricTipDef {
        body,
        meta: Some(
            "Reflects specification status only \u{2014} separate from on-chain signaling",
        ),
        href: Some("/faq#how-do-bitcoin-soft-forks-work"),
        link_label: Some("BIPs & soft forks in FAQ \u{2192}"),
    }
}

// ---------------------------------------------------------------------------
// Canonical Charts Hub & Single-Chart tooltips (/observatory/charts/* & /observatory/chart/:slug)
// ---------------------------------------------------------------------------

pub const POST_QUANTUM_GUIDE_HREF: &str = "/observatory/learn/post-quantum";
pub const POST_QUANTUM_GUIDE_LABEL: &str = "Post-Quantum Guide \u{2192}";

pub const CHARTS_NETWORK_PAGE: MetricTipDef = MetricTipDef {
    body: "Long-term Bitcoin network charts computed directly from an archival Bitcoin Core node, covering block capacity, SegWit and Taproot adoption, UTXO dynamics, and transaction features from Genesis to the tip.",
    meta: Some("Ranges up to 5,000 blocks plot 1 point per block; longer ranges plot 1 point per UTC day"),
    href: Some("/observatory/learn/methodology"),
    link_label: Some("Data Methodology \u{2192}"),
};

pub const CHARTS_FEES_PAGE: MetricTipDef = MetricTipDef {
    body: "Historical fee market and miner revenue charts tracking sat/vB fee rates, fee percentiles, total fees per block, and the long-term shift from block subsidy toward transaction fees.",
    meta: Some("Fees are priced in sat/vB against each block's 4,000,000 WU weight limit; the subsidy halves every 210,000 blocks"),
    href: Some("/faq#what-are-transaction-fees"),
    link_label: Some("Transaction fees in FAQ \u{2192}"),
};

pub const CHARTS_MINING_PAGE: MetricTipDef = MetricTipDef {
    body: "Proof-of-Work security and pool distribution charts tracking difficulty retargets, estimated network hashrate, pool concentration (HHI), empty blocks, and merged mining.",
    meta: Some("Difficulty adjusts every 2,016 blocks (~2 weeks) to hold a 10-minute average interval"),
    href: Some("/faq#how-does-bitcoin-mining-work"),
    link_label: Some("Mining & difficulty in FAQ \u{2192}"),
};

pub const CHARTS_EMBEDDED_PAGE: MetricTipDef = MetricTipDef {
    body: "Measurements of non-payment data embedded in Bitcoin transactions across OP_RETURN protocols (Runes, Omni, Counterparty), bare-multisig Stamps, and Taproot witness inscriptions.",
    meta: Some("Separates payload bytes from witness envelope overhead and tracks protocol fee share"),
    href: Some("/observatory/learn/protocols"),
    link_label: Some("Protocol Guide \u{2192}"),
};

pub const CHARTS_POST_QUANTUM_PAGE: MetricTipDef = MetricTipDef {
    body: "On-chain measurements of Bitcoin outputs whose public key has already been published (P2PK, bare multisig, and Taproot), alongside ongoing creation flows and same-transaction address reuse.",
    meta: Some("Measures what is exposed on chain today without predicting quantum timelines"),
    href: Some(POST_QUANTUM_GUIDE_HREF),
    link_label: Some(POST_QUANTUM_GUIDE_LABEL),
};

pub const CHARTS_SEC_BLOCKS: MetricTipDef = MetricTipDef {
    body: "Block-level throughput, serialized size, weight utilization against the 4,000,000 WU consensus cap, arrival intervals, and cumulative serialized blockchain growth.",
    meta: Some("1 virtual byte (vB) = ceil(weight / 4); max block weight is 4 MWU (~1 vMB)"),
    href: Some("/faq#blocks-and-weight"),
    link_label: Some("Blocks & weight in FAQ \u{2192}"),
};

pub const CHARTS_SEC_ADOPTION: MetricTipDef = MetricTipDef {
    body: "Share of newly created outputs shifting from legacy P2PKH (1...) and P2SH (3...) formats to SegWit v0 (bc1q...) and Taproot (bc1p...), alongside key-path vs script-path Taproot spends and witness byte share.",
    meta: Some("SegWit activated Aug 2017 (block #481,824); Taproot activated Nov 2021 (block #709,632)"),
    href: Some("/faq#bitcoin-address-formats"),
    link_label: Some("Address formats in FAQ \u{2192}"),
};

pub const CHARTS_SEC_TRANSACTIONS: MetricTipDef = MetricTipDef {
    body: "Transaction structure and spending behavior: RBF replaceability signaling, UTXO creation vs spending flow, batching density, CoinJoin activity, and timelock usage.",
    meta: Some("Mostly measured directly from block transactions and UTXO deltas; CoinJoin activity is detected heuristically"),
    href: Some("/faq#what-is-a-bitcoin-transaction"),
    link_label: Some("Bitcoin transactions in FAQ \u{2192}"),
};

pub const CHARTS_SEC_DIFFICULTY: MetricTipDef = MetricTipDef {
    body: "Difficulty targets, 2,016-block retarget swings, implied SHA-256 network hashrate, and multi-window difficulty ribbons tracking changes in mining competition.",
    meta: Some("Hashrate is inferred from difficulty assuming the 600-second target block interval"),
    href: Some("/faq#how-does-bitcoin-mining-work"),
    link_label: Some("Mining & difficulty in FAQ \u{2192}"),
};

pub const CHARTS_SEC_MINING_POOLS: MetricTipDef = MetricTipDef {
    body: "Pool block share attributed from coinbase tags and payout addresses, HHI concentration score, coinbase-only empty blocks, and merged-mining commitments.",
    meta: Some("HHI below 1,000 is conventionally competitive; above 1,800 is concentrated"),
    href: Some("/faq#how-does-bitcoin-mining-work"),
    link_label: Some("Mining & pools in FAQ \u{2192}"),
};

pub const CHARTS_SEC_EMBEDDED_OVERVIEW: MetricTipDef = MetricTipDef {
    body: "Combined view of all detected embedded-data protocols (OP_RETURN outputs plus Ordinals witness inscriptions) as a share of block weight, count, and raw byte volume.",
    meta: Some("OP_RETURN bytes weigh 4 WU/byte; witness inscription bytes receive the 1 WU/byte SegWit discount"),
    href: Some("/observatory/learn/protocols"),
    link_label: Some("Protocol Guide \u{2192}"),
};

pub const CHARTS_SEC_OP_RETURN: MetricTipDef = MetricTipDef {
    body: "Provably unspendable OP_RETURN outputs classified by protocol header (Runes, Omni Layer, Counterparty, and other), alongside bare-multisig Bitcoin Stamps.",
    meta: Some("OP_RETURN outputs are never added to nodes' UTXO sets; bare multisig outputs stay in the UTXO set"),
    href: Some("/observatory/learn/protocols"),
    link_label: Some("Protocol Guide \u{2192}"),
};

pub const CHARTS_SEC_ORDINALS_WITNESS: MetricTipDef = MetricTipDef {
    body: "Ordinals inscriptions and BRC-20 tokens stored inside Taproot script-path witness envelopes (OP_FALSE OP_IF \"ord\" ... OP_ENDIF), tracking counts, block weight share, payload overhead, and fee share.",
    meta: Some("Witness data pays 1/4 the weight per byte of non-witness transaction data"),
    href: Some("/observatory/learn/protocols"),
    link_label: Some("Protocol Guide \u{2192}"),
};

pub const CHARTS_SEC_MINER_SIGNALS: MetricTipDef = MetricTipDef {
    body: "Patterns inside each block's coinbase transaction, such as how many total outputs a mining pool creates when claiming the block reward and embedding commitments.",
    meta: Some("Modern coinbases typically have about 6 outputs (payouts, SegWit commitment, merge-mining tags); pools paying miners directly in the coinbase (Eligius, Ocean) can create hundreds"),
    href: Some("/faq#how-does-bitcoin-mining-work"),
    link_label: Some("Mining & coinbase in FAQ \u{2192}"),
};

pub const CHART_LOG_SCALE: MetricTipDef = MetricTipDef {
    body: "Linear scale maps equal vertical distance to equal differences (0 to 100 equals 100 to 200). Logarithmic scale maps equal vertical distance to equal multiples, keeping early-year growth readable on series spanning several orders of magnitude.",
    meta: Some("Only positive values can plot on a log axis; ignored on bar, percentage, and stacked charts"),
    href: None,
    link_label: None,
};

pub const CHART_RESOLUTION: MetricTipDef = MetricTipDef {
    body: "Ranges of up to 5,000 blocks (1D, 1W, 1M, early-year YTD, and short custom windows) plot one point per block. Longer ranges plot one point per UTC day computed from every block in that day.",
    meta: Some("Depending on the metric, daily points are averages, daily totals, or ratios of daily totals"),
    href: Some("/observatory/learn/methodology"),
    link_label: Some("Data Methodology \u{2192}"),
};

pub const CHART_MOVING_AVERAGE: MetricTipDef = MetricTipDef {
    body: "Overlays a trailing moving average to smooth block-to-block or day-to-day noise so longer trends stand out. Auto uses each chart's built-in smoothing; Off shows raw points only.",
    meta: Some("Per-block windows: 144 blocks (~1 day) and 1,008 blocks (~1 week); daily windows: 7D and 30D"),
    href: None,
    link_label: None,
};

pub const CHART_FEE_WEIGHTING: MetricTipDef = MetricTipDef {
    body: "Choose how each block's fee-rate percentiles are weighted. By vbyte weights each transaction by its virtual size (matching Bitcoin Core and mempool.space); By tx gives every transaction one equal vote.",
    meta: Some("Large batched or inscription transactions pull vbyte-weighted medians more than tx-weighted medians"),
    href: Some("/faq#what-are-transaction-fees"),
    link_label: Some("Transaction fees in FAQ \u{2192}"),
};

pub const CHART_DISTRIBUTION_MODE: MetricTipDef = MetricTipDef {
    body: "Switch histogram bars between percentage share of all blocks in the window (%) and raw block count.",
    meta: Some("Percentages make windows of different lengths directly comparable"),
    href: None,
    link_label: None,
};

pub const CHART_FEE_UNIT: MetricTipDef = MetricTipDef {
    body: "Display total block fees in bitcoin (BTC) or satoshis (sats), Bitcoin's smallest on-chain unit.",
    meta: Some("1 BTC = 100,000,000 satoshis"),
    href: Some("/faq#what-are-transaction-fees"),
    link_label: Some("Transaction fees in FAQ \u{2192}"),
};

pub const CHART_PERCENTILE: MetricTipDef = MetricTipDef {
    body: "Empirical percentile rank of the latest reading within the active window: the share of plotted points at or below the latest value.",
    meta: Some("Updates automatically when you change the range or zoom into a sub-window"),
    href: None,
    link_label: None,
};

pub const CHART_KEY_FACTS: MetricTipDef = MetricTipDef {
    body: "Summary figures calculated directly from the plotted data points. Zooming with the bottom slider or drag-box recalculates every figure for your zoomed window.",
    meta: Some("On daily ranges, click a Peak or Low date link to inspect that day in The Almanac"),
    href: None,
    link_label: None,
};

pub const CHART_OVERLAYS_SECTION: MetricTipDef = MetricTipDef {
    body: "Extra context layered onto the chart. Event markers draw vertical date lines; comparison series plot a second metric on its own right-hand axis.",
    meta: Some("Right-hand axis can hold one series at a time (Price, Chain Size, or a compared chart)"),
    href: None,
    link_label: None,
};

pub const CHART_RELATED_SECTION: MetricTipDef = MetricTipDef {
    body: "Related charts measuring the same layer of the Bitcoin protocol, useful for cross-checking a pattern in context.",
    meta: None,
    href: None,
    link_label: None,
};

pub const CHART_COMPARE: MetricTipDef = MetricTipDef {
    body: "Overlay any compatible Observatory chart on a dedicated right-hand axis to inspect correlations across the same time range.",
    meta: Some("Shares the right axis with Price (USD) and Chain Size; one series at a time"),
    href: None,
    link_label: None,
};

pub const CHART_METHOD_COLUMN: MetricTipDef = MetricTipDef {
    body: "How each plotted series is produced: Measured directly from chain data, Calculated by exact formula, Estimated using an assumption (like 600s block spacing), or Detected by script/pattern heuristics.",
    meta: Some("Hover or tap any method badge below to see its exact definition"),
    href: Some("/observatory/learn/methodology"),
    link_label: Some("Data Methodology \u{2192}"),
};

pub const CHART_OVERLAY_HALVINGS: MetricTipDef = MetricTipDef {
    body: "Vertical lines marking Bitcoin block-subsidy halvings, occurring every 210,000 blocks (~4 years). Transaction fees do not halve with the subsidy.",
    meta: Some("Four halvings so far: 2012, 2016, 2020, and 2024 (subsidy now 3.125 BTC)"),
    href: Some("/faq#21-million-supply-cap"),
    link_label: Some("21M supply cap & halvings in FAQ \u{2192}"),
};

pub const CHART_OVERLAY_BIPS: MetricTipDef = MetricTipDef {
    body: "Vertical lines marking activation dates of major consensus upgrades (Bitcoin Improvement Proposals) such as P2SH, CSV, SegWit, and Taproot.",
    meta: Some("Marks on-chain rule activation dates, not draft publication dates"),
    href: Some("/faq#how-do-bitcoin-soft-forks-work"),
    link_label: Some("BIPs & soft forks in FAQ \u{2192}"),
};

pub const CHART_OVERLAY_CORE: MetricTipDef = MetricTipDef {
    body: "Vertical lines marking major Bitcoin Core releases. Node releases do not alter consensus rules by themselves, but relay policy defaults can shift on-chain patterns.",
    meta: Some("Examples: minimum relay fee, package relay, and OP_RETURN standardness changes"),
    href: Some("/faq#consensus-vs-policy"),
    link_label: Some("Consensus vs. policy in FAQ \u{2192}"),
};

pub const CHART_OVERLAY_EVENTS: MetricTipDef = MetricTipDef {
    body: "Dated historical events for context, including major market shocks, protocol controversies, and milestone launches like Ordinals and ETF approvals.",
    meta: None,
    href: None,
    link_label: None,
};

pub const CHART_OVERLAY_PRICE: MetricTipDef = MetricTipDef {
    body: "Historical BTC/USD spot price plotted on its own right-hand axis. Because price spans six orders of magnitude over Bitcoin's history, enabling Log on the right axis keeps early years readable.",
    meta: Some("Sampled every 4 days across full history; disabled on ranges shorter than 4 days"),
    href: None,
    link_label: None,
};

pub const CHART_OVERLAY_CHAIN_SIZE: MetricTipDef = MetricTipDef {
    body: "Cumulative size of serialized block data plotted on its own right-hand axis. Archival nodes retain the full history; pruned nodes verify every block and discard older block files.",
    meta: Some("Plotted in gigabytes from Genesis to the latest synced tip"),
    href: Some("/faq#why-run-a-node"),
    link_label: Some("Running a node in FAQ \u{2192}"),
};

pub const CHART_PQ_SPEND_DETECTOR: MetricTipDef = MetricTipDef {
    body: "Live on-chain scanner watching confirmed blocks for experimental hash-based or post-quantum script spends (Grind-PQ P2WSH, PQB, and QSB/Winternitz/Lamport hash-signature constructions).",
    meta: Some("Bitcoin has no native post-quantum opcode yet; detected spends use existing Script primitives"),
    href: Some(POST_QUANTUM_GUIDE_HREF),
    link_label: Some(POST_QUANTUM_GUIDE_LABEL),
};

/// Canonical explanation for every `KeyFacts` metric label rendered on
/// `/observatory/chart/:slug`.
pub fn chart_fact_tip(label: &str) -> Option<MetricTipDef> {
    let (body, meta) = match label {
        "average" => (
            "Arithmetic mean of every plotted point in the active window. On percentage charts each point counts equally, so a quiet day carries the same weight as a busy one.",
            Some("Recalculates automatically when you change range or zoom"),
        ),
        "peak" => (
            "Highest single plotted value in the active window, along with the block or date when it occurred.",
            None,
        ),
        "low" => (
            "Lowest single plotted value in the active window, along with the block or date when it occurred.",
            None,
        ),
        "change" => (
            "Last plotted value minus first plotted value across the active window. Relative percentage change is shown only when the starting value is large enough to be meaningful.",
            None,
        ),
        "observations" => (
            "Total number of plotted data points in the active window: one per block on short ranges (up to 5,000 blocks) or one per UTC day on longer ranges.",
            None,
        ),
        "range total" => (
            "Sum of every stacked band across every plotted point in the active window. Omitted on percentage charts and charts whose daily points are per-block averages.",
            None,
        ),
        "average total" => (
            "Mean stacked total per plotted point across the active window (per block on short ranges, per day on daily ranges). Omitted on 100%-stacked share charts.",
            None,
        ),
        "latest total" => (
            "Sum of all stacked bands at the most recent plotted point in the active window.",
            None,
        ),
        "largest band" => (
            "Stacked category contributing the largest share. \"of total\" compares across the full active window; \"of latest total\" compares at the most recent point.",
            None,
        ),
        "bands" => (
            "Number of distinct stacked series or categories plotted in this chart.",
            None,
        ),
        "largest" => (
            "Single category holding the largest share across the active window.",
            None,
        ),
        "its value" => (
            "Underlying measured total for the largest category, in this chart's unit.",
            None,
        ),
        "entries" => (
            "Total number of distinct categories or buckets represented in this chart.",
            None,
        ),
        _ => return None,
    };
    Some(MetricTipDef {
        body,
        meta,
        href: None,
        link_label: None,
    })
}

// ---------------------------------------------------------------------------
// Canonical Almanac & Archives tooltips (/observatory/almanac & /observatory/archives)
// ---------------------------------------------------------------------------

pub const ALMANAC_PAGE: MetricTipDef = MetricTipDef {
    body: "Compares any UTC calendar date across every year of Bitcoin history from January 3, 2009 to the latest tip, pairing daily chain metrics with curated historical milestones and notable transactions.",
    meta: Some("All daily windows run 00:00 to 23:59 UTC; click any block height or TX pill to inspect it"),
    href: Some("/observatory/learn/methodology"),
    link_label: Some("Data Methodology \u{2192}"),
};

pub const ALMANAC_BLOCKS: MetricTipDef = MetricTipDef {
    body: "Total Bitcoin blocks mined during this UTC calendar day (00:00 to 23:59 UTC). At the 10-minute target interval, a typical day produces about 144 blocks.",
    meta: Some("Day buckets use block header timestamps; daily counts vary naturally with Poisson discovery and hashrate shifts"),
    href: Some("/faq#blocks-and-weight"),
    link_label: Some("Blocks & weight in FAQ \u{2192}"),
};

pub const ALMANAC_TXS: MetricTipDef = MetricTipDef {
    body: "Total confirmed transactions across all blocks on this UTC day, including one coinbase reward transaction per block.",
    meta: Some("Many 2009 blocks held only their coinbase transaction"),
    href: Some("/faq#what-is-a-bitcoin-transaction"),
    link_label: Some("Bitcoin transactions in FAQ \u{2192}"),
};

pub const ALMANAC_FEES: MetricTipDef = MetricTipDef {
    body: "Total transaction fees claimed by miners across all blocks on this UTC day, in BTC. Color reflects average fees per block, from steel below 0.01 BTC to rose at 1 BTC or more.",
    meta: Some("Computed as coinbase value minus scheduled subsidy; blocks that underclaimed show fewer fees"),
    href: Some("/faq#what-are-transaction-fees"),
    link_label: Some("Transaction fees in FAQ \u{2192}"),
};

pub const ALMANAC_PRICE: MetricTipDef = MetricTipDef {
    body: "Daily UTC close BTC/USD price on this date, alongside implied market cap (scheduled supply multiplied by price).",
    meta: Some("No price before March 2010; March to mid-August 2010 uses approximate monthly figures from early trades"),
    href: None,
    link_label: None,
};

pub const ALMANAC_SUPPLY: MetricTipDef = MetricTipDef {
    body: "Scheduled cumulative BTC issued from Genesis through the final block of this UTC day.",
    meta: Some("Calculated from the consensus halving schedule; does not deduct the unspendable Genesis 50 BTC, 100 BTC overwritten by BIP-30 duplicate coinbases, or unclaimed coinbase rewards"),
    href: Some("/faq#21-million-supply-cap"),
    link_label: Some("21M supply cap in FAQ \u{2192}"),
};

pub const ALMANAC_BLOCK_FULLNESS: MetricTipDef = MetricTipDef {
    body: "Average block weight across blocks mined on this UTC day, expressed as a percentage of the 4,000,000 WU consensus cap.",
    meta: Some("Pre-SegWit blocks have no witness data, so weight is 4\u{00d7} size and a full 1 MB block reads 100%"),
    href: Some("/faq#blocks-and-weight"),
    link_label: Some("Blocks & weight in FAQ \u{2192}"),
};

pub const ALMANAC_SUBSIDY: MetricTipDef = MetricTipDef {
    body: "Scheduled new-coin block subsidy in effect at the last block of this UTC day. Starts at 50 BTC and halves every 210,000 blocks (~4 years).",
    meta: Some("Miners collect transaction fees on top of this subsidy"),
    href: Some("/faq#21-million-supply-cap"),
    link_label: Some("21M supply cap in FAQ \u{2192}"),
};

pub const ALMANAC_SEGWIT: MetricTipDef = MetricTipDef {
    body: "Percentage of non-coinbase transactions on this UTC day carrying SegWit witness data (covering both SegWit v0 and Taproot spends).",
    meta: Some("SegWit activated at block #481,824 on Aug 24, 2017"),
    href: Some("/faq#bitcoin-address-formats"),
    link_label: Some("Address formats in FAQ \u{2192}"),
};

pub const ALMANAC_TAPROOT: MetricTipDef = MetricTipDef {
    body: "Total Taproot (P2TR, bc1p...) outputs created across all blocks on this UTC day.",
    meta: Some("Taproot activated at block #709,632 on Nov 14, 2021"),
    href: Some("/faq#bitcoin-address-formats"),
    link_label: Some("Address formats in FAQ \u{2192}"),
};

pub const ALMANAC_INSCRIPTIONS: MetricTipDef = MetricTipDef {
    body: "Ordinals inscriptions detected inside Taproot script-path witness envelopes on this UTC day.",
    meta: Some("Detected by scanning witness scripts for the Ordinals envelope marker"),
    href: Some("/observatory/learn/protocols"),
    link_label: Some("Protocol Guide \u{2192}"),
};

pub const ALMANAC_RUNES: MetricTipDef = MetricTipDef {
    body: "Runes protocol OP_RETURN outputs detected across blocks on this UTC day.",
    meta: Some("Runes launched at the fourth halving (block #840,000, Apr 20, 2024)"),
    href: Some("/observatory/learn/protocols"),
    link_label: Some("Protocol Guide \u{2192}"),
};

pub const ALMANAC_COUNTERPARTY: MetricTipDef = MetricTipDef {
    body: "Counterparty protocol OP_RETURN outputs detected on this UTC day, covering both cleartext and ARC4-obfuscated payloads.",
    meta: Some("Counts detected OP_RETURN outputs rather than bare-multisig Counterparty transactions"),
    href: Some("/observatory/learn/protocols"),
    link_label: Some("Protocol Guide \u{2192}"),
};

pub const ALMANAC_STAMPS: MetricTipDef = MetricTipDef {
    body: "Bitcoin Stamps bare-multisig transactions detected on this UTC day (from block #779,652 onward).",
    meta: Some("Counts bare-multisig Stamps whose outputs stay in the UTXO set; does not count later P2WSH encodings"),
    href: Some("/observatory/learn/protocols"),
    link_label: Some("Protocol Guide \u{2192}"),
};

pub const ALMANAC_NOTABLE_TXS: MetricTipDef = MetricTipDef {
    body: "Up to three transactions from the 10 Lookout categories confirmed in this day's blocks. PQ scripts and Tapscript VM spends rank first, followed by dormant coins, non-standard, fee outliers, and the remaining categories by USD value.",
    meta: Some("Click any transaction pill to inspect its full anatomy"),
    href: Some("/observatory/learn/methodology"),
    link_label: Some("Data Methodology \u{2192}"),
};

pub const ARCHIVES_PAGE: MetricTipDef = MetricTipDef {
    body: "Curated historical catalog of landmark Bitcoin blocks, transactions, protocol upgrades, on-chain records, and security incidents from Genesis to the present.",
    meta: Some("Click any Block # or TX pill to open the block or transaction inspector, or any date to open that day in the Almanac"),
    href: Some("/observatory/learn/methodology"),
    link_label: Some("Data Methodology \u{2192}"),
};

/// Canonical tooltip explaining each category filter pill in The Archives.
pub fn archives_filter_tip(slug: &str) -> MetricTipDef {
    match slug {
        "highlights" => MetricTipDef {
            body: "Curated subset of key turning points in Bitcoin history across all five Archive categories.",
            meta: Some("Switch to All to browse every cataloged archive entry"),
            href: None,
            link_label: None,
        },
        "all" => MetricTipDef {
            body: "Every cataloged entry in The Archives across all five categories, sortable oldest first or newest first.",
            meta: None,
            href: None,
            link_label: None,
        },
        "milestones" => MetricTipDef {
            body: "Key historical moments in Bitcoin: Genesis, the first transaction, Pizza Day, halvings, price and supply milestones, and adoption landmarks.",
            meta: None,
            href: None,
            link_label: None,
        },
        "records" => MetricTipDef {
            body: "On-chain extremes and records: largest blocks and transactions, highest fees, and peak output, inscription, and Taproot-output counts.",
            meta: None,
            href: None,
            link_label: None,
        },
        "attacks" => MetricTipDef {
            body: "Historical exploits, consensus bugs, exchange collapses, and security incidents across Bitcoin's history.",
            meta: None,
            href: None,
            link_label: None,
        },
        "protocol" => MetricTipDef {
            body: "Consensus soft forks, major BIP activations, client releases, metaprotocol launches (Ordinals, Runes), and fork or split events such as SegWit2x and BCH.",
            meta: None,
            href: Some("/faq#how-do-bitcoin-soft-forks-work"),
            link_label: Some("BIPs & soft forks in FAQ \u{2192}"),
        },
        "oddities" => MetricTipDef {
            body: "Consensus quirks, fee blunders, duplicate TXIDs, unspendable coins, and other rare on-chain artifacts.",
            meta: None,
            href: None,
            link_label: None,
        },
        _ => ARCHIVES_PAGE,
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    const ALL_STATIC_TIPS: &[(&str, MetricTipDef)] = &[
        ("LIVE_NODE_READINGS", LIVE_NODE_READINGS),
        ("BLOCK_HEIGHT", BLOCK_HEIGHT),
        ("NEXT_BLOCK_FEE", NEXT_BLOCK_FEE),
        ("MEMPOOL_QUEUE", MEMPOOL_QUEUE),
        ("BITCOIN_PRICE", BITCOIN_PRICE),
        ("CONFIRMED_BLOCKS_STRIP", CONFIRMED_BLOCKS_STRIP),
        ("NETWORK_HASHRATE", NETWORK_HASHRATE),
        ("AVG_BLOCK_TIME", AVG_BLOCK_TIME),
        ("CIRCULATING_SUPPLY", CIRCULATING_SUPPLY),
        ("CHAIN_SIZE", CHAIN_SIZE),
        ("KEY_EXPOSED_UTXO_STOCK", KEY_EXPOSED_UTXO_STOCK),
        ("TXS_CONFIRMED_24H", TXS_CONFIRMED_24H),
        ("TOTAL_MINER_FEES_24H", TOTAL_MINER_FEES_24H),
        ("LEADING_MINING_POOL_24H", LEADING_MINING_POOL_24H),
        ("SEGWIT_RBF_SHARE_24H", SEGWIT_RBF_SHARE_24H),
        ("EMBEDDED_DATA_24H", EMBEDDED_DATA_24H),
        ("NEXT_DIFFICULTY_ADJUSTMENT", NEXT_DIFFICULTY_ADJUSTMENT),
        ("NEXT_HALVING", NEXT_HALVING),
        ("RECENT_NOTABLE_ACTIVITY", RECENT_NOTABLE_ACTIVITY),
        ("HEARTBEAT_PAGE", HEARTBEAT_PAGE),
        ("HB_LAST_BLOCK_WAIT", HB_LAST_BLOCK_WAIT),
        ("HB_MEMPOOL_SUMMARY", HB_MEMPOOL_SUMMARY),
        ("HB_ARRIVAL_RATE", HB_ARRIVAL_RATE),
        ("HB_MEMPOOL_XRAY", HB_MEMPOOL_XRAY),
        ("HB_HEART_RATE", HB_HEART_RATE),
        ("HB_BLOOD_PRESSURE", HB_BLOOD_PRESSURE),
        ("HB_TEMPERATURE", HB_TEMPERATURE),
        ("HB_IMMUNE_SYSTEM", HB_IMMUNE_SYSTEM),
        ("HB_RHYTHM_STRIP", HB_RHYTHM_STRIP),
        ("HB_NETWORK_PULSE", HB_NETWORK_PULSE),
        ("HB_PULSE_DEPTH", HB_PULSE_DEPTH),
        ("HB_PULSE_CADENCE", HB_PULSE_CADENCE),
        ("HB_PULSE_NEXT_FEE", HB_PULSE_NEXT_FEE),
        ("HB_WAIT_INTERVAL", HB_WAIT_INTERVAL),
        ("HB_TX_QUEUE", HB_TX_QUEUE),
        ("HB_TX_FEE_PAID", HB_TX_FEE_PAID),
        ("HB_TX_OUTPUT_VALUE", HB_TX_OUTPUT_VALUE),
        ("HB_TX_SIZE_WEIGHT", HB_TX_SIZE_WEIGHT),
        ("HB_TX_INPUTS_OUTPUTS", HB_TX_INPUTS_OUTPUTS),
        ("HB_TX_PACKAGE", HB_TX_PACKAGE),
        ("LB_ABOUT_DATES", LB_ABOUT_DATES),
        ("LB_NOTABLE_RECORDS", LB_NOTABLE_RECORDS),
        ("LB_BLOCKS", LB_BLOCKS),
        ("LB_TRANSACTIONS", LB_TRANSACTIONS),
        ("LB_TOTAL_FEES", LB_TOTAL_FEES),
        ("LB_AVG_FEE_RATE", LB_AVG_FEE_RATE),
        ("LB_OUTPUT_VOLUME", LB_OUTPUT_VOLUME),
        ("LB_BTC_PRICE", LB_BTC_PRICE),
        ("LB_AVG_BLOCK_SIZE", LB_AVG_BLOCK_SIZE),
        ("LB_WEIGHT_UTIL", LB_WEIGHT_UTIL),
        ("LB_CHAIN_GROWTH", LB_CHAIN_GROWTH),
        ("LB_AVG_FEES_PER_BLOCK", LB_AVG_FEES_PER_BLOCK),
        ("LB_SEGWIT_TXS", LB_SEGWIT_TXS),
        ("LB_TAPROOT_OUTPUTS", LB_TAPROOT_OUTPUTS),
        ("LB_WITNESS_DATA", LB_WITNESS_DATA),
        ("LB_RBF_USAGE", LB_RBF_USAGE),
        ("LB_TOTAL_INPUTS", LB_TOTAL_INPUTS),
        ("LB_TOTAL_OUTPUTS", LB_TOTAL_OUTPUTS),
        ("LB_NET_UTXO_CHANGE", LB_NET_UTXO_CHANGE),
        ("LB_TIMELOCKS_CSV", LB_TIMELOCKS_CSV),
        ("LB_SAME_TX_REUSE", LB_SAME_TX_REUSE),
        ("LB_COINJOIN_VOLUME", LB_COINJOIN_VOLUME),
        ("LB_UNCOMPRESSED_PUBKEYS", LB_UNCOMPRESSED_PUBKEYS),
        ("LB_P2A_SPENDS", LB_P2A_SPENDS),
        ("LB_TOTAL_EMBEDDED_DATA", LB_TOTAL_EMBEDDED_DATA),
        ("LB_INSCRIPTIONS", LB_INSCRIPTIONS),
        ("LB_BRC20", LB_BRC20),
        ("LB_RUNES", LB_RUNES),
        ("LB_OP_RETURN_OUTPUTS", LB_OP_RETURN_OUTPUTS),
        ("LB_OMNI", LB_OMNI),
        ("LB_COUNTERPARTY", LB_COUNTERPARTY),
        ("LB_STAMPS", LB_STAMPS),
        ("LB_TOP_POOL", LB_TOP_POOL),
        ("LB_UNIQUE_POOLS", LB_UNIQUE_POOLS),
        ("LB_MERGED_MINING", LB_MERGED_MINING),
        ("LB_BOUNDARY_PRICES", LB_BOUNDARY_PRICES),
        ("LB_REC_EMPTY_BLOCKS", LB_REC_EMPTY_BLOCKS),
        ("LB_REC_OLDEST_DORMANT", LB_REC_OLDEST_DORMANT),
        ("PKG_INSPECTOR_TITLE", PKG_INSPECTOR_TITLE),
        ("PKG_ANCESTORS", PKG_ANCESTORS),
        ("PKG_DESCENDANTS", PKG_DESCENDANTS),
        ("LOOKOUT_PAGE", LOOKOUT_PAGE),
        ("LOOKOUT_STATUS_CONFIRMED", LOOKOUT_STATUS_CONFIRMED),
        ("LOOKOUT_STATUS_MEMPOOL", LOOKOUT_STATUS_MEMPOOL),
        ("LOOKOUT_DETECTED", LOOKOUT_DETECTED),
        ("LOOKOUT_COMBINED_VALUE", LOOKOUT_COMBINED_VALUE),
        ("LOOKOUT_LARGEST", LOOKOUT_LARGEST),
        ("LOOKOUT_TOP_CATEGORY", LOOKOUT_TOP_CATEGORY),
        ("LOOKOUT_LEADERBOARD", LOOKOUT_LEADERBOARD),
        ("LOOKOUT_COL_VALUE", LOOKOUT_COL_VALUE),
        ("LOOKOUT_COL_IO", LOOKOUT_COL_IO),
        ("LOOKOUT_COL_FEE", LOOKOUT_COL_FEE),
        ("LOOKOUT_UNIQUE_TEMPLATES", LOOKOUT_UNIQUE_TEMPLATES),
        ("LOOKOUT_TEMPLATE_HASH", LOOKOUT_TEMPLATE_HASH),
        ("LOOKOUT_OPCODE_SKELETON", LOOKOUT_OPCODE_SKELETON),
        ("HORIZON_PAGE", HORIZON_PAGE),
        ("HORIZON_PQ_SPOTLIGHT", HORIZON_PQ_SPOTLIGHT),
        ("HORIZON_LIVE_TELEMETRY", HORIZON_LIVE_TELEMETRY),
        ("HORIZON_BIP9_SCANNER", HORIZON_BIP9_SCANNER),
        ("HORIZON_ACTIVE_BITS_BADGE", HORIZON_ACTIVE_BITS_BADGE),
        ("HORIZON_BIP54_TRACKER", HORIZON_BIP54_TRACKER),
        ("HORIZON_BIP54_COMPAT", HORIZON_BIP54_COMPAT),
        ("HORIZON_RETARGET_PERIOD", HORIZON_RETARGET_PERIOD),
        ("HORIZON_THRESHOLD", HORIZON_THRESHOLD),
        ("HORIZON_POOL_COMPAT", HORIZON_POOL_COMPAT),
        ("HORIZON_BLOCK_GRID", HORIZON_BLOCK_GRID),
        ("HORIZON_PERIOD_HISTORY", HORIZON_PERIOD_HISTORY),
        ("HORIZON_ACTIVATION_HISTORY", HORIZON_ACTIVATION_HISTORY),
        ("CHARTS_NETWORK_PAGE", CHARTS_NETWORK_PAGE),
        ("CHARTS_FEES_PAGE", CHARTS_FEES_PAGE),
        ("CHARTS_MINING_PAGE", CHARTS_MINING_PAGE),
        ("CHARTS_EMBEDDED_PAGE", CHARTS_EMBEDDED_PAGE),
        ("CHARTS_POST_QUANTUM_PAGE", CHARTS_POST_QUANTUM_PAGE),
        ("CHARTS_SEC_BLOCKS", CHARTS_SEC_BLOCKS),
        ("CHARTS_SEC_ADOPTION", CHARTS_SEC_ADOPTION),
        ("CHARTS_SEC_TRANSACTIONS", CHARTS_SEC_TRANSACTIONS),
        ("CHARTS_SEC_DIFFICULTY", CHARTS_SEC_DIFFICULTY),
        ("CHARTS_SEC_MINING_POOLS", CHARTS_SEC_MINING_POOLS),
        ("CHARTS_SEC_EMBEDDED_OVERVIEW", CHARTS_SEC_EMBEDDED_OVERVIEW),
        ("CHARTS_SEC_OP_RETURN", CHARTS_SEC_OP_RETURN),
        ("CHARTS_SEC_ORDINALS_WITNESS", CHARTS_SEC_ORDINALS_WITNESS),
        ("CHARTS_SEC_MINER_SIGNALS", CHARTS_SEC_MINER_SIGNALS),
        ("CHART_LOG_SCALE", CHART_LOG_SCALE),
        ("CHART_RESOLUTION", CHART_RESOLUTION),
        ("CHART_MOVING_AVERAGE", CHART_MOVING_AVERAGE),
        ("CHART_FEE_WEIGHTING", CHART_FEE_WEIGHTING),
        ("CHART_DISTRIBUTION_MODE", CHART_DISTRIBUTION_MODE),
        ("CHART_FEE_UNIT", CHART_FEE_UNIT),
        ("CHART_PERCENTILE", CHART_PERCENTILE),
        ("CHART_KEY_FACTS", CHART_KEY_FACTS),
        ("CHART_OVERLAYS_SECTION", CHART_OVERLAYS_SECTION),
        ("CHART_RELATED_SECTION", CHART_RELATED_SECTION),
        ("CHART_COMPARE", CHART_COMPARE),
        ("CHART_METHOD_COLUMN", CHART_METHOD_COLUMN),
        ("CHART_OVERLAY_HALVINGS", CHART_OVERLAY_HALVINGS),
        ("CHART_OVERLAY_BIPS", CHART_OVERLAY_BIPS),
        ("CHART_OVERLAY_CORE", CHART_OVERLAY_CORE),
        ("CHART_OVERLAY_EVENTS", CHART_OVERLAY_EVENTS),
        ("CHART_OVERLAY_PRICE", CHART_OVERLAY_PRICE),
        ("CHART_OVERLAY_CHAIN_SIZE", CHART_OVERLAY_CHAIN_SIZE),
        ("CHART_PQ_SPEND_DETECTOR", CHART_PQ_SPEND_DETECTOR),
        ("ALMANAC_PAGE", ALMANAC_PAGE),
        ("ALMANAC_BLOCKS", ALMANAC_BLOCKS),
        ("ALMANAC_TXS", ALMANAC_TXS),
        ("ALMANAC_FEES", ALMANAC_FEES),
        ("ALMANAC_PRICE", ALMANAC_PRICE),
        ("ALMANAC_SUPPLY", ALMANAC_SUPPLY),
        ("ALMANAC_BLOCK_FULLNESS", ALMANAC_BLOCK_FULLNESS),
        ("ALMANAC_SUBSIDY", ALMANAC_SUBSIDY),
        ("ALMANAC_SEGWIT", ALMANAC_SEGWIT),
        ("ALMANAC_TAPROOT", ALMANAC_TAPROOT),
        ("ALMANAC_INSCRIPTIONS", ALMANAC_INSCRIPTIONS),
        ("ALMANAC_RUNES", ALMANAC_RUNES),
        ("ALMANAC_COUNTERPARTY", ALMANAC_COUNTERPARTY),
        ("ALMANAC_STAMPS", ALMANAC_STAMPS),
        ("ALMANAC_NOTABLE_TXS", ALMANAC_NOTABLE_TXS),
        ("ARCHIVES_PAGE", ARCHIVES_PAGE),
        ("HORIZON_LOCKIN_PACE", HORIZON_LOCKIN_PACE),
        ("HORIZON_ACTIVATION_HEIGHT", HORIZON_ACTIVATION_HEIGHT),
        ("HORIZON_SIGNALED_BLOCKS", HORIZON_SIGNALED_BLOCKS),
        ("HORIZON_PROPOSALS_SECTION", HORIZON_PROPOSALS_SECTION),
    ];

    const NONSTANDARD_CODES: &[&str] = &[
        "taproot_annex",
        "unknown_tapleaf",
        "op_success",
        "unknown_witness_v",
        "nonstandard_script",
        "bare_multisig_gt3",
        "oversized_weight",
        "p2wsh_policy",
        "invalid_version",
        "undersized_tx",
        "scriptsig_policy",
        "zero_fee_solo",
    ];

    const PQ_FAMILIES: &[&str] = &[
        "grind_pq_p2wsh",
        "pqb_v1",
        "hash_sig_pq",
        "tapscript_hash_ladder",
    ];

    const HORIZON_CURVE_IDS: &[&str] = &[
        "bip34", "bip66", "bip65", "csv", "segwit", "segwit2x", "taproot",
        "bip110",
    ];

    const LOGBOOK_RECORD_LABELS: &[&str] = &[
        "Largest Block",
        "Most Transactions",
        "Highest Fee Block",
        "Peak Median Fee Rate",
        "Largest Transaction",
        "Most Outputs",
        "Highest Value Block",
        "Highest Fee Rate (P90)",
        "Most Inputs",
        "Most RBF",
        "Most Taproot Outputs",
        "Most OP_RETURNs",
        "Most Inscriptions",
        "Most Runes",
        "Highest Unclaimed Reward",
        "Most Sub-1 sat/vB Txs",
        "Most Zero-Fee Txs",
        "Highest CoinJoin Block",
        "Most Dust Outputs",
    ];

    const NOTABLE_SLUGS: &[&str] = &[
        "quantum_safe",
        "tapscript_vm",
        "dormant_coin",
        "non_standard",
        "whale",
        "op_return_msg",
        "fee_outlier",
        "large_inscription",
        "fan_out",
        "consolidation",
    ];

    const KNOWN_LEARN_ROUTES: &[&str] = &[
        "/observatory/learn/methodology",
        "/observatory/learn/post-quantum",
        "/observatory/learn/protocols",
    ];

    pub(crate) fn collect_general_faq_anchors(
    ) -> std::collections::HashSet<String> {
        let mut anchors = std::collections::HashSet::new();
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("src/faqs/general");
        let entries = std::fs::read_dir(&dir)
            .expect("src/faqs/general directory must exist");
        for entry in entries {
            let path = entry.unwrap().path();
            if path.extension().and_then(|e| e.to_str()) != Some("md") {
                continue;
            }
            let content = std::fs::read_to_string(&path).unwrap();
            if let Some(first_line) = content.lines().next() {
                if let Some((_, rest)) = first_line.rsplit_once("](") {
                    if let Some(anchor) = rest.split(')').next() {
                        if anchor.starts_with('#') {
                            anchors.insert(anchor.to_string());
                        }
                    }
                }
            }
        }
        anchors
    }

    pub(crate) fn assert_valid_deep_link(
        name: &str,
        href: &str,
        faq_anchors: &std::collections::HashSet<String>,
    ) {
        assert!(
            href.starts_with('/') && !href.starts_with("//"),
            "{name} href must be a safe relative path: {href}"
        );
        if let Some(anchor) = href.strip_prefix("/faq") {
            assert!(
                faq_anchors.contains(anchor),
                "{name} links to missing FAQ anchor {href}"
            );
        } else {
            assert!(
                KNOWN_LEARN_ROUTES.contains(&href),
                "{name} links to unknown route {href}"
            );
        }
    }

    #[test]
    fn every_metric_tip_is_non_empty_and_deep_links_resolve() {
        let faq_anchors = collect_general_faq_anchors();
        assert!(
            faq_anchors.contains("#blocks-and-weight"),
            "expected new #blocks-and-weight FAQ anchor to exist"
        );
        assert!(
            faq_anchors.contains("#what-is-multisig"),
            "expected new #what-is-multisig FAQ anchor to exist"
        );
        assert!(
            faq_anchors.contains("#what-is-coinjoin"),
            "expected new #what-is-coinjoin FAQ anchor to exist"
        );
        assert!(
            faq_anchors.contains("#package-relay-truc-p2a"),
            "expected new #package-relay-truc-p2a FAQ anchor to exist"
        );
        assert!(
            faq_anchors.contains("#what-are-timelocks"),
            "expected new #what-are-timelocks FAQ anchor to exist"
        );
        assert!(
            faq_anchors.contains("#consensus-vs-policy"),
            "expected new #consensus-vs-policy FAQ anchor to exist"
        );
        assert!(
            faq_anchors.contains("#how-do-bitcoin-soft-forks-work"),
            "expected new #how-do-bitcoin-soft-forks-work FAQ anchor to exist"
        );

        let mut all: Vec<(&str, MetricTipDef)> = ALL_STATIC_TIPS.to_vec();
        all.push(("lookout_filter:all", lookout_filter_tip("all")));
        let fallback_notable = notable_kind_tip("__unknown__");
        let fallback_filter = lookout_filter_tip("__unknown__");
        for &slug in NOTABLE_SLUGS {
            let kt = notable_kind_tip(slug);
            assert_ne!(
                kt, fallback_notable,
                "notable_kind_tip({slug}) hit fallback"
            );
            let ft = lookout_filter_tip(slug);
            assert_ne!(
                ft, fallback_filter,
                "lookout_filter_tip({slug}) hit fallback"
            );
            all.push((slug, kt));
            all.push((slug, ft));
        }
        let fallback_ns = nonstandard_reason_tip("__unknown__");
        for &code in NONSTANDARD_CODES {
            let tip = nonstandard_reason_tip(code);
            assert_ne!(
                tip, fallback_ns,
                "nonstandard_reason_tip({code}) hit fallback"
            );
            all.push((code, tip));
        }
        let fallback_pq = pq_family_tip("__unknown__");
        for &fam in PQ_FAMILIES {
            let tip = pq_family_tip(fam);
            assert_ne!(tip, fallback_pq, "pq_family_tip({fam}) hit fallback");
            all.push((fam, tip));
        }
        let fallback_mech = horizon_mechanism_tip("__unknown__");
        for &cid in HORIZON_CURVE_IDS {
            let tip = horizon_mechanism_tip(cid);
            assert_ne!(
                tip, fallback_mech,
                "horizon_mechanism_tip({cid}) hit fallback"
            );
            all.push((cid, tip));
        }
        let fallback_status = horizon_bip_status_tip("__unknown__");
        for p in crate::stats::horizon_data::PROPOSALS {
            let tip = horizon_bip_status_tip(p.status);
            assert_ne!(
                tip, fallback_status,
                "horizon_bip_status_tip({}) hit fallback for {}",
                p.status, p.slug
            );
            all.push((p.slug, tip));
        }
        let fallback_record = logbook_record_tip("__unknown__");
        for &label in LOGBOOK_RECORD_LABELS {
            let tip = logbook_record_tip(label);
            assert_ne!(
                tip, fallback_record,
                "logbook_record_tip({label}) hit fallback"
            );
            all.push((label, tip));
        }
        assert_valid_deep_link(
            "HORIZON_BIP9_BIT_HREF",
            HORIZON_BIP9_BIT_HREF,
            &faq_anchors,
        );
        const CHART_FACT_LABELS: &[&str] = &[
            "average",
            "peak",
            "low",
            "change",
            "observations",
            "range total",
            "average total",
            "latest total",
            "largest band",
            "bands",
            "largest",
            "its value",
            "entries",
        ];
        for &label in CHART_FACT_LABELS {
            let tip = chart_fact_tip(label).unwrap_or_else(|| {
                panic!("chart_fact_tip({label}) returned None")
            });
            all.push((label, tip));
        }
        assert!(
            chart_fact_tip("__unknown__").is_none(),
            "chart_fact_tip must return None for unknown labels"
        );
        const ARCHIVES_FILTER_SLUGS: &[&str] = &[
            "highlights",
            "all",
            "milestones",
            "records",
            "attacks",
            "protocol",
            "oddities",
        ];
        let fallback_archives = archives_filter_tip("__unknown__");
        for &slug in ARCHIVES_FILTER_SLUGS {
            let tip = archives_filter_tip(slug);
            assert_ne!(
                tip, fallback_archives,
                "archives_filter_tip({slug}) hit fallback"
            );
            all.push((slug, tip));
        }

        for (name, tip) in all {
            assert!(
                !tip.body.trim().is_empty(),
                "MetricTipDef {name} has empty body"
            );
            assert_eq!(
                tip.href.is_some(),
                tip.link_label.is_some(),
                "MetricTipDef {name} must set href and link_label together"
            );
            if let Some(href) = tip.href {
                assert_valid_deep_link(name, href, &faq_anchors);
            }
        }
    }
}
