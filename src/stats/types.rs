//! Shared types for the stats module.
//!
//! These types compile for both SSR (server-side rendering) and WASM targets,
//! enabling Leptos server functions and frontend components to share the same
//! data structures without duplication. All types derive Serialize/Deserialize
//! for JSON transport between server and client.

use serde::{Deserialize, Serialize};

/// High-level summary of what the database contains.
/// Used by the frontend to determine available block range and freshness.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct StatsSummary {
    /// Number of blocks stored in the database.
    pub block_count: u64,
    /// Lowest block height in the database (may not be 0 during backfill).
    pub min_height: u64,
    /// Highest block height in the database (chain tip).
    pub max_height: u64,
    /// Unix timestamp of the most recent block.
    pub latest_timestamp: u64,
}

/// Per-block summary row returned by range queries. Contains all metrics
/// extracted during ingestion for chart rendering and table display.
/// `Default` for the same reason `DailyAggregate` has it: the chart
/// conformance tests build every registered chart from synthetic rows, and
/// naming 35 fields at each of them would make the test unreadable enough
/// that nobody would extend it.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct BlockSummary {
    /// Block height (0 = genesis).
    pub height: u64,
    /// Block hash as hex string.
    pub hash: String,
    /// Block timestamp in unix seconds.
    pub timestamp: u64,
    /// Number of transactions including coinbase.
    pub tx_count: u64,
    /// Block size in bytes.
    pub size: u64,
    /// Block weight in weight units (max 4,000,000 WU).
    pub weight: u64,
    /// Mining difficulty target.
    pub difficulty: f64,
    /// Total transaction fees in satoshis (coinbase output minus subsidy).
    pub total_fees: u64,
    /// Median transaction fee in satoshis.
    pub median_fee: u64,
    /// Median fee rate in sat/vB.
    pub median_fee_rate: f64,
    /// Number of transactions with at least one SegWit input.
    pub segwit_spend_count: u64,
    /// Number of P2TR (taproot) outputs created in this block.
    /// **Misnamed and deprecated.** Counts created P2TR *outputs*, not inputs
    /// spending them, and is byte-identical to `p2tr_count` in all 967,187
    /// stored rows. Read `p2tr_count` instead.
    ///
    /// Retained rather than removed because it is a serialized field on a type
    /// that crosses the server-function boundary, and because dropping a
    /// column is never the move here. Nothing reads it as of 2026-09-15.
    pub taproot_spend_count: u64,
    /// Number of P2PK (pay-to-pubkey) outputs.
    pub p2pk_count: u64,
    /// Number of P2PKH (pay-to-pubkey-hash) outputs.
    pub p2pkh_count: u64,
    /// Number of P2SH (pay-to-script-hash) outputs.
    pub p2sh_count: u64,
    /// Number of P2WPKH (native SegWit v0 keyhash) outputs.
    pub p2wpkh_count: u64,
    /// Number of P2WSH (native SegWit v0 scripthash) outputs.
    pub p2wsh_count: u64,
    /// Number of P2TR (taproot v1) outputs.
    pub p2tr_count: u64,
    /// Number of bare multisig outputs.
    pub multisig_count: u64,
    /// Number of outputs with unrecognized script types.
    pub unknown_script_count: u64,
    /// Total number of transaction inputs (excluding coinbase).
    pub input_count: u64,
    /// Total number of transaction outputs (excluding coinbase).
    pub output_count: u64,
    /// Number of transactions signaling RBF (nSequence < 0xFFFFFFFE, excluding CSV).
    pub rbf_count: u64,
    /// Total witness data size in bytes (including varint overhead).
    pub witness_bytes: u64,
    /// Number of Ordinals inscriptions detected in witness data.
    pub inscription_count: u64,
    /// Total inscription content size in bytes (excluding envelope overhead).
    pub inscription_bytes: u64,
    /// Full witness item bytes for inscriptions (includes envelope opcodes + payload).
    pub inscription_envelope_bytes: u64,
    /// Number of BRC-20 token operations (subset of inscriptions).
    pub brc20_count: u64,
    /// Total OP_RETURN outputs (excludes SegWit commitments).
    pub op_return_count: u64,
    /// Total OP_RETURN data size in bytes.
    pub op_return_bytes: u64,
    /// Number of Runes protocol OP_RETURN outputs (post-block 840,000 only).
    pub runes_count: u64,
    /// Total Runes OP_RETURN data size in bytes.
    pub runes_bytes: u64,
    /// Number of Omni Layer OP_RETURN outputs.
    pub omni_count: u64,
    /// Total Omni Layer OP_RETURN data size in bytes.
    pub omni_bytes: u64,
    /// Number of Counterparty OP_RETURN outputs.
    pub counterparty_count: u64,
    /// Total Counterparty OP_RETURN data size in bytes.
    pub counterparty_bytes: u64,
    /// Number of generic data carrier OP_RETURN outputs.
    pub data_carrier_count: u64,
    /// Total generic data carrier OP_RETURN size in bytes.
    pub data_carrier_bytes: u64,
    /// Number of taproot key-path spends (single 64-65 byte Schnorr signature).
    pub taproot_keypath_count: u64,
    /// Number of taproot script-path spends (control block present).
    pub taproot_scriptpath_count: u64,
    /// Total value of non-coinbase outputs in satoshis.
    pub total_output_value: u64,
    /// Total value of non-coinbase inputs in satoshis (from prevout).
    pub total_input_value: u64,
    /// 10th percentile fee rate in sat/vB.
    pub fee_rate_p10: f64,
    /// 90th percentile fee rate in sat/vB.
    pub fee_rate_p90: f64,
    /// Count of Bitcoin Stamps / SRC-20 transactions detected via RC4-decrypted
    /// bare-multisig outputs (`"stamp:"` prefix after 2-byte length header).
    pub stamps_count: u64,
    /// Size of the largest transaction in bytes.
    pub largest_tx_size: u64,
    // --- Backfill v10 fields (0 for historical blocks until backfill completes) ---
    /// Largest individual transaction fee in satoshis.
    pub max_tx_fee: u64,
    /// Total fees from inscription transactions in satoshis.
    pub inscription_fees: u64,
    /// Total fees from Runes transactions in satoshis.
    pub runes_fees: u64,
    /// Number of transactions with only legacy inputs.
    pub legacy_tx_count: u64,
    /// Number of transactions with any SegWit v0 input (no Taproot).
    pub segwit_tx_count: u64,
    /// Number of transactions with any Taproot input.
    pub taproot_tx_count: u64,
    /// Decoded ASCII text from the coinbase transaction.
    pub coinbase_text: String,
    /// 25th percentile fee rate in sat/vB.
    pub fee_rate_p25: f64,
    /// 75th percentile fee rate in sat/vB.
    pub fee_rate_p75: f64,
    /// Outputs created by the coinbase transaction, OP_RETURN included.
    /// Pay-to-anchor outputs. A subset of `unknown_script_count` until the
    /// 2026-10 promotion; a sibling of it afterwards.
    pub p2a_count: u64,
    pub coinbase_output_count: u64,
    /// Coinbase OP_RETURN outputs, BIP-141 commitment included.
    pub unspendable_output_count: u64,
    /// Satoshis created in outputs that publish a public key.
    ///
    /// **Coinbase outputs are included**, which matters more here than
    /// anywhere else: nearly every pre-2012 reward paid a raw public key, and
    /// those are the coins this measures. The matching denominator must
    /// therefore also include the coinbase, which `total_output_value` does
    /// not: it is non-coinbase only. Use
    /// `total_output_value + total_fees + block_subsidy(height)`.
    ///
    /// Measured 2026-11-11: dividing by `total_output_value` alone puts
    /// 95,044 blocks above 100%, all of them early.
    pub p2pk_value: u64,
    pub p2tr_value: u64,
    pub multisig_value: u64,
    /// Estimated BRC-20 payload bytes.
    ///
    /// The same expression as `inscription_bytes`, and a strict subset of it:
    /// the BRC-20 marker test is nested inside the inscription test, over the
    /// same witness item. So `inscription_bytes - brc20_bytes` is
    /// non-negative structurally rather than by observation. Do not subtract
    /// it from `inscription_envelope_bytes`, which is whole-item bytes and a
    /// different level.
    pub brc20_bytes: u64,
    /// Identified mining pool or solo miner name (empty when unknown/unpopulated).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub miner: String,
    // --- Sweep 16 fields ---
    /// Exact byte span of BRC-20 inscription envelopes (`OP_FALSE .. OP_ENDIF`).
    #[serde(default)]
    pub brc20_envelope_bytes: u64,
    /// Total fees (sats) from transactions containing BOTH inscriptions and Runes.
    #[serde(default)]
    pub protocol_overlap_fees: u64,
    /// Weight-weighted fee rate percentiles (sat/vB), matching Core `getblockstats`
    /// weighting with full floating-point precision.
    #[serde(default)]
    pub weighted_fee_rate_p10: f64,
    #[serde(default)]
    pub weighted_fee_rate_p25: f64,
    #[serde(default)]
    pub weighted_median_fee_rate: f64,
    #[serde(default)]
    pub weighted_fee_rate_p75: f64,
    #[serde(default)]
    pub weighted_fee_rate_p90: f64,
}

/// Full block detail for the single-block detail page. Includes coinbase
/// metadata (miner, locktime, sequence) not present in the summary view.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BlockDetail {
    pub height: u64,
    pub hash: String,
    /// Block timestamp in unix seconds.
    pub timestamp: u64,
    pub tx_count: u64,
    /// Block size in bytes.
    pub size: u64,
    /// Block weight in weight units.
    pub weight: u64,
    pub difficulty: f64,
    pub op_return_count: u64,
    /// Total OP_RETURN data size in bytes.
    pub op_return_bytes: u64,
    pub runes_count: u64,
    pub runes_bytes: u64,
    pub data_carrier_count: u64,
    pub data_carrier_bytes: u64,
    pub inscription_count: u64,
    /// Total inscription content size in bytes (payload only).
    pub inscription_bytes: u64,
    /// Full witness item bytes for inscriptions (envelope + payload).
    pub inscription_envelope_bytes: u64,
    /// Block version field (used for BIP9 soft fork signaling).
    pub version: u32,
    /// Total fees in satoshis.
    pub total_fees: u64,
    /// Median transaction fee in satoshis.
    pub median_fee: u64,
    /// Median fee rate in sat/vB.
    pub median_fee_rate: f64,
    /// Coinbase transaction nLockTime (used for BIP-54 signaling).
    pub coinbase_locktime: u64,
    /// Coinbase first input nSequence (used for BIP-54 signaling).
    pub coinbase_sequence: u64,
    /// Identified mining pool name (e.g. "Foundry USA", "OCEAN / 234 Alberta").
    pub miner: String,
    /// Number of transactions with SegWit inputs.
    pub segwit_spend_count: u64,
    /// Number of P2TR outputs created.
    pub taproot_spend_count: u64,
}

/// Daily aggregated metrics for long-range trend charts.
///
/// Fields prefixed with `avg_` are per-block averages for that day (e.g. avg_size
/// is the mean block size across all blocks mined that day). Fields prefixed with
/// `total_` are day-wide sums. This distinction matters because ~144 blocks are
/// mined per day, so totals scale with block count while averages do not.
/// `Default` is derived so a test can name the two or three fields it cares
/// about out of 28 rather than spelling out a whole row.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct DailyAggregate {
    /// Date string in YYYY-MM-DD format (UTC).
    pub date: String,
    /// Number of blocks mined on this day.
    pub block_count: u64,
    /// Average block size in bytes (per block).
    pub avg_size: f64,
    /// Average block weight in weight units (per block).
    pub avg_weight: f64,
    /// Average transaction count per block.
    pub avg_tx_count: f64,
    /// Average difficulty (per block, should be constant within a retarget period).
    pub avg_difficulty: f64,
    /// Total OP_RETURN outputs across all blocks this day.
    pub total_op_return_count: u64,
    /// Total OP_RETURN bytes across all blocks this day.
    pub total_op_return_bytes: u64,
    /// Total Runes OP_RETURN outputs this day.
    pub total_runes_count: u64,
    pub total_runes_bytes: u64,
    pub total_omni_count: u64,
    pub total_omni_bytes: u64,
    pub total_counterparty_count: u64,
    pub total_counterparty_bytes: u64,
    pub total_data_carrier_count: u64,
    pub total_data_carrier_bytes: u64,
    /// Total fees in satoshis across all blocks this day.
    pub total_fees: u64,
    /// Average SegWit transaction count per block.
    pub avg_segwit_spend_count: f64,
    /// Average taproot output count per block.
    pub avg_taproot_spend_count: f64,
    pub avg_p2pk_count: f64,
    pub avg_p2pkh_count: f64,
    pub avg_p2sh_count: f64,
    pub avg_p2wpkh_count: f64,
    pub avg_p2wsh_count: f64,
    pub avg_p2tr_count: f64,
    pub avg_multisig_count: f64,
    pub avg_unknown_script_count: f64,
    /// Average pay-to-anchor outputs per block. The ninth classified type.
    pub avg_p2a_count: f64,
    /// Average coinbase outputs per block. `avg_output_count` counts every
    /// output; consumers measuring user activity subtract this.
    pub avg_coinbase_output_count: f64,
    /// Average coinbase OP_RETURN outputs per block, commitment included.
    /// UTXO growth must retire these, since `avg_op_return_count` does not.
    pub avg_unspendable_output_count: f64,
    /// Average input count per block.
    pub avg_input_count: f64,
    /// Average output count per block.
    pub avg_output_count: f64,
    /// Average RBF-signaling transaction count per block.
    pub avg_rbf_count: f64,
    /// Average witness data size in bytes per block.
    pub avg_witness_bytes: f64,
    pub avg_inscription_count: f64,
    pub avg_inscription_bytes: f64,
    pub avg_brc20_count: f64,
    pub avg_taproot_keypath_count: f64,
    pub avg_taproot_scriptpath_count: f64,
    /// Average 10th percentile fee rate in sat/vB per block.
    pub avg_fee_rate_p10: f64,
    /// Average 90th percentile fee rate in sat/vB per block.
    pub avg_fee_rate_p90: f64,
    pub avg_stamps_count: f64,
    /// Average median fee rate in sat/vB per block.
    pub avg_median_fee_rate: f64,
    /// Total non-coinbase output value in satoshis for the day.
    pub total_output_value: u64,
    /// Total input value in satoshis for the day.
    pub total_input_value: u64,
    // --- v11 fields ---
    /// Average inscription envelope bytes per block (full witness item size).
    pub avg_inscription_envelope_bytes: f64,
    /// Total inscription fees in satoshis for the day.
    pub total_inscription_fees: u64,
    /// Total Runes fees in satoshis for the day.
    pub total_runes_fees: u64,
    /// Average legacy (non-witness) transaction count per block.
    pub avg_legacy_tx_count: f64,
    /// Average SegWit v0 transaction count per block.
    pub avg_segwit_tx_count: f64,
    /// Average Taproot transaction count per block.
    pub avg_taproot_tx_count: f64,
    /// Average 25th percentile fee rate in sat/vB per block.
    /// Mean `brc20_bytes` per block that day.
    ///
    /// Payload bytes, the same expression as `avg_inscription_bytes`, so the
    /// two subtract cleanly: BRC-20 items are a subset of inscription items
    /// by construction. Added 2026-10-23; rows aggregated before that keep a
    /// zero until the day is re-aggregated.
    pub avg_brc20_bytes: f64,
    /// Satoshis created that day in outputs publishing a public key.
    pub total_p2pk_value: u64,
    pub total_p2tr_value: u64,
    pub total_multisig_value: u64,
    /// The day's block subsidy, summed. Needed because a value share must
    /// divide by every satoshi created and  is
    /// non-coinbase only; the rollup has no height to derive it from.
    pub total_subsidy: u64,
    pub avg_fee_rate_p25: f64,
    /// Average 75th percentile fee rate in sat/vB per block.
    pub avg_fee_rate_p75: f64,
    // --- Sweep 16 fields ---
    /// Mean exact BRC-20 envelope bytes per block.
    #[serde(default)]
    pub avg_brc20_envelope_bytes: f64,
    /// Total fees (sats) from transactions carrying both inscriptions and Runes.
    #[serde(default)]
    pub total_protocol_overlap_fees: u64,
    /// Daily mean of weight-weighted fee rate percentiles (sat/vB), excluding
    /// coinbase-only blocks.
    #[serde(default)]
    pub avg_weighted_fee_rate_p10: f64,
    #[serde(default)]
    pub avg_weighted_fee_rate_p25: f64,
    #[serde(default)]
    pub avg_weighted_median_fee_rate: f64,
    #[serde(default)]
    pub avg_weighted_fee_rate_p75: f64,
    #[serde(default)]
    pub avg_weighted_fee_rate_p90: f64,
}

/// Single-row aggregate summary for an arbitrary timestamp range, used by the
/// Stats Dashboard overview cards. All `total_` fields are sums across every
/// block in the range; `avg_` fields are averages.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct RangeSummary {
    /// Number of blocks in the range.
    pub block_count: u64,
    /// Total transactions (including coinbase) across all blocks.
    pub total_tx: u64,
    /// Total block data size in bytes.
    pub total_size: u64,
    /// Total block weight in weight units.
    pub total_weight: u64,
    /// Total fees in satoshis across all blocks.
    pub total_fees: u64,
    /// Average median fee rate in sat/vB across blocks.
    pub avg_fee_rate: f64,
    /// Average fee per user transaction in satoshis (total_fees / user_txs).
    pub avg_fee_per_tx: f64,
    /// Average median fee in satoshis per block.
    pub avg_median_fee: f64,
    /// Legacy median-per-block-fee slot (deprecated; unindexed 980k-row sort removed).
    #[serde(default)]
    pub median_fee_per_block: u64,
    /// Average time between blocks in minutes.
    pub avg_block_time: f64,
    /// Total SegWit transactions across all blocks.
    pub total_segwit_txs: u64,
    /// Total taproot (P2TR) outputs created.
    pub total_taproot_outputs: u64,
    /// Total taproot key-path spends.
    pub total_taproot_keypath: u64,
    /// Total taproot script-path spends.
    pub total_taproot_scriptpath: u64,
    pub total_p2pkh: u64,
    pub total_p2sh: u64,
    pub total_p2wpkh: u64,
    pub total_p2wsh: u64,
    pub total_p2tr: u64,
    pub total_inputs: u64,
    pub total_outputs: u64,
    /// Total RBF-signaling transactions.
    pub total_rbf: u64,
    /// Total witness data in bytes.
    pub total_witness_bytes: u64,
    pub total_inscriptions: u64,
    /// Total inscription content in bytes (payload only).
    pub total_inscription_bytes: u64,
    /// Total inscription envelope bytes (payload + witness overhead).
    pub total_inscription_envelope_bytes: u64,
    pub total_brc20: u64,
    pub total_op_return_count: u64,
    pub total_op_return_bytes: u64,
    pub total_runes: u64,
    pub total_runes_bytes: u64,
    pub total_omni: u64,
    pub total_counterparty: u64,
    #[serde(default)]
    pub total_stamps: u64,
    pub total_data_carrier: u64,
    /// Total non-coinbase output value in satoshis.
    pub total_output_value: u64,
    /// Unix timestamp of the earliest block in range.
    pub min_timestamp: u64,
    /// Unix timestamp of the latest block in range.
    pub max_timestamp: u64,
    // -- Extremes --
    /// Largest single block size in bytes within the range.
    pub max_block_size: u64,
    /// Highest single block fee total in satoshis within the range.
    pub max_block_fees: u64,
    /// Number of empty blocks (coinbase-only, tx_count <= 1).
    pub empty_block_count: u64,
    /// Highest median fee rate (sat/vB) seen in any single block.
    pub max_fee_rate: f64,
    // -- Derived percentages --
    /// Witness data as a percentage of total block size.
    pub witness_pct: f64,
    // -- Extended stats aggregates (from `block_extended_stats` + `blocks`) --
    /// Net change in total UTXO count across all script types in this range.
    #[serde(default)]
    pub net_utxo_change: i64,
    /// Transactions with same-transaction address reuse (input spk == output spk).
    #[serde(default)]
    pub total_same_tx_reuse_txs: u64,
    /// Total output value (sats) in same-transaction address reuse txs.
    #[serde(default)]
    pub total_same_tx_reuse_value: u64,
    /// Detected CoinJoin transactions in this range.
    #[serde(default)]
    pub total_coinjoin_txs: u64,
    /// Total equal-output CoinJoin value (sats) in this range.
    #[serde(default)]
    pub total_coinjoin_value: u64,
    /// Inputs revealing legacy uncompressed 65-byte public keys.
    #[serde(default)]
    pub total_uncompressed_pubkeys: u64,
    /// Inputs spending Pay-to-Anchor (`OP_1 0x02 0x4e73`) outputs.
    #[serde(default)]
    pub total_p2a_spends: u64,
    /// Transactions with non-zero `nLockTime` (height- or time-based).
    #[serde(default)]
    pub total_timelock_txs: u64,
    /// Inputs carrying BIP-68 relative timelocks (`CSV`).
    #[serde(default)]
    pub total_csv_inputs: u64,
    /// Total Taproot (SegWit v1) witness bytes in this range.
    #[serde(default)]
    pub total_taproot_witness_bytes: u64,
    /// Total SegWit v0 witness bytes in this range.
    #[serde(default)]
    pub total_segwit_v0_witness_bytes: u64,
    /// Number of blocks carrying a merged-mining coinbase OP_RETURN tag.
    #[serde(default)]
    pub merged_mining_blocks: u64,
}

/// A single extreme record: the peak integer value and the block where it occurred.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ExtremeRecord {
    /// The extreme value (e.g. block size in bytes, fee total in satoshis).
    pub value: u64,
    /// Block height where this extreme occurred.
    pub height: u64,
    /// Unix timestamp of the block.
    pub timestamp: u64,
    /// Mining pool that mined this block.
    pub miner: String,
}

/// Float variant of ExtremeRecord for metrics like fee rates (sat/vB).
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ExtremeRecordF64 {
    pub value: f64,
    pub height: u64,
    pub timestamp: u64,
    pub miner: String,
}

/// Record for the oldest dormant coin moved in a time range (from `notable_txs`).
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct OldestDormantRecord {
    pub coin_age_blocks: u64,
    pub value_sats: u64,
    pub txid: String,
    pub height: u64,
    pub timestamp: u64,
    pub origin_height: u64,
}

/// Summary row for a single empty (coinbase-only) block in a range.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct EmptyBlockEntry {
    pub height: u64,
    pub timestamp: u64,
    pub miner: String,
}

/// Collection of extreme (record-breaking) values for a time range.
/// Each field identifies the block that holds the maximum for that metric.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ExtremesData {
    /// Block with the largest size in bytes.
    pub largest_block: ExtremeRecord,
    /// Block with the highest total fees in satoshis.
    pub highest_fee_block: ExtremeRecord,
    /// Block with the highest median fee rate in sat/vB.
    pub peak_fee_rate: ExtremeRecordF64,
    /// Block with the highest 90th percentile fee rate in sat/vB.
    pub peak_p90_fee_rate: ExtremeRecordF64,
    /// Block with the most transactions.
    pub most_txs: ExtremeRecord,
    /// Block containing the largest single transaction (by size in bytes).
    pub largest_tx: ExtremeRecord,
    /// Block with the most inputs.
    pub most_inputs: ExtremeRecord,
    /// Block with the most outputs.
    pub most_outputs: ExtremeRecord,
    /// Block with the most Ordinals inscriptions.
    pub most_inscriptions: ExtremeRecord,
    /// Block with the most Runes protocol outputs.
    pub most_runes: ExtremeRecord,
    /// Block with the most OP_RETURN outputs.
    pub most_op_returns: ExtremeRecord,
    /// Block with the most RBF-signaling transactions.
    pub most_rbf: ExtremeRecord,
    /// Block with the most taproot outputs.
    pub most_taproot: ExtremeRecord,
    /// Block with the highest total output value (largest settlement volume).
    pub highest_value: ExtremeRecord,
    /// Block with the largest unclaimed subsidy+fee reward in satoshis.
    #[serde(default)]
    pub highest_unclaimed_reward: ExtremeRecord,
    /// Block with the most sub-1 sat/vB transactions.
    #[serde(default)]
    pub most_sub1_satvb: ExtremeRecord,
    /// Block with the most zero-fee transactions.
    #[serde(default)]
    pub most_zero_fee: ExtremeRecord,
    /// Block with the most detected CoinJoin transactions.
    #[serde(default)]
    pub most_coinjoins: ExtremeRecord,
    /// Block with the most dust outputs created.
    #[serde(default)]
    pub most_dust_outputs: ExtremeRecord,
    /// Oldest dormant coin wake recorded in `notable_txs` during this range.
    #[serde(default)]
    pub oldest_dormant: Option<OldestDormantRecord>,
    /// Total empty blocks (coinbase-only) in the range.
    pub empty_block_count: u64,
    /// Total blocks in the range.
    pub block_count: u64,
}

// ---------------------------------------------------------------------------
// Hall of Fame
// ---------------------------------------------------------------------------

/// Category for Hall of Fame entries, used for filtering and color-coding.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum HofCategory {
    /// Key moments in Bitcoin history (halvings, price milestones).
    Milestones,
    /// On-chain records (biggest block, highest fees, etc.).
    Records,
    /// Notable attacks and exploits.
    Attacks,
    /// Protocol upgrades and soft forks.
    Protocol,
    /// Unusual or quirky on-chain events.
    Oddities,
}

impl HofCategory {
    /// Human-readable label for display.
    pub fn label(self) -> &'static str {
        match self {
            Self::Milestones => "Milestones",
            Self::Records => "Records",
            Self::Attacks => "Attacks",
            Self::Protocol => "Protocol",
            Self::Oddities => "Oddities",
        }
    }

    /// CSS hex color for the category badge.
    pub fn color(self) -> &'static str {
        match self {
            Self::Milestones => "#f7931a",
            Self::Records => "#60a5fa",
            Self::Attacks => "#ef4444",
            Self::Protocol => "#a78bfa",
            Self::Oddities => "#34d399",
        }
    }
}

/// Pre-computed histogram bucket: label + count.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct HistogramBucket {
    pub label: String,
    pub count: u64,
}

/// A curated Hall of Fame entry - compile-time constant.
/// These are hardcoded notable Bitcoin events displayed on the Hall of Fame page.
#[derive(Clone, Debug)]
pub struct HallOfFameEntry {
    /// URL-safe identifier for deep linking.
    pub slug: &'static str,
    /// Short display title.
    pub title: &'static str,
    /// Longer description of the event, plain text, shown on the Archives card.
    pub description: &'static str,
    /// One-line version for the Almanac's inline event row, where the full
    /// description is too long for the layout.
    ///
    /// **May contain HTML**, because the Almanac renders it with `inner_html`.
    /// Nine entries rely on that to link the BIP they activated. That is safe
    /// here and only here: these are `&'static str` compiled into the binary,
    /// never user input, so there is nothing to escape. Do not widen this
    /// field's source without revisiting that.
    ///
    /// `None` means the Almanac shows no event row for the date. A guard test
    /// asserts every entry has copy, so this stays an `Option` only because
    /// the field is read before that is known.
    pub short_context: Option<&'static str>,
    /// Whether this entry earns a row in the Almanac. The Archives shows all
    /// 64 cards regardless.
    ///
    /// False for three entries whose row would restate a sibling on the same
    /// date: both genesis entries describe block 0, and the inscription and
    /// Runes records each sit beside a milestone covering the same event. The
    /// Almanac lists a day's events in one column, where two rows on one
    /// subject read as a mistake; two cards in different categories do not.
    ///
    /// Per-consumer curation of one shared list, not a second list. The chart
    /// Events overlay will want the same treatment, since 64 markers on one
    /// axis is unreadable.
    pub almanac: bool,
    pub category: HofCategory,
    /// UTC date of **the event**, `YYYY-MM-DD`, for display and sorting.
    ///
    /// The event, not the block. 26 of the 64 entries have no block at all
    /// (exchange launches, price milestones, legal changes), so the event is
    /// the only thing every entry shares and the block is supplementary
    /// context. Where an entry has both, they can legitimately differ: the
    /// value-overflow incident is dated 2010-08-15 while the block that
    /// resolved it, 74,691, was mined just after UTC midnight on the 16th.
    ///
    /// So a one-day gap between `date` and the block's timestamp is expected
    /// rather than a defect. A larger gap means the height is probably wrong,
    /// which is how `first-op-return` was caught pointing three days and one
    /// missing OP_RETURN away from what it described.
    pub date: &'static str,
    /// Associated block height, if applicable. Supplementary: see `date`.
    pub block: Option<u64>,
    /// Associated transaction ID, if applicable.
    pub txid: Option<&'static str>,
    /// Whether to visually highlight this entry.
    pub highlight: bool,
    /// Optional (label, url) for an external reference article or source.
    pub source: Option<(&'static str, &'static str)>,
    /// Short chart-overlay label when this entry is curated for the chart
    /// Events overlay (`None` for non-marker entries). Keeping this flag on
    /// `HALL_OF_FAME` ensures Archives, Almanac, and chart markers share one
    /// source of truth and cannot drift.
    pub chart_marker: Option<&'static str>,
    /// Optional exact Unix timestamp (seconds) for block-anchored chart
    /// markers (such as Runes Launch at block 840,000 or BIP-110 at 961,632).
    /// When `None`, chart markers use `00:00:00 UTC` of [`Self::date`].
    pub marker_ts: Option<u64>,
}

/// A notable event with title, context, optional block height, and optional txid.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct NotableEvent {
    pub title: String,
    pub context: String,
    pub block: Option<u64>,
    #[serde(default)]
    pub txid: Option<String>,
}

/// Compact notable transaction summary displayed inside an Almanac year card.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AlmanacNotableTx {
    pub txid: String,
    pub notable_type: String,
    pub value: u64,
    pub effective_value: u64,
    pub effective_value_usd: f64,
    #[serde(default)]
    pub matched_output_value: u64,
    #[serde(default)]
    pub fee: u64,
    #[serde(default)]
    pub vsize: u64,
    pub coin_age_blocks: u64,
    pub nonstandard_reason: Option<String>,
    pub op_return_text: Option<String>,
}

/// A single year's aggregated data for the "On This Day" feature.
/// Shows how Bitcoin looked on this calendar date in each year.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct OnThisDayYear {
    pub year: u32,
    /// Number of blocks mined on this date in this year.
    pub block_count: u64,
    /// Total transactions across all blocks on this date.
    pub total_tx: u64,
    /// Total fees in satoshis.
    pub total_fees: u64,
    /// Average block size in bytes.
    pub avg_block_size: f64,
    /// Average weight utilization as a percentage of 4M WU limit.
    pub avg_weight_util: f64,
    pub total_inscriptions: u64,
    pub total_runes: u64,
    #[serde(default)]
    pub total_counterparty: u64,
    #[serde(default)]
    pub total_stamps: u64,
    /// Percentage of transactions using SegWit inputs.
    pub segwit_pct: f64,
    /// Total taproot outputs created.
    pub taproot_outputs: u64,
    /// Approximate BTC/USD price on this date (from blockchain.info or hardcoded early prices).
    pub price_usd: f64,
    /// Notable events that occurred on this exact date in this year.
    pub events: Vec<NotableEvent>,
    /// Top notable transactions confirmed on this date in this year (up to 3).
    #[serde(default)]
    pub notable_txs: Vec<AlmanacNotableTx>,
    /// First block height on this date.
    pub first_block: u64,
    /// Last block height on this date.
    pub last_block: u64,
}

/// Full "On This Day" response containing data for every year on a given month+day.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct OnThisDayData {
    pub month: u32,
    pub day: u32,
    /// One entry per year that had blocks on this calendar date, newest first.
    pub years: Vec<OnThisDayYear>,
}

/// Mining pool dominance and BTC/USD price context for a time range.
/// Displayed on the Stats Dashboard sidebar.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MiningPriceSummary {
    /// Name of the mining pool with the most blocks in this range.
    pub top_pool_name: String,
    /// Number of blocks mined by the top pool.
    pub top_pool_blocks: u64,
    /// Top pool's share as a percentage of total blocks.
    pub top_pool_pct: f64,
    /// Number of distinct mining pools seen in this range.
    pub pool_count: u64,
    /// BTC/USD price at the start of the range.
    pub price_start: f64,
    /// BTC/USD price at the end of the range.
    pub price_end: f64,
    /// Price change as a percentage ((end - start) / start * 100).
    pub price_change_pct: f64,
    /// Historical USD value of non-coinbase output volume in this range,
    /// valuing each block's volume at that UTC day's BTC/USD close.
    #[serde(default)]
    pub total_output_value_usd: f64,
}

/// Per-block signaling status for BIP soft fork tracking (version bits or BIP-54 locktime).
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SignalingBlock {
    pub height: u64,
    /// Block timestamp in unix seconds.
    pub timestamp: u64,
    /// Whether this block signaled support (version bit set, or BIP-54 locktime match).
    pub signaled: bool,
    /// Mining pool that mined this block.
    pub miner: String,
}

/// Signaling summary for a 2016-block retarget period.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SignalingPeriod {
    /// First block height in this retarget period.
    pub start_height: u64,
    /// Last block height in this retarget period.
    pub end_height: u64,
    /// Number of blocks that signaled support.
    pub signaled_count: u64,
    /// Total blocks mined in this period.
    pub total_blocks: u64,
    /// Percentage of blocks signaling (signaled / total * 100).
    pub signaled_pct: f64,
}

/// Current retarget period stats, used for the live signaling progress bar.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PeriodStats {
    /// First block height of the current retarget period.
    pub period_start: u64,
    /// Last block height of the current retarget period (period_start + 2015).
    pub period_end: u64,
    /// Blocks mined so far in this period (excludes the retarget block itself).
    pub total_blocks: u64,
    /// Blocks signaling support so far.
    pub signaled_count: u64,
    /// Current signaling percentage.
    pub signaled_pct: f64,
}

fn default_true() -> bool {
    true
}

/// Real-time node, mempool, and network stats. Combines data from multiple
/// RPC calls and external APIs. Underlying RPC responses are cached in
/// `BitcoinRpc` per method with TTLs ranging from 1s (chain tip) to 60s
/// (hashrate); see `src/stats/rpc_cache.rs`.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct LiveStats {
    pub blockchain: LiveBlockchain,
    pub mempool: LiveMempool,
    /// Estimated fee rate (sat/vB) to confirm in the next block (estimatesmartfee target=1).
    pub next_block_fee: f64,
    /// Estimated fee rate (sat/vB) to confirm within ~1 hour (estimatesmartfee target=6).
    #[serde(default)]
    pub hour_fee: f64,
    pub network: LiveNetwork,
    /// True when one or more underlying RPC calls failed and the cache fell
    /// back to its last known good value. Clients can render a "data may be outdated"
    /// indicator when this is set.
    #[serde(default)]
    pub stale: bool,
    /// True when `mempool` reflects a real `getmempoolinfo` observation
    /// (fresh or stale-cached); false when `getmempoolinfo` failed with no
    /// cached fallback and `mempool` contains zeroed placeholders. Defaults to
    /// `true` on the wire so payloads emitted before this field existed keep
    /// deserializing cleanly.
    #[serde(default = "default_true")]
    pub mempool_available: bool,
}

/// Blockchain state from getblockchaininfo RPC.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct LiveBlockchain {
    /// Current block height (chain tip).
    pub blocks: u64,
    /// Network name ("main", "test", "regtest").
    pub chain: String,
    pub difficulty: f64,
    /// IBD verification progress (0.0 to 1.0).
    pub verification_progress: f64,
    /// Total blockchain data size on disk in bytes.
    pub size_on_disk: u64,
    /// Hash of the current chain tip block.
    pub bestblockhash: String,
    /// Timestamp of the chain tip block in unix seconds.
    pub time: u64,
}

/// Mempool state from getmempoolinfo RPC.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct LiveMempool {
    /// Number of unconfirmed transactions.
    pub size: u64,
    /// Total size of all mempool transactions in bytes.
    pub bytes: u64,
    /// Memory usage of the mempool in bytes.
    pub usage: u64,
    /// Total fees of all mempool transactions in BTC.
    pub total_fee: f64,
    /// Maximum mempool size in bytes (default 300MB).
    pub maxmempool: u64,
    /// Minimum fee rate (BTC/kvB) to enter the mempool.
    pub mempoolminfee: f64,
    /// Live mempool arrival rate (tx/s over the last 60 seconds), when ZMQ is active.
    #[serde(default)]
    pub tx_per_sec: Option<f64>,
}

/// Derived network-level stats combining RPC data and external APIs.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct LiveNetwork {
    /// Current BTC/USD price from mempool.space API.
    pub price_usd: f64,
    /// Satoshis per US dollar (100M / price_usd).
    pub sats_per_dollar: u64,
    /// Market capitalization in USD (price * circulating supply).
    pub market_cap_usd: f64,
    /// Total BTC mined so far (circulating supply).
    pub total_supply: f64,
    /// Maximum possible supply (21,000,000 BTC).
    pub max_supply: f64,
    /// Percentage of max supply already mined.
    pub percent_issued: f64,
    /// Total UTXO count from gettxoutsetinfo.
    pub utxo_count: u64,
    /// Blockchain size on disk in gigabytes.
    pub chain_size_gb: f64,
    /// Estimated network hash rate in hashes/second from getnetworkhashps.
    pub hashrate: f64,
}

/// Historical BTC/USD price data point from blockchain.info API.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PricePoint {
    /// Timestamp in milliseconds since epoch.
    pub timestamp_ms: u64,
    /// BTC/USD price at this point.
    pub price_usd: f64,
}

/// A mining pool's share of blocks in a given range.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MinerShare {
    /// Mining pool name (e.g. "Foundry USA", "AntPool").
    pub miner: String,
    /// Number of blocks mined.
    pub count: u64,
    /// Percentage of total blocks in the range.
    pub percentage: f64,
}

/// One difficulty retarget, read off the block that introduced it.
///
/// A retarget happens at every height that is a multiple of 2,016, and the
/// difficulty stored on that block is the new epoch's difficulty exactly. So
/// the adjustment is a property of two consecutive rows of this type and needs
/// no reconstruction: the percentage comes from the pair of difficulties and
/// the date comes from the later block's own timestamp.
///
/// Exists because daily aggregates cannot supply either half reliably. A
/// retarget lands at an arbitrary moment in a UTC day, so the day's mean
/// difficulty blends two epochs, and near midnight there is no blend at all:
/// block 899,136 is stamped 2025-05-31 00:01:30, so all 161 blocks that day
/// carry the new difficulty. A settled day and a blend day are then
/// indistinguishable from daily means alone.
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize)]
pub struct Retarget {
    /// Height of the retarget block, always a multiple of 2,016.
    pub height: u64,
    /// That block's timestamp, which is when the epoch changed.
    pub timestamp: u64,
    /// The new epoch's difficulty, constant for its 2,016 blocks.
    pub difficulty: f64,
}

// ---------------------------------------------------------------------------
// Whale Watch / Notable Transactions
// ---------------------------------------------------------------------------

/// A notable transaction record returned to the frontend.
/// Mirrors `db::NotableTx` but lives in the shared types module so
/// server functions can cross the SSR/WASM boundary.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct NotableTxInfo {
    pub txid: String,
    pub notable_type: String,
    #[serde(default)]
    pub flags: u32,
    pub fee: u64,
    pub vsize: u32,
    pub value: u64,
    pub max_output_value: u64,
    pub value_usd: f64,
    #[serde(default)]
    pub effective_value: u64,
    #[serde(default)]
    pub effective_value_usd: f64,
    #[serde(default)]
    pub matched_output_value: u64,
    pub input_count: u64,
    pub output_count: u64,
    pub witness_bytes: u64,
    #[serde(default)]
    pub inscription_bytes: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub inscription_mime: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub op_return_text: Option<String>,
    pub first_seen: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub confirmed_height: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub confirmed_at: Option<u64>,
    /// Oldest qualifying spent prevout age in blocks (Lookout v3 `dormant_coin`).
    #[serde(default)]
    pub coin_age_blocks: u64,
    /// Primary Core `IsStandardTx()` policy reason code (`non_standard`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nonstandard_reason: Option<String>,
    /// Compact structured JSON metadata for category-specific badges
    /// (origin height / coinbase / PQ family / triggered policy reasons).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail_meta: Option<String>,
    /// Structural script template hash (32-char lowercase hex) when this tx
    /// carries a fingerprinted PQ or Tapscript-VM script.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub template_hash: Option<String>,
    /// Live total sightings of `template_hash` across chain history.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub template_seen_count: Option<u64>,
    /// True iff this transaction is the earliest recorded sighting of `template_hash`.
    #[serde(default)]
    pub template_is_origin: bool,
}

/// Filter parameters for notable tx queries (crosses the wire).
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct NotableTxFilter {
    pub notable_type: Option<String>,
    pub since: Option<u64>,
    pub until: Option<u64>,
    pub min_value_usd: Option<f64>,
    pub confirmed_only: bool,
    pub unconfirmed_only: bool,
    #[serde(default)]
    pub txid_prefix: Option<String>,
    #[serde(default)]
    pub block_height: Option<u64>,
    /// Exact 32-char template hash (or 8..=31-char lowercase hex prefix).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub template_hash: Option<String>,
}

/// Summary of one distinct structural script template (`script_templates` row).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScriptTemplateInfo {
    pub template_hash: String,
    pub context: String,
    pub family: String,
    pub script_bytes: u64,
    pub max_script_bytes: u64,
    pub op_count: u32,
    pub hash_ops: u32,
    pub checksig_ops: u32,
    pub commitments: u32,
    pub skeleton_summary: String,
    pub first_seen_txid: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_seen_height: Option<u64>,
    pub first_seen_at: u64,
    pub last_seen_txid: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_seen_height: Option<u64>,
    pub last_seen_at: u64,
    pub seen_count: u64,
    pub confirmed_count: u64,
}

/// Paginated list of distinct structural script templates for The Lookout.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScriptTemplatePage {
    pub items: Vec<ScriptTemplateInfo>,
    pub total: u64,
    pub total_sightings: u64,
    pub ready: bool,
}

/// Page of notable txs with total count for pagination.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct NotableTxPage {
    pub items: Vec<NotableTxInfo>,
    pub total: u64,
    pub offset: u64,
    pub limit: u64,
}

/// Aggregate stats for a time window.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct NotableStatsInfo {
    pub total_count: u64,
    pub total_value_usd: f64,
    pub by_type: Vec<(String, u64, f64)>,
    pub top_value_usd: f64,
    pub top_txid: Option<String>,
}

// ---------------------------------------------------------------------------
// Extended block analytics (Sweep 16 `block_extended_stats` + merged mining)
// ---------------------------------------------------------------------------

/// Cumulative satoshi balances (UTXO set stock by script type) and unclaimed
/// coinbase rewards strictly before the requested window. Adding each point's
/// signed `net_*_value` delta reproduces the true chain-wide BTC stock at every
/// point, even on short windows like 7D or 1Y.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ExtendedStock {
    pub p2pk_value: i64,
    pub multisig_value: i64,
    pub p2tr_value: i64,
    pub p2pkh_value: i64,
    pub p2sh_value: i64,
    pub p2wpkh_value: i64,
    pub p2wsh_value: i64,
    pub p2a_value: i64,
    pub other_value: i64,
    pub unclaimed_reward_sats: u64,
}

/// One per-block or daily-aggregated row from `block_extended_stats`.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ExtendedPoint {
    /// `"YYYY-MM-DD"` in daily mode; empty in per-block mode.
    pub date: String,
    /// Block height (per-block) or max height in day (daily).
    pub height: u64,
    /// Unix timestamp in seconds.
    pub timestamp: u64,
    /// 1 in per-block mode, or blocks mined that UTC day in daily mode.
    pub block_count: u64,
    pub same_tx_reuse_tx_count: u64,
    pub same_tx_reuse_value: u64,
    pub uncompressed_pubkey_count: u64,
    pub net_p2pk_value: i64,
    pub net_multisig_value: i64,
    pub net_p2tr_value: i64,
    pub net_p2pkh_value: i64,
    pub net_p2sh_value: i64,
    pub net_p2wpkh_value: i64,
    pub net_p2wsh_value: i64,
    pub net_p2a_value: i64,
    pub net_other_value: i64,
    pub timelock_height_count: u64,
    pub timelock_time_count: u64,
    pub csv_input_count: u64,
    pub sighash_non_all_count: u64,
    pub coinjoin_tx_count: u64,
    pub coinjoin_value: u64,
    pub dust_output_count: u64,
    pub sub1_satvb_tx_count: u64,
    pub zero_fee_tx_count: u64,
    pub unclaimed_reward_sats: u64,
    pub segwit_v0_witness_bytes: u64,
    pub taproot_witness_bytes: u64,
}

/// Payload returned by `fetch_extended_series` for both per-block and daily modes.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ExtendedSeriesData {
    pub is_daily: bool,
    pub stock_before: ExtendedStock,
    pub points: Vec<ExtendedPoint>,
}

/// One per-block or daily row counting merged-mining commitments parsed from
/// coinbase `OP_RETURN` outputs (`blocks.coinbase_op_return_tags`).
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct MergedMiningPoint {
    pub date: String,
    pub height: u64,
    pub timestamp: u64,
    pub block_count: u64,
    pub rsk: u64,
    pub core_dao: u64,
    pub exsat: u64,
    pub hathor: u64,
    pub syscoin: u64,
}

/// Payload returned by `fetch_merged_mining_series`.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct MergedMiningSeriesData {
    pub is_daily: bool,
    pub points: Vec<MergedMiningPoint>,
}

// ---------------------------------------------------------------------------
// Horizon (BIP version-bit scanner & soft-fork activation history)
// ---------------------------------------------------------------------------

/// One BIP-9 version bit (0..=28) scanned across the current 2,016-block window.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct HorizonBitEntry {
    pub bit: u32,
    pub signaled_count: u64,
    pub signaled_pct: f64,
    /// True when this bit lies in the standard Overt ASICBoost rolling mask
    /// (BIP-320, bits 13..=28), where miners flip bits as extra nonce space.
    pub is_asicboost_bit: bool,
    /// Named active or recent proposal associated with this bit, if any.
    pub known_proposal: Option<String>,
}

/// Current retarget-window scan across all 29 BIP-9 version bits.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct HorizonBitScan {
    pub period: u64,
    pub start_height: u64,
    pub end_height: u64,
    pub blocks_mined: u64,
    pub latest_height: u64,
    /// Non-ASICBoost bits (0..=12) with at least 1% signaling in the current window.
    pub active_bits: Vec<HorizonBitEntry>,
    /// All bits 0..=12 with raw counts for full transparency.
    pub signaling_bits: Vec<HorizonBitEntry>,
}

/// One 2,016-block retarget period in a historical soft-fork activation curve.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct HorizonHistoryPeriod {
    pub period: u64,
    pub start_height: u64,
    pub end_height: u64,
    pub signaled_count: u64,
    pub total_blocks: u64,
    pub signaled_pct: f64,
    pub end_timestamp: u64,
}

/// Historical soft-fork activation curve reconstructed directly from `blocks`.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct HorizonActivationCurve {
    pub id: String,
    pub name: String,
    pub bip: String,
    pub mechanism: String,
    pub outcome: String,
    pub threshold_pct: f64,
    pub activation_height: Option<u64>,
    pub activation_date: String,
    pub total_signaling_blocks: u64,
    pub periods_to_lockin: Option<u64>,
    pub summary: String,
    pub periods: Vec<HorizonHistoryPeriod>,
}

// ---------------------------------------------------------------------------
// Readings (/observatory) unified snapshot
// ---------------------------------------------------------------------------

/// Compact confirmed block entry for the Readings recent-blocks strip.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ReadingsBlock {
    pub height: u64,
    pub timestamp: u64,
    pub miner: String,
    pub tx_count: u64,
    pub total_fees: u64,
    pub weight: u64,
}

/// Rolling 24-hour chain activity summary for the Readings ledger.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Readings24h {
    pub block_count: u64,
    pub tx_count: u64,
    pub total_fees_sats: u64,
    pub total_subsidy_sats: u64,
    pub avg_weight_pct: f64,
    pub median_fee_rate: f64,
    pub segwit_pct: f64,
    pub rbf_pct: f64,
    pub taproot_outputs: u64,
    pub op_return_count: u64,
    pub runes_count: u64,
    pub inscription_count: u64,
    /// Top pools in the 24h window as `(miner_name, block_count)`.
    pub top_pools: Vec<(String, u64)>,
}

/// Unified snapshot powering the `/observatory` Readings landing page in one
/// cached round-trip.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ReadingsSnapshot {
    pub tip_height: u64,
    pub tip_timestamp: u64,
    /// Up to 6 most recent confirmed blocks, newest first.
    pub recent_blocks: Vec<ReadingsBlock>,
    /// Start height of the current 2,016-block retarget period.
    pub period_start_height: u64,
    /// Timestamp of `period_start_height` (0 if unavailable).
    pub period_start_ts: u64,
    /// Timestamp of `period_start_height - 2016` (0 if unavailable).
    pub prev_period_start_ts: u64,
    /// Exact percentage difficulty change at `period_start_height` computed
    /// from `(diff[period_start] / diff[period_start - 1] - 1) * 100`.
    #[serde(default)]
    pub last_retarget_pct: Option<f64>,
    /// Rolling 24-hour chain rollup anchored to `tip_timestamp - 86400`.
    pub pulse_24h: Readings24h,
    /// Live cumulative key-exposed UTXO stock in satoshis (P2PK + bare multisig + P2TR).
    pub exposed_sats: u64,
    /// Up to 4 recent high-signal notable transactions for the quiet wire.
    pub recent_notables: Vec<NotableTxInfo>,
    /// Number of BIP-9 signaling bits (0..=12) at >= 1% in the current epoch.
    pub horizon_active_bits: u32,
    /// BIP-54 compatible blocks in the current retarget epoch.
    pub bip54_compatible: u64,
    /// Total blocks mined so far in the current retarget epoch.
    pub bip54_total: u64,
    /// Current UTC calendar day label, e.g. `"Dec 2"`.
    pub almanac_date_label: String,
    /// Blocks mined so far on the current UTC calendar day.
    pub almanac_today_blocks: u64,
    /// Transactions confirmed so far on the current UTC calendar day.
    pub almanac_today_txs: u64,
    /// Distinct calendar years with blocks on this UTC month/day.
    pub almanac_years: u64,
}

// ---------------------------------------------------------------------------
// Shared helpers
// ---------------------------------------------------------------------------

/// Largest block span served as per-block rows rather than daily aggregates.
///
/// This single constant couples two decisions that must agree exactly:
///
///  1. the client's mode switch, which requests per-block data when the range
///     resolves to this many blocks or fewer, and
///  2. the `fetch_blocks` server-side range guard, which rejects anything larger.
///
/// Written independently they diverge silently: at 5,000 and 4,500, YTD's
/// `days * 144` lands at 4,608, 4,752 and 4,896 on days 32 to 34 of the year,
/// inside the client gate and over the server cap, hard-erroring every chart
/// page for three days each February. Keep these as one value.
pub const MAX_PER_BLOCK_RANGE: u64 = 5_000;

/// Maximum height span accepted by `/api/stats/signaling` and `fetch_signaling`
/// (4 full 2,016-block difficulty retarget periods). Prevents unbounded full-chain
/// vector allocations and cache-key OOMs on the 4 GB VPS.
pub const MAX_SIGNALING_RANGE: u64 = 8_064;

/// Whether a signaling height range exceeds [`MAX_SIGNALING_RANGE`].
pub fn signaling_range_too_large(from: u64, to: u64) -> bool {
    to.saturating_sub(from) > MAX_SIGNALING_RANGE
}

/// Highest version bit BIP9 can signal on.
///
/// A block's `nVersion` is 32 bits, but the top three are the version-bits
/// marker (`001`), so only 0 to 28 are available to signal with. Anything above
/// is not a bit a block could ever set.
pub const MAX_VERSION_BIT: u32 = 28;

/// Whether `bit` is outside the range BIP9 can signal on.
///
/// Load-bearing rather than cosmetic: the signaling queries build their mask as
/// `1i64 << bit`, and an unvalidated `bit` from the query string overflows that
/// shift. In a debug build it panics and the connection dies with no response
/// at all; in release the shift amount is masked to `bit % 64`, so `bit=99`
/// silently answers as if it were bit 35. Found by probing
/// `/api/stats/signaling?bit=99`, which returned nothing whatsoever.
pub fn version_bit_out_of_range(bit: u32) -> bool {
    bit > MAX_VERSION_BIT
}

/// Whether a range of `block_count` blocks renders from daily aggregates
/// rather than per-block rows. The client's mode switch.
pub fn uses_daily_aggregates(block_count: u64) -> bool {
    block_count > MAX_PER_BLOCK_RANGE
}

/// Whether `fetch_blocks` must reject this height span as too large.
/// The server's guard.
///
/// Paired with [`uses_daily_aggregates`] so the two sides of the mode switch
/// cannot drift: any span the client requests in per-block mode must be one
/// this accepts. Enforced by `per_block_ranges_are_always_servable`.
pub fn block_range_too_large(from: u64, to: u64) -> bool {
    to.saturating_sub(from) > MAX_PER_BLOCK_RANGE
}

const HALVING_INTERVAL: u64 = 210_000;
const INITIAL_SUBSIDY: f64 = 50.0;

/// Calculate total BTC supply at a given block height.
pub fn calc_supply(height: u64) -> f64 {
    let mut supply = 0.0;
    let mut subsidy = INITIAL_SUBSIDY;
    let mut remaining = height + 1;

    loop {
        let blocks_in_era = remaining.min(HALVING_INTERVAL);
        supply += blocks_in_era as f64 * subsidy;
        remaining -= blocks_in_era;
        if remaining == 0 {
            break;
        }
        subsidy /= 2.0;
        if subsidy < 1e-8 {
            break;
        }
    }

    supply
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_bit_range_matches_bip9() {
        // Only 0..=28 are signalable: the top three bits of nVersion are the
        // version-bits marker.
        assert!(!version_bit_out_of_range(0));
        assert!(!version_bit_out_of_range(MAX_VERSION_BIT));
        assert!(version_bit_out_of_range(MAX_VERSION_BIT + 1));
        assert!(version_bit_out_of_range(99));
        // 64 and above is where the underlying `1i64 << bit` would overflow,
        // which is what took the connection down before this existed.
        assert!(version_bit_out_of_range(64));
        assert!(version_bit_out_of_range(u32::MAX));
    }

    #[test]
    fn supply_genesis() {
        // Block 0: 1 block × 50 BTC = 50
        assert_eq!(calc_supply(0), 50.0);
    }

    #[test]
    fn supply_first_halving_boundary() {
        // Blocks 0-209,999: 210,000 × 50 = 10,500,000
        assert_eq!(calc_supply(209_999), 10_500_000.0);
    }

    #[test]
    fn supply_at_first_halving() {
        // Block 210,000: era 0 (210,000 × 50) + era 1 (1 × 25) = 10,500,025
        assert_eq!(calc_supply(210_000), 10_500_025.0);
    }

    #[test]
    fn supply_second_halving_boundary() {
        // Blocks 0-419,999:
        // Era 0: 210,000 × 50 = 10,500,000
        // Era 1: 210,000 × 25 = 5,250,000
        // Total: 15,750,000
        assert_eq!(calc_supply(419_999), 15_750_000.0);
    }

    #[test]
    fn supply_at_fourth_halving() {
        // Block 840,000:
        // Era 0: 210,000 × 50     = 10,500,000
        // Era 1: 210,000 × 25     = 5,250,000
        // Era 2: 210,000 × 12.5   = 2,625,000
        // Era 3: 210,000 × 6.25   = 1,312,500
        // Era 4: 1 × 3.125        = 3.125
        // Total: 19,687,503.125
        assert_eq!(calc_supply(840_000), 19_687_503.125);
    }

    #[test]
    fn supply_max_approaches_21m() {
        // At a very high block, supply should approach but not exceed 21M
        let supply = calc_supply(10_000_000);
        assert!(supply > 20_999_000.0);
        assert!(supply <= 21_000_000.0);
    }

    #[test]
    fn live_stats_mempool_available_defaults_to_true_on_wire() {
        let legacy_json = r#"{
            "blockchain": {
                "blocks": 900000,
                "chain": "main",
                "difficulty": 100.0,
                "verification_progress": 1.0,
                "size_on_disk": 0,
                "bestblockhash": "",
                "time": 1700000000
            },
            "mempool": {
                "size": 0,
                "bytes": 0,
                "usage": 0,
                "total_fee": 0.0,
                "maxmempool": 300000000,
                "mempoolminfee": 0.00001
            },
            "next_block_fee": 1.0,
            "network": {
                "price_usd": 100000.0,
                "sats_per_dollar": 1000,
                "market_cap_usd": 0.0,
                "total_supply": 19000000.0,
                "max_supply": 21000000.0,
                "percent_issued": 90.0,
                "utxo_count": 0,
                "chain_size_gb": 0.0,
                "hashrate": 600e18
            },
            "stale": false
        }"#;
        let parsed: LiveStats =
            serde_json::from_str(legacy_json).expect("legacy LiveStats JSON");
        assert!(parsed.mempool_available);
    }
}
