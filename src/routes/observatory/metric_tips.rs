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
    label: &'static str,
) -> impl IntoView {
    let tip_str = tip.tip_text();
    let href = tip.href.unwrap_or("");
    let link_label = tip.link_label.unwrap_or("");
    let aria = format!("About {label}");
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
    label: &'static str,
    #[prop(optional)] href: Option<&'static str>,
    #[prop(optional)] link_label: Option<&'static str>,
) -> impl IntoView {
    let href_str = href.unwrap_or("");
    let link_str = link_label.unwrap_or("");
    let aria = format!("About {label}");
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
            body: "Valid under Bitcoin consensus rules, but falls outside Bitcoin Core's default IsStandard() mempool relay policy (often mined directly by a pool).",
            meta: Some("Click row to inspect the exact policy rule triggered"),
            href: Some("/observatory/learn/methodology"),
            link_label: Some("Lookout methodology \u{2192}"),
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

        let mut all: Vec<(&str, MetricTipDef)> = ALL_STATIC_TIPS.to_vec();
        for &slug in NOTABLE_SLUGS {
            all.push((slug, notable_kind_tip(slug)));
        }
        for &label in LOGBOOK_RECORD_LABELS {
            all.push((label, logbook_record_tip(label)));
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
