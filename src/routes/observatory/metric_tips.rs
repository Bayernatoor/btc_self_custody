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
            class="pointer-events-auto relative z-10 inline-flex items-center justify-center w-3.5 h-3.5 rounded-full border border-white/15 bg-white/[0.04] text-[9.5px] font-semibold leading-none text-white/45 hover:text-[#f7931a] hover:border-[#f7931a]/55 hover:bg-[#f7931a]/10 focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-[#f7931a]/70 transition-colors cursor-help shrink-0 select-none after:content-[''] after:absolute after:-inset-2"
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
            class="pointer-events-auto relative z-10 inline-flex items-center justify-center w-3.5 h-3.5 rounded-full border border-white/15 bg-white/[0.04] text-[9.5px] font-semibold leading-none text-white/45 hover:text-[#f7931a] hover:border-[#f7931a]/55 hover:bg-[#f7931a]/10 focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-[#f7931a]/70 transition-colors cursor-help shrink-0 select-none after:content-[''] after:absolute after:-inset-2"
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

        let mut all: Vec<(&str, MetricTipDef)> = ALL_STATIC_TIPS.to_vec();
        for &slug in NOTABLE_SLUGS {
            all.push((slug, notable_kind_tip(slug)));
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
