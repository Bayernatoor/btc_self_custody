//! Notable-transaction detection (Lookout v2).
//!
//! Pure, unified classifier shared identically by:
//! 1. Real-time mempool ingestion (`zmq_subscriber.rs`, tentative)
//! 2. Live confirmed-block reconciliation (`notable_ingest.rs`, canonical via `getblock(..., 3)`)
//! 3. Genesis-to-tip historical backfill (`notable_ingest.rs`, canonical via `getblock(..., 3)`)
//!
//! Zero I/O, zero RPC, zero database dependencies.

use std::collections::{HashMap, HashSet, VecDeque};

use sha2::{Digest, Sha256};

use super::classifier::{self, OpReturnType};
use super::heartbeat_sync::TxFlags;
use super::script_parse;

/// Classifier schema/logic version stamped on every persisted `notable_txs` row.
/// Legacy v1 rows have `classifier_version = 0` (or `1`); Lookout v2 = `2`;
/// Lookout v3 (Dormant Coins, Non-Standard, Quantum-Safe) = `3`.
pub const CLASSIFIER_VERSION: u32 = 3;

/// Taproot activation height (BIP-341, Nov 2021).
/// `large_inscription` is gated to `height >= TAPROOT_ACTIVATION_HEIGHT`.
pub const TAPROOT_ACTIVATION_HEIGHT: u64 = 709_632;

// === Lookout v3 Thresholds (Dormant Coins, Non-Standard, Quantum-Safe) ===

/// 10-year dormancy threshold in blocks (~10 * 365 * 144).
pub const DORMANT_10Y_BLOCKS: u64 = 525_600;
/// Minimum qualifying value for 10y+ dormant spends (1.0 BTC).
pub const DORMANT_10Y_MIN_SATS: u64 = 100_000_000;
/// Minimum qualifying value for non-coinbase 10y+ P2PK spends (1.0 BTC).
pub const DORMANT_P2PK_MIN_SATS: u64 = 100_000_000;
/// First halving height: coinbases mined below this height (50 BTC era, 2009-2012)
/// qualify as Satoshi-era coinbase wakes (aged >= 10y) with no value floor.
pub const SATOSHI_ERA_MAX_HEIGHT: u64 = 210_000;
/// Zero-fee solo transactions are only flagged as out-of-band `zero_fee_solo`
/// post-2016 (Bitcoin Core 0.12 removed default free-priority relay around #400,000).
pub const NONSTANDARD_ZERO_FEE_MIN_HEIGHT: u64 = 400_000;
/// Bitcoin Core `MAX_STANDARD_TX_WEIGHT` (400,000 WU = 100 kvB).
pub const MAX_STANDARD_TX_WEIGHT: u64 = 400_000;
/// Bitcoin Core `MIN_STANDARD_TX_NONWITNESS_SIZE` (65 bytes).
pub const MIN_STANDARD_NONWITNESS_SIZE: u64 = 65;
/// Bitcoin Core `MAX_STANDARD_SCRIPTSIG_SIZE` (1,650 bytes).
pub const MAX_STANDARD_SCRIPTSIG_BYTES: usize = 1_650;
/// Bitcoin Core `MAX_STANDARD_P2WSH_SCRIPT_SIZE` (3,600 bytes).
pub const MAX_STANDARD_P2WSH_SCRIPT_SIZE: usize = 3_600;
/// Bitcoin Core `MAX_STANDARD_P2WSH_STACK_ITEMS` (100 items, excluding witnessScript).
pub const MAX_STANDARD_P2WSH_STACK_ITEMS: usize = 100;
/// Bitcoin Core `MAX_STANDARD_P2WSH_STACK_ITEM_SIZE` (80 bytes per non-script item).
pub const MAX_STANDARD_P2WSH_STACK_ITEM_SIZE: usize = 80;
/// BIP-431 TRUC (v3) maximum transaction virtual size (10,000 vB).
pub const TRUC_MAX_VSIZE: u32 = 10_000;

// === Thresholds ===

/// Minimum effective USD transfer value to flag a transaction as a whale.
pub const WHALE_THRESHOLD_USD: f64 = 10_000_000.0;

/// Minimum effective BTC transfer value (1,000 BTC) to flag a whale in
/// early / low-price eras (2009-2020, whenever BTC < $10,000).
pub const WHALE_THRESHOLD_BTC_SATS: u64 = 100_000_000_000;

/// Minimum USD fee significance required for any `fee_outlier` mode.
pub const FEE_OUTLIER_MIN_USD: f64 = 500.0;

/// Pre-market (2009-2010, `price_usd == 0.0`) fee significance floor (10 BTC).
pub const FEE_OUTLIER_PRE_MARKET_SATS: u64 = 1_000_000_000;

/// Minimum absolute fee-rate floor for the rate-outlier mode (sat/vB).
pub const FEE_RATE_FLOOR_SAT_VB: f64 = 500.0;

/// Multiplier over `effective_baseline` for the rate-outlier mode.
pub const FEE_RATE_MULTIPLIER: f64 = 20.0;

/// Minimum fee-rate floor for the fat-finger (`>= 25%` of input value) mode.
/// Prevents market-rate zero-value dust sweeps from triggering.
pub const FEE_FAT_FINGER_RATE_FLOOR: f64 = 50.0;

/// Minimum multiplier over `effective_baseline` for the fat-finger mode.
pub const FEE_FAT_FINGER_RATE_MULT: f64 = 5.0;

/// Absolute fee blunder floor (1 BTC), paired with `FEE_BLUNDER_RATE_MULT`.
pub const FEE_BLUNDER_ABS_SATS: u64 = 100_000_000;

/// Minimum multiplier over `max(1.0, effective_baseline)` for the 1 BTC fee
/// blunder mode (excludes normal 2017 market-rate 1 MB consolidations).
pub const FEE_BLUNDER_RATE_MULT: f64 = 5.0;

/// Consolidation thresholds: `in >= 100`, `out <= 5`, `in >= out * 25`,
/// plus economic or extreme structural scale guard.
pub const CONSOLIDATION_INPUT_THRESHOLD: u64 = 100;
pub const CONSOLIDATION_MAX_OUTPUTS: u64 = 5;
pub const CONSOLIDATION_MIN_RATIO: u64 = 25;
pub const CONSOLIDATION_MIN_USD: f64 = 10_000.0;
pub const CONSOLIDATION_MIN_SATS: u64 = 100_000_000; // 1 BTC
pub const CONSOLIDATION_STRUCTURAL_INPUTS: u64 = 500;

/// Fan-out thresholds: `value_outs >= 150`, `in <= 15`, `value_outs >= in * 20`,
/// plus non-dust average value per spendable output.
pub const FAN_OUT_OUTPUT_THRESHOLD: u64 = 150;
pub const FAN_OUT_MAX_INPUTS: u64 = 15;
pub const FAN_OUT_MIN_RATIO: u64 = 20;
pub const FAN_OUT_MIN_AVG_SATS: u64 = 10_000;

/// Minimum single-envelope Ordinals inscription payload size (bytes).
pub const LARGE_INSCRIPTION_THRESHOLD: u64 = 100_000;

/// Iconic round BTC targets (satoshis).
pub const ROUND_NUMBER_AMOUNTS: &[u64] = &[
    100_000_000,       // 1 BTC
    500_000_000,       // 5 BTC
    1_000_000_000,     // 10 BTC
    2_100_000_000,     // 21 BTC
    2_500_000_000,     // 25 BTC
    5_000_000_000,     // 50 BTC
    10_000_000_000,    // 100 BTC
    25_000_000_000,    // 250 BTC
    50_000_000_000,    // 500 BTC
    100_000_000_000,   // 1,000 BTC
    500_000_000_000,   // 5,000 BTC
    1_000_000_000_000, // 10,000 BTC
];

/// One-sided below-target tolerance (sats) for 1-output "subtract fee from
/// amount" sweeps only. Never permits values *above* the round target.
pub const ROUND_NUMBER_SWEEP_TOLERANCE: u64 = 5_000;

/// Minimum USD value for a round-number match when price data exists.
pub const ROUND_NUMBER_MIN_USD: f64 = 100_000.0;

/// Pre-market (2009-2010) BTC floor for round-number detection (1,000 BTC).
pub const ROUND_NUMBER_PRE_MARKET_SATS: u64 = 100_000_000_000;

/// Exclude equal-output CoinJoins when any single output value repeats `>= 5`
/// times inside the same transaction.
pub const ROUND_NUMBER_MAX_EQUAL_OUTPUTS: usize = 5;

/// Maximum decoded character count persisted in `notable_txs` for a readable
/// `OP_RETURN` message. Bitcoin Core 30 lifted `datacarriersize` past 83 B so
/// human messages regularly exceed 200 chars; 4,000 chars preserves complete
/// multi-paragraph texts while bounding SQLite/DOM size against 90+ KB blobs.
pub const MAX_OP_RETURN_TEXT_CHARS: usize = 4_000;

/// Compact preview cap for `HeartbeatStore` (in-memory mirror, delta ring, SSE
/// snapshots) and `mempool_txs` so Core 30 large-`OP_RETURN` bursts cannot
/// inflate server RAM or SSE snapshot payloads on the 4 GB droplet. The TX
/// Detail modal fetches the full untruncated payload from `/api/stats/tx/{txid}`.
pub const MAX_HEARTBEAT_OP_RETURN_CHARS: usize = 200;

/// Truncate an optional decoded `OP_RETURN` message to
/// [`MAX_HEARTBEAT_OP_RETURN_CHARS`] Unicode scalar values for Heartbeat live
/// storage and SSE transport.
pub fn truncate_heartbeat_op_return(text: Option<&str>) -> Option<String> {
    let s = text?;
    let mut chars = s.chars();
    let prefix: String =
        chars.by_ref().take(MAX_HEARTBEAT_OP_RETURN_CHARS).collect();
    if chars.next().is_some() {
        Some(prefix)
    } else {
        Some(s.to_string())
    }
}

/// Ordinals inscription envelope header (`OP_FALSE OP_IF OP_PUSH3 "ord"`).
pub const INSCRIPTION_ENVELOPE: &[u8] = &[0x00, 0x63, 0x03, 0x6f, 0x72, 0x64];

// === PeelTracker ===

/// Bounded outpoint capacity (~50k entries ≈ 3 MB RAM).
pub const PEEL_TRACKER_CAPACITY: usize = 50_000;
/// Track outputs of at least 100 BTC...
pub const PEEL_TRACK_MIN_SATS: u64 = 10_000_000_000;
/// ...or at least $5M USD.
pub const PEEL_TRACK_MIN_USD: f64 = 5_000_000.0;
/// Output must retain at least 90% of a tracked input's value to qualify as a
/// rotating-address peel continuation.
pub const PEEL_CONTINUATION_MIN_PCT: u64 = 90;
/// Require at least 2 consecutive peel hops before subtracting rotating-address
/// continuation change (avoids false negatives on standalone 1-hop whale sends
/// like "receive 1,000 BTC -> send 950 BTC to cold storage + 50 BTC change").
pub const PEEL_MIN_HOP_DEPTH: u16 = 2;

/// Compact outpoint key (`(txid_bytes, vout)`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Outpoint {
    pub txid: [u8; 32],
    pub vout: u32,
}

#[derive(Debug, Clone, Copy)]
struct TrackedOutput {
    sats: u64,
    hop_depth: u16,
    root_txid: [u8; 32],
}

/// Bounded FIFO tracker for rotating-address HD peel chains.
///
/// Tracks recent large outputs (`>= 100 BTC` or `>= $5M`). When a subsequent
/// transaction spends a tracked outpoint and routes `>= 90%` of that input's
/// value to a single non-self-change output, the tracker increments its hop
/// depth; once `hop_depth >= 2`, that continuation output is subtracted from
/// `effective_value` so peel chains are measured by their peeled transfer
/// rather than re-counting the entire remaining UTXO on every hop.
#[derive(Debug)]
pub struct PeelTracker {
    entries: HashMap<Outpoint, TrackedOutput>,
    order: VecDeque<Outpoint>,
    capacity: usize,
}

impl Default for PeelTracker {
    fn default() -> Self {
        Self::with_default_capacity()
    }
}

impl PeelTracker {
    pub fn new(capacity: usize) -> Self {
        Self {
            entries: HashMap::with_capacity(capacity.min(65_536)),
            order: VecDeque::with_capacity(capacity.min(65_536)),
            capacity: capacity.max(1),
        }
    }

    pub fn with_default_capacity() -> Self {
        Self::new(PEEL_TRACKER_CAPACITY)
    }

    pub fn clear(&mut self) {
        self.entries.clear();
        self.order.clear();
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    fn insert(&mut self, key: Outpoint, val: TrackedOutput) {
        if let std::collections::hash_map::Entry::Occupied(mut e) =
            self.entries.entry(key)
        {
            e.insert(val);
            return;
        }
        // Compact spent tombstones from `order` so long uptimes where entries
        // are spent before reaching `capacity` never leak `VecDeque` memory (D1).
        if self.order.len() > self.capacity.saturating_mul(2) {
            let entries = &self.entries;
            self.order.retain(|op| entries.contains_key(op));
        }
        while self.entries.len() >= self.capacity {
            if let Some(oldest) = self.order.pop_front() {
                self.entries.remove(&oldest);
            } else {
                break;
            }
        }
        self.entries.insert(key, val);
        self.order.push_back(key);
    }

    /// Observe a transaction solely to warm up peel-chain state (used during
    /// the 144-block read-only warmup preceding each backfill chunk).
    pub fn observe_warmup_tx(&mut self, tx: &TxView, price_usd: f64) {
        let _ = self.compute_effective_value(tx, price_usd);
    }

    /// Compute `effective_value` (exact self-change + HD peel-chain adjusted)
    /// and update internal peel-chain state for `tx`.
    ///
    /// Returns `(effective_value_sats, peel_subtracted_sats)`.
    pub fn compute_effective_value(
        &mut self,
        tx: &TxView,
        price_usd: f64,
    ) -> (u64, u64) {
        // 1. Exact self-change: any output whose scriptPubKey hash equals any
        //    known input prevout scriptPubKey hash is provably self-change.
        let mut input_spks: HashSet<[u8; 32]> =
            HashSet::with_capacity(tx.inputs.len());
        let mut largest_tracked: Option<TrackedOutput> = None;

        for inp in &tx.inputs {
            if let Some(spk_hash) = inp.prevout_spk_hash {
                input_spks.insert(spk_hash);
            }
            if let Some(outpoint) = inp.prev_outpoint {
                if let Some(tracked) = self.entries.remove(&outpoint) {
                    if largest_tracked.is_none_or(|cur| tracked.sats > cur.sats)
                    {
                        largest_tracked = Some(tracked);
                    }
                }
            }
        }

        let mut is_self_change = vec![false; tx.outputs.len()];
        for (idx, out) in tx.outputs.iter().enumerate() {
            if !out.is_op_return && input_spks.contains(&out.spk_hash) {
                is_self_change[idx] = true;
            }
        }

        // 2. Rotating-address HD peel continuation detection.
        let mut peel_idx: Option<usize> = None;
        let mut peel_subtracted: u64 = 0;

        if let Some(tracked) = largest_tracked {
            if tx.value_output_count >= 2 && tracked.sats > 0 {
                // Find the largest non-self-change output retaining >= 90%
                // (and <= 100%) of the tracked input's value.
                let min_cont = (tracked.sats as u128
                    * PEEL_CONTINUATION_MIN_PCT as u128
                    / 100) as u64;
                let mut best: Option<(usize, u64)> = None;
                for (idx, out) in tx.outputs.iter().enumerate() {
                    if !is_self_change[idx]
                        && !out.is_op_return
                        && out.value >= min_cont
                        && out.value <= tracked.sats
                        && best.is_none_or(|(_, v)| out.value > v)
                    {
                        best = Some((idx, out.value));
                    }
                }

                if let Some((idx, cont_sats)) = best {
                    let next_hop = tracked.hop_depth.saturating_add(1);
                    if let Some(txid_bytes) = tx.txid_bytes {
                        self.insert(
                            Outpoint {
                                txid: txid_bytes,
                                vout: tx.outputs[idx].vout,
                            },
                            TrackedOutput {
                                sats: cont_sats,
                                hop_depth: next_hop,
                                root_txid: tracked.root_txid,
                            },
                        );
                    }
                    peel_idx = Some(idx);
                    if next_hop >= PEEL_MIN_HOP_DEPTH {
                        peel_subtracted = cont_sats;
                    }
                }
            }
        }

        // 3. Register any other non-self-change large outputs for future hops.
        if let Some(txid_bytes) = tx.txid_bytes {
            for (idx, out) in tx.outputs.iter().enumerate() {
                if is_self_change[idx]
                    || out.is_op_return
                    || peel_idx == Some(idx)
                {
                    continue;
                }
                let out_usd = if price_usd > 0.0 {
                    out.value as f64 * price_usd / 100_000_000.0
                } else {
                    0.0
                };
                if out.value >= PEEL_TRACK_MIN_SATS
                    || out_usd >= PEEL_TRACK_MIN_USD
                {
                    self.insert(
                        Outpoint {
                            txid: txid_bytes,
                            vout: out.vout,
                        },
                        TrackedOutput {
                            sats: out.value,
                            hop_depth: 0,
                            root_txid: txid_bytes,
                        },
                    );
                }
            }
        }

        // 4. Sum non-self-change, non-peel-continuation outputs.
        let mut effective: u64 = 0;
        for (idx, out) in tx.outputs.iter().enumerate() {
            if is_self_change[idx] {
                continue;
            }
            if peel_subtracted > 0 && peel_idx == Some(idx) {
                continue;
            }
            effective = effective.saturating_add(out.value);
        }

        (effective, peel_subtracted)
    }
}

/// Bounded in-memory cap for [`RbfTracker`] (150k mempool txs ≈ 15–24 MB worst
/// case on the 4 GB droplet, covering heavy mempool congestion cleanly).
pub const RBF_TRACKER_CAPACITY: usize = 150_000;

#[derive(Debug, Clone)]
struct TrackedRbfTx {
    fee: u64,
    vsize: u32,
    first_seen: u64,
    inputs: Vec<Outpoint>,
}

/// One RBF replacement detected when a newly admitted mempool transaction
/// spends an outpoint previously claimed by an unconfirmed transaction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DetectedRbfReplacement {
    pub replaced_txid: String,
    pub replaced_fee: u64,
    pub replaced_vsize: u32,
    pub replaced_first_seen: u64,
}

/// Bounded FIFO outpoint index for detecting general mempool RBF replacements
/// (BIP-125 / full-RBF) without adding any extra RPC calls on the ZMQ hot path.
///
/// Only transactions admitted by Bitcoin Core (`getmempoolentry` succeeded) are
/// recorded, so conflicting double-spends rejected by Core never create false
/// replacements. Eviction is FIFO-bounded and confirmed transactions can be
/// cleared on new blocks; mempool removals (`R`) are intentionally NOT evicted
/// here because Core emits `R` for the replaced tx moments before `rawtx`
/// enrichment finishes for its replacement.
#[derive(Debug)]
pub struct RbfTracker {
    txs: HashMap<[u8; 32], TrackedRbfTx>,
    outpoints: HashMap<Outpoint, [u8; 32]>,
    order: VecDeque<[u8; 32]>,
    capacity: usize,
}

impl Default for RbfTracker {
    fn default() -> Self {
        Self::new(RBF_TRACKER_CAPACITY)
    }
}

impl RbfTracker {
    pub fn new(capacity: usize) -> Self {
        let cap = capacity.max(1);
        let prealloc = cap.min(16_384);
        Self {
            txs: HashMap::with_capacity(prealloc),
            outpoints: HashMap::with_capacity(prealloc * 2),
            order: VecDeque::with_capacity(prealloc),
            capacity: cap,
        }
    }

    pub fn len(&self) -> usize {
        self.txs.len()
    }

    pub fn is_empty(&self) -> bool {
        self.txs.is_empty()
    }

    /// Record a newly admitted mempool transaction and return any earlier
    /// unconfirmed transactions whose spent outpoints it superseded.
    pub fn record_mempool_tx(
        &mut self,
        txid_hex: &str,
        inputs: &[Outpoint],
        fee: u64,
        vsize: u32,
        first_seen: u64,
    ) -> Vec<DetectedRbfReplacement> {
        let Some(txid_bytes) = parse_txid_bytes(txid_hex) else {
            return Vec::new();
        };
        if inputs.is_empty() || self.txs.contains_key(&txid_bytes) {
            return Vec::new();
        }

        let mut displaced_ids: Vec<[u8; 32]> = Vec::new();
        for &op in inputs {
            if let Some(prev_id) = self.outpoints.insert(op, txid_bytes) {
                if prev_id != txid_bytes && !displaced_ids.contains(&prev_id) {
                    displaced_ids.push(prev_id);
                }
            }
        }

        let mut replacements = Vec::with_capacity(displaced_ids.len());
        for prev_id in displaced_ids {
            if let Some(prev_tx) = self.txs.remove(&prev_id) {
                // Evict all other outpoints once claimed by the displaced tx so
                // a later unrelated spend of an unspent sibling outpoint cannot
                // falsely register a second replacement and overwrite the real one.
                for op in prev_tx.inputs {
                    if self.outpoints.get(&op) == Some(&prev_id) {
                        self.outpoints.remove(&op);
                    }
                }
                let mut hex = String::with_capacity(64);
                for b in &prev_id {
                    use std::fmt::Write as _;
                    let _ = write!(&mut hex, "{b:02x}");
                }
                replacements.push(DetectedRbfReplacement {
                    replaced_txid: hex,
                    replaced_fee: prev_tx.fee,
                    replaced_vsize: prev_tx.vsize,
                    replaced_first_seen: prev_tx.first_seen,
                });
            }
        }

        while self.txs.len() >= self.capacity {
            let Some(oldest) = self.order.pop_front() else {
                break;
            };
            if let Some(evicted) = self.txs.remove(&oldest) {
                for op in evicted.inputs {
                    if self.outpoints.get(&op) == Some(&oldest) {
                        self.outpoints.remove(&op);
                    }
                }
            }
        }

        self.txs.insert(
            txid_bytes,
            TrackedRbfTx {
                fee,
                vsize,
                first_seen,
                inputs: inputs.to_vec(),
            },
        );
        self.order.push_back(txid_bytes);
        if self.order.len() > self.capacity.saturating_mul(2) {
            let txs_ref = &self.txs;
            self.order.retain(|id| txs_ref.contains_key(id));
        }

        replacements
    }

    /// Evict confirmed transaction IDs once mined into a canonical block so
    /// memory stays lean and mined transactions never stay indexed.
    pub fn remove_confirmed_txids(&mut self, txid_hexes: &[String]) {
        for hex in txid_hexes {
            let Some(id) = parse_txid_bytes(hex) else {
                continue;
            };
            if let Some(removed) = self.txs.remove(&id) {
                for op in removed.inputs {
                    if self.outpoints.get(&op) == Some(&id) {
                        self.outpoints.remove(&op);
                    }
                }
            }
        }
    }
}

// === Unified Transaction View & Context ===

/// Hash a raw `scriptPubKey` byte slice to a compact 32-byte key for exact
/// self-change matching (`output.spk == prevout.spk`).
pub fn hash_script_pubkey(spk: &[u8]) -> [u8; 32] {
    let digest = Sha256::digest(spk);
    let mut out = [0u8; 32];
    out.copy_from_slice(&digest);
    out
}

/// Convert a 64-char hex txid string to `[u8; 32]` (display byte order).
pub fn parse_txid_bytes(txid_hex: &str) -> Option<[u8; 32]> {
    let bytes = script_parse::decode_hex(txid_hex)?;
    if bytes.len() != 32 {
        return None;
    }
    let mut arr = [0u8; 32];
    arr.copy_from_slice(&bytes);
    Some(arr)
}

/// Prevout `scriptPubKey.type` taxonomy used by Dormant Coins & Non-Standard checks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PrevoutScriptType {
    P2pk,
    P2pkh,
    P2sh,
    P2wpkh,
    P2wsh,
    P2tr,
    BareMultisig,
    Other,
}

impl PrevoutScriptType {
    pub fn from_core_type(s: &str) -> Self {
        match s {
            "pubkey" => Self::P2pk,
            "pubkeyhash" => Self::P2pkh,
            "scripthash" => Self::P2sh,
            "witness_v0_keyhash" => Self::P2wpkh,
            "witness_v0_scripthash" => Self::P2wsh,
            "witness_v1_taproot" => Self::P2tr,
            "multisig" => Self::BareMultisig,
            _ => Self::Other,
        }
    }

    pub const fn slug(self) -> &'static str {
        match self {
            Self::P2pk => "pubkey",
            Self::P2pkh => "pubkeyhash",
            Self::P2sh => "scripthash",
            Self::P2wpkh => "witness_v0_keyhash",
            Self::P2wsh => "witness_v0_scripthash",
            Self::P2tr => "witness_v1_taproot",
            Self::BareMultisig => "multisig",
            Self::Other => "other",
        }
    }
}

/// Input representation for [`TxView`].
#[derive(Debug, Clone, Default)]
pub struct TxInputView {
    pub prev_outpoint: Option<Outpoint>,
    pub prevout_spk_hash: Option<[u8; 32]>,
    pub prevout_value: Option<u64>,
    /// Block height where the spent prevout was created (`getblock(..., 3)` or live `gettxout`).
    pub prevout_height: Option<u64>,
    /// True if the spent prevout originated in a coinbase transaction.
    pub prevout_coinbase: bool,
    /// Prevout script template from Core `scriptPubKey.type`.
    pub prevout_script_type: Option<PrevoutScriptType>,
    /// True if raw `scriptSig` matches a bare single-DER-sig P2PK spend
    /// (local fast-path filter for live ZMQ `gettxout` lookups).
    pub is_p2pk_scriptsig: bool,
}

/// Output representation for [`TxView`].
#[derive(Debug, Clone, Default)]
pub struct TxOutputView {
    pub vout: u32,
    pub value: u64,
    pub spk_hash: [u8; 32],
    pub is_op_return: bool,
}

/// Canonical transaction view consumed by [`classify_tx`].
///
/// Populated identically from:
/// - ZMQ `rawtx` (via `zmq_subscriber::parse_raw_tx` + optional `gettxout` for
///   whale candidates), and
/// - `getblock(..., 3)` JSON (via `notable_ingest`).
#[derive(Debug, Clone, Default)]
pub struct TxView {
    pub txid: String,
    pub txid_bytes: Option<[u8; 32]>,
    pub inputs: Vec<TxInputView>,
    pub outputs: Vec<TxOutputView>,
    /// Total output sum in sats.
    pub value: u64,
    /// Largest single output value in sats.
    pub max_output_value: u64,
    /// Number of outputs with `value > 0` (spendable value-bearing outputs).
    pub value_output_count: u64,
    /// Number of non-dust outputs (`value >= FAN_OUT_MIN_AVG_SATS`, non-OP_RETURN).
    /// Prevents dust sprays / BRC-20 batch mints with one large change output
    /// from fooling a mean-value fan-out check.
    pub non_dust_output_count: u64,
    pub input_count: u64,
    pub output_count: u64,
    /// Exact transaction fee in sats (`None` if unavailable on a ZMQ RPC miss).
    pub fee: Option<u64>,
    /// Virtual size in vBytes (`ceil(weight / 4)`).
    pub vsize: u32,
    /// Total witness bytes across all inputs (preserved for diagnostics).
    pub witness_bytes: u64,
    /// Largest single Ordinals inscription envelope payload (bytes).
    pub max_inscription_bytes: u64,
    /// Content-type (MIME) of the largest inscription envelope, if any.
    pub inscription_mime: Option<String>,
    /// Clean decoded human-readable OP_RETURN message, if any.
    pub op_return_text: Option<String>,
    /// Protocol & script X-Ray bitmask (`TxFlags::META_KNOWN | ...`).
    pub protocol_flags: u32,
    /// Transaction `nVersion` (signed 32-bit, for Core `IsStandardTx` checks).
    pub version: Option<i32>,
    /// Transaction weight in weight units (`getblock(..., 3)` or rawtx).
    pub weight: u64,
    /// Non-witness (stripped) serialized size in bytes (for `< 65 B` check).
    pub stripped_size: u64,
    /// True when parsed from a confirmed block (`getblock(..., 3)`). Gates
    /// confirmed-only `non_standard` detection.
    pub is_confirmed: bool,
    /// Script-level post-quantum construction match (Grind-PQ P2WSH, Hash-Sig PQ).
    pub pq_match: Option<script_parse::PqScriptMatch>,
    /// Script/witness policy violations collected during confirmed block parsing.
    pub nonstandard_reasons: Vec<&'static str>,
}

/// Environmental context for [`classify_tx`].
#[derive(Debug, Clone, Copy)]
pub struct ClassifyContext {
    /// Block height for confirmed/backfill txs, or `tip + 1` for unconfirmed
    /// mempool txs. Used for protocol activation gates (Taproot >= 709,632;
    /// Runes >= 840,000).
    pub height: u64,
    /// BTC/USD price at classification time (`0.0` in pre-market 2009-2010 or
    /// if price cache is temporarily unavailable).
    pub price_usd: f64,
    /// Effective fee-rate baseline (sat/vB):
    /// `max(rolling_144_median, block_median_if_tx_count_ge_20)`.
    pub baseline_sat_vb: f64,
}

/// Complete output of [`classify_tx`].
#[derive(Debug, Clone)]
pub struct Classification {
    pub flags: NotableFlags,
    /// Bitmask matching `TxFlags` notable bits (`0..=6` and `20..=22`).
    pub flags_bits: u32,
    /// Rarer-first primary badge slug, or `None` if not notable.
    pub primary_type: Option<&'static str>,
    /// Exact self-change + peel-chain adjusted transfer value (sats).
    pub effective_value: u64,
    /// `effective_value` in USD at `ctx.price_usd`.
    pub effective_value_usd: f64,
    /// Raw total output sum in USD at `ctx.price_usd`.
    pub value_usd: f64,
    /// Matched round-number output target (sats), or `0` if not `round_number`.
    pub matched_output_value: u64,
    /// Oldest qualifying spent prevout age in blocks (`dormant_coin`).
    pub coin_age_blocks: u64,
    /// Primary Core `IsStandardTx()` policy violation code (`non_standard`).
    pub nonstandard_reason: Option<String>,
    /// Compact structured JSON metadata for Lookout v3 category badges.
    pub detail_meta: Option<String>,
}

/// Minimal parsed info from a raw Bitcoin transaction (preserved for
/// `zmq_subscriber.rs` & Heartbeat X-Ray callers).
#[derive(Debug, Clone, Default)]
pub struct ParsedTx {
    pub txid: String,
    /// Sum of output values in sats.
    pub value: u64,
    pub input_count: u64,
    pub output_count: u64,
    /// Number of value-bearing outputs (`value > 0`).
    pub value_output_count: u64,
    /// Number of non-dust spendable outputs (`value >= FAN_OUT_MIN_AVG_SATS`).
    pub non_dust_output_count: u64,
    /// Total witness data size in bytes.
    pub witness_bytes: u64,
    /// True if any Taproot script-path witness contains an Ordinals envelope.
    pub has_inscription: bool,
    /// Largest single Ordinals inscription payload size in bytes.
    pub max_inscription_bytes: u64,
    /// Content-type (MIME) of the largest inscription envelope, if any.
    pub inscription_mime: Option<String>,
    /// Largest single output value in sats.
    pub max_output_value: u64,
    /// Clean decoded human-readable OP_RETURN message, if any.
    pub op_return_text: Option<String>,
    /// Protocol & script X-Ray bitmask (`TxFlags::META_KNOWN | SCRIPT_PARSED | ...`).
    pub protocol_flags: u32,
    /// Raw-computed virtual size (`ceil(weight / 4)`), available even when
    /// `getmempoolentry` RPC fails.
    pub computed_vsize: u32,
    /// Inputs (outpoints, optionally hydrated with `prevout_spk_hash` / `prevout_height`).
    pub inputs: Vec<TxInputView>,
    /// Outputs (values + `spk_hash`).
    pub outputs: Vec<TxOutputView>,
    /// Script-level post-quantum construction match detected locally from rawtx.
    pub pq_match: Option<script_parse::PqScriptMatch>,
}

impl ParsedTx {
    /// Convert into a unified [`TxView`] for [`classify_tx`].
    pub fn to_tx_view(&self, fee: Option<u64>, vsize: u32) -> TxView {
        let outputs = if !self.outputs.is_empty() {
            self.outputs.clone()
        } else if self.max_output_value > 0 {
            // Synthetic fallback for minimal unit-test fixtures that didn't
            // populate `outputs` explicitly.
            let mut v = vec![TxOutputView {
                vout: 0,
                value: self.max_output_value,
                spk_hash: [0u8; 32],
                is_op_return: false,
            }];
            let rem = self.value.saturating_sub(self.max_output_value);
            if rem > 0 {
                v.push(TxOutputView {
                    vout: 1,
                    value: rem,
                    spk_hash: [1u8; 32],
                    is_op_return: false,
                });
            }
            v
        } else {
            Vec::new()
        };

        let value_output_count = if self.value_output_count > 0 {
            self.value_output_count
        } else {
            self.output_count
        };
        let non_dust_output_count = if self.non_dust_output_count > 0 {
            self.non_dust_output_count
        } else {
            outputs
                .iter()
                .filter(|o| !o.is_op_return && o.value >= FAN_OUT_MIN_AVG_SATS)
                .count() as u64
        };

        TxView {
            txid: self.txid.clone(),
            txid_bytes: parse_txid_bytes(&self.txid),
            inputs: self.inputs.clone(),
            outputs,
            value: self.value,
            max_output_value: self.max_output_value,
            value_output_count,
            non_dust_output_count,
            input_count: self.input_count,
            output_count: self.output_count,
            fee,
            vsize: if vsize > 0 {
                vsize
            } else {
                self.computed_vsize
            },
            witness_bytes: self.witness_bytes,
            max_inscription_bytes: self.max_inscription_bytes,
            inscription_mime: self.inscription_mime.clone(),
            op_return_text: self.op_return_text.clone(),
            protocol_flags: self.protocol_flags,
            version: None,
            weight: 0,
            stripped_size: 0,
            is_confirmed: false,
            pq_match: self.pq_match,
            nonstandard_reasons: Vec::new(),
        }
    }
}

/// Individual classification flags computed by [`classify_tx`].
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct NotableFlags {
    pub whale: bool,
    pub fee_outlier: bool,
    pub consolidation: bool,
    pub fan_out: bool,
    pub large_inscription: bool,
    pub round_number: bool,
    pub op_return_msg: bool,
    pub dormant_coin: bool,
    pub non_standard: bool,
    pub quantum_safe: bool,
}

impl NotableFlags {
    /// Rarer-first primary display badge.
    ///
    /// Places `quantum_safe` > `dormant_coin` > `non_standard` above generic
    /// value/structural badges so a 2009 Satoshi-era coinbase wake or PQ spend
    /// keeps its signature badge while still matching `Whales` via `flags`.
    pub fn primary_type(&self) -> Option<&'static str> {
        if self.quantum_safe {
            Some("quantum_safe")
        } else if self.dormant_coin {
            Some("dormant_coin")
        } else if self.non_standard {
            Some("non_standard")
        } else if self.fee_outlier {
            Some("fee_outlier")
        } else if self.large_inscription {
            Some("large_inscription")
        } else if self.round_number {
            Some("round_number")
        } else if self.op_return_msg {
            Some("op_return_msg")
        } else if self.fan_out {
            Some("fan_out")
        } else if self.consolidation {
            Some("consolidation")
        } else if self.whale {
            Some("whale")
        } else {
            None
        }
    }

    pub fn is_notable(&self) -> bool {
        self.to_tx_flags() != 0
    }

    /// Encode as `TxFlags` bitmask (bits `0..=6` and `20..=22`).
    pub const fn to_tx_flags(&self) -> u32 {
        let mut bits = TxFlags::from_bools(
            self.whale,
            self.fee_outlier,
            self.consolidation,
            self.fan_out,
            self.large_inscription,
            self.round_number,
            self.op_return_msg,
        );
        if self.dormant_coin {
            bits |= TxFlags::DORMANT_COIN;
        }
        if self.non_standard {
            bits |= TxFlags::NON_STANDARD;
        }
        if self.quantum_safe {
            bits |= TxFlags::QUANTUM_SAFE;
        }
        bits
    }

    /// Reconstruct from `TxFlags` bitmask.
    pub const fn from_tx_flags(bits: u32) -> Self {
        Self {
            whale: (bits & TxFlags::WHALE) != 0,
            fee_outlier: (bits & TxFlags::FEE_OUTLIER) != 0,
            consolidation: (bits & TxFlags::CONSOLIDATION) != 0,
            fan_out: (bits & TxFlags::FAN_OUT) != 0,
            large_inscription: (bits & TxFlags::LARGE_INSCRIPTION) != 0,
            round_number: (bits & TxFlags::ROUND_NUMBER) != 0,
            op_return_msg: (bits & TxFlags::OP_RETURN_MSG) != 0,
            dormant_coin: (bits & TxFlags::DORMANT_COIN) != 0,
            non_standard: (bits & TxFlags::NON_STANDARD) != 0,
            quantum_safe: (bits & TxFlags::QUANTUM_SAFE) != 0,
        }
    }
}

/// Map a category slug to its exact `TxFlags` bit (for SQLite partial-index
/// queries `(flags & <bit>) != 0`).
pub const fn flag_bit_for_slug(slug: &str) -> Option<u32> {
    match slug.as_bytes() {
        b"whale" => Some(TxFlags::WHALE),
        b"fee_outlier" => Some(TxFlags::FEE_OUTLIER),
        b"consolidation" => Some(TxFlags::CONSOLIDATION),
        b"fan_out" => Some(TxFlags::FAN_OUT),
        b"large_inscription" => Some(TxFlags::LARGE_INSCRIPTION),
        b"round_number" => Some(TxFlags::ROUND_NUMBER),
        b"op_return_msg" => Some(TxFlags::OP_RETURN_MSG),
        b"dormant_coin" => Some(TxFlags::DORMANT_COIN),
        b"non_standard" => Some(TxFlags::NON_STANDARD),
        b"quantum_safe" => Some(TxFlags::QUANTUM_SAFE),
        _ => None,
    }
}

/// Derive the rarest-first primary badge slug from a `TxFlags` bitmask.
pub fn primary_type_from_flags(bits: u32) -> Option<&'static str> {
    NotableFlags::from_tx_flags(bits).primary_type()
}

// === Core Classification ===

/// Unified Lookout v2 classifier.
///
/// Evaluates all 7 categories against `tx` and `ctx`, updating `peel_tracker`
/// if provided. Pass `peel_tracker = None` for pure stateless classification
/// (exact `prevout.scriptPubKey` self-change subtraction still runs).
pub fn classify_tx(
    tx: &TxView,
    ctx: &ClassifyContext,
    peel_tracker: Option<&mut PeelTracker>,
) -> Classification {
    let price = if ctx.price_usd > 0.0 && ctx.price_usd.is_finite() {
        ctx.price_usd
    } else {
        0.0
    };

    let (effective_value, _peel_sub) = match peel_tracker {
        Some(tracker) => tracker.compute_effective_value(tx, price),
        None => (compute_exact_self_change_adjusted(tx), 0),
    };

    let value_usd = if price > 0.0 {
        tx.value as f64 * price / 100_000_000.0
    } else {
        0.0
    };
    let effective_value_usd = if price > 0.0 {
        effective_value as f64 * price / 100_000_000.0
    } else {
        0.0
    };

    // 1. Whale: >= $10M effective transfer OR >= 1,000 BTC effective transfer.
    let whale = effective_value_usd >= WHALE_THRESHOLD_USD
        || effective_value >= WHALE_THRESHOLD_BTC_SATS;

    // 2. Fee outlier: regime-aware baseline + economic significance gate +
    //    rate-gated fat-finger & 1 BTC blunder modes.
    let fee_outlier = match tx.fee {
        Some(fee) if tx.vsize > 0 => {
            let fee_rate = fee as f64 / tx.vsize as f64;
            let fee_usd = if price > 0.0 {
                fee as f64 * price / 100_000_000.0
            } else {
                0.0
            };
            let fee_sig = (price > 0.0 && fee_usd >= FEE_OUTLIER_MIN_USD)
                || (price == 0.0 && fee >= FEE_OUTLIER_PRE_MARKET_SATS);
            if fee_sig {
                let base = ctx.baseline_sat_vb.max(0.0);
                let rate_outlier = fee_rate
                    >= FEE_RATE_FLOOR_SAT_VB.max(FEE_RATE_MULTIPLIER * base);
                let total_in = tx.value.saturating_add(fee);
                // Fat-finger change omission: >= 25% of input value burned in
                // fee AND >= 5x market rate. Exclude intentional dust-output
                // Ordinals inscription reveals and <10k-sat data burns (those
                // still trigger via `rate_outlier >= 20x` or `abs_blunder`).
                let fat_finger = total_in > 0
                    && tx.max_inscription_bytes == 0
                    && tx.value >= 10_000
                    && (fee as u128) * 4 >= total_in as u128
                    && fee_rate
                        >= FEE_FAT_FINGER_RATE_FLOOR
                            .max(FEE_FAT_FINGER_RATE_MULT * base);
                let abs_blunder = fee >= FEE_BLUNDER_ABS_SATS
                    && fee_rate >= FEE_BLUNDER_RATE_MULT * base.max(1.0);
                rate_outlier || fat_finger || abs_blunder
            } else {
                false
            }
        }
        _ => false,
    };

    // 3. Consolidation: >= 100 inputs, <= 5 outputs, >= 25x ratio, plus
    //    economic or extreme structural scale guard.
    let consolidation = tx.input_count >= CONSOLIDATION_INPUT_THRESHOLD
        && tx.output_count > 0
        && tx.output_count <= CONSOLIDATION_MAX_OUTPUTS
        && tx.input_count >= tx.output_count * CONSOLIDATION_MIN_RATIO
        && (value_usd >= CONSOLIDATION_MIN_USD
            || tx.value >= CONSOLIDATION_MIN_SATS
            || tx.input_count >= CONSOLIDATION_STRUCTURAL_INPUTS);

    // 4. Fan-out: >= 150 non-dust outputs (>= 10k sats each), <= 15 inputs,
    //    >= 20x ratio. Counting non-dust outputs directly prevents a dust spray
    //    or BRC-20 mint with one large change output from fooling a mean check.
    let non_dust_outs = if tx.non_dust_output_count > 0 {
        tx.non_dust_output_count
    } else if !tx.outputs.is_empty() {
        tx.outputs
            .iter()
            .filter(|o| !o.is_op_return && o.value >= FAN_OUT_MIN_AVG_SATS)
            .count() as u64
    } else if tx.value_output_count > 0
        && (tx.value / tx.value_output_count) >= FAN_OUT_MIN_AVG_SATS
    {
        tx.value_output_count
    } else {
        0
    };
    let fan_out = non_dust_outs >= FAN_OUT_OUTPUT_THRESHOLD
        && tx.input_count > 0
        && tx.input_count <= FAN_OUT_MAX_INPUTS
        && non_dust_outs >= tx.input_count * FAN_OUT_MIN_RATIO;

    // 5. Large inscription: height >= Taproot && largest single envelope >= 100 KB.
    let large_inscription = ctx.height >= TAPROOT_ACTIVATION_HEIGHT
        && tx.max_inscription_bytes >= LARGE_INSCRIPTION_THRESHOLD;

    // 6. Round number: scan all outputs, exclude CoinJoins (>= 5 equal outs),
    //    exact for multi-output, one-sided below for 1-output sweeps, + $100k
    //    (or 1,000 BTC pre-market) gate.
    let matched_output_value = detect_round_number(tx, price);
    let round_number = matched_output_value > 0;

    // 7. OP_RETURN message: already parsed & filtered cleanly.
    let op_return_msg = tx.op_return_text.is_some();

    // 8. Dormant Coin: 10y+ Satoshi-era/P2PK coinbases (no value floor),
    //    10y+ P2PK spends (>= 1.0 BTC), or 10y+ coins of any script (>= 1.0 BTC).
    let dormant_match = detect_dormant_coin(tx, ctx);
    let dormant_coin = dormant_match.is_some();
    let coin_age_blocks = dormant_match.map_or(0, |m| m.age_blocks);

    // 9. Non-Standard (confirmed-only): Core IsStandardTx() policy violations.
    let ns_match = collect_non_standard_reasons(tx);
    let non_standard = ns_match.is_some();
    let nonstandard_reason =
        ns_match.as_ref().map(|(primary, _)| (*primary).to_string());

    // 10. Quantum-Safe: script-level post-quantum constructions (Grind-PQ P2WSH,
    //     Hash-Sig PQ Winternitz/Lamport).
    let quantum_safe = tx.pq_match.is_some();

    let detail_meta = build_detail_meta(
        dormant_match.as_ref(),
        ns_match.as_ref().map(|(_, all)| all.as_slice()),
        tx.pq_match.as_ref(),
    );

    let flags = NotableFlags {
        whale,
        fee_outlier,
        consolidation,
        fan_out,
        large_inscription,
        round_number,
        op_return_msg,
        dormant_coin,
        non_standard,
        quantum_safe,
    };
    let flags_bits = flags.to_tx_flags();
    let primary_type = flags.primary_type();

    Classification {
        flags,
        flags_bits,
        primary_type,
        effective_value,
        effective_value_usd,
        value_usd,
        matched_output_value,
        coin_age_blocks,
        nonstandard_reason,
        detail_meta,
    }
}

#[derive(Debug, Clone, Copy)]
struct DormantCoinMatch {
    tier: &'static str,
    origin_height: u64,
    age_blocks: u64,
    value_sats: u64,
    origin_script_type: PrevoutScriptType,
    is_coinbase: bool,
}

/// Detect dormant coin wakes across 3 strictly 10y+ tiers.
///
/// Requires `age >= DORMANT_10Y_BLOCKS` (~10 years) across every tier so normal
/// early-era miner spends and mid-term (~5y) cold-storage rotations do not flood
/// `Dormant Coins`. Multi-input sums qualify for the P2PK / 10y+ 1.0 BTC floors
/// so splitting a dormant stash across sibling inputs still counts.
fn detect_dormant_coin(
    tx: &TxView,
    ctx: &ClassifyContext,
) -> Option<DormantCoinMatch> {
    // Track (oldest_origin_height, oldest_age, oldest_script_type, summed_sats)
    let mut satoshi_cb: Option<(u64, u64, PrevoutScriptType, u64)> = None;
    let mut p2pk_oldest: Option<(u64, u64, bool)> = None;
    let mut p2pk_sats: u64 = 0;
    let mut ten_y_oldest: Option<(u64, u64, PrevoutScriptType, bool)> = None;
    let mut ten_y_sats: u64 = 0;

    for inp in &tx.inputs {
        let Some(origin_h) = inp.prevout_height else {
            continue;
        };
        // Block 0's coinbase is consensus-unspendable and absent from the UTXO
        // set; `0` can only arrive from pre-0.15 `rev*.dat` non-final undo
        // records or missing JSON heights, never a real spendable prevout.
        if origin_h == 0 || ctx.height <= origin_h {
            continue;
        }
        let age = ctx.height - origin_h;
        if age < DORMANT_10Y_BLOCKS {
            continue;
        }
        let val = inp.prevout_value.unwrap_or(0);
        let stype = inp.prevout_script_type.unwrap_or(PrevoutScriptType::Other);

        // Tier 1: Satoshi-era (pre-first-halving) or P2PK coinbase wake (10y+, no value floor).
        if inp.prevout_coinbase
            && (origin_h < SATOSHI_ERA_MAX_HEIGHT
                || stype == PrevoutScriptType::P2pk)
        {
            match &mut satoshi_cb {
                Some((oh, oa, os, sum)) => {
                    *sum = sum.saturating_add(val);
                    if age > *oa {
                        *oh = origin_h;
                        *oa = age;
                        *os = stype;
                    }
                }
                None => {
                    satoshi_cb = Some((origin_h, age, stype, val));
                }
            }
        }

        // Tier 2: P2PK spend aged >= 10 years, >= 1.0 BTC.
        if stype == PrevoutScriptType::P2pk {
            p2pk_sats = p2pk_sats.saturating_add(val);
            if p2pk_oldest.is_none_or(|(_, oa, _)| age > oa) {
                p2pk_oldest = Some((origin_h, age, inp.prevout_coinbase));
            }
        }

        // Tier 3: Any script type aged >= 10 years, >= 1.0 BTC.
        ten_y_sats = ten_y_sats.saturating_add(val);
        if ten_y_oldest.is_none_or(|(_, oa, _, _)| age > oa) {
            ten_y_oldest = Some((origin_h, age, stype, inp.prevout_coinbase));
        }
    }

    if let Some((origin_height, age_blocks, origin_script_type, value_sats)) =
        satoshi_cb
    {
        return Some(DormantCoinMatch {
            tier: "satoshi_coinbase",
            origin_height,
            age_blocks,
            value_sats,
            origin_script_type,
            is_coinbase: true,
        });
    }

    if p2pk_sats >= DORMANT_P2PK_MIN_SATS {
        if let Some((origin_height, age_blocks, is_coinbase)) = p2pk_oldest {
            return Some(DormantCoinMatch {
                tier: "p2pk_spend",
                origin_height,
                age_blocks,
                value_sats: p2pk_sats,
                origin_script_type: PrevoutScriptType::P2pk,
                is_coinbase,
            });
        }
    }

    if ten_y_sats >= DORMANT_10Y_MIN_SATS {
        if let Some((
            origin_height,
            age_blocks,
            origin_script_type,
            is_coinbase,
        )) = ten_y_oldest
        {
            return Some(DormantCoinMatch {
                tier: "10y_plus",
                origin_height,
                age_blocks,
                value_sats: ten_y_sats,
                origin_script_type,
                is_coinbase,
            });
        }
    }

    None
}

/// Priority order for Core `IsStandardTx()` policy violations (rarest first).
const NONSTANDARD_PRIORITY: &[&str] = &[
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

/// Collect confirmed-only Core `IsStandardTx()` policy violations.
///
/// Returns `(primary_reason, ordered_unique_reasons)` or `None` if standard or
/// unconfirmed. Pure dust outputs and Core 30 `>83 B` OP_RETURN outputs are
/// intentionally excluded.
fn collect_non_standard_reasons(
    tx: &TxView,
) -> Option<(&'static str, Vec<&'static str>)> {
    if !tx.is_confirmed {
        return None;
    }

    let mut collected: Vec<&'static str> =
        Vec::with_capacity(tx.nonstandard_reasons.len() + 3);
    for &r in &tx.nonstandard_reasons {
        if !collected.contains(&r) {
            collected.push(r);
        }
    }

    if let Some(ver) = tx.version {
        if !(1..=3).contains(&ver) && !collected.contains(&"invalid_version") {
            collected.push("invalid_version");
        }
        if ver == 3
            && tx.vsize > TRUC_MAX_VSIZE
            && !collected.contains(&"oversized_weight")
        {
            collected.push("oversized_weight");
        }
    }
    if tx.weight > MAX_STANDARD_TX_WEIGHT
        && !collected.contains(&"oversized_weight")
    {
        collected.push("oversized_weight");
    }
    if tx.stripped_size > 0
        && tx.stripped_size < MIN_STANDARD_NONWITNESS_SIZE
        && !collected.contains(&"undersized_tx")
    {
        collected.push("undersized_tx");
    }

    if collected.is_empty() {
        return None;
    }

    // Order by rarest-first priority so primary_reason is deterministic.
    let mut ordered: Vec<&'static str> = Vec::with_capacity(collected.len());
    for &prio in NONSTANDARD_PRIORITY {
        if collected.contains(&prio) {
            ordered.push(prio);
        }
    }
    for &r in &collected {
        if !ordered.contains(&r) {
            ordered.push(r);
        }
    }
    let primary = ordered[0];
    Some((primary, ordered))
}

/// Build compact structured JSON for Lookout v3 category badges.
/// Returns `None` for v2-only rows to avoid storing empty JSON objects.
fn build_detail_meta(
    dormant: Option<&DormantCoinMatch>,
    ns_reasons: Option<&[&'static str]>,
    pq_match: Option<&script_parse::PqScriptMatch>,
) -> Option<String> {
    if dormant.is_none() && ns_reasons.is_none() && pq_match.is_none() {
        return None;
    }

    let mut obj = serde_json::Map::new();
    if let Some(d) = dormant {
        obj.insert("dormant_tier".into(), serde_json::json!(d.tier));
        obj.insert("origin_height".into(), serde_json::json!(d.origin_height));
        obj.insert(
            "origin_script".into(),
            serde_json::json!(d.origin_script_type.slug()),
        );
        obj.insert("dormant_sats".into(), serde_json::json!(d.value_sats));
        obj.insert("origin_coinbase".into(), serde_json::json!(d.is_coinbase));
    }
    if let Some(reasons) = ns_reasons {
        obj.insert("ns_reasons".into(), serde_json::json!(reasons));
    }
    if let Some(pq) = pq_match {
        obj.insert("pq_family".into(), serde_json::json!(pq.family.slug()));
        obj.insert(
            "pq_script_bytes".into(),
            serde_json::json!(pq.script_bytes),
        );
        obj.insert("pq_op_count".into(), serde_json::json!(pq.opcodes));
        obj.insert("pq_hash_ops".into(), serde_json::json!(pq.hash_ops));
        obj.insert("pq_commitments".into(), serde_json::json!(pq.commitments));
        obj.insert(
            "pq_checksig_ops".into(),
            serde_json::json!(pq.checksig_ops),
        );
    }
    Some(serde_json::Value::Object(obj).to_string())
}

/// Stateless exact self-change subtraction (used when no `PeelTracker` is active).
fn compute_exact_self_change_adjusted(tx: &TxView) -> u64 {
    if tx.inputs.is_empty() || tx.outputs.is_empty() {
        return tx.value;
    }
    let mut input_spks: HashSet<[u8; 32]> =
        HashSet::with_capacity(tx.inputs.len());
    for inp in &tx.inputs {
        if let Some(h) = inp.prevout_spk_hash {
            input_spks.insert(h);
        }
    }
    if input_spks.is_empty() {
        return tx.value;
    }
    tx.outputs
        .iter()
        .filter(|o| o.is_op_return || !input_spks.contains(&o.spk_hash))
        .fold(0u64, |acc, o| acc.saturating_add(o.value))
}

/// Scan all outputs for an iconic round BTC amount. Returns the largest
/// qualifying target (in sats) or `0` if none matched.
fn detect_round_number(tx: &TxView, price_usd: f64) -> u64 {
    let mut counts: HashMap<u64, usize> = HashMap::new();
    for out in &tx.outputs {
        if out.value > 0 {
            let c = counts.entry(out.value).or_insert(0);
            *c += 1;
            if *c >= ROUND_NUMBER_MAX_EQUAL_OUTPUTS {
                // Equal-output CoinJoin or uniform batch split.
                return 0;
            }
        }
    }

    let mut input_spks: HashSet<[u8; 32]> =
        HashSet::with_capacity(tx.inputs.len());
    for inp in &tx.inputs {
        if let Some(h) = inp.prevout_spk_hash {
            input_spks.insert(h);
        }
    }

    let val_out_cnt = if !tx.outputs.is_empty() {
        tx.outputs.iter().filter(|o| o.value > 0).count() as u64
    } else {
        tx.value_output_count
    };

    let mut matched_target = 0u64;
    if val_out_cnt == 1 {
        // 1-value-output sweep (even with an OP_RETURN memo): allow one-sided
        // fee subtraction below target.
        let val = tx
            .outputs
            .iter()
            .find(|o| o.value > 0)
            .map(|o| o.value)
            .unwrap_or(tx.max_output_value);
        for &target in ROUND_NUMBER_AMOUNTS {
            if val >= target.saturating_sub(ROUND_NUMBER_SWEEP_TOLERANCE)
                && val <= target
                && target > matched_target
            {
                matched_target = target;
            }
        }
    } else {
        // Multi-output tx: exact match on ANY non-self-change output.
        for out in &tx.outputs {
            if out.value == 0 || input_spks.contains(&out.spk_hash) {
                continue;
            }
            if ROUND_NUMBER_AMOUNTS.binary_search(&out.value).is_ok()
                && out.value > matched_target
            {
                matched_target = out.value;
            }
        }
    }

    if matched_target == 0 {
        return 0;
    }

    let passes_gate = if price_usd > 0.0 {
        matched_target as f64 * price_usd / 100_000_000.0
            >= ROUND_NUMBER_MIN_USD
    } else {
        matched_target >= ROUND_NUMBER_PRE_MARKET_SATS
    };

    if passes_gate {
        matched_target
    } else {
        0
    }
}

/// Backwards-compatible wrapper used by `zmq_subscriber::enrich_tx` and legacy
/// tests. Delegates directly to [`classify_tx`] with a default tip-era context.
pub fn classify_notable(
    parsed: &ParsedTx,
    fee: u64,
    fee_rate: f64,
    price_usd: f64,
) -> NotableFlags {
    let vsize = if parsed.computed_vsize > 0 {
        parsed.computed_vsize
    } else if fee_rate > 0.0 && fee > 0 {
        (fee as f64 / fee_rate).round().max(1.0) as u32
    } else {
        1
    };
    let view = parsed.to_tx_view(Some(fee), vsize);
    let ctx = ClassifyContext {
        height: TAPROOT_ACTIVATION_HEIGHT + 200_000,
        price_usd,
        baseline_sat_vb: 5.0,
    };
    classify_tx(&view, &ctx, None).flags
}

// === Byte & OP_RETURN helpers ===

/// True if a raw witness item contains the Ordinals inscription envelope header.
/// Kept for compatibility; callers with the full witness stack should prefer
/// [`script_parse::parse_inscriptions_from_witness`].
pub fn has_inscription_marker(witness_item: &[u8]) -> bool {
    witness_item.len() >= INSCRIPTION_ENVELOPE.len()
        && witness_item
            .windows(INSCRIPTION_ENVELOPE.len())
            .any(|w| w == INSCRIPTION_ENVELOPE)
}

/// Extract a clean human-readable message from a full `OP_RETURN` scriptPubKey
/// byte slice (`spk[0] == 0x6a`).
///
/// 1. Calls `classifier::classify` to reject SegWit commitments, Runes
///    (`height >= 840_000`), Omni, and Counterparty.
/// 2. Extracts exact pushed slices via [`script_parse::extract_op_return_pushes`]
///    so push-length bytes (`0x20..=0x4b`, `0x4c`=`L`, etc.) NEVER corrupt the
///    decoded text.
/// 3. Applies the v2 protocol/bridge/DEX/JSON/bot denylist and natural-language
///    (Latin 2-word + vowel ratio, or CJK/Hangul) quality gate.
pub fn extract_readable_op_return(
    script_pubkey: &[u8],
    height: u64,
) -> Option<String> {
    if script_pubkey.first() != Some(&0x6a) || script_pubkey.len() < 4 {
        return None;
    }

    // Fast byte check + canonical protocol classifier reuse (when Sweep 16
    // upgrades classifier::classify with Counterparty RC4, this stays in sync).
    if classifier::classify_bytes(script_pubkey, height, None)
        != OpReturnType::DataCarrier
    {
        return None;
    }

    let pushes = script_parse::extract_op_return_pushes(script_pubkey)?;
    if pushes.is_empty() {
        return None;
    }

    // Join non-empty pushes with a single space.
    let mut joined = Vec::new();
    for push in pushes {
        if push.is_empty() {
            continue;
        }
        if !joined.is_empty() {
            joined.push(b' ');
        }
        joined.extend_from_slice(&push);
    }
    if joined.is_empty() {
        return None;
    }

    filter_human_message(&joined)
}

/// Filter already-unframed OP_RETURN push bytes for genuine human text.
/// Used directly by [`extract_readable_op_return`] and exposed for tests.
pub fn filter_human_message(raw_payload: &[u8]) -> Option<String> {
    let text = std::str::from_utf8(raw_payload).ok()?;
    let trimmed = text.trim();
    if trimmed.chars().count() < 6 {
        return None;
    }

    // Reject any control characters (newlines/tabs/NUL/etc. inside binary data).
    if trimmed.chars().any(|c| c.is_control()) {
        return None;
    }

    // Collapse runs of internal ASCII whitespace to single spaces.
    let normalized: String =
        trimmed.split_whitespace().collect::<Vec<_>>().join(" ");
    let char_count = normalized.chars().count();
    if char_count < 6 {
        return None;
    }

    // Protocol & automated memo denylist (checked on clean, uncorrupted text).
    if is_banned_protocol_memo(&normalized) {
        return None;
    }

    // Path 1: CJK / Kana / Hangul scripts (do not use spaces between words).
    let cjk_count = normalized.chars().filter(|&c| is_cjk_or_hangul(c)).count();
    if cjk_count >= 4 {
        return Some(
            normalized.chars().take(MAX_OP_RETURN_TEXT_CHARS).collect(),
        );
    }

    // Path 2: Space-delimited natural language (Latin, Cyrillic, Greek, etc.).
    let spaces = normalized.chars().filter(|&c| c == ' ').count();
    let non_space = char_count.saturating_sub(spaces);
    if spaces == 0 || non_space == 0 {
        return None;
    }

    let letters = normalized.chars().filter(|c| c.is_alphabetic()).count();
    // Require >= 65% alphabetic characters (excluding spaces).
    if letters * 100 < non_space * 65 {
        return None;
    }

    // Require at least 2 whitespace-separated words with >= 2 letters each.
    let alpha_words = normalized
        .split(' ')
        .filter(|w| w.chars().filter(|c| c.is_alphabetic()).count() >= 2)
        .count();
    if alpha_words < 2 {
        return None;
    }

    // Latin gibberish / substitution-cipher guard: require >= 15% vowels when
    // >= 6 ASCII Latin letters are present.
    let mut ascii_letters = 0usize;
    let mut ascii_vowels = 0usize;
    for b in normalized.bytes() {
        let low = b.to_ascii_lowercase();
        if low.is_ascii_lowercase() {
            ascii_letters += 1;
            if matches!(low, b'a' | b'e' | b'i' | b'o' | b'u' | b'y') {
                ascii_vowels += 1;
            }
        }
    }
    if ascii_letters >= 6 && ascii_vowels * 100 < ascii_letters * 15 {
        return None;
    }

    // Substitution-cipher / consonant-salad gibberish guard (e.g.
    // "#Rkliictbne laaxccny giccgpucaf t o."): if at least 2 ASCII words have
    // length >= 5 and >= 50% of those long words contain 4+ consecutive strict
    // consonants (excluding a/e/i/o/u/y), reject as cipher spam.
    let mut long_ascii_words = 0usize;
    let mut heavy_cluster_words = 0usize;
    for w in normalized.split(' ') {
        let letters_only: Vec<u8> = w
            .bytes()
            .filter(|b| b.is_ascii_alphabetic())
            .map(|b| b.to_ascii_lowercase())
            .collect();
        if letters_only.len() >= 5 {
            long_ascii_words += 1;
            let mut run = 0usize;
            let mut max_run = 0usize;
            for b in letters_only {
                if !matches!(b, b'a' | b'e' | b'i' | b'o' | b'u' | b'y') {
                    run += 1;
                    if run > max_run {
                        max_run = run;
                    }
                } else {
                    run = 0;
                }
            }
            if max_run >= 4 {
                heavy_cluster_words += 1;
            }
        }
    }
    if long_ascii_words >= 2 && heavy_cluster_words * 2 >= long_ascii_words {
        return None;
    }

    Some(normalized.chars().take(MAX_OP_RETURN_TEXT_CHARS).collect())
}

fn is_cjk_or_hangul(c: char) -> bool {
    matches!(
        c as u32,
        0x3040..=0x30ff // Hiragana + Katakana
            | 0x3400..=0x4dbf // CJK Extension A
            | 0x4e00..=0x9fff // CJK Unified Ideographs
            | 0xac00..=0xd7af // Hangul Syllables
    )
}

fn is_banned_protocol_memo(text: &str) -> bool {
    // JSON token mints (lucky-20, crc-20, ico-20, brc-20, pumpologia).
    if text.starts_with('{') || text.starts_with('[') {
        return true;
    }

    let low = text.to_ascii_lowercase();

    // Known protocol / bridge / DEX / bot prefixes.
    const BANNED_PREFIXES: &[&str] = &[
        "omni",
        "cntrprty",
        "rskblock:",
        "satflow",
        "trade+:",
        "secure+:",
        "swap:",
        "=:",
        "add:",
        "wd:",
        "out:",
        "migrate:",
        "consolidate",
        "utxo split",
        "shinpai-ai",
        "docproof",
        "stampery",
        "ascribe",
        "x2",
        "spk",
        "bbn",
    ];
    if BANNED_PREFIXES.iter().any(|p| low.starts_with(p)) {
        return true;
    }
    // Machine bridge prefixes `to:<ASSET>` / `from:<ASSET>` (without a space
    // after `:`; preserves natural prose like "To: Satoshi, thank you").
    if (low.starts_with("to:") && !low.starts_with("to: "))
        || (low.starts_with("from:") && !low.starts_with("from: "))
    {
        return true;
    }

    // Known cross-chain bridge / DEX / aggregator substrings.
    const BANNED_SUBSTRINGS: &[&str] = &[
        "=|lifi", "usdt(", "usdc(", "thor1", "maya1", ":to:", ":from:",
    ];
    if BANNED_SUBSTRINGS.iter().any(|s| low.contains(s)) {
        return true;
    }

    // Raw EVM address memo (`0x` followed by 40 hex chars).
    if contains_evm_address(&low) {
        return true;
    }

    false
}

fn contains_evm_address(low: &str) -> bool {
    let bytes = low.as_bytes();
    if bytes.len() < 42 {
        return false;
    }
    let mut i = 0;
    while i + 42 <= bytes.len() {
        if bytes[i] == b'0'
            && bytes[i + 1] == b'x'
            && bytes[i + 2..i + 42].iter().all(|b| b.is_ascii_hexdigit())
        {
            return true;
        }
        i += 1;
    }
    false
}

/// Legacy signature kept for tests/callers that pass raw bytes after `0x6a`:
/// prepends `0x6a` and delegates to [`extract_readable_op_return`] (falling
/// back to [`filter_human_message`] if `payload` was already unframed text in
/// synthetic unit tests).
pub fn extract_readable_text(payload: &[u8]) -> Option<String> {
    let mut spk = Vec::with_capacity(payload.len() + 1);
    spk.push(0x6a);
    spk.extend_from_slice(payload);
    if let Some(msg) =
        extract_readable_op_return(&spk, TAPROOT_ACTIVATION_HEIGHT + 200_000)
    {
        return Some(msg);
    }
    // If the caller passed bare unframed bytes (no pushdata length prefix),
    // still evaluate via `filter_human_message` so synthetic text inputs work.
    if payload.first().is_some_and(|&b| b >= 0x20)
        && script_parse::extract_op_return_pushes(&spk).is_none()
    {
        return filter_human_message(payload);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx_modern(price_usd: f64, baseline_sat_vb: f64) -> ClassifyContext {
        ClassifyContext {
            height: 950_000,
            price_usd,
            baseline_sat_vb,
        }
    }

    fn base_tx() -> TxView {
        TxView {
            txid: "aa".repeat(32),
            txid_bytes: Some([0xaa; 32]),
            inputs: vec![TxInputView {
                prev_outpoint: Some(Outpoint {
                    txid: [0x01; 32],
                    vout: 0,
                }),
                prevout_spk_hash: Some([0x10; 32]),
                prevout_value: Some(100_000),
                ..Default::default()
            }],
            outputs: vec![
                TxOutputView {
                    vout: 0,
                    value: 60_000,
                    spk_hash: [0x20; 32],
                    is_op_return: false,
                },
                TxOutputView {
                    vout: 1,
                    value: 35_000,
                    spk_hash: [0x21; 32],
                    is_op_return: false,
                },
            ],
            value: 95_000,
            max_output_value: 60_000,
            value_output_count: 2,
            non_dust_output_count: 2,
            input_count: 1,
            output_count: 2,
            fee: Some(5_000),
            vsize: 200,
            witness_bytes: 100,
            max_inscription_bytes: 0,
            inscription_mime: None,
            op_return_text: None,
            protocol_flags: 0,
            ..Default::default()
        }
    }

    // --- Whale + exact self-change + PeelTracker ---

    #[test]
    fn whale_subtracts_exact_same_spk_self_change() {
        // 500 BTC UTXO paying 2 BTC to recipient and 498 BTC back to SAME spk.
        let mut tx = base_tx();
        let exchange_spk = [0x99; 32];
        tx.inputs[0].prevout_spk_hash = Some(exchange_spk);
        tx.outputs = vec![
            TxOutputView {
                vout: 0,
                value: 200_000_000, // 2 BTC = $200k
                spk_hash: [0x22; 32],
                is_op_return: false,
            },
            TxOutputView {
                vout: 1,
                value: 49_800_000_000, // 498 BTC self-change
                spk_hash: exchange_spk,
                is_op_return: false,
            },
        ];
        tx.value = 50_000_000_000;
        tx.max_output_value = 49_800_000_000;

        let res = classify_tx(&tx, &ctx_modern(100_000.0, 2.0), None);
        assert_eq!(res.effective_value, 200_000_000);
        assert!(!res.flags.whale, "self-change must not trigger whale");
    }

    #[test]
    fn whale_preserves_standalone_1000btc_send_with_small_change() {
        // 1,005 BTC UTXO -> 1,000 BTC payment (new spk) + 5 BTC change (new spk).
        // Must NOT drop the 1,000 BTC payment!
        let mut tx = base_tx();
        tx.outputs = vec![
            TxOutputView {
                vout: 0,
                value: 100_000_000_000, // 1,000 BTC
                spk_hash: [0x30; 32],
                is_op_return: false,
            },
            TxOutputView {
                vout: 1,
                value: 500_000_000, // 5 BTC change
                spk_hash: [0x31; 32],
                is_op_return: false,
            },
        ];
        tx.value = 100_500_000_000;
        tx.max_output_value = 100_000_000_000;

        let mut tracker = PeelTracker::with_default_capacity();
        let res =
            classify_tx(&tx, &ctx_modern(65_000.0, 2.0), Some(&mut tracker));
        assert!(res.flags.whale);
        assert!(
            res.flags.round_number,
            "multi-tag preserves 1,000 BTC round_number"
        );
        assert_eq!(
            res.primary_type,
            Some("round_number"),
            "rarer-first priority"
        );
    }

    #[test]
    fn peel_tracker_subtracts_rotating_change_from_hop_2_onward() {
        let mut tracker = PeelTracker::with_default_capacity();
        let ctx = ctx_modern(65_000.0, 2.0);

        // Seed tx0 creates a 20,000 BTC UTXO (hop 0).
        let mut tx0 = base_tx();
        tx0.txid_bytes = Some([0x10; 32]);
        tx0.outputs = vec![TxOutputView {
            vout: 0,
            value: 2_000_000_000_000, // 20,000 BTC
            spk_hash: [0x40; 32],
            is_op_return: false,
        }];
        tx0.value = 2_000_000_000_000;
        tx0.output_count = 1;
        let r0 = classify_tx(&tx0, &ctx, Some(&mut tracker));
        assert!(r0.flags.whale);

        // Hop 1: spends tx0:0 -> 19,997 BTC (new spk) + 3 BTC (new spk).
        // Still hop_depth=1 (< 2), so NOT subtracted yet (protects 1-hop standalone sends).
        let mut tx1 = base_tx();
        tx1.txid_bytes = Some([0x11; 32]);
        tx1.inputs[0].prev_outpoint = Some(Outpoint {
            txid: [0x10; 32],
            vout: 0,
        });
        tx1.outputs = vec![
            TxOutputView {
                vout: 0,
                value: 1_999_700_000_000,
                spk_hash: [0x41; 32],
                is_op_return: false,
            },
            TxOutputView {
                vout: 1,
                value: 300_000_000,
                spk_hash: [0x42; 32],
                is_op_return: false,
            },
        ];
        tx1.value = 2_000_000_000_000;
        let r1 = classify_tx(&tx1, &ctx, Some(&mut tracker));
        assert_eq!(r1.effective_value, 2_000_000_000_000);

        // Hop 2: spends tx1:0 -> 19,994 BTC (new spk) + 3 BTC (new spk).
        // Now hop_depth == 2 -> 19,994 BTC continuation change IS subtracted!
        // Effective transfer = 3 BTC ($195k) -> NOT a whale!
        let mut tx2 = base_tx();
        tx2.txid_bytes = Some([0x12; 32]);
        tx2.inputs[0].prev_outpoint = Some(Outpoint {
            txid: [0x11; 32],
            vout: 0,
        });
        tx2.outputs = vec![
            TxOutputView {
                vout: 0,
                value: 1_999_400_000_000,
                spk_hash: [0x43; 32],
                is_op_return: false,
            },
            TxOutputView {
                vout: 1,
                value: 300_000_000,
                spk_hash: [0x44; 32],
                is_op_return: false,
            },
        ];
        tx2.value = 1_999_700_000_000;
        let r2 = classify_tx(&tx2, &ctx, Some(&mut tracker));
        assert_eq!(r2.effective_value, 300_000_000);
        assert!(
            !r2.flags.whale,
            "3 BTC peel off 20k BTC chain is not a whale"
        );
    }

    #[test]
    fn whale_1000_btc_fires_in_2011_low_price_and_pre_market() {
        let mut tx = base_tx();
        tx.outputs = vec![TxOutputView {
            vout: 0,
            value: 100_000_000_000, // 1,000 BTC
            spk_hash: [0x50; 32],
            is_op_return: false,
        }];
        tx.value = 100_000_000_000;
        tx.output_count = 1;

        let ctx_2011 = ClassifyContext {
            height: 130_000,
            price_usd: 5.0,
            baseline_sat_vb: 10.0,
        };
        assert!(classify_tx(&tx, &ctx_2011, None).flags.whale);

        let ctx_2010 = ClassifyContext {
            height: 57_043,
            price_usd: 0.0,
            baseline_sat_vb: 0.0,
        };
        assert!(classify_tx(&tx, &ctx_2010, None).flags.whale);
    }

    #[test]
    fn rbf_tracker_detects_single_multi_hop_multi_conflict_and_eviction() {
        let mut tracker = RbfTracker::new(4);
        let op1 = Outpoint {
            txid: [0xaa; 32],
            vout: 0,
        };
        let op2 = Outpoint {
            txid: [0xbb; 32],
            vout: 1,
        };
        let op3 = Outpoint {
            txid: [0xcc; 32],
            vout: 0,
        };

        let tx_a = "11".repeat(32);
        let tx_a2 = "22".repeat(32);
        let tx_b = "33".repeat(32);
        let tx_c = "44".repeat(32);

        assert!(tracker
            .record_mempool_tx(&tx_a, &[op1], 200, 200, 1000)
            .is_empty());
        assert!(tracker
            .record_mempool_tx(&tx_a2, &[op2], 300, 250, 1005)
            .is_empty());
        assert!(tracker
            .record_mempool_tx(&tx_a, &[op1], 200, 200, 1000)
            .is_empty());

        let reps_b =
            tracker.record_mempool_tx(&tx_b, &[op1, op2], 900, 300, 1020);
        assert_eq!(reps_b.len(), 2);
        assert_eq!(reps_b[0].replaced_txid, tx_a);
        assert_eq!(reps_b[0].replaced_fee, 200);
        assert_eq!(reps_b[1].replaced_txid, tx_a2);
        assert_eq!(reps_b[1].replaced_fee, 300);

        let reps_c = tracker.record_mempool_tx(&tx_c, &[op1], 1800, 300, 1050);
        assert_eq!(reps_c.len(), 1);
        assert_eq!(reps_c[0].replaced_txid, tx_b);
        assert_eq!(reps_c[0].replaced_fee, 900);
        assert_eq!(reps_c[0].replaced_first_seen, 1020);

        // `tx_b` was evicted when `tx_c` replaced it via `op1`; spending its
        // dropped sibling outpoint `op2` later must NOT falsely flag `tx_b` again.
        let tx_sibling = "54".repeat(32);
        assert!(tracker
            .record_mempool_tx(&tx_sibling, &[op2], 400, 200, 1060)
            .is_empty());

        tracker.remove_confirmed_txids(&[tx_c, tx_sibling]);
        let tx_d = "55".repeat(32);
        assert!(tracker
            .record_mempool_tx(&tx_d, &[op1, op3], 500, 200, 1100)
            .is_empty());

        for n in 0..8u8 {
            let id = format!("{:02x}", 0x60 + n).repeat(32);
            let op = Outpoint {
                txid: [0x60 + n; 32],
                vout: 0,
            };
            tracker.record_mempool_tx(
                &id,
                &[op],
                100,
                100,
                1200 + u64::from(n),
            );
        }
        assert!(tracker.len() <= 4);
    }

    // --- Fee outlier (2011 fixed-fee, 2017 zero-val sweep, Block 840k spike) ---

    #[test]
    fn fee_outlier_rejects_2011_cheap_high_satvb_default_fee() {
        let mut tx = base_tx();
        tx.fee = Some(1_000_000); // 0.01 BTC = $0.05 at $5/BTC, 5000 sat/vB
        tx.vsize = 200;
        let ctx = ClassifyContext {
            height: 130_000,
            price_usd: 5.0,
            baseline_sat_vb: 10.0,
        };
        assert!(!classify_tx(&tx, &ctx, None).flags.fee_outlier);
    }

    #[test]
    fn fee_outlier_rejects_2017_market_rate_zero_value_sweep() {
        // Real bug caught in 38-block calibration: 0.0509 BTC ($763) at 115 sat/vB
        // when market baseline was 123 sat/vB and output value == 0.
        let mut tx = base_tx();
        tx.value = 0;
        tx.outputs.clear();
        tx.fee = Some(5_090_000); // $763 at $15k
        tx.vsize = 44_260; // ~115 sat/vB
        let ctx = ClassifyContext {
            height: 500_000,
            price_usd: 15_000.0,
            baseline_sat_vb: 123.0,
        };
        assert!(!classify_tx(&tx, &ctx, None).flags.fee_outlier);
    }

    #[test]
    fn fee_outlier_rejects_2017_market_rate_1btc_consolidation_but_catches_blunder(
    ) {
        // Market-rate 1.2 BTC fee at 300 sat/vB when baseline is 250 sat/vB -> NOT outlier.
        let mut tx = base_tx();
        tx.fee = Some(120_000_000);
        tx.vsize = 400_000; // 300 sat/vB
        let ctx = ClassifyContext {
            height: 500_000,
            price_usd: 15_000.0,
            baseline_sat_vb: 250.0,
        };
        assert!(!classify_tx(&tx, &ctx, None).flags.fee_outlier);

        // Block 840,000 epic-sat bribe: 6.73 BTC at 3.6M sat/vB -> YES outlier!
        tx.fee = Some(673_200_000);
        tx.vsize = 187;
        let ctx_840k = ClassifyContext {
            height: 840_000,
            price_usd: 65_000.0,
            baseline_sat_vb: 2500.0,
        };
        assert!(classify_tx(&tx, &ctx_840k, None).flags.fee_outlier);
    }

    #[test]
    fn fee_outlier_catches_fat_finger_change_omission() {
        // User sends 0.01 BTC, forgets change and pays 0.05 BTC ($3,250) fee on 140 vB (357 sat/vB in 2 sat/vB market).
        let mut tx = base_tx();
        tx.value = 1_000_000;
        tx.fee = Some(5_000_000);
        tx.vsize = 140; // ~357 sat/vB (< 500 floor, >= 50 & >= 5*2, and fee >= 25% of input)
        let res = classify_tx(&tx, &ctx_modern(65_000.0, 2.0), None);
        assert!(res.flags.fee_outlier);
    }

    // --- Round number ---

    #[test]
    fn round_number_finds_non_max_output_and_excludes_coinjoin_and_above_target(
    ) {
        // 15.4321 BTC change + exact 10.00000000 BTC payment -> MUST match 10 BTC!
        let mut tx = base_tx();
        tx.outputs = vec![
            TxOutputView {
                vout: 0,
                value: 1_543_210_000,
                spk_hash: [1; 32],
                is_op_return: false,
            },
            TxOutputView {
                vout: 1,
                value: 1_000_000_000,
                spk_hash: [2; 32],
                is_op_return: false,
            },
        ];
        tx.value = 2_543_210_000;
        tx.max_output_value = 1_543_210_000;
        let res = classify_tx(&tx, &ctx_modern(65_000.0, 2.0), None);
        assert!(res.flags.round_number);
        assert_eq!(res.matched_output_value, 1_000_000_000);

        // CoinJoin with 5 equal 10 BTC outputs -> excluded.
        let mut cj = base_tx();
        cj.outputs = (0..5)
            .map(|i| TxOutputView {
                vout: i,
                value: 1_000_000_000,
                spk_hash: [i as u8; 32],
                is_op_return: false,
            })
            .collect();
        cj.output_count = 5;
        assert!(
            !classify_tx(&cj, &ctx_modern(65_000.0, 2.0), None)
                .flags
                .round_number
        );

        // 1-output sweep slightly BELOW 10 BTC (-500 sats) -> matches; slightly ABOVE (+500) -> rejected.
        let mut sweep_below = base_tx();
        sweep_below.output_count = 1;
        sweep_below.outputs = vec![TxOutputView {
            vout: 0,
            value: 999_999_500,
            spk_hash: [3; 32],
            is_op_return: false,
        }];
        assert!(
            classify_tx(&sweep_below, &ctx_modern(65_000.0, 2.0), None)
                .flags
                .round_number
        );

        let mut sweep_above = sweep_below;
        sweep_above.outputs[0].value = 1_000_000_500;
        assert!(
            !classify_tx(&sweep_above, &ctx_modern(65_000.0, 2.0), None)
                .flags
                .round_number
        );
    }

    // --- Large inscription ---

    #[test]
    fn peel_tracker_default_has_non_zero_capacity() {
        let mut tracker = PeelTracker::default();
        for i in 0..5u8 {
            tracker.insert(
                Outpoint {
                    txid: [i; 32],
                    vout: 0,
                },
                TrackedOutput {
                    sats: 100 * 100_000_000,
                    hop_depth: 1,
                    root_txid: [i; 32],
                },
            );
        }
        assert_eq!(
            tracker.len(),
            5,
            "PeelTracker::default() must use PEEL_TRACKER_CAPACITY, not 0"
        );
    }

    #[test]
    fn large_inscription_height_gated_and_single_envelope_only() {
        let mut tx = base_tx();
        tx.max_inscription_bytes = 120_000;

        // Pre-Taproot height -> never fires.
        let pre = ClassifyContext {
            height: 700_000,
            price_usd: 50_000.0,
            baseline_sat_vb: 5.0,
        };
        assert!(!classify_tx(&tx, &pre, None).flags.large_inscription);

        // Post-Taproot -> fires.
        let post = ClassifyContext {
            height: 800_000,
            price_usd: 30_000.0,
            baseline_sat_vb: 5.0,
        };
        assert!(classify_tx(&tx, &post, None).flags.large_inscription);

        // Batch reveal: 220 KB total witness across 103 inputs, max single envelope = 2 KB -> NOT large.
        tx.witness_bytes = 220_000;
        tx.max_inscription_bytes = 2_000;
        assert!(!classify_tx(&tx, &post, None).flags.large_inscription);
    }

    // --- Consolidation & Fan-out ---

    #[test]
    fn consolidation_and_fan_out_guards() {
        // 120 in -> 4 out (ratio 30x >= 25x, value 2 BTC) -> consolidation!
        let mut cons = base_tx();
        cons.input_count = 120;
        cons.output_count = 4;
        cons.value = 200_000_000;
        assert!(
            classify_tx(&cons, &ctx_modern(65_000.0, 2.0), None)
                .flags
                .consolidation
        );

        // 120 in -> 1 out dust sweep ($50 total) -> rejected.
        cons.output_count = 1;
        cons.value = 75_000;
        assert!(
            !classify_tx(&cons, &ctx_modern(65_000.0, 2.0), None)
                .flags
                .consolidation
        );

        // 600 in -> 1 out dust sweep -> accepted via extreme structural guard (>= 500 inputs).
        cons.input_count = 600;
        assert!(
            classify_tx(&cons, &ctx_modern(65_000.0, 2.0), None)
                .flags
                .consolidation
        );

        // 8 in -> 200 non-dust outs (ratio 25x >= 20x) -> fan_out!
        let mut fo = base_tx();
        fo.input_count = 8;
        fo.output_count = 201;
        fo.value_output_count = 200;
        fo.non_dust_output_count = 200;
        fo.value = 10_000_000;
        assert!(
            classify_tx(&fo, &ctx_modern(65_000.0, 2.0), None)
                .flags
                .fan_out
        );

        // Dust spray / BRC-20 batch mint: 400 x 546-sat dust outputs + 1 large
        // 0.088 BTC change output (mean > 10k sats, but non_dust_output_count == 1) -> REJECTED!
        fo.input_count = 1;
        fo.output_count = 401;
        fo.value_output_count = 401;
        fo.non_dust_output_count = 1;
        fo.value = 400 * 546 + 8_800_000;
        assert!(
            !classify_tx(&fo, &ctx_modern(65_000.0, 2.0), None)
                .flags
                .fan_out,
            "dust spray with large change output must not trigger fan_out"
        );
    }

    #[test]
    fn fee_outlier_excludes_intentional_inscription_dust_at_5x_but_catches_20x()
    {
        let mut tx = base_tx();
        tx.value = 546;
        tx.max_inscription_bytes = 2_280;
        tx.fee = Some(864_486); // $550 at $64k
        tx.vsize = 813; // ~1063 sat/vB = 5.2x baseline 204.7 (Block 840,000)
        let ctx = ClassifyContext {
            height: 840_000,
            price_usd: 64_000.0,
            baseline_sat_vb: 204.7,
        };
        assert!(
            !classify_tx(&tx, &ctx, None).flags.fee_outlier,
            "intentional dust-output inscription at 5x baseline must not trip fat_finger"
        );

        // At 25x baseline (> 20x), even an inscription triggers rate_outlier.
        tx.fee = Some(4_500_000); // ~5,535 sat/vB > 20 * 204.7
        assert!(classify_tx(&tx, &ctx, None).flags.fee_outlier);
    }

    #[test]
    fn op_return_allows_natural_prose_starting_with_oa_and_to_space() {
        let spk1 = make_op_return_spk(b"Oasis of freedom on Bitcoin");
        assert_eq!(
            extract_readable_op_return(&spk1, 950_000).as_deref(),
            Some("Oasis of freedom on Bitcoin")
        );
        let spk2 = make_op_return_spk(b"To: Satoshi, thank you for Bitcoin");
        assert_eq!(
            extract_readable_op_return(&spk2, 950_000).as_deref(),
            Some("To: Satoshi, thank you for Bitcoin")
        );
    }

    #[test]
    fn round_number_ignores_exact_same_spk_self_change_and_allows_sweep_with_op_return(
    ) {
        // Multi-output tx returning 100 BTC back to the exact same input spk -> NOT round_number!
        let mut tx = base_tx();
        let self_spk = [0x88; 32];
        tx.inputs[0].prevout_spk_hash = Some(self_spk);
        tx.outputs = vec![
            TxOutputView {
                vout: 0,
                value: 10_000_000_000,
                spk_hash: self_spk,
                is_op_return: false,
            },
            TxOutputView {
                vout: 1,
                value: 50_000,
                spk_hash: [0x22; 32],
                is_op_return: false,
            },
        ];
        tx.value = 10_000_050_000;
        tx.value_output_count = 2;
        tx.output_count = 2;
        assert!(
            !classify_tx(&tx, &ctx_modern(65_000.0, 2.0), None)
                .flags
                .round_number
        );

        // 1 value output (9.99998 BTC) + 1 OP_RETURN -> value_output_count == 1 -> matches 10 BTC!
        let mut sweep = base_tx();
        sweep.outputs = vec![
            TxOutputView {
                vout: 0,
                value: 999_998_000,
                spk_hash: [0x33; 32],
                is_op_return: false,
            },
            TxOutputView {
                vout: 1,
                value: 0,
                spk_hash: [0x44; 32],
                is_op_return: true,
            },
        ];
        sweep.output_count = 2;
        sweep.value_output_count = 1;
        assert!(
            classify_tx(&sweep, &ctx_modern(65_000.0, 2.0), None)
                .flags
                .round_number
        );
    }

    // --- OP_RETURN message extraction & filtering ---

    fn make_op_return_spk(msg: &[u8]) -> Vec<u8> {
        let mut spk = vec![0x6a];
        if msg.len() <= 75 {
            spk.push(msg.len() as u8);
        } else {
            spk.push(0x4c);
            spk.push(msg.len() as u8);
        }
        spk.extend_from_slice(msg);
        spk
    }

    #[test]
    fn op_return_extracts_clean_human_messages_without_push_byte_corruption() {
        let msg = b"HINKAL EXPLOIT NOTICE: whitehat deal, keep 10%. 72h.";
        let spk = make_op_return_spk(msg);
        assert_eq!(
            extract_readable_op_return(&spk, 950_000).as_deref(),
            Some("HINKAL EXPLOIT NOTICE: whitehat deal, keep 10%. 72h.")
        );

        // 79-byte OP_PUSHDATA1 message: must NOT have "LO" prefix!
        let msg79 = b"https://tinyurl.com/mrywt5te - Important legal notice concerning bitcoin assets";
        let spk79 = make_op_return_spk(msg79);
        assert_eq!(
            extract_readable_op_return(&spk79, 950_000).as_deref(),
            Some("https://tinyurl.com/mrywt5te - Important legal notice concerning bitcoin assets")
        );

        // Core 30 long OP_RETURN message (>200 chars, OP_PUSHDATA2) must NOT be clipped at 200 chars!
        let long_msg = b"The Refund Procedure Has Been Completed; Transfer Of Funds To Blockchain's Correspondent Wallet Due To A Mismatch Between The Sender's And Recipient's Wallet Types. The Combined Balances Of Wallet 1 And Wallet 2 Have Been Consolidated Into The Designated Recovery Output Without Further Delay.";
        assert!(long_msg.len() > 250);
        let mut spk_long = vec![0x6a, 0x4d];
        spk_long.extend_from_slice(&(long_msg.len() as u16).to_le_bytes());
        spk_long.extend_from_slice(long_msg);
        assert_eq!(
            extract_readable_op_return(&spk_long, 978_473).as_deref(),
            Some(std::str::from_utf8(long_msg).unwrap())
        );

        // Chinese UTF-8 message without spaces must pass!
        let zh = "比特币让世界更自由".as_bytes();
        let spk_zh = make_op_return_spk(zh);
        assert_eq!(
            extract_readable_op_return(&spk_zh, 950_000).as_deref(),
            Some("比特币让世界更自由")
        );
    }

    #[test]
    fn op_return_rejects_protocol_bridge_json_lifi_and_gibberish() {
        let banned: &[&[u8]] = &[
            br#"{"p":"lucky-20","op":"mine","tick":"LUCKY"}"#,
            b"SATFLOW",
            b"TRADE+:thor1kv82hf744j2sr0sax05rh2grsjsewjy6zuy8lr",
            b"to:USDT(TRON):TMJEiwQLpjy2MJNm6MwmDvXASGaEsbe7gy",
            b"wkO:to:USDT(TRON):TFWhQ9NUEnAosTyE1ynZtvz7MnMNQw52aJ",
            b"1a050f8;=|lifiDB y",
            b"CNTRPRTY00000001",
            b"omni000000000000001f",
            b"RSKBLOCK:0123456789abcdef",
            b"UTXO Split - Creating 1 UTXOs",
            b"#Rkliictbne laaxccny giccgpucaf t o.",
            b"0x1acdd00bb242e113a75ad2682dd86ef1bacfc900a53af6fa67a6cfcdaf62afb7",
        ];
        for payload in banned {
            let spk = make_op_return_spk(payload);
            assert_eq!(
                extract_readable_op_return(&spk, 950_000),
                None,
                "should reject {:?}",
                String::from_utf8_lossy(payload)
            );
        }
        // Runestone (OP_13) at height >= 840_000 must be rejected.
        let runestone = [
            0x6a, 0x5d, 0x0b, b'h', b'e', b'l', b'l', b'o', b' ', b'w', b'o',
            b'r', b'l', b'd',
        ];
        assert_eq!(extract_readable_op_return(&runestone, 840_000), None);
    }

    // --- Lookout v3: Dormant Coins, Non-Standard, Quantum-Safe ---

    #[test]
    fn dormant_coin_tiers_and_early_block_guard() {
        // 1. Satoshi-era 2009 P2PK coinbase spent in 2026 (#32,000 -> #978,500)
        //    with 3 recent dust inputs (real Dec 30 2009 50 BTC sweep shape).
        let mut tx = TxView {
            txid: "aa".repeat(32),
            inputs: vec![
                TxInputView {
                    prevout_value: Some(5_000_000_000),
                    prevout_height: Some(32_000),
                    prevout_coinbase: true,
                    prevout_script_type: Some(PrevoutScriptType::P2pk),
                    ..Default::default()
                },
                TxInputView {
                    prevout_value: Some(546),
                    prevout_height: Some(978_000),
                    prevout_coinbase: false,
                    prevout_script_type: Some(PrevoutScriptType::P2pkh),
                    ..Default::default()
                },
            ],
            value: 5_000_000_000,
            input_count: 2,
            output_count: 1,
            vsize: 705,
            is_confirmed: true,
            ..Default::default()
        };
        let ctx = ClassifyContext {
            height: 978_500,
            price_usd: 90_000.0,
            baseline_sat_vb: 2.0,
        };
        let cls = classify_tx(&tx, &ctx, None);
        assert!(cls.flags.dormant_coin);
        assert_eq!(cls.primary_type, Some("dormant_coin"));
        assert_eq!(cls.coin_age_blocks, 978_500 - 32_000);
        let meta: serde_json::Value =
            serde_json::from_str(cls.detail_meta.as_deref().unwrap()).unwrap();
        assert_eq!(meta["dormant_tier"], "satoshi_coinbase");
        assert_eq!(meta["origin_height"], 32_000);
        assert_eq!(meta["origin_coinbase"], true);

        // 2. Early-era 2009 same-week coinbase spend (<10y old) must NOT trigger
        //    during historical backfill.
        let early_ctx = ClassifyContext {
            height: 33_000,
            price_usd: 0.0,
            baseline_sat_vb: 0.0,
        };
        let early_cls = classify_tx(&tx, &early_ctx, None);
        assert!(!early_cls.flags.dormant_coin);

        // 3. 6-year-old 17.85 BTC spend (< 10y) must NOT trigger: only 10y+ counts as dormant.
        tx.inputs = vec![TxInputView {
            prevout_value: Some(1_785_311_468),
            prevout_height: Some(649_203),
            prevout_coinbase: false,
            prevout_script_type: Some(PrevoutScriptType::P2sh),
            ..Default::default()
        }];
        tx.value = 1_785_310_539;
        assert!(!classify_tx(&tx, &ctx, None).flags.dormant_coin);

        // 4. Multi-input sum for 10y+ tier: 4 x 0.3 BTC = 1.2 BTC (>= 1.0 BTC).
        tx.inputs = (0..4)
            .map(|_| TxInputView {
                prevout_value: Some(30_000_000),
                prevout_height: Some(978_500 - DORMANT_10Y_BLOCKS - 100),
                prevout_coinbase: false,
                prevout_script_type: Some(PrevoutScriptType::P2pkh),
                ..Default::default()
            })
            .collect();
        tx.value = 120_000_000;
        let cls_10y_multi = classify_tx(&tx, &ctx, None);
        assert!(cls_10y_multi.flags.dormant_coin);
        let meta_10y_multi: serde_json::Value =
            serde_json::from_str(cls_10y_multi.detail_meta.as_deref().unwrap())
                .unwrap();
        assert_eq!(meta_10y_multi["dormant_tier"], "10y_plus");
        assert_eq!(meta_10y_multi["dormant_sats"], 120_000_000);

        // 5. 10y+ P2PKH / P2PK floor guard: 0.5 BTC (< 1.0 BTC) does NOT fire,
        //    while 1.0 BTC DOES fire with its matching tier.
        tx.inputs = vec![TxInputView {
            prevout_value: Some(50_000_000),
            prevout_height: Some(978_500 - DORMANT_10Y_BLOCKS - 10),
            prevout_coinbase: false,
            prevout_script_type: Some(PrevoutScriptType::P2pk),
            ..Default::default()
        }];
        assert!(!classify_tx(&tx, &ctx, None).flags.dormant_coin);

        tx.inputs[0].prevout_value = Some(DORMANT_P2PK_MIN_SATS);
        let cls_p2pk = classify_tx(&tx, &ctx, None);
        assert!(cls_p2pk.flags.dormant_coin);
        let meta_p2pk: serde_json::Value =
            serde_json::from_str(cls_p2pk.detail_meta.as_deref().unwrap())
                .unwrap();
        assert_eq!(meta_p2pk["dormant_tier"], "p2pk_spend");
    }

    #[test]
    fn non_standard_is_confirmed_only_and_prioritized() {
        let mut tx = TxView {
            txid: "bb".repeat(32),
            version: Some(99),
            weight: MAX_STANDARD_TX_WEIGHT + 4,
            stripped_size: 64,
            is_confirmed: false,
            nonstandard_reasons: vec!["zero_fee_solo", "taproot_annex"],
            ..Default::default()
        };
        let ctx = ctx_modern(90_000.0, 2.0);
        // Unconfirmed mempool tx must NEVER flag non_standard.
        assert!(!classify_tx(&tx, &ctx, None).flags.non_standard);

        // Confirmed tx picks highest-priority reason (`taproot_annex`) and
        // preserves all reasons in `detail_meta.ns_reasons`.
        tx.is_confirmed = true;
        let cls = classify_tx(&tx, &ctx, None);
        assert!(cls.flags.non_standard);
        assert_eq!(cls.primary_type, Some("non_standard"));
        assert_eq!(cls.nonstandard_reason.as_deref(), Some("taproot_annex"));
        let meta: serde_json::Value =
            serde_json::from_str(cls.detail_meta.as_deref().unwrap()).unwrap();
        let arr = meta["ns_reasons"].as_array().unwrap();
        assert_eq!(arr[0], "taproot_annex");
        assert!(arr.iter().any(|v| v == "oversized_weight"));
        assert!(arr.iter().any(|v| v == "invalid_version"));
        assert!(arr.iter().any(|v| v == "undersized_tx"));
        assert!(arr.iter().any(|v| v == "zero_fee_solo"));
    }

    #[test]
    fn quantum_safe_takes_top_primary_priority_and_writes_detail_meta() {
        let tx = TxView {
            txid: "cc".repeat(32),
            is_confirmed: true,
            nonstandard_reasons: vec!["p2wsh_policy"],
            pq_match: Some(script_parse::PqScriptMatch {
                family: script_parse::PqScriptFamily::GrindPqP2wsh,
                script_bytes: 1_852,
                opcodes: 420,
                commitments: 12,
                checksig_ops: 12,
                hash_ops: 24,
            }),
            ..Default::default()
        };
        let cls = classify_tx(&tx, &ctx_modern(90_000.0, 2.0), None);
        assert!(cls.flags.quantum_safe);
        assert!(cls.flags.non_standard);
        assert_eq!(cls.primary_type, Some("quantum_safe"));
        assert_ne!(cls.flags_bits & TxFlags::QUANTUM_SAFE, 0);
        assert_ne!(cls.flags_bits & TxFlags::NON_STANDARD, 0);
        let meta: serde_json::Value =
            serde_json::from_str(cls.detail_meta.as_deref().unwrap()).unwrap();
        assert_eq!(meta["pq_family"], "grind_pq_p2wsh");
        assert_eq!(meta["pq_script_bytes"], 1_852);
        assert_eq!(meta["pq_commitments"], 12);
    }

    #[test]
    fn peel_tracker_compacts_spent_order_tombstones() {
        let mut tracker = PeelTracker::new(8);
        for i in 0u32..200 {
            let mut txid = [0u8; 32];
            txid[..4].copy_from_slice(&i.to_le_bytes());
            let op = Outpoint { txid, vout: 0 };
            tracker.insert(
                op,
                TrackedOutput {
                    sats: 100_000_000,
                    hop_depth: 1,
                    root_txid: txid,
                },
            );
            // Spend immediately so `entries.len()` stays 0 while `order` accumulates tombstones.
            tracker.entries.remove(&op);
        }
        assert!(
            tracker.order.len() <= tracker.capacity * 2 + 1,
            "order deque grew unbounded to {}",
            tracker.order.len()
        );
    }
}
