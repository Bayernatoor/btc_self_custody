//! Shared Phase 2 Heartbeat sync protocol and pure client mirror.
//!
//! This module intentionally depends only on `std`, `serde`, and `serde_json`
//! so the exact same wire types and state reducer compile cleanly into both
//! the SSR server binary and the `wasm32-unknown-unknown` hydrate bundle.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::fmt;

use serde::de::{self, SeqAccess, Visitor};
use serde::ser::SerializeSeq;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use super::block_projection::{
    BlockProjectionTier, NextBlockIndex, NextBlockProjection, NextBlockStatus,
    BLOCK_SPOTLIGHT_ALL_MASK,
};

/// Wire protocol version negotiated on every snapshot, delta, and resync frame.
pub const PROTOCOL_VERSION: u32 = 1;

/// Maximum number of canonical recent blocks retained by [`HeartbeatMirror`].
pub const MAX_RECENT_BLOCKS: usize = 144;

/// Maximum number of confirmed txid entries retained in the mirror's FIFO cache
/// (~3-4 mainnet blocks, ~150-350 KB gzipped when carried in a snapshot).
///
/// The companion `confirmed_order` queue is compacted whenever its length
/// exceeds `confirmed.len() + MAX_CONFIRMED_HISTORY`, bounding its worst-case
/// length to `<= 2 * MAX_CONFIRMED_HISTORY`.
pub const MAX_CONFIRMED_HISTORY: usize = 10_000;

/// Lossless decimal-string `u64` serde helper for JSON boundaries.
///
/// JavaScript `Number` loses integer precision above `2^53 - 1`, so revision
/// and sequence fields (`seq`, `latest_seq`) cross JSON as canonical decimal
/// strings while staying native `u64` in Rust.
pub mod u64_str {
    use std::fmt;

    use serde::de::{self, Visitor};
    use serde::{Deserializer, Serializer};

    pub fn serialize<S>(value: &u64, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        serializer.serialize_str(&value.to_string())
    }

    pub fn deserialize<'de, D>(deserializer: D) -> Result<u64, D::Error>
    where
        D: Deserializer<'de>,
    {
        struct U64StrVisitor;

        impl Visitor<'_> for U64StrVisitor {
            type Value = u64;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(
                    "a decimal string encoding an unsigned 64-bit integer",
                )
            }

            fn visit_str<E>(self, v: &str) -> Result<Self::Value, E>
            where
                E: de::Error,
            {
                if v.is_empty() || !v.bytes().all(|b| b.is_ascii_digit()) {
                    return Err(E::custom(format!(
                        "invalid u64 decimal string: {v:?}"
                    )));
                }
                v.parse::<u64>()
                    .map_err(|_| E::custom(format!("u64 out of range: {v:?}")))
            }
        }

        deserializer.deserialize_str(U64StrVisitor)
    }
}

/// Completeness of the server's observed mempool membership relative to Core.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum Coverage {
    Complete,
    Partial { reason: String },
    Unknown { reason: String },
}

impl Default for Coverage {
    fn default() -> Self {
        Self::Unknown {
            reason: "uninitialized".to_string(),
        }
    }
}

impl Coverage {
    pub fn is_complete(&self) -> bool {
        matches!(self, Self::Complete)
    }

    pub fn reason(&self) -> Option<&str> {
        match self {
            Self::Complete => None,
            Self::Partial { reason } | Self::Unknown { reason } => {
                Some(reason.as_str())
            }
        }
    }
}

/// Node-reported aggregate mempool counters (for example from `getmempoolinfo`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct NodeMempoolAggregate {
    pub tx_count: u64,
    pub vbytes: u64,
    pub observed_at: u64,
    pub stale: bool,
}

fn is_zero_u64(v: &u64) -> bool {
    *v == 0
}

/// A newly observed block whose full canonical summary is still in flight.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingBlock {
    pub hash: String,
    pub observed_at: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub height: Option<u64>,
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    pub observed_order: u64,
}

/// A confirmed canonical block summary on the Heartbeat timeline.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CanonicalBlock {
    pub height: u64,
    pub hash: String,
    pub timestamp: u64,
    pub tx_count: u64,
    pub total_fees: u64,
    pub size: u64,
    pub weight: u64,
    pub observed_at: u64,
    /// Identified mining pool or solo miner from coinbase, when available.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub miner: Option<String>,
}

/// Notable and protocol/X-Ray transaction bitmask stored in a single `u32`.
///
/// Bits `0..=6` are notable structural/economic markers (unchanged wire positions).
/// Bits `7..=17` carry objective protocol & script telemetry for Mempool X-Ray,
/// with explicit `META_KNOWN` (`getrawmempool` / `getmempoolentry` / `rawtx`) and
/// `SCRIPT_PARSED` (`rawtx` script/witness scan) honesty markers so UI ratios
/// never misrepresent cold-boot or unenriched transactions.
#[derive(
    Clone,
    Copy,
    Debug,
    Default,
    PartialEq,
    Eq,
    PartialOrd,
    Ord,
    Hash,
    Serialize,
    Deserialize,
)]
#[serde(transparent)]
pub struct TxFlags(pub u32);

impl TxFlags {
    pub const NONE: u32 = 0;
    // Notable flags (bits 0..=6 + bits 20..=22, preserved identically for JS compatibility)
    pub const WHALE: u32 = 1 << 0;
    pub const FEE_OUTLIER: u32 = 1 << 1;
    pub const CONSOLIDATION: u32 = 1 << 2;
    pub const FAN_OUT: u32 = 1 << 3;
    pub const LARGE_INSCRIPTION: u32 = 1 << 4;
    // bit 5 (1 << 5 = 32): retired `round_number` category — never reuse so
    // historical SQLite rows carrying bit 5 cannot collide before purge.
    pub const OP_RETURN_MSG: u32 = 1 << 6;
    pub const NOTABLE_MASK: u32 = Self::WHALE
        | Self::FEE_OUTLIER
        | Self::CONSOLIDATION
        | Self::FAN_OUT
        | Self::LARGE_INSCRIPTION
        | Self::OP_RETURN_MSG
        | Self::DORMANT_COIN
        | Self::NON_STANDARD
        | Self::QUANTUM_SAFE
        | Self::TAPSCRIPT_VM;
    pub const ALL: u32 = Self::NOTABLE_MASK;

    // Protocol & X-Ray flags (bits 7..=17)
    /// Signals BIP-125 Replace-By-Fee (from `getrawmempool`, `getmempoolentry`, or `rawtx`).
    pub const RBF: u32 = 1 << 7;
    /// Uses SegWit witness serialization (`wtxid != txid` or `rawtx` witness flag).
    pub const SEGWIT: u32 = 1 << 8;
    /// Set whenever `RBF`/`SEGWIT` were observed, so `!SEGWIT` honestly means Legacy
    /// rather than an unenriched `sequence A` placeholder.
    pub const META_KNOWN: u32 = 1 << 9;
    /// Set when `parse_raw_tx` inspected the raw transaction's version, scripts,
    /// and witness items (persisted across restarts in `mempool_txs.tx_flags`).
    pub const SCRIPT_PARSED: u32 = 1 << 10;
    /// Contains a Taproot P2TR output (`OP_1 <32-byte key>`).
    pub const TAPROOT: u32 = 1 << 11;
    /// Contains a Pay-to-Anchor output (`OP_1 PUSH2 0x4e73`, Core 28 ephemeral anchor).
    pub const P2A: u32 = 1 << 12;
    /// Version 3 / TRUC transaction (BIP-431).
    pub const V3_TRUC: u32 = 1 << 13;
    /// Contains any `OP_RETURN` (`0x6a`) output.
    pub const OP_RETURN: u32 = 1 << 14;
    /// Contains a Runes runestone (`OP_RETURN OP_13`, `0x6a 0x5d`).
    pub const RUNES: u32 = 1 << 15;
    /// Contains an Ordinals inscription witness envelope (`00 63 03 "ord"`).
    pub const INSCRIPTION: u32 = 1 << 16;
    /// Reveals a multisig script (P2WSH/P2SH `OP_CHECKMULTISIG[VERIFY]` spend,
    /// Tapscript `OP_CHECKSIGADD`, or bare multisig output).
    pub const MULTISIG: u32 = 1 << 17;
    /// Belongs to an active multi-tx unconfirmed mempool package
    /// (`ancestorcount > 1 || descendantcount > 1`).
    pub const PACKAGE: u32 = 1 << 18;
    /// Provably entered via BIP-331 1P1C package relay (0-fee parent rescued by
    /// a paying child, or child paying 100% of a 0-fee parent's package fee).
    pub const PACKAGE_1P1C: u32 = 1 << 19;
    /// Ancient/dormant UTXO spend (10y+ Satoshi-era/P2PK coinbase of any value,
    /// 10y+ P2PK spend >= 1 BTC, or 10y+ spend of any script >= 1 BTC).
    pub const DORMANT_COIN: u32 = 1 << 20;
    /// Confirmed transaction violating Bitcoin Core default `IsStandardTx()` policy.
    pub const NON_STANDARD: u32 = 1 << 21;
    /// Script-level post-quantum construction (Grind-PQ P2WSH, PQB, QSB / Winternitz).
    pub const QUANTUM_SAFE: u32 = 1 << 22;
    /// Non-zero-fee CPFP fee-bump rescue where a child lifts the effective
    /// package fee rate by at least 1.5x and +1.0 sat/vB over the parent rate.
    pub const PACKAGE_CPFP: u32 = 1 << 23;
    /// Multi-hop unconfirmed chain or cluster of 3+ transactions
    /// (`ancestorcount + descendantcount > 3`).
    pub const PACKAGE_CHAIN: u32 = 1 << 24;
    /// Equal-output CoinJoin transaction (`>= 5` inputs, balanced 1:5..5:1 I/O
    /// ratio, no `OP_RETURN`/inscriptions, zero output script reuse, and `>= 5`
    /// equal spendable outputs of at least `10,000` sats, matching
    /// `detect_coinjoin`).
    pub const COINJOIN: u32 = 1 << 25;
    /// Tapscript (`P2TR`) hash-ladder / BitVM2 / Winternitz ZK verifier spend.
    /// Separated from `QUANTUM_SAFE` because `P2TR` exposes a secp256k1 key-path
    /// and BitVM2 uses Winternitz OTS for state passing, not PQ custody.
    pub const TAPSCRIPT_VM: u32 = 1 << 26;
    /// Novel structural script template modifier: set when a transaction's
    /// fingerprinted witness/script template had `< 5` prior sightings across
    /// chain history (after historical backfill readiness). Modifier only —
    /// preserves the underlying `QUANTUM_SAFE` / `TAPSCRIPT_VM` primary type.
    pub const NOVEL_SCRIPT: u32 = 1 << 27;

    pub const fn new(bits: u32) -> Self {
        Self(bits)
    }

    pub const fn bits(self) -> u32 {
        self.0
    }

    pub const fn has(self, mask: u32) -> bool {
        (self.0 & mask) == mask
    }

    pub const fn contains(bits: u32, mask: u32) -> bool {
        (bits & mask) == mask
    }

    pub const fn is_notable(bits: u32) -> bool {
        (bits & Self::NOTABLE_MASK) != 0
    }

    /// Build the `META_KNOWN` + `RBF` + `SEGWIT` bits from Core mempool RPC metadata.
    pub const fn from_mempool_meta(is_rbf: bool, is_segwit: bool) -> u32 {
        Self::from_mempool_entry(is_rbf, is_segwit, false, false, false, false)
    }

    /// Build `META_KNOWN` + `RBF` + `SEGWIT` + package membership bits from Core
    /// `getrawmempool true` / `getmempoolentry` RPC metadata.
    pub const fn from_mempool_entry(
        is_rbf: bool,
        is_segwit: bool,
        is_package: bool,
        is_1p1c: bool,
        is_cpfp: bool,
        is_chain: bool,
    ) -> u32 {
        let mut bits = Self::META_KNOWN;
        if is_rbf {
            bits |= Self::RBF;
        }
        if is_segwit {
            bits |= Self::SEGWIT;
        }
        if is_package || is_1p1c || is_cpfp || is_chain {
            bits |= Self::PACKAGE;
        }
        if is_1p1c {
            bits |= Self::PACKAGE_1P1C;
        }
        if is_cpfp {
            bits |= Self::PACKAGE_CPFP;
        }
        if is_chain {
            bits |= Self::PACKAGE_CHAIN;
        }
        bits
    }

    #[allow(clippy::too_many_arguments)]
    pub const fn from_bools(
        whale: bool,
        fee_outlier: bool,
        consolidation: bool,
        fan_out: bool,
        large_inscription: bool,
        op_return_msg: bool,
    ) -> u32 {
        let mut bits = 0u32;
        if whale {
            bits |= Self::WHALE;
        }
        if fee_outlier {
            bits |= Self::FEE_OUTLIER;
        }
        if consolidation {
            bits |= Self::CONSOLIDATION;
        }
        if fan_out {
            bits |= Self::FAN_OUT;
        }
        if large_inscription {
            bits |= Self::LARGE_INSCRIPTION;
        }
        if op_return_msg {
            bits |= Self::OP_RETURN_MSG;
        }
        bits
    }

    pub fn from_notable_type(notable_type: Option<&str>) -> u32 {
        match notable_type {
            Some("whale") => Self::WHALE,
            Some("fee_outlier") => Self::FEE_OUTLIER,
            Some("consolidation") => Self::CONSOLIDATION,
            Some("fan_out") => Self::FAN_OUT,
            Some("large_inscription") => Self::LARGE_INSCRIPTION,
            Some("op_return_msg") => Self::OP_RETURN_MSG,
            Some("dormant_coin") => Self::DORMANT_COIN,
            Some("non_standard") => Self::NON_STANDARD,
            Some("quantum_safe") => Self::QUANTUM_SAFE,
            Some("tapscript_vm") => Self::TAPSCRIPT_VM,
            _ => Self::NONE,
        }
    }
}

impl From<u32> for TxFlags {
    fn from(bits: u32) -> Self {
        Self(bits)
    }
}

impl From<TxFlags> for u32 {
    fn from(flags: TxFlags) -> Self {
        flags.0
    }
}

/// Compact wire representation of an unconfirmed mempool transaction.
///
/// Serializes as a compact JSON array tuple:
/// `[txid, first_seen, fee, vsize, value, flags, op_return_text, observed_order]`
/// with trailing `None` / default `0` fields omitted so 150k-tx snapshots stay
/// compact in memory and over the wire.
///
/// Exact integer options preserve the distinction between pending/unknown
/// details (`None` / `null`) and verified zero (`Some(0)` / `0`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CompactTx {
    pub txid: String,
    pub first_seen: u64,
    pub fee: Option<u64>,
    pub vsize: Option<u32>,
    pub value: Option<u64>,
    pub flags: u32,
    pub op_return_text: Option<String>,
    pub observed_order: u64,
}

impl CompactTx {
    /// Construct a member whose fee/vsize/value details have not arrived yet.
    pub fn pending(txid: String, first_seen: u64) -> Self {
        Self {
            txid,
            first_seen,
            fee: None,
            vsize: None,
            value: None,
            flags: TxFlags::NONE,
            op_return_text: None,
            observed_order: 0,
        }
    }

    /// True once fee, vsize, and value are all populated.
    pub fn has_details(&self) -> bool {
        self.fee.is_some() && self.vsize.is_some() && self.value.is_some()
    }

    /// Fee rate in sat/vB when both fee and a non-zero vsize are known.
    pub fn fee_rate_sat_per_vb(&self) -> Option<f64> {
        let fee = self.fee?;
        let vsize = self.vsize?;
        (vsize > 0).then(|| fee as f64 / f64::from(vsize))
    }

    /// Merge details-only metadata onto this transaction in place.
    ///
    /// Never pulls a known `first_seen > 0` earlier from a second clock, so
    /// cross-clock reconcile hydration cannot churn timestamps and a
    /// re-admitted transaction cannot inherit an older lifetime's timestamp.
    pub(crate) fn apply_hydration(
        &mut self,
        entry: &TxMetadataHydration,
    ) -> bool {
        let mut changed = false;
        if let Some(fee) = entry.fee {
            if self.fee != Some(fee) {
                self.fee = Some(fee);
                changed = true;
            }
        }
        if let Some(vsize) = entry.vsize {
            if self.vsize != Some(vsize) {
                self.vsize = Some(vsize);
                changed = true;
            }
        }
        if let Some(value) = entry.value {
            if self.value != Some(value) {
                self.value = Some(value);
                changed = true;
            }
        }
        let merged_flags = self.flags | entry.flags;
        if merged_flags != self.flags {
            self.flags = merged_flags;
            changed = true;
        }
        if let Some(text) = &entry.op_return_text {
            if self.op_return_text.as_ref() != Some(text) {
                self.op_return_text = Some(text.clone());
                changed = true;
            }
        }
        if let Some(ts) = entry.first_seen {
            if self.first_seen == 0 && ts > 0 {
                self.first_seen = ts;
                changed = true;
            }
        }
        changed
    }
}

impl Serialize for CompactTx {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        let len = if self.observed_order != 0 {
            8
        } else if self.op_return_text.is_some() {
            7
        } else if self.flags != 0 {
            6
        } else if self.value.is_some() {
            5
        } else if self.vsize.is_some() {
            4
        } else if self.fee.is_some() {
            3
        } else {
            2
        };

        let mut seq = serializer.serialize_seq(Some(len))?;
        seq.serialize_element(&self.txid)?;
        seq.serialize_element(&self.first_seen)?;
        if len >= 3 {
            seq.serialize_element(&self.fee)?;
        }
        if len >= 4 {
            seq.serialize_element(&self.vsize)?;
        }
        if len >= 5 {
            seq.serialize_element(&self.value)?;
        }
        if len >= 6 {
            seq.serialize_element(&self.flags)?;
        }
        if len >= 7 {
            seq.serialize_element(&self.op_return_text)?;
        }
        if len >= 8 {
            seq.serialize_element(&self.observed_order)?;
        }
        seq.end()
    }
}

impl<'de> Deserialize<'de> for CompactTx {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        struct CompactTxVisitor;

        impl<'de> Visitor<'de> for CompactTxVisitor {
            type Value = CompactTx;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(
                    "a JSON array [txid, first_seen, fee?, vsize?, value?, flags?, op_return_text?, observed_order?]",
                )
            }

            fn visit_seq<A>(self, mut seq: A) -> Result<Self::Value, A::Error>
            where
                A: SeqAccess<'de>,
            {
                let txid: String = seq
                    .next_element()?
                    .ok_or_else(|| de::Error::invalid_length(0, &self))?;
                let first_seen: u64 = seq
                    .next_element()?
                    .ok_or_else(|| de::Error::invalid_length(1, &self))?;
                let fee: Option<u64> = seq.next_element()?.flatten();
                let vsize: Option<u32> = seq.next_element()?.flatten();
                let value: Option<u64> = seq.next_element()?.flatten();
                let flags: u32 =
                    seq.next_element::<Option<u32>>()?.flatten().unwrap_or(0);
                let op_return_text: Option<String> =
                    seq.next_element()?.flatten();
                let observed_order: u64 =
                    seq.next_element::<Option<u64>>()?.flatten().unwrap_or(0);

                if seq.next_element::<serde::de::IgnoredAny>()?.is_some() {
                    return Err(de::Error::invalid_length(9, &self));
                }

                Ok(CompactTx {
                    txid,
                    first_seen,
                    fee,
                    vsize,
                    value,
                    flags,
                    op_return_text,
                    observed_order,
                })
            }
        }

        deserializer.deserialize_seq(CompactTxVisitor)
    }
}

/// Bounded group of recently confirmed transaction IDs for a single block,
/// carried in snapshots so rejoining mirrors match continuous mirrors.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConfirmedBlock {
    pub hash: String,
    pub height: u64,
    pub txids: Vec<String>,
}

/// Full point-in-time state snapshot for bootstrapping or resyncing a mirror.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HeartbeatSnapshot {
    pub protocol_version: u32,
    pub stream_epoch: String,
    pub snapshot_id: String,
    #[serde(with = "u64_str")]
    pub seq: u64,
    pub generated_at: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node_observed_at: Option<u64>,
    pub coverage: Coverage,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node_mempool: Option<NodeMempoolAggregate>,
    #[serde(default)]
    pub pending_blocks: Vec<PendingBlock>,
    #[serde(default)]
    pub recent_blocks: Vec<CanonicalBlock>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub recent_confirmations: Vec<ConfirmedBlock>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_block: Option<NextBlockProjection>,
    #[serde(default)]
    pub transactions: Vec<CompactTx>,
}

/// Ordered incremental state transition emitted on the Heartbeat SSE stream.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HeartbeatDelta {
    pub protocol_version: u32,
    pub stream_epoch: String,
    #[serde(with = "u64_str")]
    pub seq: u64,
    pub observed_at: u64,
    pub kind: DeltaKind,
}

/// Tagged delta payload variants.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum DeltaKind {
    MembershipAdd {
        txid: String,
        first_seen: u64,
    },
    MembershipRemove {
        txids: Vec<String>,
    },
    TxDetails {
        txid: String,
        fee: u64,
        vsize: u32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        value: Option<u64>,
        flags: u32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        op_return_text: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        first_seen: Option<u64>,
    },
    BlockObserved {
        hash: String,
        observed_at: u64,
    },
    BlockDetails(CanonicalBlock),
    BlockInclusion {
        hash: String,
        height: u64,
        txids: Vec<String>,
    },
    BlockDisconnected {
        hash: String,
    },
    CoverageChanged {
        coverage: Coverage,
    },
    MetricsUpdated {
        node_mempool: Option<NodeMempoolAggregate>,
    },
    NextBlockUpdated {
        projection: Box<NextBlockProjection>,
    },
}

/// Control frame instructing clients to fetch a fresh snapshot.
///
/// Browser client contract on `resync_required`: immediately call `es.close()`,
/// fetch `/api/stats/heartbeat/snapshot`, install the snapshot, and open a new
/// `EventSource` at the snapshot's `(stream_epoch, seq)`. Never allow browser
/// `EventSource` auto-reconnect to reuse a stale `Last-Event-ID`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResyncRequired {
    pub protocol_version: u32,
    pub stream_epoch: String,
    pub reason: String,
    #[serde(with = "u64_str")]
    pub latest_seq: u64,
}

/// One version in a detected BIP-125 / full-RBF replacement chain, ordered
/// oldest (original broadcast) to newest (active or confirmed replacement).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RbfTimelineHop {
    pub txid: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fee: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vsize: Option<u32>,
    #[serde(default)]
    pub first_seen: u64,
    /// Unix timestamp when this version was superseded by the next hop
    /// (`None` for the final transaction in the chain).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replaced_at: Option<u64>,
}

impl RbfTimelineHop {
    /// Fee rate in sat/vB when both fee and a positive vsize are known.
    pub fn fee_rate_sat_per_vb(&self) -> Option<f64> {
        let fee = self.fee?;
        let vsize = self.vsize?;
        (vsize > 0).then(|| fee as f64 / f64::from(vsize))
    }
}

/// Complete RBF replacement summary attached to `/api/stats/tx/{txid}` and
/// `TxLookupStatus::Replaced` whenever a transaction was replaced or itself
/// replaced an earlier unconfirmed version.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RbfTimelineInfo {
    /// True if the queried txid was superseded by a later replacement.
    pub is_replaced: bool,
    /// True if the queried txid replaced an earlier unconfirmed txid.
    pub is_replacement: bool,
    /// Immediate successor txid if `is_replaced` is true.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replaced_by: Option<String>,
    /// Final (latest) txid at the tip of the replacement chain.
    pub final_txid: String,
    /// Live status of `final_txid`: `"unconfirmed"`, `"confirmed"`, or `"unknown"`.
    #[serde(default)]
    pub final_status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub final_block_height: Option<u64>,
    /// Timestamp when the queried txid was replaced (if `is_replaced`), or
    /// when it replaced its predecessor (if `is_replacement`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replaced_at: Option<u64>,
    /// Ordered replacement timeline from earliest broadcast to `final_txid`.
    #[serde(default)]
    pub timeline: Vec<RbfTimelineHop>,
}

/// Response payload for lightweight server-assisted transaction lookup
/// (`/api/stats/heartbeat/tx/{txid}`).
///
/// Adjacently tagged because `CompactTx` serializes as a JSON array tuple,
/// which serde cannot flatten into an internally tagged object.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", content = "data", rename_all = "snake_case")]
pub enum TxLookupStatus {
    Unconfirmed(CompactTx),
    Confirmed {
        txid: String,
        block_hash: String,
        block_height: u64,
    },
    Replaced {
        txid: String,
        rbf: RbfTimelineInfo,
    },
    Absent {
        coverage: Coverage,
    },
}

/// Error returned when [`HeartbeatMirror::install_snapshot`] rejects a snapshot.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MirrorError {
    UnsupportedProtocolVersion { expected: u32, got: u32 },
    EmptyStreamEpoch,
}

impl fmt::Display for MirrorError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnsupportedProtocolVersion { expected, got } => {
                write!(
                    f,
                    "unsupported protocol version: expected {expected}, got {got}"
                )
            }
            Self::EmptyStreamEpoch => {
                f.write_str("snapshot stream_epoch must not be empty")
            }
        }
    }
}

impl std::error::Error for MirrorError {}

/// Outcome of attempting to apply one [`HeartbeatDelta`] to [`HeartbeatMirror`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ApplyOutcome {
    Applied,
    DuplicateIgnored,
    ResyncNeeded(String),
}

/// Effective state transition emitted alongside [`ApplyOutcome::Applied`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ApplyEffect {
    MembershipAdd {
        txid: String,
        first_seen: u64,
    },
    MembershipRemove {
        txids: Vec<String>,
    },
    TxDetails {
        tx: CompactTx,
    },
    BlockObserved {
        hash: String,
        observed_at: u64,
    },
    BlockDetails(CanonicalBlock),
    BlockInclusion {
        hash: String,
        height: u64,
        confirmed_txids: Vec<String>,
    },
    BlockDisconnected {
        hash: String,
    },
    CoverageChanged {
        coverage: Coverage,
    },
    MetricsUpdated {
        node_mempool: Option<NodeMempoolAggregate>,
    },
    NextBlockUpdated {
        projection: Box<NextBlockProjection>,
    },
}

/// Details-only metadata used to hydrate existing [`HeartbeatMirror`] members
/// without admitting membership.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TxMetadataHydration {
    pub txid: String,
    pub first_seen: Option<u64>,
    pub fee: Option<u64>,
    pub vsize: Option<u32>,
    pub value: Option<u64>,
    pub flags: u32,
    pub op_return_text: Option<String>,
}

/// Result of searching [`HeartbeatMirror`] by full txid or hex prefix.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MirrorTxMatch {
    Unconfirmed(CompactTx),
    Confirmed {
        txid: String,
        block_hash: String,
        block_height: u64,
    },
}

/// Estimated queue depth ahead of an unconfirmed mempool transaction, combining
/// solo fee-rate depth (`fee / vsize`) with the server-computed package-aware
/// Block-1 template classification when available.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct QueuePosition {
    /// Unconfirmed transactions with a strictly higher solo fee rate.
    pub txs_ahead: u64,
    /// Total virtual bytes of those higher-fee transactions.
    pub vbytes_ahead: u64,
    /// Estimated confirmation target in blocks (`>= 1`, 998,000 vB/block
    /// matching Core's 3.992 MWU tx weight budget), counting
    /// `(vbytes_ahead + tx_vsize)` so boundary overflows round up honestly.
    pub est_blocks: u64,
    /// Unconfirmed transactions currently missing fee/vsize (excluded from the
    /// higher-fee count so callers can surface the caveat transparently).
    pub unenriched_count: u64,
    /// Package-aware Block-1 template classification from the latest
    /// [`NextBlockProjection`], if installed on the mirror.
    pub next_block_status: Option<NextBlockStatus>,
    /// Multi-block package-aware projection tier (`+1..=+4`, contested floor
    /// span, or `Later`), if a [`NextBlockProjection`] is installed.
    pub projected_block: Option<BlockProjectionTier>,
    /// Deepest projected block offset currently computed (`0` if no projection,
    /// otherwise `1..=4`) so `Later` copy stays truthful about the horizon.
    pub projected_horizon: u8,
}

/// Number of fixed fee-rate bands rendered on the Heartbeat canvas & legend:
/// `0 = Pending`, `1 = < 1`, `2 = 1-2`, `3 = 2-5`, `4 = 5-15`, `5 = 15-50`,
/// `6 = 50-100`, `7 = 100-300`, `8 = 300+`.
pub const FEE_BAND_COUNT: usize = 9;

/// Bitmask covering all `FEE_BAND_COUNT` fee bands (`0..=8`, bit `i = 1 << i`).
/// Multiple fee bands compose as an OR union (a tx only belongs to one band),
/// which then composes as an AND intersection with any active X-Ray filters.
pub const FEE_BAND_ALL_MASK: u16 = (1u16 << FEE_BAND_COUNT) - 1;

/// Per-band mempool transaction count and virtual-byte total.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FeeBandStat {
    pub tx_count: u64,
    pub vbytes: u64,
}

/// Live breakdown of the mirrored mempool across the 9 fixed canvas fee bands.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FeeBandSummary {
    pub bands: [FeeBandStat; FEE_BAND_COUNT],
}

/// Number of top-level Mempool X-Ray pills (ordered identically across Rust UI & Canvas JS):
/// `0 = RBF`, `1 = SegWit`, `2 = Legacy`, `3 = Taproot`, `4 = P2A`,
/// `5 = v3 / TRUC`, `6 = OP_RETURN`, `7 = Runes`, `8 = Inscriptions`,
/// `9 = Multisig`, `10 = Notables`, `11 = Packages`, `12 = CoinJoin`.
pub const XRAY_PILL_COUNT: usize = 13;

/// Total number of X-Ray filter bits across top-level pills (`0..13`),
/// contextual `Packages` sub-filters (`13 = 1P1C`, `14 = CPFP`, `15 = Chains`),
/// and contextual `Notables` sub-filters (`16..=25`).
pub const XRAY_FILTER_BIT_COUNT: usize = 26;

/// Bitmask constants for `Notables` (bit 10) and its contextual multi-select
/// sub-filters (bits `16..=25`, OR'd among themselves and AND'd with top pills).
pub const XRAY_NOTABLE_BIT_ALL: u32 = 1 << 10;
pub const XRAY_NOTABLE_SUB_COUNT: usize = 10;
pub const XRAY_NOTABLE_BIT_PQ: u32 = 1 << 16;
pub const XRAY_NOTABLE_BIT_TAPSCRIPT_VM: u32 = 1 << 17;
pub const XRAY_NOTABLE_BIT_NOVEL_SCRIPT: u32 = 1 << 18;
pub const XRAY_NOTABLE_BIT_WHALE: u32 = 1 << 19;
pub const XRAY_NOTABLE_BIT_DORMANT: u32 = 1 << 20;
pub const XRAY_NOTABLE_BIT_FEE_OUTLIER: u32 = 1 << 21;
pub const XRAY_NOTABLE_BIT_CONSOLIDATION: u32 = 1 << 22;
pub const XRAY_NOTABLE_BIT_FAN_OUT: u32 = 1 << 23;
pub const XRAY_NOTABLE_BIT_OP_RETURN_MSG: u32 = 1 << 24;
pub const XRAY_NOTABLE_BIT_LARGE_INSCRIPTION: u32 = 1 << 25;
pub const XRAY_NOTABLE_SUB_BITS: u32 = XRAY_NOTABLE_BIT_PQ
    | XRAY_NOTABLE_BIT_TAPSCRIPT_VM
    | XRAY_NOTABLE_BIT_NOVEL_SCRIPT
    | XRAY_NOTABLE_BIT_WHALE
    | XRAY_NOTABLE_BIT_DORMANT
    | XRAY_NOTABLE_BIT_FEE_OUTLIER
    | XRAY_NOTABLE_BIT_CONSOLIDATION
    | XRAY_NOTABLE_BIT_FAN_OUT
    | XRAY_NOTABLE_BIT_OP_RETURN_MSG
    | XRAY_NOTABLE_BIT_LARGE_INSCRIPTION;

/// Mapping `(xray_sub_bit, TxFlags bit)` for the 10 live mempool Notable
/// sub-filters, ordered identically to `XRaySummary::notable_counts`.
pub const XRAY_NOTABLE_SUB_FLAGS: [(u32, u32); XRAY_NOTABLE_SUB_COUNT] = [
    (XRAY_NOTABLE_BIT_PQ, TxFlags::QUANTUM_SAFE),
    (XRAY_NOTABLE_BIT_TAPSCRIPT_VM, TxFlags::TAPSCRIPT_VM),
    (XRAY_NOTABLE_BIT_NOVEL_SCRIPT, TxFlags::NOVEL_SCRIPT),
    (XRAY_NOTABLE_BIT_WHALE, TxFlags::WHALE),
    (XRAY_NOTABLE_BIT_DORMANT, TxFlags::DORMANT_COIN),
    (XRAY_NOTABLE_BIT_FEE_OUTLIER, TxFlags::FEE_OUTLIER),
    (XRAY_NOTABLE_BIT_CONSOLIDATION, TxFlags::CONSOLIDATION),
    (XRAY_NOTABLE_BIT_FAN_OUT, TxFlags::FAN_OUT),
    (XRAY_NOTABLE_BIT_OP_RETURN_MSG, TxFlags::OP_RETURN_MSG),
    (
        XRAY_NOTABLE_BIT_LARGE_INSCRIPTION,
        TxFlags::LARGE_INSCRIPTION,
    ),
];

/// Bitmask constants for `Packages` (bit 11) and its contextual sub-filters.
pub const XRAY_PKG_BIT_ALL: u32 = 1 << 11;
pub const XRAY_PKG_BIT_1P1C: u32 = 1 << 13;
pub const XRAY_PKG_BIT_CPFP: u32 = 1 << 14;
pub const XRAY_PKG_BIT_CHAIN: u32 = 1 << 15;
pub const XRAY_PKG_SUB_BITS: u32 =
    XRAY_PKG_BIT_1P1C | XRAY_PKG_BIT_CPFP | XRAY_PKG_BIT_CHAIN;

/// Live Mempool X-Ray counts with explicit inspection denominators so percentages
/// stay honest even right after a cold server boot.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct XRaySummary {
    /// Total unconfirmed transactions in the mirrored mempool.
    pub total_txs: u64,
    /// Transactions whose `RBF` / `SegWit` / `Legacy` / `Packages` metadata is known (`META_KNOWN`).
    pub meta_known_txs: u64,
    /// Transactions whose raw scripts & witness were parsed (`SCRIPT_PARSED`).
    pub script_parsed_txs: u64,
    /// Per-pill match counts ordered `0..XRAY_PILL_COUNT`.
    pub counts: [u64; XRAY_PILL_COUNT],
    /// Per-category live notable counts ordered identically to `XRAY_NOTABLE_SUB_FLAGS`.
    pub notable_counts: [u64; XRAY_NOTABLE_SUB_COUNT],
    /// Package sub-filter count: BIP-331 0-fee 1P1C rescues (`TxFlags::PACKAGE_1P1C`).
    pub pkg_1p1c_count: u64,
    /// Package sub-filter count: meaningful non-zero-fee CPFP boosts (`TxFlags::PACKAGE_CPFP`).
    pub pkg_cpfp_count: u64,
    /// Package sub-filter count: multi-hop 3+ tx unconfirmed chains (`TxFlags::PACKAGE_CHAIN`).
    pub pkg_chain_count: u64,
}

/// Map a transaction's raw `TxFlags` onto the `XRAY_NOTABLE_SUB_BITS` bitspace
/// (`bits 16..=25`), gated on `TxFlags::NOTABLE_MASK`.
pub const fn tx_notable_sub_mask(flags: u32) -> u32 {
    if (flags & TxFlags::NOTABLE_MASK) == 0 {
        return 0;
    }
    let mut m = 0u32;
    if (flags & TxFlags::QUANTUM_SAFE) != 0 {
        m |= XRAY_NOTABLE_BIT_PQ;
    }
    if (flags & TxFlags::TAPSCRIPT_VM) != 0 {
        m |= XRAY_NOTABLE_BIT_TAPSCRIPT_VM;
    }
    if (flags & TxFlags::NOVEL_SCRIPT) != 0 {
        m |= XRAY_NOTABLE_BIT_NOVEL_SCRIPT;
    }
    if (flags & TxFlags::WHALE) != 0 {
        m |= XRAY_NOTABLE_BIT_WHALE;
    }
    if (flags & TxFlags::DORMANT_COIN) != 0 {
        m |= XRAY_NOTABLE_BIT_DORMANT;
    }
    if (flags & TxFlags::FEE_OUTLIER) != 0 {
        m |= XRAY_NOTABLE_BIT_FEE_OUTLIER;
    }
    if (flags & TxFlags::CONSOLIDATION) != 0 {
        m |= XRAY_NOTABLE_BIT_CONSOLIDATION;
    }
    if (flags & TxFlags::FAN_OUT) != 0 {
        m |= XRAY_NOTABLE_BIT_FAN_OUT;
    }
    if (flags & TxFlags::OP_RETURN_MSG) != 0 {
        m |= XRAY_NOTABLE_BIT_OP_RETURN_MSG;
    }
    if (flags & TxFlags::LARGE_INSCRIPTION) != 0 {
        m |= XRAY_NOTABLE_BIT_LARGE_INSCRIPTION;
    }
    m
}

/// Evaluate whether a transaction with `flags` satisfies ALL selected top-level
/// pills and Package sub-filters in `pill_mask` (AND intersection), plus ANY
/// selected Notable sub-filter in `XRAY_NOTABLE_SUB_BITS` (OR union within
/// Notables). Empty mask matches everything.
///
/// Mirrors JS `txMatchesXRayMask` 1:1.
pub const fn xray_matches(flags: u32, pill_mask: u32) -> bool {
    if pill_mask == 0 {
        return true;
    }
    if (pill_mask & (1 << 0)) != 0 && (flags & TxFlags::RBF) == 0 {
        return false;
    }
    if (pill_mask & (1 << 1)) != 0 && (flags & TxFlags::SEGWIT) == 0 {
        return false;
    }
    if (pill_mask & (1 << 2)) != 0
        && ((flags & TxFlags::META_KNOWN) == 0
            || (flags & TxFlags::SEGWIT) != 0)
    {
        return false;
    }
    if (pill_mask & (1 << 3)) != 0 && (flags & TxFlags::TAPROOT) == 0 {
        return false;
    }
    if (pill_mask & (1 << 4)) != 0 && (flags & TxFlags::P2A) == 0 {
        return false;
    }
    if (pill_mask & (1 << 5)) != 0 && (flags & TxFlags::V3_TRUC) == 0 {
        return false;
    }
    if (pill_mask & (1 << 6)) != 0 && (flags & TxFlags::OP_RETURN) == 0 {
        return false;
    }
    if (pill_mask & (1 << 7)) != 0 && (flags & TxFlags::RUNES) == 0 {
        return false;
    }
    if (pill_mask & (1 << 8)) != 0 && (flags & TxFlags::INSCRIPTION) == 0 {
        return false;
    }
    if (pill_mask & (1 << 9)) != 0 && (flags & TxFlags::MULTISIG) == 0 {
        return false;
    }
    if (pill_mask & XRAY_NOTABLE_BIT_ALL) != 0
        && (flags & TxFlags::NOTABLE_MASK) == 0
    {
        return false;
    }
    let notable_sub = pill_mask & XRAY_NOTABLE_SUB_BITS;
    if notable_sub != 0 && (tx_notable_sub_mask(flags) & notable_sub) == 0 {
        return false;
    }
    if (pill_mask & XRAY_PKG_BIT_ALL) != 0 && (flags & TxFlags::PACKAGE) == 0 {
        return false;
    }
    if (pill_mask & (1 << 12)) != 0 && (flags & TxFlags::COINJOIN) == 0 {
        return false;
    }
    if (pill_mask & XRAY_PKG_BIT_1P1C) != 0
        && (flags & (TxFlags::PACKAGE | TxFlags::PACKAGE_1P1C))
            != (TxFlags::PACKAGE | TxFlags::PACKAGE_1P1C)
    {
        return false;
    }
    if (pill_mask & XRAY_PKG_BIT_CPFP) != 0
        && (flags & (TxFlags::PACKAGE | TxFlags::PACKAGE_CPFP))
            != (TxFlags::PACKAGE | TxFlags::PACKAGE_CPFP)
    {
        return false;
    }
    if (pill_mask & XRAY_PKG_BIT_CHAIN) != 0
        && (flags & (TxFlags::PACKAGE | TxFlags::PACKAGE_CHAIN))
            != (TxFlags::PACKAGE | TxFlags::PACKAGE_CHAIN)
    {
        return false;
    }
    true
}

/// Classify `(fee, vsize)` into one of the 9 fixed canvas fee bands using exact
/// integer arithmetic so boundary values (`1.0`, `2.0`, `5.0`, `15.0`, `50.0`,
/// `100.0`, `300.0`) never suffer floating-point drift.
pub fn fee_band_index(fee: Option<u64>, vsize: Option<u32>) -> usize {
    let (Some(f), Some(v)) = (fee, vsize) else {
        return 0;
    };
    if v == 0 {
        return 0;
    }
    let f = u128::from(f);
    let v = u128::from(v);
    if f < v {
        1
    } else if f < 2 * v {
        2
    } else if f < 5 * v {
        3
    } else if f < 15 * v {
        4
    } else if f < 50 * v {
        5
    } else if f < 100 * v {
        6
    } else if f < 300 * v {
        7
    } else {
        8
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct MirrorTx {
    tx: CompactTx,
    /// Process-local observation counter. Snapshot members start at 0; each
    /// live `MembershipAdd` and `BlockObserved` advances the counter so
    /// `BlockInclusion` never evicts a tx re-added after `BlockObserved`.
    observed_order: u64,
    /// Monotonic admission rank used solely to preserve sub-second arrival
    /// order (e.g. same-second peel chains) across snapshots and mirror
    /// re-layouts without affecting `BlockInclusion` cutoff semantics.
    order_rank: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct ConfirmedEntry {
    block_hash: String,
    block_height: u64,
    order: u64,
}

/// Snapshot-comparable observable state of a [`HeartbeatMirror`].
///
/// Two mirrors at the same `(stream_epoch, seq)` (one continuously applying
/// deltas and one rejoining from a mid-stream snapshot plus trailing deltas)
/// produce identical `ObservableState`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ObservableState {
    pub epoch: Option<String>,
    pub seq: u64,
    pub coverage: Coverage,
    pub node_mempool: Option<NodeMempoolAggregate>,
    pub next_block: Option<NextBlockProjection>,
    pub pending_blocks: Vec<PendingBlock>,
    pub recent_blocks: Vec<CanonicalBlock>,
    pub members: BTreeMap<String, CompactTx>,
    pub confirmed: BTreeMap<String, (String, u64)>,
    pub resync_reason: Option<String>,
}

/// Incrementally maintained O(1) aggregates over `HeartbeatMirror::members`.
///
/// Updated strictly via symmetric `add_tx` / `remove_tx` helpers on every
/// member insertion, removal, and metadata mutation so `mempool_breakdown`,
/// `fee_band_summary`, `known_vbytes`, `exact_vbytes`, `pending_details_count`,
/// and single-axis spotlight queries run in O(1) instead of scanning 50k+ txs.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct MirrorStats {
    fee_bands: FeeBandSummary,
    xray: XRaySummary,
    known_vbytes: u64,
    known_vsize_count: usize,
    pending_details_count: usize,
    raw_rbf_count: u64,
    raw_segwit_count: u64,
}

impl MirrorStats {
    fn add_tx(&mut self, tx: &CompactTx) {
        self.xray.total_txs += 1;
        let idx = fee_band_index(tx.fee, tx.vsize);
        self.fee_bands.bands[idx].tx_count += 1;
        if let Some(v) = tx.vsize {
            let v64 = u64::from(v);
            self.fee_bands.bands[idx].vbytes =
                self.fee_bands.bands[idx].vbytes.saturating_add(v64);
            self.known_vbytes = self.known_vbytes.saturating_add(v64);
            self.known_vsize_count += 1;
        }
        if !tx.has_details() {
            self.pending_details_count += 1;
        }
        let f = tx.flags;
        if (f & TxFlags::RBF) != 0 {
            self.raw_rbf_count += 1;
        }
        if (f & TxFlags::SEGWIT) != 0 {
            self.raw_segwit_count += 1;
        }
        if (f & TxFlags::META_KNOWN) != 0 {
            self.xray.meta_known_txs += 1;
            if (f & TxFlags::RBF) != 0 {
                self.xray.counts[0] += 1;
            }
            if (f & TxFlags::SEGWIT) != 0 {
                self.xray.counts[1] += 1;
            } else {
                self.xray.counts[2] += 1;
            }
        }
        if (f & TxFlags::SCRIPT_PARSED) != 0 {
            self.xray.script_parsed_txs += 1;
        }
        if (f & TxFlags::TAPROOT) != 0 {
            self.xray.counts[3] += 1;
        }
        if (f & TxFlags::P2A) != 0 {
            self.xray.counts[4] += 1;
        }
        if (f & TxFlags::V3_TRUC) != 0 {
            self.xray.counts[5] += 1;
        }
        if (f & TxFlags::OP_RETURN) != 0 {
            self.xray.counts[6] += 1;
        }
        if (f & TxFlags::RUNES) != 0 {
            self.xray.counts[7] += 1;
        }
        if (f & TxFlags::INSCRIPTION) != 0 {
            self.xray.counts[8] += 1;
        }
        if (f & TxFlags::MULTISIG) != 0 {
            self.xray.counts[9] += 1;
        }
        if (f & TxFlags::NOTABLE_MASK) != 0 {
            self.xray.counts[10] += 1;
            for (idx, &(_, tx_flag)) in
                XRAY_NOTABLE_SUB_FLAGS.iter().enumerate()
            {
                if (f & tx_flag) != 0 {
                    self.xray.notable_counts[idx] += 1;
                }
            }
        }
        if (f & TxFlags::PACKAGE) != 0 {
            self.xray.counts[11] += 1;
            if (f & TxFlags::PACKAGE_1P1C) != 0 {
                self.xray.pkg_1p1c_count += 1;
            }
            if (f & TxFlags::PACKAGE_CPFP) != 0 {
                self.xray.pkg_cpfp_count += 1;
            }
            if (f & TxFlags::PACKAGE_CHAIN) != 0 {
                self.xray.pkg_chain_count += 1;
            }
        }
        if (f & TxFlags::COINJOIN) != 0 {
            self.xray.counts[12] += 1;
        }
    }

    fn remove_tx(&mut self, tx: &CompactTx) {
        self.xray.total_txs = self.xray.total_txs.saturating_sub(1);
        let idx = fee_band_index(tx.fee, tx.vsize);
        self.fee_bands.bands[idx].tx_count =
            self.fee_bands.bands[idx].tx_count.saturating_sub(1);
        if let Some(v) = tx.vsize {
            let v64 = u64::from(v);
            self.fee_bands.bands[idx].vbytes =
                self.fee_bands.bands[idx].vbytes.saturating_sub(v64);
            self.known_vbytes = self.known_vbytes.saturating_sub(v64);
            self.known_vsize_count = self.known_vsize_count.saturating_sub(1);
        }
        if !tx.has_details() {
            self.pending_details_count =
                self.pending_details_count.saturating_sub(1);
        }
        let f = tx.flags;
        if (f & TxFlags::RBF) != 0 {
            self.raw_rbf_count = self.raw_rbf_count.saturating_sub(1);
        }
        if (f & TxFlags::SEGWIT) != 0 {
            self.raw_segwit_count = self.raw_segwit_count.saturating_sub(1);
        }
        if (f & TxFlags::META_KNOWN) != 0 {
            self.xray.meta_known_txs =
                self.xray.meta_known_txs.saturating_sub(1);
            if (f & TxFlags::RBF) != 0 {
                self.xray.counts[0] = self.xray.counts[0].saturating_sub(1);
            }
            if (f & TxFlags::SEGWIT) != 0 {
                self.xray.counts[1] = self.xray.counts[1].saturating_sub(1);
            } else {
                self.xray.counts[2] = self.xray.counts[2].saturating_sub(1);
            }
        }
        if (f & TxFlags::SCRIPT_PARSED) != 0 {
            self.xray.script_parsed_txs =
                self.xray.script_parsed_txs.saturating_sub(1);
        }
        if (f & TxFlags::TAPROOT) != 0 {
            self.xray.counts[3] = self.xray.counts[3].saturating_sub(1);
        }
        if (f & TxFlags::P2A) != 0 {
            self.xray.counts[4] = self.xray.counts[4].saturating_sub(1);
        }
        if (f & TxFlags::V3_TRUC) != 0 {
            self.xray.counts[5] = self.xray.counts[5].saturating_sub(1);
        }
        if (f & TxFlags::OP_RETURN) != 0 {
            self.xray.counts[6] = self.xray.counts[6].saturating_sub(1);
        }
        if (f & TxFlags::RUNES) != 0 {
            self.xray.counts[7] = self.xray.counts[7].saturating_sub(1);
        }
        if (f & TxFlags::INSCRIPTION) != 0 {
            self.xray.counts[8] = self.xray.counts[8].saturating_sub(1);
        }
        if (f & TxFlags::MULTISIG) != 0 {
            self.xray.counts[9] = self.xray.counts[9].saturating_sub(1);
        }
        if (f & TxFlags::NOTABLE_MASK) != 0 {
            self.xray.counts[10] = self.xray.counts[10].saturating_sub(1);
            for (idx, &(_, tx_flag)) in
                XRAY_NOTABLE_SUB_FLAGS.iter().enumerate()
            {
                if (f & tx_flag) != 0 {
                    self.xray.notable_counts[idx] =
                        self.xray.notable_counts[idx].saturating_sub(1);
                }
            }
        }
        if (f & TxFlags::PACKAGE) != 0 {
            self.xray.counts[11] = self.xray.counts[11].saturating_sub(1);
            if (f & TxFlags::PACKAGE_1P1C) != 0 {
                self.xray.pkg_1p1c_count =
                    self.xray.pkg_1p1c_count.saturating_sub(1);
            }
            if (f & TxFlags::PACKAGE_CPFP) != 0 {
                self.xray.pkg_cpfp_count =
                    self.xray.pkg_cpfp_count.saturating_sub(1);
            }
            if (f & TxFlags::PACKAGE_CHAIN) != 0 {
                self.xray.pkg_chain_count =
                    self.xray.pkg_chain_count.saturating_sub(1);
            }
        }
        if (f & TxFlags::COINJOIN) != 0 {
            self.xray.counts[12] = self.xray.counts[12].saturating_sub(1);
        }
    }
}

/// Lazy, incrementally maintained cache for solo projected-block spotlight
/// counts across any combination of Blocks `+1..=+4` (`block_mask: 1..=15`).
///
/// Each transaction is bucketed by its exact 4-bit
/// [`BlockProjectionTier::block_mask`] (`0..16`), so single blocks and
/// multi-block `ContestedFloor` spans compose with zero double-counting.
/// Stays invalid on the server (zero overhead) and resolves every subset query
/// in O(1) on the browser after the first solo block query.
#[derive(Debug)]
struct LazyBlockMaskCounts {
    valid: std::sync::atomic::AtomicBool,
    buckets: [std::sync::atomic::AtomicU64; 16],
}

impl Default for LazyBlockMaskCounts {
    fn default() -> Self {
        Self {
            valid: std::sync::atomic::AtomicBool::new(false),
            buckets: std::array::from_fn(|_| {
                std::sync::atomic::AtomicU64::new(0)
            }),
        }
    }
}

impl LazyBlockMaskCounts {
    #[inline]
    fn invalidate(&mut self) {
        self.valid
            .store(false, std::sync::atomic::Ordering::Release);
    }

    #[inline]
    fn is_valid(&self) -> bool {
        self.valid.load(std::sync::atomic::Ordering::Acquire)
    }

    #[inline]
    fn query(&self, block_mask: u8) -> Option<u64> {
        if !self.is_valid() {
            return None;
        }
        let mask = block_mask & BLOCK_SPOTLIGHT_ALL_MASK;
        let mut total = 0u64;
        for b in 1..16usize {
            if ((b as u8) & mask) != 0 {
                total = total.saturating_add(
                    self.buckets[b].load(std::sync::atomic::Ordering::Relaxed),
                );
            }
        }
        Some(total)
    }

    #[inline]
    fn populate(&self, counts: [u64; 16]) {
        for (slot, val) in self.buckets.iter().zip(counts) {
            slot.store(val, std::sync::atomic::Ordering::Relaxed);
        }
        self.valid.store(true, std::sync::atomic::Ordering::Release);
    }

    #[inline]
    fn adjust(&mut self, old_mask: u8, new_mask: u8) {
        let old = (old_mask & BLOCK_SPOTLIGHT_ALL_MASK) as usize;
        let new = (new_mask & BLOCK_SPOTLIGHT_ALL_MASK) as usize;
        if old == new || !self.is_valid() {
            return;
        }
        if old != 0 {
            let prev =
                self.buckets[old].load(std::sync::atomic::Ordering::Relaxed);
            self.buckets[old].store(
                prev.saturating_sub(1),
                std::sync::atomic::Ordering::Relaxed,
            );
        }
        if new != 0 {
            let prev =
                self.buckets[new].load(std::sync::atomic::Ordering::Relaxed);
            self.buckets[new].store(
                prev.saturating_add(1),
                std::sync::atomic::Ordering::Relaxed,
            );
        }
    }
}

/// Pure, deterministic client/server mirror of the Heartbeat protocol stream.
#[derive(Debug, Default)]
pub struct HeartbeatMirror {
    epoch: Option<String>,
    seq: u64,
    clock: u64,
    order_seq: u64,
    members: HashMap<String, MirrorTx>,
    stats: MirrorStats,
    block_observed_order: HashMap<String, u64>,
    pending_blocks: Vec<PendingBlock>,
    recent_blocks: Vec<CanonicalBlock>,
    confirmed: HashMap<String, ConfirmedEntry>,
    confirmed_order: VecDeque<(String, u64)>,
    confirmed_counter: u64,
    coverage: Coverage,
    node_mempool: Option<NodeMempoolAggregate>,
    next_block: Option<NextBlockIndex>,
    block_mask_match_counts: LazyBlockMaskCounts,
    resync_reason: Option<String>,
}

impl HeartbeatMirror {
    /// Atomically replace mirror state with a validated snapshot.
    ///
    /// On error, the mirror's prior coherent state is left untouched.
    pub fn install_snapshot(
        &mut self,
        snapshot: HeartbeatSnapshot,
    ) -> Result<(), MirrorError> {
        if snapshot.protocol_version != PROTOCOL_VERSION {
            return Err(MirrorError::UnsupportedProtocolVersion {
                expected: PROTOCOL_VERSION,
                got: snapshot.protocol_version,
            });
        }
        if snapshot.stream_epoch.is_empty() {
            return Err(MirrorError::EmptyStreamEpoch);
        }

        let preserve_snapshot_order = snapshot
            .transactions
            .windows(2)
            .all(|w| w[0].first_seen <= w[1].first_seen);
        let mut max_order = 0u64;
        let mut max_rank = 0u64;
        // All fallible validation has succeeded above: reuse `self.members` in
        // place instead of allocating a second simultaneous 120k-entry HashMap
        // (halves WASM linear-memory peak during resyncs).
        self.members.clear();
        self.members.reserve(snapshot.transactions.len());
        let mut stats = MirrorStats::default();
        for mut tx in snapshot.transactions {
            let order = tx.observed_order;
            tx.observed_order = 0;
            max_order = max_order.max(order);
            let order_rank = if preserve_snapshot_order && tx.first_seen > 0 {
                max_rank = max_rank.saturating_add(1);
                max_rank
            } else {
                0
            };
            stats.add_tx(&tx);
            if let Some(prev) = self.members.insert(
                tx.txid.clone(),
                MirrorTx {
                    tx,
                    observed_order: order,
                    order_rank,
                },
            ) {
                stats.remove_tx(&prev.tx);
            }
        }

        let mut recent_by_hash = HashMap::<String, CanonicalBlock>::new();
        for block in snapshot.recent_blocks {
            recent_by_hash.insert(block.hash.clone(), block);
        }
        let mut recent_blocks: Vec<CanonicalBlock> =
            recent_by_hash.into_values().collect();
        sort_and_cap_recent_blocks(&mut recent_blocks);

        let mut pending_by_hash = HashMap::<String, (PendingBlock, u64)>::new();
        for mut pending in snapshot.pending_blocks {
            if !recent_blocks.iter().any(|b| b.hash == pending.hash) {
                let order = pending.observed_order;
                pending.observed_order = 0;
                pending_by_hash.insert(pending.hash.clone(), (pending, order));
            }
        }
        let mut pending_orders = HashMap::with_capacity(pending_by_hash.len());
        let mut pending_blocks: Vec<PendingBlock> =
            Vec::with_capacity(pending_by_hash.len());
        for (hash, (pending, order)) in pending_by_hash {
            pending_orders.insert(hash, order);
            pending_blocks.push(pending);
        }
        sort_and_cap_pending_blocks(&mut pending_blocks);

        let mut block_observed_order =
            HashMap::with_capacity(pending_blocks.len() + recent_blocks.len());
        for pending in &pending_blocks {
            let order = pending_orders.get(&pending.hash).copied().unwrap_or(0);
            max_order = max_order.max(order);
            block_observed_order.insert(pending.hash.clone(), order);
        }
        for block in &recent_blocks {
            block_observed_order.insert(block.hash.clone(), 0);
        }

        self.epoch = Some(snapshot.stream_epoch);
        self.seq = snapshot.seq;
        self.clock = max_order;
        self.order_seq = max_rank;
        self.stats = stats;
        self.block_observed_order = block_observed_order;
        self.pending_blocks = pending_blocks;
        self.recent_blocks = recent_blocks;
        self.confirmed.clear();
        self.confirmed_order.clear();
        let conf_cap: usize = snapshot
            .recent_confirmations
            .iter()
            .map(|b| b.txids.len())
            .sum::<usize>()
            .min(MAX_CONFIRMED_HISTORY);
        if conf_cap > 0 {
            self.confirmed.reserve(conf_cap);
            self.confirmed_order.reserve(conf_cap);
        }
        self.confirmed_counter = 0;
        for block in snapshot.recent_confirmations {
            for txid in block.txids {
                if !self.members.contains_key(&txid) {
                    self.record_confirmed(
                        txid,
                        block.hash.clone(),
                        block.height,
                    );
                }
            }
        }
        self.coverage = snapshot.coverage;
        self.node_mempool = snapshot.node_mempool;
        self.next_block = snapshot.next_block.map(NextBlockIndex::new);
        self.block_mask_match_counts.invalidate();
        self.resync_reason = None;

        Ok(())
    }

    /// Apply a single sequenced delta frame without allocating an [`ApplyEffect`].
    ///
    /// Used by the server-side `HeartbeatStore` (which sequences and broadcasts
    /// deltas without needing UI effects) so `NextBlockUpdated`, `BlockInclusion`,
    /// and `MembershipRemove` avoid redundant deep clones and `Vec<String>`
    /// allocations on every delta.
    ///
    /// On protocol mismatch, epoch mismatch, uninitialized state, or sequence
    /// gap, sets `resync_reason`, preserves the last coherent state, and
    /// returns [`ApplyOutcome::ResyncNeeded`].
    pub fn apply_delta(&mut self, delta: HeartbeatDelta) -> ApplyOutcome {
        self.apply_delta_discard_effects(delta)
    }

    /// Zero-effect owned delta reducer producing state identical to
    /// [`Self::apply_delta_with_effect`] while moving owned payloads (such as
    /// `Box<NextBlockProjection>`) straight into the mirror with zero clones.
    pub fn apply_delta_discard_effects(
        &mut self,
        delta: HeartbeatDelta,
    ) -> ApplyOutcome {
        if delta.protocol_version != PROTOCOL_VERSION {
            let reason = format!(
                "unsupported protocol version: expected {}, got {}",
                PROTOCOL_VERSION, delta.protocol_version
            );
            self.resync_reason = Some(reason.clone());
            return ApplyOutcome::ResyncNeeded(reason);
        }

        let Some(current_epoch) = self.epoch.as_deref() else {
            let reason = "no snapshot installed".to_string();
            self.resync_reason = Some(reason.clone());
            return ApplyOutcome::ResyncNeeded(reason);
        };

        if delta.stream_epoch != current_epoch {
            let reason = format!(
                "stream epoch mismatch: expected {current_epoch}, got {}",
                delta.stream_epoch
            );
            self.resync_reason = Some(reason.clone());
            return ApplyOutcome::ResyncNeeded(reason);
        }

        if let Some(reason) = &self.resync_reason {
            return ApplyOutcome::ResyncNeeded(reason.clone());
        }

        if delta.seq <= self.seq {
            return ApplyOutcome::DuplicateIgnored;
        }

        let Some(expected) = self.seq.checked_add(1) else {
            let reason = "sequence number overflow".to_string();
            self.resync_reason = Some(reason.clone());
            return ApplyOutcome::ResyncNeeded(reason);
        };

        if delta.seq > expected {
            let reason =
                format!("sequence gap: expected {expected}, got {}", delta.seq);
            self.resync_reason = Some(reason.clone());
            return ApplyOutcome::ResyncNeeded(reason);
        }

        match delta.kind {
            DeltaKind::MembershipAdd { txid, first_seen } => {
                let order = self.tick();
                self.confirmed.remove(&txid);
                if !self.members.contains_key(&txid) {
                    let order_rank = if first_seen > 0 {
                        self.next_order_rank()
                    } else {
                        0
                    };
                    let pending = CompactTx::pending(txid.clone(), first_seen);
                    self.stats.add_tx(&pending);
                    self.members.insert(
                        txid,
                        MirrorTx {
                            tx: pending,
                            observed_order: order,
                            order_rank,
                        },
                    );
                }
            }
            DeltaKind::MembershipRemove { txids } => {
                let track_nb = self.next_block.is_some()
                    && self.block_mask_match_counts.is_valid();
                for txid in &txids {
                    if let Some(removed_tx) = self.members.remove(txid) {
                        if track_nb {
                            if let Some(ref idx) = self.next_block {
                                let old_mask = idx
                                    .classify_block(
                                        &removed_tx.tx.txid,
                                        removed_tx.tx.fee,
                                        removed_tx.tx.vsize,
                                    )
                                    .block_mask();
                                self.block_mask_match_counts
                                    .adjust(old_mask, 0);
                            }
                        }
                        self.stats.remove_tx(&removed_tx.tx);
                    }
                }
            }
            DeltaKind::TxDetails {
                txid,
                fee,
                vsize,
                value,
                flags,
                op_return_text,
                first_seen,
            } => {
                if let Some(member) = self.members.get_mut(&txid) {
                    let track_nb = self.block_mask_match_counts.is_valid();
                    let old_mask = if track_nb {
                        self.next_block.as_ref().map_or(0, |idx| {
                            idx.classify_block(
                                &member.tx.txid,
                                member.tx.fee,
                                member.tx.vsize,
                            )
                            .block_mask()
                        })
                    } else {
                        0
                    };
                    self.stats.remove_tx(&member.tx);
                    member.tx.fee = Some(fee);
                    member.tx.vsize = Some(vsize);
                    if let Some(v) = value {
                        member.tx.value = Some(v);
                    }
                    member.tx.flags |= flags;
                    if op_return_text.is_some() {
                        member.tx.op_return_text = op_return_text;
                    }
                    if member.tx.first_seen == 0 {
                        if let Some(ts) = first_seen.filter(|&t| t > 0) {
                            member.tx.first_seen = ts;
                        }
                    }
                    self.stats.add_tx(&member.tx);
                    if track_nb {
                        if let Some(ref idx) = self.next_block {
                            let new_mask = idx
                                .classify_block(
                                    &member.tx.txid,
                                    member.tx.fee,
                                    member.tx.vsize,
                                )
                                .block_mask();
                            self.block_mask_match_counts
                                .adjust(old_mask, new_mask);
                        }
                    }
                }
            }
            DeltaKind::BlockObserved { hash, observed_at } => {
                let order = self.tick();
                self.block_observed_order
                    .entry(hash.clone())
                    .or_insert(order);
                if !self.pending_blocks.iter().any(|b| b.hash == hash)
                    && !self.recent_blocks.iter().any(|b| b.hash == hash)
                {
                    self.pending_blocks.push(PendingBlock {
                        hash,
                        observed_at,
                        height: None,
                        observed_order: 0,
                    });
                    sort_and_cap_pending_blocks(&mut self.pending_blocks);
                    self.prune_block_observed_orders();
                }
            }
            DeltaKind::BlockDetails(block) => {
                self.pending_blocks.retain(|b| b.hash != block.hash);
                self.recent_blocks.retain(|b| b.hash != block.hash);
                self.recent_blocks.push(block);
                sort_and_cap_recent_blocks(&mut self.recent_blocks);
                self.prune_block_observed_orders();
            }
            DeltaKind::BlockInclusion {
                hash,
                height,
                txids,
            } => {
                let Some(cutoff) =
                    self.block_observed_order.get(&hash).copied()
                else {
                    self.seq = delta.seq;
                    return ApplyOutcome::Applied;
                };
                if let Some(pending) =
                    self.pending_blocks.iter_mut().find(|b| b.hash == hash)
                {
                    if pending.height.is_none() {
                        pending.height = Some(height);
                    }
                }
                let track_nb = self.next_block.is_some()
                    && self.block_mask_match_counts.is_valid();
                for txid in txids {
                    let eligible = self
                        .members
                        .get(&txid)
                        .is_some_and(|m| m.observed_order <= cutoff);
                    if eligible {
                        if let Some(removed_tx) = self.members.remove(&txid) {
                            if track_nb {
                                if let Some(ref idx) = self.next_block {
                                    let old_mask = idx
                                        .classify_block(
                                            &removed_tx.tx.txid,
                                            removed_tx.tx.fee,
                                            removed_tx.tx.vsize,
                                        )
                                        .block_mask();
                                    self.block_mask_match_counts
                                        .adjust(old_mask, 0);
                                }
                            }
                            self.stats.remove_tx(&removed_tx.tx);
                        }
                        self.record_confirmed(txid, hash.clone(), height);
                    }
                }
            }
            DeltaKind::BlockDisconnected { hash } => {
                self.pending_blocks.retain(|b| b.hash != hash);
                self.recent_blocks.retain(|b| b.hash != hash);
                self.block_observed_order.remove(&hash);
                self.confirmed.retain(|_, entry| entry.block_hash != hash);
                if self.confirmed_order.len()
                    > self.confirmed.len().saturating_add(MAX_CONFIRMED_HISTORY)
                {
                    self.compact_confirmed_order();
                }
            }
            DeltaKind::CoverageChanged { coverage } => {
                self.coverage = coverage;
            }
            DeltaKind::MetricsUpdated { node_mempool } => {
                self.node_mempool = node_mempool;
            }
            DeltaKind::NextBlockUpdated { projection } => {
                if let Some(existing) = self.next_block.as_mut() {
                    if existing.same_classification_rules(&projection) {
                        existing.refresh_metadata_in_place(&projection);
                    } else {
                        *existing = NextBlockIndex::new(*projection);
                        self.block_mask_match_counts.invalidate();
                    }
                } else {
                    self.next_block = Some(NextBlockIndex::new(*projection));
                    self.block_mask_match_counts.invalidate();
                }
            }
        }

        self.seq = delta.seq;
        ApplyOutcome::Applied
    }

    /// Apply a single sequenced delta frame and return the effective state
    /// transition for downstream renderers.
    ///
    /// On protocol mismatch, epoch mismatch, uninitialized state, or sequence
    /// gap, sets `resync_reason`, preserves the last coherent state, and
    /// returns `(ApplyOutcome::ResyncNeeded(_), None)`.
    pub fn apply_delta_with_effect(
        &mut self,
        delta: &HeartbeatDelta,
    ) -> (ApplyOutcome, Option<ApplyEffect>) {
        if delta.protocol_version != PROTOCOL_VERSION {
            let reason = format!(
                "unsupported protocol version: expected {}, got {}",
                PROTOCOL_VERSION, delta.protocol_version
            );
            self.resync_reason = Some(reason.clone());
            return (ApplyOutcome::ResyncNeeded(reason), None);
        }

        let Some(current_epoch) = self.epoch.as_deref() else {
            let reason = "no snapshot installed".to_string();
            self.resync_reason = Some(reason.clone());
            return (ApplyOutcome::ResyncNeeded(reason), None);
        };

        if delta.stream_epoch != current_epoch {
            let reason = format!(
                "stream epoch mismatch: expected {current_epoch}, got {}",
                delta.stream_epoch
            );
            self.resync_reason = Some(reason.clone());
            return (ApplyOutcome::ResyncNeeded(reason), None);
        }

        if let Some(reason) = &self.resync_reason {
            return (ApplyOutcome::ResyncNeeded(reason.clone()), None);
        }

        if delta.seq <= self.seq {
            return (ApplyOutcome::DuplicateIgnored, None);
        }

        let Some(expected) = self.seq.checked_add(1) else {
            let reason = "sequence number overflow".to_string();
            self.resync_reason = Some(reason.clone());
            return (ApplyOutcome::ResyncNeeded(reason), None);
        };

        if delta.seq > expected {
            let reason =
                format!("sequence gap: expected {expected}, got {}", delta.seq);
            self.resync_reason = Some(reason.clone());
            return (ApplyOutcome::ResyncNeeded(reason), None);
        }

        let effect = match &delta.kind {
            DeltaKind::MembershipAdd { txid, first_seen } => {
                let order = self.tick();
                // A transaction re-admitted to the mempool is no longer confirmed.
                self.confirmed.remove(txid);
                let mut inserted = false;
                if !self.members.contains_key(txid) {
                    let order_rank = if *first_seen > 0 {
                        self.next_order_rank()
                    } else {
                        0
                    };
                    let pending = CompactTx::pending(txid.clone(), *first_seen);
                    self.stats.add_tx(&pending);
                    self.members.insert(
                        txid.clone(),
                        MirrorTx {
                            tx: pending,
                            observed_order: order,
                            order_rank,
                        },
                    );
                    inserted = true;
                }
                inserted.then(|| ApplyEffect::MembershipAdd {
                    txid: txid.clone(),
                    first_seen: *first_seen,
                })
            }
            DeltaKind::MembershipRemove { txids } => {
                let mut removed = Vec::new();
                let track_nb = self.next_block.is_some()
                    && self.block_mask_match_counts.is_valid();
                for txid in txids {
                    if let Some(removed_tx) = self.members.remove(txid) {
                        if track_nb {
                            if let Some(ref idx) = self.next_block {
                                let old_mask = idx
                                    .classify_block(
                                        &removed_tx.tx.txid,
                                        removed_tx.tx.fee,
                                        removed_tx.tx.vsize,
                                    )
                                    .block_mask();
                                self.block_mask_match_counts
                                    .adjust(old_mask, 0);
                            }
                        }
                        self.stats.remove_tx(&removed_tx.tx);
                        removed.push(txid.clone());
                    }
                }
                Some(ApplyEffect::MembershipRemove { txids: removed })
            }
            DeltaKind::TxDetails {
                txid,
                fee,
                vsize,
                value,
                flags,
                op_return_text,
                first_seen,
            } => {
                if let Some(member) = self.members.get_mut(txid) {
                    let track_nb = self.block_mask_match_counts.is_valid();
                    let old_mask = if track_nb {
                        self.next_block.as_ref().map_or(0, |idx| {
                            idx.classify_block(
                                &member.tx.txid,
                                member.tx.fee,
                                member.tx.vsize,
                            )
                            .block_mask()
                        })
                    } else {
                        0
                    };
                    self.stats.remove_tx(&member.tx);
                    member.tx.fee = Some(*fee);
                    member.tx.vsize = Some(*vsize);
                    if let Some(v) = value {
                        member.tx.value = Some(*v);
                    }
                    member.tx.flags |= *flags;
                    if op_return_text.is_some() {
                        member.tx.op_return_text = op_return_text.clone();
                    }
                    if member.tx.first_seen == 0 {
                        if let Some(ts) = first_seen.filter(|&t| t > 0) {
                            member.tx.first_seen = ts;
                        }
                    }
                    self.stats.add_tx(&member.tx);
                    if track_nb {
                        if let Some(ref idx) = self.next_block {
                            let new_mask = idx
                                .classify_block(
                                    &member.tx.txid,
                                    member.tx.fee,
                                    member.tx.vsize,
                                )
                                .block_mask();
                            self.block_mask_match_counts
                                .adjust(old_mask, new_mask);
                        }
                    }
                    Some(ApplyEffect::TxDetails {
                        tx: member.tx.clone(),
                    })
                } else {
                    None
                }
            }
            DeltaKind::BlockObserved { hash, observed_at } => {
                let order = self.tick();
                self.block_observed_order
                    .entry(hash.clone())
                    .or_insert(order);
                if !self.pending_blocks.iter().any(|b| b.hash == *hash)
                    && !self.recent_blocks.iter().any(|b| b.hash == *hash)
                {
                    self.pending_blocks.push(PendingBlock {
                        hash: hash.clone(),
                        observed_at: *observed_at,
                        height: None,
                        observed_order: 0,
                    });
                    sort_and_cap_pending_blocks(&mut self.pending_blocks);
                    self.prune_block_observed_orders();
                }
                Some(ApplyEffect::BlockObserved {
                    hash: hash.clone(),
                    observed_at: *observed_at,
                })
            }
            DeltaKind::BlockDetails(block) => {
                self.pending_blocks.retain(|b| b.hash != block.hash);
                self.recent_blocks.retain(|b| b.hash != block.hash);
                self.recent_blocks.push(block.clone());
                sort_and_cap_recent_blocks(&mut self.recent_blocks);
                self.prune_block_observed_orders();
                Some(ApplyEffect::BlockDetails(block.clone()))
            }
            DeltaKind::BlockInclusion {
                hash,
                height,
                txids,
            } => {
                let Some(cutoff) = self.block_observed_order.get(hash).copied()
                else {
                    self.seq = delta.seq;
                    return (
                        ApplyOutcome::Applied,
                        Some(ApplyEffect::BlockInclusion {
                            hash: hash.clone(),
                            height: *height,
                            confirmed_txids: Vec::new(),
                        }),
                    );
                };
                if let Some(pending) =
                    self.pending_blocks.iter_mut().find(|b| b.hash == *hash)
                {
                    if pending.height.is_none() {
                        pending.height = Some(*height);
                    }
                }
                let mut confirmed_txids = Vec::new();
                let track_nb = self.next_block.is_some()
                    && self.block_mask_match_counts.is_valid();
                for txid in txids {
                    let eligible = self
                        .members
                        .get(txid)
                        .is_some_and(|m| m.observed_order <= cutoff);
                    if eligible {
                        if let Some(removed_tx) = self.members.remove(txid) {
                            if track_nb {
                                if let Some(ref idx) = self.next_block {
                                    let old_mask = idx
                                        .classify_block(
                                            &removed_tx.tx.txid,
                                            removed_tx.tx.fee,
                                            removed_tx.tx.vsize,
                                        )
                                        .block_mask();
                                    self.block_mask_match_counts
                                        .adjust(old_mask, 0);
                                }
                            }
                            self.stats.remove_tx(&removed_tx.tx);
                        }
                        self.record_confirmed(
                            txid.clone(),
                            hash.clone(),
                            *height,
                        );
                        confirmed_txids.push(txid.clone());
                    }
                }
                Some(ApplyEffect::BlockInclusion {
                    hash: hash.clone(),
                    height: *height,
                    confirmed_txids,
                })
            }
            DeltaKind::BlockDisconnected { hash } => {
                self.pending_blocks.retain(|b| b.hash != *hash);
                self.recent_blocks.retain(|b| b.hash != *hash);
                self.block_observed_order.remove(hash);
                self.confirmed.retain(|_, entry| entry.block_hash != *hash);
                if self.confirmed_order.len()
                    > self.confirmed.len().saturating_add(MAX_CONFIRMED_HISTORY)
                {
                    self.compact_confirmed_order();
                }
                Some(ApplyEffect::BlockDisconnected { hash: hash.clone() })
            }
            DeltaKind::CoverageChanged { coverage } => {
                self.coverage = coverage.clone();
                Some(ApplyEffect::CoverageChanged {
                    coverage: coverage.clone(),
                })
            }
            DeltaKind::MetricsUpdated { node_mempool } => {
                self.node_mempool = node_mempool.clone();
                Some(ApplyEffect::MetricsUpdated {
                    node_mempool: node_mempool.clone(),
                })
            }
            DeltaKind::NextBlockUpdated { projection } => {
                if let Some(existing) = self.next_block.as_mut() {
                    if existing.same_classification_rules(projection) {
                        existing.refresh_metadata_in_place(projection);
                    } else {
                        *existing = NextBlockIndex::new((**projection).clone());
                        self.block_mask_match_counts.invalidate();
                    }
                } else {
                    self.next_block =
                        Some(NextBlockIndex::new((**projection).clone()));
                    self.block_mask_match_counts.invalidate();
                }
                Some(ApplyEffect::NextBlockUpdated {
                    projection: projection.clone(),
                })
            }
        };

        self.seq = delta.seq;
        (ApplyOutcome::Applied, effect)
    }

    /// True when `txid` is currently a member and satisfies the mirror's
    /// `observed_order <= block_observed_order[hash]` re-add fence for
    /// `DeltaKind::BlockInclusion`, so `MempoolDag` strips the exact same set
    /// of transactions that the mirror confirms.
    pub fn eligible_for_block_inclusion(&self, hash: &str, txid: &str) -> bool {
        let Some(&cutoff) = self.block_observed_order.get(hash) else {
            return false;
        };
        self.members
            .get(txid)
            .is_some_and(|m| m.observed_order <= cutoff)
    }

    /// Details-only metadata hydration for an existing member.
    ///
    /// Never admits membership: returns `false` immediately if `entry.txid` is
    /// not currently in `self.members`. Returns `true` iff any field changed.
    pub fn hydrate_member_details(
        &mut self,
        entry: &TxMetadataHydration,
    ) -> bool {
        let Some(member) = self.members.get_mut(&entry.txid) else {
            return false;
        };
        let track_nb = self.block_mask_match_counts.is_valid();
        let old_mask = if track_nb {
            self.next_block.as_ref().map_or(0, |idx| {
                idx.classify_block(
                    &member.tx.txid,
                    member.tx.fee,
                    member.tx.vsize,
                )
                .block_mask()
            })
        } else {
            0
        };
        self.stats.remove_tx(&member.tx);
        let changed = member.tx.apply_hydration(entry);
        self.stats.add_tx(&member.tx);
        if track_nb {
            if let Some(ref idx) = self.next_block {
                let new_mask = idx
                    .classify_block(
                        &member.tx.txid,
                        member.tx.fee,
                        member.tx.vsize,
                    )
                    .block_mask();
                self.block_mask_match_counts.adjust(old_mask, new_mask);
            }
        }
        changed
    }

    /// Update the mirror's `(stream_epoch, seq)` revision in place without
    /// cloning member state (used by server-side bulk metadata hydration).
    #[cfg(feature = "ssr")]
    pub(crate) fn reset_revision(&mut self, stream_epoch: String, seq: u64) {
        self.epoch = Some(stream_epoch);
        self.seq = seq;
        self.resync_reason = None;
    }

    /// Current `(stream_epoch, seq)` revision once a snapshot is installed.
    pub fn revision(&self) -> Option<(&str, u64)> {
        self.epoch.as_deref().map(|epoch| (epoch, self.seq))
    }

    /// Number of currently tracked unconfirmed transactions.
    pub fn tx_count(&self) -> usize {
        self.members.len()
    }

    /// Sum of known `vsize` values across tracked members.
    ///
    /// Returns `None` before a snapshot is installed, or when members exist
    /// but none have received `TxDetails` yet. Returns `Some(0)` for an
    /// initialized empty mempool or when verified vbytes sum to zero.
    pub fn known_vbytes(&self) -> Option<u64> {
        self.epoch.as_ref()?;
        if self.members.is_empty() {
            return Some(0);
        }
        (self.stats.known_vsize_count > 0).then_some(self.stats.known_vbytes)
    }

    /// Exact sum of `vsize` across all tracked members, or `None` if
    /// uninitialized or any member still has `vsize: None`.
    pub fn exact_vbytes(&self) -> Option<u64> {
        self.epoch.as_ref()?;
        (self.stats.known_vsize_count == self.members.len())
            .then_some(self.stats.known_vbytes)
    }

    /// Number of tracked members still missing `fee`, `vsize`, or `value`.
    pub fn pending_details_count(&self) -> usize {
        self.stats.pending_details_count
    }

    pub fn has_tx(&self, txid: &str) -> bool {
        self.members.contains_key(txid)
    }

    pub fn get_tx(&self, txid: &str) -> Option<&CompactTx> {
        self.members.get(txid).map(|m| &m.tx)
    }

    pub fn members(&self) -> impl ExactSizeIterator<Item = (&str, &CompactTx)> {
        self.members
            .iter()
            .map(|(txid, member)| (txid.as_str(), &member.tx))
    }

    /// Confirmation `(block_hash, block_height)` if confirmed in the retained
    /// confirmation cache.
    pub fn confirmed_in(&self, txid: &str) -> Option<(&str, u64)> {
        self.confirmed
            .get(txid)
            .map(|e| (e.block_hash.as_str(), e.block_height))
    }

    pub fn confirmed_count(&self) -> usize {
        self.confirmed.len()
    }

    pub fn pending_blocks(&self) -> &[PendingBlock] {
        &self.pending_blocks
    }

    pub fn recent_blocks(&self) -> &[CanonicalBlock] {
        &self.recent_blocks
    }

    pub fn coverage(&self) -> &Coverage {
        &self.coverage
    }

    pub fn node_mempool(&self) -> Option<&NodeMempoolAggregate> {
        self.node_mempool.as_ref()
    }

    pub fn next_block_projection(&self) -> Option<&NextBlockProjection> {
        self.next_block.as_ref().map(NextBlockIndex::projection)
    }

    /// Classify a currently mirrored unconfirmed transaction against the active
    /// server-computed [`NextBlockProjection`].
    pub fn classify_next_block(&self, txid: &str) -> Option<NextBlockStatus> {
        let tx = self.get_tx(txid)?;
        self.classify_next_block_for(txid, tx.fee, tx.vsize)
    }

    /// Classify an unconfirmed transaction with explicit `(txid, fee, vsize)`
    /// against the active [`NextBlockProjection`].
    pub fn classify_next_block_for(
        &self,
        txid: &str,
        fee: Option<u64>,
        vsize: Option<u32>,
    ) -> Option<NextBlockStatus> {
        self.next_block
            .as_ref()
            .map(|idx| idx.classify(txid, fee, vsize))
    }

    /// Classify a currently mirrored unconfirmed transaction across all
    /// projected blocks (`+1..=+4`, contested floor span, or `Later`).
    pub fn classify_block(&self, txid: &str) -> Option<BlockProjectionTier> {
        let tx = self.get_tx(txid)?;
        self.classify_block_for(txid, tx.fee, tx.vsize)
    }

    /// Classify an unconfirmed transaction with explicit `(txid, fee, vsize)`
    /// across all projected blocks (`+1..=+4`, contested floor span, or `Later`).
    pub fn classify_block_for(
        &self,
        txid: &str,
        fee: Option<u64>,
        vsize: Option<u32>,
    ) -> Option<BlockProjectionTier> {
        self.next_block
            .as_ref()
            .map(|idx| idx.classify_block(txid, fee, vsize))
    }

    pub fn resync_reason(&self) -> Option<&str> {
        self.resync_reason.as_deref()
    }

    /// Lookup a transaction against the mirror's current mempool and retained
    /// confirmation cache.
    pub fn lookup_tx(&self, txid: &str) -> TxLookupStatus {
        if let Some(tx) = self.get_tx(txid) {
            return TxLookupStatus::Unconfirmed(tx.clone());
        }
        if let Some((block_hash, block_height)) = self.confirmed_in(txid) {
            return TxLookupStatus::Confirmed {
                txid: txid.to_string(),
                block_hash: block_hash.to_string(),
                block_height,
            };
        }
        TxLookupStatus::Absent {
            coverage: self.coverage.clone(),
        }
    }

    /// Search for a transaction by exact txid or hex prefix (>= 8 chars).
    ///
    /// Checks exact matches in unconfirmed members first, then confirmed
    /// history. For prefixes of length >= 8, searches `self.members` in
    /// O(log n) using its `BTreeMap` order before falling back to a
    /// deterministic lowest-txid scan of `self.confirmed`.
    pub fn search_tx(&self, query: &str) -> Option<MirrorTxMatch> {
        let needle = query.trim().to_ascii_lowercase();
        if needle.is_empty() || !needle.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }

        if let Some(member) = self.members.get(&needle) {
            return Some(MirrorTxMatch::Unconfirmed(member.tx.clone()));
        }
        if let Some(entry) = self.confirmed.get(&needle) {
            return Some(MirrorTxMatch::Confirmed {
                txid: needle,
                block_hash: entry.block_hash.clone(),
                block_height: entry.block_height,
            });
        }

        if needle.len() < 8 {
            return None;
        }

        let mut best_member: Option<(&String, &MirrorTx)> = None;
        for (txid, member) in &self.members {
            if txid.starts_with(&needle)
                && best_member.is_none_or(|(best_txid, _)| txid < best_txid)
            {
                best_member = Some((txid, member));
            }
        }
        if let Some((_, member)) = best_member {
            return Some(MirrorTxMatch::Unconfirmed(member.tx.clone()));
        }

        let mut best: Option<(&String, &ConfirmedEntry)> = None;
        for (txid, entry) in &self.confirmed {
            if txid.starts_with(&needle)
                && best.is_none_or(|(best_txid, _)| txid < best_txid)
            {
                best = Some((txid, entry));
            }
        }
        best.map(|(txid, entry)| MirrorTxMatch::Confirmed {
            txid: txid.clone(),
            block_hash: entry.block_hash.clone(),
            block_height: entry.block_height,
        })
    }

    /// Return all current members ordered deterministically for backlog
    /// placement: unknown-time (`first_seen == 0`) first sorted by `txid`,
    /// followed by known-time (`first_seen > 0`) sorted by
    /// `(first_seen, order_rank, txid)` so same-second parent/child chains
    /// preserve ZMQ admission order.
    pub fn ordered_members(&self) -> Vec<&CompactTx> {
        let mut out: Vec<&MirrorTx> = self.members.values().collect();
        out.sort_unstable_by(|a, b| {
            a.tx.first_seen
                .cmp(&b.tx.first_seen)
                .then_with(|| {
                    if a.tx.first_seen == 0 {
                        std::cmp::Ordering::Equal
                    } else {
                        a.order_rank.cmp(&b.order_rank)
                    }
                })
                .then_with(|| a.tx.txid.cmp(&b.tx.txid))
        });
        out.into_iter().map(|m| &m.tx).collect()
    }

    /// Materialize the observable state for continuous-vs-rejoining equality
    /// assertions.
    pub fn observable_state(&self) -> ObservableState {
        ObservableState {
            epoch: self.epoch.clone(),
            seq: self.seq,
            coverage: self.coverage.clone(),
            node_mempool: self.node_mempool.clone(),
            next_block: self.next_block_projection().cloned(),
            pending_blocks: self.pending_blocks.clone(),
            recent_blocks: self.recent_blocks.clone(),
            members: self
                .members
                .iter()
                .map(|(txid, m)| (txid.clone(), m.tx.clone()))
                .collect(),
            confirmed: self
                .confirmed
                .iter()
                .map(|(txid, entry)| {
                    (
                        txid.clone(),
                        (entry.block_hash.clone(), entry.block_height),
                    )
                })
                .collect(),
            resync_reason: self.resync_reason.clone(),
        }
    }

    /// Compare two mirrors on their snapshot-comparable observable state.
    pub fn same_observable_state(&self, other: &Self) -> bool {
        self.observable_state() == other.observable_state()
    }

    /// Grouped, deterministically sorted recent block confirmations retained
    /// by the mirror.
    pub fn recent_confirmations(&self) -> Vec<ConfirmedBlock> {
        let mut grouped: BTreeMap<(u64, String), Vec<String>> = BTreeMap::new();
        for (txid, entry) in &self.confirmed {
            grouped
                .entry((entry.block_height, entry.block_hash.clone()))
                .or_default()
                .push(txid.clone());
        }
        grouped
            .into_iter()
            .map(|((height, hash), mut txids)| {
                txids.sort_unstable();
                ConfirmedBlock {
                    hash,
                    height,
                    txids,
                }
            })
            .collect()
    }

    /// Export the mirror's current state without sorting `transactions`, paired
    /// with each member's monotonic `order_rank` so callers holding an in-memory
    /// read lock can release it before running the `O(N log N)` canonical
    /// `(first_seen, order_rank, txid)` sort on a worker thread with zero extra
    /// wire bytes.
    pub fn to_snapshot_unsorted_with_ranks(
        &self,
        snapshot_id: String,
        generated_at: u64,
        node_observed_at: Option<u64>,
    ) -> Option<(HeartbeatSnapshot, Vec<(CompactTx, u64)>)> {
        let stream_epoch = self.epoch.clone()?;
        let (pending_blocks, ranked_transactions) = if self
            .pending_blocks
            .is_empty()
        {
            (
                Vec::new(),
                self.members
                    .values()
                    .map(|m| (m.tx.clone(), m.order_rank))
                    .collect::<Vec<_>>(),
            )
        } else {
            let min_pending = self
                .pending_blocks
                .iter()
                .map(|b| {
                    self.block_observed_order.get(&b.hash).copied().unwrap_or(0)
                })
                .min()
                .unwrap_or(0);
            let pending_blocks = self
                .pending_blocks
                .iter()
                .map(|b| {
                    let block_order = self
                        .block_observed_order
                        .get(&b.hash)
                        .copied()
                        .unwrap_or(0);
                    let mut cloned = b.clone();
                    cloned.observed_order =
                        block_order.saturating_sub(min_pending);
                    cloned
                })
                .collect();
            let transactions = self
                .members
                .values()
                .map(|m| {
                    let mut tx = m.tx.clone();
                    tx.observed_order =
                        m.observed_order.saturating_sub(min_pending);
                    (tx, m.order_rank)
                })
                .collect::<Vec<_>>();
            (pending_blocks, transactions)
        };
        let recent_confirmations = self.recent_confirmations();

        Some((
            HeartbeatSnapshot {
                protocol_version: PROTOCOL_VERSION,
                stream_epoch,
                snapshot_id,
                seq: self.seq,
                generated_at,
                node_observed_at,
                coverage: self.coverage.clone(),
                node_mempool: self.node_mempool.clone(),
                pending_blocks,
                recent_blocks: self.recent_blocks.clone(),
                recent_confirmations,
                next_block: self.next_block_projection().cloned(),
                transactions: Vec::new(),
            },
            ranked_transactions,
        ))
    }

    /// Sort `(CompactTx, order_rank)` tuples into canonical snapshot order:
    /// unknown-time (`first_seen == 0`) first by `txid`, followed by
    /// known-time (`first_seen > 0`) by `(first_seen, order_rank, txid)`.
    pub fn sort_ranked_transactions(
        mut ranked: Vec<(CompactTx, u64)>,
    ) -> Vec<CompactTx> {
        ranked.sort_unstable_by(|(a, ra), (b, rb)| {
            a.first_seen
                .cmp(&b.first_seen)
                .then_with(|| {
                    if a.first_seen == 0 {
                        std::cmp::Ordering::Equal
                    } else {
                        ra.cmp(rb)
                    }
                })
                .then_with(|| a.txid.cmp(&b.txid))
        });
        ranked.into_iter().map(|(tx, _)| tx).collect()
    }

    /// Export the mirror's current state as a [`HeartbeatSnapshot`] without
    /// sorting `transactions` so callers holding an in-memory read lock can
    /// release it before running the `O(N log N)` canonical sort on a worker
    /// thread.
    pub fn to_snapshot_unsorted(
        &self,
        snapshot_id: String,
        generated_at: u64,
        node_observed_at: Option<u64>,
    ) -> Option<HeartbeatSnapshot> {
        let (mut snapshot, ranked) = self.to_snapshot_unsorted_with_ranks(
            snapshot_id,
            generated_at,
            node_observed_at,
        )?;
        snapshot.transactions = ranked.into_iter().map(|(tx, _)| tx).collect();
        Some(snapshot)
    }

    /// Export the mirror's current state as a canonically sorted
    /// [`HeartbeatSnapshot`] if initialized.
    pub fn to_snapshot(
        &self,
        snapshot_id: String,
        generated_at: u64,
        node_observed_at: Option<u64>,
    ) -> Option<HeartbeatSnapshot> {
        let (mut snapshot, ranked) = self.to_snapshot_unsorted_with_ranks(
            snapshot_id,
            generated_at,
            node_observed_at,
        )?;
        // Canonical `(first_seen, order_rank, txid)` ordering once on the server
        // (cached across all clients) so WASM clients can forward the raw snapshot
        // JSON straight to JS without re-sorting 50k+ transactions on mobile.
        snapshot.transactions = Self::sort_ranked_transactions(ranked);
        Some(snapshot)
    }

    /// Estimate queue depth ahead of an unconfirmed mempool member using exact
    /// `u128` cross-multiplied solo fee rates (zero floating-point drift).
    /// Returns `None` if `txid` is not in the mempool or lacks fee/vsize.
    pub fn queue_position(&self, txid: &str) -> Option<QueuePosition> {
        let target = self.members.get(txid)?;
        self.queue_position_for_rate(
            target.tx.fee?,
            target.tx.vsize?,
            Some(txid),
        )
    }

    /// Estimate queue depth ahead of a hypothetical or server-looked-up
    /// unconfirmed transaction with `(fee, vsize)`.
    pub fn queue_position_for_rate(
        &self,
        fee: u64,
        vsize: u32,
        exclude_txid: Option<&str>,
    ) -> Option<QueuePosition> {
        if vsize == 0 {
            return None;
        }
        const BLOCK_VBYTES: u64 = 998_000;
        // 8e9 sats * 1e6 vB = 8e15 < u64::MAX (1.84e19), avoiding WASM
        // software `u128` `__multi3` on >99.999% of transactions.
        const FAST_U64_FEE_MAX: u64 = 8_000_000_000;
        const FAST_U64_VSIZE_MAX: u32 = 1_000_000;

        let fast_self = fee <= FAST_U64_FEE_MAX && vsize <= FAST_U64_VSIZE_MAX;
        let tx_fee_u64 = fee;
        let tx_vsize_u64 = u64::from(vsize);
        let tx_fee_u128 = u128::from(fee);
        let tx_vsize_u128 = u128::from(vsize);
        // O(1) self-exclude pointer lookup (avoids 60k+ 64-byte string compares).
        let exclude_ptr: Option<*const MirrorTx> = exclude_txid
            .and_then(|ex| self.members.get(ex))
            .map(|m| m as *const MirrorTx);

        let mut txs_ahead: u64 = 0;
        let mut vbytes_ahead: u64 = 0;
        let mut unenriched_count: u64 = 0;

        for member in self.members.values() {
            if exclude_ptr == Some(member as *const MirrorTx) {
                continue;
            }
            match (member.tx.fee, member.tx.vsize) {
                (Some(other_fee), Some(other_vsize)) if other_vsize > 0 => {
                    let higher = if fast_self
                        && other_fee <= FAST_U64_FEE_MAX
                        && other_vsize <= FAST_U64_VSIZE_MAX
                    {
                        other_fee * tx_vsize_u64
                            > tx_fee_u64 * u64::from(other_vsize)
                    } else {
                        u128::from(other_fee) * tx_vsize_u128
                            > tx_fee_u128 * u128::from(other_vsize)
                    };
                    if higher {
                        txs_ahead += 1;
                        vbytes_ahead =
                            vbytes_ahead.saturating_add(u64::from(other_vsize));
                    }
                }
                _ => {
                    unenriched_count += 1;
                }
            }
        }

        let total_with_self = vbytes_ahead.saturating_add(u64::from(vsize));
        let est_blocks = total_with_self.div_ceil(BLOCK_VBYTES).max(1);
        let next_block_status = self.classify_next_block_for(
            exclude_txid.unwrap_or(""),
            Some(fee),
            Some(vsize),
        );
        let projected_block = self.classify_block_for(
            exclude_txid.unwrap_or(""),
            Some(fee),
            Some(vsize),
        );
        let projected_horizon = self
            .next_block
            .as_ref()
            .map_or(0, |idx| idx.projection().projected_horizon());

        Some(QueuePosition {
            txs_ahead,
            vbytes_ahead,
            est_blocks,
            unenriched_count,
            next_block_status,
            projected_block,
            projected_horizon,
        })
    }

    /// Aggregate live mempool transaction counts and virtual bytes into the 7
    /// fixed canvas fee bands (`0 = Pending`, `1 = < 1`, ..., `6 = 50+`) in O(1).
    pub fn fee_band_summary(&self) -> FeeBandSummary {
        self.stats.fee_bands
    }

    /// Return both the 7 fee bands and the 12 Mempool X-Ray counts in O(1) from
    /// incrementally maintained counters.
    pub fn mempool_breakdown(&self) -> (FeeBandSummary, XRaySummary) {
        (self.stats.fee_bands, self.stats.xray)
    }

    /// Count transactions matching an optional Fee Band bitmask (OR union across
    /// selected bands) AND an X-Ray pill mask (multi-select AND intersection),
    /// used for the live spotlight pill readout.
    ///
    /// Single-axis queries (any combination of fee bands alone, or single X-Ray
    /// pill / package sub-filter / single notable sub-filter) resolve in O(1);
    /// combined multi-axis intersections scan `self.members` directly.
    pub fn count_matching_spotlight(
        &self,
        band_mask: u16,
        xray_mask: u32,
    ) -> u64 {
        self.count_matching_spotlight_with_next_block(
            band_mask, xray_mask, false,
        )
    }

    /// Count transactions matching an optional Fee Band bitmask (OR union),
    /// an X-Ray pill mask (AND intersection), and an optional Next Block
    /// projection toggle (AND intersection).
    pub fn count_matching_spotlight_with_next_block(
        &self,
        band_mask: u16,
        xray_mask: u32,
        next_block_only: bool,
    ) -> u64 {
        self.count_matching_spotlight_with_block_mask(
            band_mask,
            xray_mask,
            u8::from(next_block_only),
        )
    }

    /// Count transactions matching an optional Fee Band bitmask (OR union),
    /// an X-Ray pill mask (AND intersection), and an optional projected-block
    /// bitmask (`block_mask: 0..=15`, where bit `k-1` selects Block `+k`).
    ///
    /// Solo projected-block queries (any subset of `+1..=+4` with no band or
    /// X-Ray filter) resolve in O(1) after the first scan via the incrementally
    /// maintained 16-bucket [`LazyBlockMaskCounts`] cache, with zero
    /// double-counting for multi-block `ContestedFloor` spans.
    pub fn count_matching_spotlight_with_block_mask(
        &self,
        band_mask: u16,
        xray_mask: u32,
        block_mask: u8,
    ) -> u64 {
        let effective_bands = band_mask & FEE_BAND_ALL_MASK;
        let effective_mask = xray_mask & ((1u32 << XRAY_FILTER_BIT_COUNT) - 1);
        let effective_blocks = block_mask & BLOCK_SPOTLIGHT_ALL_MASK;
        if effective_blocks == 0 {
            if effective_bands == 0 && effective_mask == 0 {
                return self.members.len() as u64;
            }
            if effective_bands != 0 && effective_mask == 0 {
                // Fee bands are mutually exclusive, so any OR union sums in O(1).
                let mut total = 0u64;
                for b in 0..FEE_BAND_COUNT {
                    if (effective_bands & (1u16 << b)) != 0 {
                        total += self.stats.fee_bands.bands[b].tx_count;
                    }
                }
                return total;
            }
            if effective_bands == 0 {
                if effective_mask.count_ones() == 1 {
                    let pill = effective_mask.trailing_zeros() as usize;
                    return match pill {
                        0 => self.stats.raw_rbf_count,
                        1 => self.stats.raw_segwit_count,
                        2..XRAY_PILL_COUNT => self.stats.xray.counts[pill],
                        13 => self.stats.xray.pkg_1p1c_count,
                        14 => self.stats.xray.pkg_cpfp_count,
                        15 => self.stats.xray.pkg_chain_count,
                        16..26 => self.stats.xray.notable_counts[pill - 16],
                        _ => self.members.len() as u64,
                    };
                } else if effective_mask
                    == (XRAY_PKG_BIT_ALL | XRAY_PKG_BIT_1P1C)
                {
                    // Every PACKAGE_1P1C/CPFP/CHAIN tx also carries PACKAGE, so the
                    // contextual Packages sub-filter resolves in O(1).
                    return self.stats.xray.pkg_1p1c_count;
                } else if effective_mask
                    == (XRAY_PKG_BIT_ALL | XRAY_PKG_BIT_CPFP)
                {
                    return self.stats.xray.pkg_cpfp_count;
                } else if effective_mask
                    == (XRAY_PKG_BIT_ALL | XRAY_PKG_BIT_CHAIN)
                {
                    return self.stats.xray.pkg_chain_count;
                } else if (effective_mask & !XRAY_NOTABLE_SUB_BITS)
                    == XRAY_NOTABLE_BIT_ALL
                    && (effective_mask & XRAY_NOTABLE_SUB_BITS).count_ones()
                        == 1
                {
                    // Single contextual Notable sub-filter resolves in O(1).
                    let sub_bit = effective_mask & XRAY_NOTABLE_SUB_BITS;
                    let idx = (sub_bit.trailing_zeros() as usize) - 16;
                    if idx < XRAY_NOTABLE_SUB_COUNT {
                        return self.stats.xray.notable_counts[idx];
                    }
                }
            }
        }
        let solo_blocks = effective_blocks != 0
            && effective_bands == 0
            && effective_mask == 0;
        let nb_index = if effective_blocks != 0 {
            match self.next_block.as_ref() {
                Some(idx) => {
                    if solo_blocks {
                        if let Some(cached) =
                            self.block_mask_match_counts.query(effective_blocks)
                        {
                            return cached;
                        }
                        let mut buckets = [0u64; 16];
                        for member in self.members.values() {
                            let tx = &member.tx;
                            let mask = idx
                                .classify_block(&tx.txid, tx.fee, tx.vsize)
                                .block_mask();
                            if mask != 0 {
                                buckets[mask as usize] =
                                    buckets[mask as usize].saturating_add(1);
                            }
                        }
                        self.block_mask_match_counts.populate(buckets);
                        let mut total = 0u64;
                        for (b, &cnt) in buckets.iter().enumerate().skip(1) {
                            if ((b as u8) & effective_blocks) != 0 {
                                total = total.saturating_add(cnt);
                            }
                        }
                        return total;
                    }
                    Some(idx)
                }
                None => return 0,
            }
        } else {
            None
        };
        let mut count = 0u64;
        for member in self.members.values() {
            let tx = &member.tx;
            if effective_bands != 0 {
                let b = fee_band_index(tx.fee, tx.vsize);
                if (effective_bands & (1u16 << b)) == 0 {
                    continue;
                }
            }
            if !xray_matches(tx.flags, effective_mask) {
                continue;
            }
            if let Some(idx) = nb_index {
                if !idx
                    .classify_block(&tx.txid, tx.fee, tx.vsize)
                    .matches_block_mask(effective_blocks)
                {
                    continue;
                }
            }
            count += 1;
        }
        count
    }

    fn tick(&mut self) -> u64 {
        self.clock = self
            .clock
            .checked_add(1)
            .expect("mirror observation clock exhausted");
        self.clock
    }

    fn next_order_rank(&mut self) -> u64 {
        self.order_seq = self.order_seq.saturating_add(1);
        self.order_seq
    }

    fn record_confirmed(
        &mut self,
        txid: String,
        block_hash: String,
        block_height: u64,
    ) {
        self.confirmed_counter = self
            .confirmed_counter
            .checked_add(1)
            .expect("mirror confirmation counter exhausted");
        let order = self.confirmed_counter;
        self.confirmed.insert(
            txid.clone(),
            ConfirmedEntry {
                block_hash,
                block_height,
                order,
            },
        );
        self.confirmed_order.push_back((txid, order));
        while self.confirmed.len() > MAX_CONFIRMED_HISTORY {
            let Some((old_txid, old_order)) = self.confirmed_order.pop_front()
            else {
                break;
            };
            if self
                .confirmed
                .get(&old_txid)
                .is_some_and(|e| e.order == old_order)
            {
                self.confirmed.remove(&old_txid);
            }
        }
        if self.confirmed_order.len()
            > self.confirmed.len().saturating_add(MAX_CONFIRMED_HISTORY)
        {
            self.compact_confirmed_order();
        }
    }

    fn compact_confirmed_order(&mut self) {
        self.confirmed_order.retain(|(txid, order)| {
            self.confirmed
                .get(txid)
                .is_some_and(|entry| entry.order == *order)
        });
    }

    fn prune_block_observed_orders(&mut self) {
        self.block_observed_order.retain(|hash, _| {
            self.pending_blocks.iter().any(|b| b.hash == *hash)
                || self.recent_blocks.iter().any(|b| b.hash == *hash)
        });
    }
}

fn sort_and_cap_recent_blocks(blocks: &mut Vec<CanonicalBlock>) {
    blocks.sort_by(|a, b| {
        a.height
            .cmp(&b.height)
            .then_with(|| a.observed_at.cmp(&b.observed_at))
            .then_with(|| a.hash.cmp(&b.hash))
    });
    if blocks.len() > MAX_RECENT_BLOCKS {
        let drop_count = blocks.len() - MAX_RECENT_BLOCKS;
        blocks.drain(..drop_count);
    }
}

fn sort_and_cap_pending_blocks(blocks: &mut Vec<PendingBlock>) {
    blocks.sort_by(|a, b| {
        a.observed_at
            .cmp(&b.observed_at)
            .then_with(|| a.hash.cmp(&b.hash))
    });
    if blocks.len() > MAX_RECENT_BLOCKS {
        let drop_count = blocks.len() - MAX_RECENT_BLOCKS;
        blocks.drain(..drop_count);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const EPOCH_A: &str = "epoch-2026-11-23-a";
    const EPOCH_B: &str = "epoch-2026-11-23-b";

    fn hex_id(seed: u8) -> String {
        format!("{seed:02x}").repeat(32)
    }

    fn base_snapshot(seq: u64, txs: Vec<CompactTx>) -> HeartbeatSnapshot {
        HeartbeatSnapshot {
            protocol_version: PROTOCOL_VERSION,
            stream_epoch: EPOCH_A.to_string(),
            snapshot_id: format!("snap-{seq}"),
            seq,
            generated_at: 1_700_000_000,
            node_observed_at: Some(1_700_000_000),
            coverage: Coverage::Complete,
            node_mempool: Some(NodeMempoolAggregate {
                tx_count: txs.len() as u64,
                vbytes: 500,
                observed_at: 1_700_000_000,
                stale: false,
            }),
            pending_blocks: vec![],
            recent_blocks: vec![],
            recent_confirmations: vec![],
            next_block: None,
            transactions: txs,
        }
    }

    fn delta(seq: u64, kind: DeltaKind) -> HeartbeatDelta {
        HeartbeatDelta {
            protocol_version: PROTOCOL_VERSION,
            stream_epoch: EPOCH_A.to_string(),
            seq,
            observed_at: 1_700_000_000u64.saturating_add(seq),
            kind,
        }
    }

    fn sample_block(height: u64, hash_seed: u8) -> CanonicalBlock {
        CanonicalBlock {
            height,
            hash: hex_id(hash_seed),
            timestamp: 1_700_000_000 + height,
            tx_count: 2500,
            total_fees: 15_000_000,
            size: 1_500_000,
            weight: 3_990_000,
            observed_at: 1_700_000_000 + height,
            miner: None,
        }
    }

    #[test]
    fn u64_str_round_trips_above_js_safe_integer() {
        let large_seq: u64 = (1u64 << 53) + 123_456_789;
        let max_seq: u64 = u64::MAX;

        let snap = base_snapshot(large_seq, vec![]);
        let json = serde_json::to_string(&snap).expect("serialize snapshot");
        assert!(
            json.contains(&format!("\"seq\":\"{large_seq}\"")),
            "seq must serialize as a JSON string: {json}"
        );
        let parsed: HeartbeatSnapshot =
            serde_json::from_str(&json).expect("deserialize snapshot");
        assert_eq!(parsed.seq, large_seq);

        let d = delta(max_seq, DeltaKind::MembershipRemove { txids: vec![] });
        let d_json = serde_json::to_string(&d).expect("serialize delta");
        assert!(d_json.contains(&format!("\"seq\":\"{max_seq}\"")));
        let d_parsed: HeartbeatDelta =
            serde_json::from_str(&d_json).expect("deserialize delta");
        assert_eq!(d_parsed.seq, max_seq);

        let resync = ResyncRequired {
            protocol_version: PROTOCOL_VERSION,
            stream_epoch: EPOCH_A.to_string(),
            reason: "lagged".to_string(),
            latest_seq: max_seq,
        };
        let r_json = serde_json::to_string(&resync).expect("serialize resync");
        assert!(r_json.contains(&format!("\"latest_seq\":\"{max_seq}\"")));
        let r_parsed: ResyncRequired =
            serde_json::from_str(&r_json).expect("deserialize resync");
        assert_eq!(r_parsed.latest_seq, max_seq);

        // Reject bare numeric seq, signed strings, and overflow.
        let bare_num = r_json.replace(&format!("\"{max_seq}\""), "42");
        assert!(serde_json::from_str::<ResyncRequired>(&bare_num).is_err());

        let plus_str = r_json.replace(&format!("\"{max_seq}\""), "\"+42\"");
        assert!(serde_json::from_str::<ResyncRequired>(&plus_str).is_err());

        let overflow = r_json
            .replace(&format!("\"{max_seq}\""), "\"18446744073709551616\"");
        assert!(serde_json::from_str::<ResyncRequired>(&overflow).is_err());
    }

    #[test]
    fn compact_tx_tuple_distinguishes_verified_zero_from_pending_none() {
        let pending = CompactTx::pending(hex_id(1), 1_700_000_001);
        let pending_json =
            serde_json::to_string(&pending).expect("serialize pending");
        assert_eq!(pending_json, format!("[\"{}\",1700000001]", hex_id(1)));
        let pending_rt: CompactTx =
            serde_json::from_str(&pending_json).expect("deserialize");
        assert_eq!(pending_rt, pending);
        assert_eq!(pending_rt.fee, None);
        assert_eq!(pending_rt.vsize, None);
        assert_eq!(pending_rt.value, None);
        assert!(!pending_rt.has_details());

        let zero_fee_and_value = CompactTx {
            txid: hex_id(2),
            first_seen: 1_700_000_002,
            fee: Some(0),
            vsize: Some(110),
            value: Some(0),
            flags: TxFlags::NONE,
            op_return_text: None,
            observed_order: 0,
        };
        let zero_json =
            serde_json::to_string(&zero_fee_and_value).expect("serialize zero");
        assert_eq!(
            zero_json,
            format!("[\"{}\",1700000002,0,110,0]", hex_id(2))
        );
        let zero_rt: CompactTx =
            serde_json::from_str(&zero_json).expect("deserialize");
        assert_eq!(zero_rt, zero_fee_and_value);
        assert_eq!(zero_rt.fee, Some(0));
        assert_eq!(zero_rt.vsize, Some(110));
        assert_eq!(zero_rt.value, Some(0));
        assert!(zero_rt.has_details());
        assert_eq!(zero_rt.fee_rate_sat_per_vb(), Some(0.0));

        // Partial details: verified zero fee, pending vsize/value.
        let fee_only = CompactTx {
            txid: hex_id(3),
            first_seen: 1_700_000_003,
            fee: Some(0),
            vsize: None,
            value: None,
            flags: TxFlags::NONE,
            op_return_text: None,
            observed_order: 0,
        };
        let fee_only_json =
            serde_json::to_string(&fee_only).expect("serialize fee_only");
        assert_eq!(fee_only_json, format!("[\"{}\",1700000003,0]", hex_id(3)));
        assert_eq!(
            serde_json::from_str::<CompactTx>(&fee_only_json)
                .expect("deserialize"),
            fee_only
        );

        // Full tuple with notable flags and OP_RETURN text.
        let flags = TxFlags::WHALE | TxFlags::OP_RETURN_MSG;
        let full = CompactTx {
            txid: hex_id(4),
            first_seen: 1_700_000_004,
            fee: Some(25_000),
            vsize: Some(225),
            value: Some(500_000_000),
            flags,
            op_return_text: Some("hello bitcoin".to_string()),
            observed_order: 0,
        };
        let full_json = serde_json::to_string(&full).expect("serialize full");
        assert_eq!(
            full_json,
            format!(
                "[\"{}\",1700000004,25000,225,500000000,{},\"hello bitcoin\"]",
                hex_id(4),
                flags
            )
        );
        assert_eq!(
            serde_json::from_str::<CompactTx>(&full_json).expect("deserialize"),
            full
        );

        // Optional 8th element is emitted only when observed_order != 0.
        let ordered = CompactTx {
            observed_order: 3,
            ..CompactTx::pending(hex_id(5), 1_700_000_005)
        };
        let ordered_json =
            serde_json::to_string(&ordered).expect("serialize ordered");
        assert_eq!(
            ordered_json,
            format!("[\"{}\",1700000005,null,null,null,0,null,3]", hex_id(5))
        );
        assert_eq!(
            serde_json::from_str::<CompactTx>(&ordered_json)
                .expect("deserialize"),
            ordered
        );

        // Reject too few or too many tuple elements.
        assert!(serde_json::from_str::<CompactTx>("[\"only_txid\"]").is_err());
        assert!(serde_json::from_str::<CompactTx>(
            "[\"tx\",1,2,3,4,5,\"msg\",\"extra\"]"
        )
        .is_err());
        assert!(serde_json::from_str::<CompactTx>(
            "[\"tx\",1,2,3,4,5,\"msg\",7,99]"
        )
        .is_err());
    }

    #[test]
    fn wire_enums_round_trip_serde() {
        let deltas = vec![
            delta(
                1,
                DeltaKind::MembershipAdd {
                    txid: hex_id(1),
                    first_seen: 100,
                },
            ),
            delta(
                2,
                DeltaKind::MembershipRemove {
                    txids: vec![hex_id(1)],
                },
            ),
            delta(
                3,
                DeltaKind::TxDetails {
                    txid: hex_id(2),
                    fee: 0,
                    vsize: 141,
                    value: Some(0),
                    flags: TxFlags::CONSOLIDATION,
                    op_return_text: None,
                    first_seen: None,
                },
            ),
            delta(
                4,
                DeltaKind::BlockObserved {
                    hash: hex_id(9),
                    observed_at: 200,
                },
            ),
            delta(5, DeltaKind::BlockDetails(sample_block(900_000, 9))),
            delta(
                6,
                DeltaKind::BlockInclusion {
                    hash: hex_id(9),
                    height: 900_000,
                    txids: vec![hex_id(2)],
                },
            ),
            delta(7, DeltaKind::BlockDisconnected { hash: hex_id(9) }),
            delta(
                8,
                DeltaKind::CoverageChanged {
                    coverage: Coverage::Partial {
                        reason: "zmq gap".to_string(),
                    },
                },
            ),
            delta(9, DeltaKind::MetricsUpdated { node_mempool: None }),
        ];

        for item in deltas {
            let encoded =
                serde_json::to_string(&item).expect("serialize delta");
            let decoded: HeartbeatDelta =
                serde_json::from_str(&encoded).expect("deserialize");
            assert_eq!(decoded, item);
        }

        let statuses = vec![
            TxLookupStatus::Unconfirmed(CompactTx::pending(hex_id(5), 1234)),
            TxLookupStatus::Confirmed {
                txid: hex_id(6),
                block_hash: hex_id(7),
                block_height: 900_001,
            },
            TxLookupStatus::Absent {
                coverage: Coverage::Unknown {
                    reason: "booting".to_string(),
                },
            },
        ];
        for status in statuses {
            let encoded = serde_json::to_string(&status)
                .expect("serialize lookup status");
            let decoded: TxLookupStatus =
                serde_json::from_str(&encoded).expect("deserialize");
            assert_eq!(decoded, status);
        }
    }

    #[test]
    fn snapshot_validation_preserves_prior_coherent_state() {
        let mut mirror = HeartbeatMirror::default();
        assert_eq!(mirror.revision(), None);
        assert_eq!(mirror.known_vbytes(), None);

        let good = base_snapshot(10, vec![CompactTx::pending(hex_id(1), 100)]);
        mirror.install_snapshot(good).expect("install valid");
        let before = mirror.observable_state();

        let mut bad_ver = base_snapshot(20, vec![]);
        bad_ver.protocol_version = PROTOCOL_VERSION + 1;
        assert_eq!(
            mirror.install_snapshot(bad_ver),
            Err(MirrorError::UnsupportedProtocolVersion {
                expected: PROTOCOL_VERSION,
                got: PROTOCOL_VERSION + 1,
            })
        );
        assert_eq!(mirror.observable_state(), before);

        let mut empty_epoch = base_snapshot(21, vec![]);
        empty_epoch.stream_epoch.clear();
        assert_eq!(
            mirror.install_snapshot(empty_epoch),
            Err(MirrorError::EmptyStreamEpoch)
        );
        assert_eq!(mirror.observable_state(), before);
    }

    #[test]
    fn delta_checks_duplicate_gap_epoch_and_version() {
        let mut mirror = HeartbeatMirror::default();

        // Delta before snapshot requests resync.
        assert!(matches!(
            mirror.apply_delta(delta(
                1,
                DeltaKind::MembershipRemove { txids: vec![] }
            )),
            ApplyOutcome::ResyncNeeded(_)
        ));
        assert!(mirror.resync_reason().is_some());

        // Installing a valid snapshot clears resync_reason.
        mirror
            .install_snapshot(base_snapshot(10, vec![]))
            .expect("install");
        assert_eq!(mirror.resync_reason(), None);
        assert_eq!(mirror.revision(), Some((EPOCH_A, 10)));

        // Duplicates (seq <= self.seq) are ignored without changing state.
        assert_eq!(
            mirror.apply_delta(delta(
                10,
                DeltaKind::MembershipAdd {
                    txid: hex_id(1),
                    first_seen: 100,
                },
            )),
            ApplyOutcome::DuplicateIgnored
        );
        assert_eq!(
            mirror.apply_delta(delta(
                5,
                DeltaKind::MembershipAdd {
                    txid: hex_id(2),
                    first_seen: 100,
                },
            )),
            ApplyOutcome::DuplicateIgnored
        );
        assert_eq!(mirror.tx_count(), 0);
        assert_eq!(mirror.resync_reason(), None);

        // Next sequential delta applies cleanly.
        assert_eq!(
            mirror.apply_delta(delta(
                11,
                DeltaKind::MembershipAdd {
                    txid: hex_id(3),
                    first_seen: 111,
                },
            )),
            ApplyOutcome::Applied
        );
        assert_eq!(mirror.revision(), Some((EPOCH_A, 11)));
        assert!(mirror.has_tx(&hex_id(3)));

        // Sequence gap sets resync_reason and preserves state at seq 11.
        let coherent_at_11 = mirror.observable_state();
        assert!(matches!(
            mirror.apply_delta(delta(
                13,
                DeltaKind::MembershipAdd {
                    txid: hex_id(4),
                    first_seen: 113,
                },
            )),
            ApplyOutcome::ResyncNeeded(_)
        ));
        assert!(mirror.resync_reason().is_some());
        assert_eq!(mirror.revision(), Some((EPOCH_A, 11)));
        assert!(!mirror.has_tx(&hex_id(4)));
        assert_eq!(mirror.tx_count(), coherent_at_11.members.len());

        // Re-install snapshot to test epoch mismatch.
        mirror
            .install_snapshot(base_snapshot(11, vec![]))
            .expect("reinstall");
        let mut wrong_epoch =
            delta(12, DeltaKind::MembershipRemove { txids: vec![] });
        wrong_epoch.stream_epoch = EPOCH_B.to_string();
        assert!(matches!(
            mirror.apply_delta(wrong_epoch),
            ApplyOutcome::ResyncNeeded(_)
        ));
        assert_eq!(mirror.revision(), Some((EPOCH_A, 11)));

        // Re-install snapshot to test protocol version mismatch.
        mirror
            .install_snapshot(base_snapshot(11, vec![]))
            .expect("reinstall");
        let mut wrong_version =
            delta(12, DeltaKind::MembershipRemove { txids: vec![] });
        wrong_version.protocol_version = PROTOCOL_VERSION + 9;
        assert!(matches!(
            mirror.apply_delta(wrong_version),
            ApplyOutcome::ResyncNeeded(_)
        ));
        assert_eq!(mirror.revision(), Some((EPOCH_A, 11)));
    }

    #[test]
    fn delayed_tx_details_never_resurrects_removed_member() {
        let mut mirror = HeartbeatMirror::default();
        mirror
            .install_snapshot(base_snapshot(0, vec![]))
            .expect("install");

        let tx1 = hex_id(1);
        assert_eq!(
            mirror.apply_delta(delta(
                1,
                DeltaKind::MembershipAdd {
                    txid: tx1.clone(),
                    first_seen: 100,
                },
            )),
            ApplyOutcome::Applied
        );
        assert_eq!(mirror.known_vbytes(), None);

        assert_eq!(
            mirror.apply_delta(delta(
                2,
                DeltaKind::MembershipRemove {
                    txids: vec![tx1.clone()],
                },
            )),
            ApplyOutcome::Applied
        );
        assert!(!mirror.has_tx(&tx1));
        assert_eq!(mirror.known_vbytes(), Some(0));

        // Delayed TxDetails arrives after removal: must NOT resurrect tx1.
        assert_eq!(
            mirror.apply_delta(delta(
                3,
                DeltaKind::TxDetails {
                    txid: tx1.clone(),
                    fee: 1000,
                    vsize: 141,
                    value: Some(50_000),
                    flags: TxFlags::WHALE,
                    op_return_text: Some("ghost".to_string()),
                    first_seen: None,
                },
            )),
            ApplyOutcome::Applied
        );
        assert!(!mirror.has_tx(&tx1));
        assert_eq!(mirror.tx_count(), 0);
        assert_eq!(mirror.get_tx(&tx1), None);
    }

    #[test]
    fn block_inclusion_respects_observation_fence_and_exact_txids() {
        let mut mirror = HeartbeatMirror::default();
        let tx_from_snap = hex_id(10);
        let tx_before_block = hex_id(11);
        let tx_readded_after_block = hex_id(12);
        let tx_unrelated_high_fee = hex_id(13);
        let tx_never_seen = hex_id(14);
        let block_hash = hex_id(0xbb);

        mirror
            .install_snapshot(base_snapshot(
                0,
                vec![CompactTx::pending(tx_from_snap.clone(), 100)],
            ))
            .expect("install");

        // Add tx_before_block and tx_unrelated_high_fee before BlockObserved.
        assert_eq!(
            mirror.apply_delta(delta(
                1,
                DeltaKind::MembershipAdd {
                    txid: tx_before_block.clone(),
                    first_seen: 101,
                },
            )),
            ApplyOutcome::Applied
        );
        assert_eq!(
            mirror.apply_delta(delta(
                2,
                DeltaKind::MembershipAdd {
                    txid: tx_unrelated_high_fee.clone(),
                    first_seen: 102,
                },
            )),
            ApplyOutcome::Applied
        );
        assert_eq!(
            mirror.apply_delta(delta(
                3,
                DeltaKind::TxDetails {
                    txid: tx_unrelated_high_fee.clone(),
                    fee: 9_999_999,
                    vsize: 100,
                    value: Some(1_000_000),
                    flags: TxFlags::FEE_OUTLIER,
                    op_return_text: None,
                    first_seen: None,
                },
            )),
            ApplyOutcome::Applied
        );

        // Observe the block.
        assert_eq!(
            mirror.apply_delta(delta(
                4,
                DeltaKind::BlockObserved {
                    hash: block_hash.clone(),
                    observed_at: 104,
                },
            )),
            ApplyOutcome::Applied
        );
        assert_eq!(mirror.pending_blocks().len(), 1);
        assert_eq!(mirror.pending_blocks()[0].hash, block_hash);

        // Late TxDetails for tx_before_block arrives after BlockObserved:
        // must NOT move its observation order past BlockObserved.
        assert_eq!(
            mirror.apply_delta(delta(
                5,
                DeltaKind::TxDetails {
                    txid: tx_before_block.clone(),
                    fee: 500,
                    vsize: 140,
                    value: Some(10_000),
                    flags: TxFlags::NONE,
                    op_return_text: None,
                    first_seen: None,
                },
            )),
            ApplyOutcome::Applied
        );

        // tx_readded_after_block enters AFTER BlockObserved.
        assert_eq!(
            mirror.apply_delta(delta(
                6,
                DeltaKind::MembershipAdd {
                    txid: tx_readded_after_block.clone(),
                    first_seen: 106,
                },
            )),
            ApplyOutcome::Applied
        );

        // BlockInclusion lists tx_from_snap, tx_before_block,
        // tx_readded_after_block, and tx_never_seen.
        assert_eq!(
            mirror.apply_delta(delta(
                7,
                DeltaKind::BlockInclusion {
                    hash: block_hash.clone(),
                    height: 900_000,
                    txids: vec![
                        tx_from_snap.clone(),
                        tx_before_block.clone(),
                        tx_readded_after_block.clone(),
                        tx_never_seen.clone(),
                    ],
                },
            )),
            ApplyOutcome::Applied
        );

        // Snapshot member and pre-block member are confirmed & removed.
        assert!(!mirror.has_tx(&tx_from_snap));
        assert!(!mirror.has_tx(&tx_before_block));
        assert_eq!(
            mirror.confirmed_in(&tx_from_snap),
            Some((block_hash.as_str(), 900_000))
        );
        assert_eq!(
            mirror.confirmed_in(&tx_before_block),
            Some((block_hash.as_str(), 900_000))
        );

        // Member added after BlockObserved stays in mempool and is NOT confirmed.
        assert!(mirror.has_tx(&tx_readded_after_block));
        assert_eq!(mirror.confirmed_in(&tx_readded_after_block), None);

        // High-fee tx not in BlockInclusion stays in mempool (no fee-rank guessing).
        assert!(mirror.has_tx(&tx_unrelated_high_fee));
        assert_eq!(mirror.confirmed_in(&tx_unrelated_high_fee), None);

        // Unknown txid not in mempool is NOT inserted into confirmed.
        assert_eq!(mirror.confirmed_in(&tx_never_seen), None);

        // Pending block picked up height from BlockInclusion.
        assert_eq!(mirror.pending_blocks()[0].height, Some(900_000));
    }

    #[test]
    fn block_disconnected_retracts_only_matching_hash_without_readmission() {
        let mut mirror = HeartbeatMirror::default();
        let tx_a = hex_id(1);
        let tx_b = hex_id(2);
        let block_a = sample_block(900_000, 0xaa);
        let block_b = sample_block(900_001, 0xbb);

        mirror
            .install_snapshot(base_snapshot(
                0,
                vec![
                    CompactTx::pending(tx_a.clone(), 100),
                    CompactTx::pending(tx_b.clone(), 100),
                ],
            ))
            .expect("install");

        assert_eq!(
            mirror.apply_delta(delta(
                1,
                DeltaKind::BlockObserved {
                    hash: block_a.hash.clone(),
                    observed_at: 101,
                },
            )),
            ApplyOutcome::Applied
        );
        assert_eq!(
            mirror.apply_delta(delta(
                2,
                DeltaKind::BlockDetails(block_a.clone())
            )),
            ApplyOutcome::Applied
        );
        assert_eq!(
            mirror.apply_delta(delta(
                3,
                DeltaKind::BlockInclusion {
                    hash: block_a.hash.clone(),
                    height: block_a.height,
                    txids: vec![tx_a.clone()],
                },
            )),
            ApplyOutcome::Applied
        );

        assert_eq!(
            mirror.apply_delta(delta(
                4,
                DeltaKind::BlockObserved {
                    hash: block_b.hash.clone(),
                    observed_at: 104,
                },
            )),
            ApplyOutcome::Applied
        );
        assert_eq!(
            mirror.apply_delta(delta(
                5,
                DeltaKind::BlockInclusion {
                    hash: block_b.hash.clone(),
                    height: block_b.height,
                    txids: vec![tx_b.clone()],
                },
            )),
            ApplyOutcome::Applied
        );
        assert_eq!(
            mirror.apply_delta(delta(
                6,
                DeltaKind::BlockDetails(block_b.clone())
            )),
            ApplyOutcome::Applied
        );

        assert_eq!(mirror.recent_blocks().len(), 2);
        assert_eq!(
            mirror.confirmed_in(&tx_a),
            Some((block_a.hash.as_str(), block_a.height))
        );
        assert_eq!(
            mirror.confirmed_in(&tx_b),
            Some((block_b.hash.as_str(), block_b.height))
        );

        // Disconnect block_b only.
        assert_eq!(
            mirror.apply_delta(delta(
                7,
                DeltaKind::BlockDisconnected {
                    hash: block_b.hash.clone(),
                },
            )),
            ApplyOutcome::Applied
        );

        // block_b removed from recent_blocks, block_a untouched.
        assert_eq!(mirror.recent_blocks(), std::slice::from_ref(&block_a));
        // tx_b confirmation retracted, tx_a confirmation untouched.
        assert_eq!(mirror.confirmed_in(&tx_b), None);
        assert_eq!(
            mirror.confirmed_in(&tx_a),
            Some((block_a.hash.as_str(), block_a.height))
        );
        // tx_b must NOT be re-admitted to members implicitly.
        assert!(!mirror.has_tx(&tx_b));
        assert_eq!(mirror.tx_count(), 0);
    }

    #[test]
    fn continuous_and_rejoining_mirrors_match_exactly_at_same_revision() {
        let block_1 = sample_block(900_000, 0x11);
        let block_2 = sample_block(900_001, 0x22);
        let tx1 = hex_id(1);
        let tx2 = hex_id(2);
        let tx3 = hex_id(3);
        let tx4 = hex_id(4);

        let initial = base_snapshot(
            0,
            vec![CompactTx::pending(tx1.clone(), 1_700_000_000)],
        );
        let stream = vec![
            delta(
                1,
                DeltaKind::TxDetails {
                    txid: tx1.clone(),
                    fee: 1_200,
                    vsize: 141,
                    value: Some(50_000),
                    flags: TxFlags::NONE,
                    op_return_text: None,
                    first_seen: None,
                },
            ),
            delta(
                2,
                DeltaKind::MembershipAdd {
                    txid: tx2.clone(),
                    first_seen: 1_700_000_002,
                },
            ),
            delta(
                3,
                DeltaKind::MembershipAdd {
                    txid: tx3.clone(),
                    first_seen: 1_700_000_003,
                },
            ),
            delta(
                4,
                DeltaKind::BlockObserved {
                    hash: block_1.hash.clone(),
                    observed_at: 1_700_000_004,
                },
            ),
            delta(
                5,
                DeltaKind::TxDetails {
                    txid: tx2.clone(),
                    fee: 0,
                    vsize: 200,
                    value: Some(0),
                    flags: TxFlags::OP_RETURN_MSG,
                    op_return_text: Some("anchored".to_string()),
                    first_seen: None,
                },
            ),
            // Mid-stream snapshot cutpoint at seq 5 (with block_1 still pending!).
            delta(
                6,
                DeltaKind::MembershipAdd {
                    txid: tx4.clone(),
                    first_seen: 1_700_000_006,
                },
            ),
            delta(
                7,
                DeltaKind::BlockInclusion {
                    hash: block_1.hash.clone(),
                    height: block_1.height,
                    txids: vec![tx1.clone(), tx4.clone()],
                },
            ),
            delta(8, DeltaKind::BlockDetails(block_1.clone())),
            delta(
                9,
                DeltaKind::MembershipRemove {
                    txids: vec![tx3.clone()],
                },
            ),
            delta(
                10,
                DeltaKind::CoverageChanged {
                    coverage: Coverage::Partial {
                        reason: "checkpoint pending".to_string(),
                    },
                },
            ),
            delta(
                11,
                DeltaKind::MetricsUpdated {
                    node_mempool: Some(NodeMempoolAggregate {
                        tx_count: 2,
                        vbytes: 341,
                        observed_at: 1_700_000_011,
                        stale: false,
                    }),
                },
            ),
            delta(
                12,
                DeltaKind::BlockObserved {
                    hash: block_2.hash.clone(),
                    observed_at: 1_700_000_012,
                },
            ),
            delta(13, DeltaKind::BlockDetails(block_2.clone())),
            delta(
                14,
                DeltaKind::BlockDisconnected {
                    hash: block_2.hash.clone(),
                },
            ),
            delta(
                15,
                DeltaKind::CoverageChanged {
                    coverage: Coverage::Complete,
                },
            ),
        ];

        let mut continuous = HeartbeatMirror::default();
        continuous.install_snapshot(initial).expect("install");

        let mut mid_snapshot = None;
        for d in &stream {
            assert_eq!(
                continuous.apply_delta(d.clone()),
                ApplyOutcome::Applied
            );
            if d.seq == 5 {
                mid_snapshot = continuous.to_snapshot(
                    "snap-5".to_string(),
                    1_700_000_005,
                    Some(1_700_000_005),
                );
            }
        }

        let mut rejoining = HeartbeatMirror::default();
        rejoining
            .install_snapshot(mid_snapshot.expect("mid snapshot"))
            .expect("install mid");

        // Replaying earlier deltas (seq <= 5) is ignored; trailing deltas 6..=15 apply.
        for d in &stream {
            let outcome = rejoining.apply_delta(d.clone());
            if d.seq <= 5 {
                assert_eq!(outcome, ApplyOutcome::DuplicateIgnored);
            } else {
                assert_eq!(outcome, ApplyOutcome::Applied);
            }
        }

        assert!(continuous.same_observable_state(&rejoining));
        assert_eq!(continuous.observable_state(), rejoining.observable_state());
        assert_eq!(continuous.revision(), Some((EPOCH_A, 15)));
        // tx4 arrived at seq 6 AFTER block_1 was observed at seq 4, so BOTH
        // mirrors must have preserved tx4 despite block_1's inclusion list.
        assert!(continuous.has_tx(&tx4));
        assert!(rejoining.has_tx(&tx4));
        assert!(continuous.has_tx(&tx2));
        assert!(!continuous.has_tx(&tx1));
        assert!(!continuous.has_tx(&tx3));
    }

    #[test]
    fn recent_blocks_capped_at_144_keeping_latest_heights() {
        let mut mirror = HeartbeatMirror::default();
        mirror
            .install_snapshot(base_snapshot(0, vec![]))
            .expect("install");

        for i in 0..160u64 {
            let block = CanonicalBlock {
                height: 800_000 + i,
                hash: format!("{i:064x}"),
                timestamp: 1_700_000_000 + i,
                tx_count: 100,
                total_fees: 1_000,
                size: 10_000,
                weight: 40_000,
                observed_at: 1_700_000_000 + i,
                miner: None,
            };
            assert_eq!(
                mirror
                    .apply_delta(delta(i + 1, DeltaKind::BlockDetails(block))),
                ApplyOutcome::Applied
            );
        }

        assert_eq!(mirror.recent_blocks().len(), MAX_RECENT_BLOCKS);
        assert_eq!(mirror.recent_blocks().first().unwrap().height, 800_016);
        assert_eq!(mirror.recent_blocks().last().unwrap().height, 800_159);
    }

    #[test]
    fn lookup_tx_vbytes_and_flags_helpers() {
        let flags = TxFlags::from_bools(true, false, true, false, false, true);
        assert_eq!(
            flags,
            TxFlags::WHALE | TxFlags::CONSOLIDATION | TxFlags::OP_RETURN_MSG
        );
        assert!(TxFlags::contains(flags, TxFlags::WHALE));
        assert!(!TxFlags::contains(flags, TxFlags::FAN_OUT));
        assert!(TxFlags::is_notable(flags));
        assert!(!TxFlags::is_notable(TxFlags::NONE));

        let mut mirror = HeartbeatMirror::default();
        assert_eq!(mirror.known_vbytes(), None);
        assert_eq!(mirror.exact_vbytes(), None);

        let tx1 = hex_id(1);
        let tx2 = hex_id(2);
        let tx3 = hex_id(3);
        let block_hash = hex_id(0xcc);

        mirror
            .install_snapshot(base_snapshot(
                0,
                vec![
                    CompactTx::pending(tx1.clone(), 100),
                    CompactTx::pending(tx2.clone(), 101),
                ],
            ))
            .expect("install");
        assert_eq!(mirror.known_vbytes(), None);
        assert_eq!(mirror.exact_vbytes(), None);
        assert_eq!(mirror.pending_details_count(), 2);

        assert_eq!(
            mirror.apply_delta(delta(
                1,
                DeltaKind::TxDetails {
                    txid: tx1.clone(),
                    fee: 250,
                    vsize: 140,
                    value: Some(10_000),
                    flags,
                    op_return_text: None,
                    first_seen: None,
                },
            )),
            ApplyOutcome::Applied
        );
        assert_eq!(mirror.known_vbytes(), Some(140));
        assert_eq!(mirror.exact_vbytes(), None);
        assert_eq!(mirror.pending_details_count(), 1);

        assert_eq!(
            mirror.apply_delta(delta(
                2,
                DeltaKind::BlockObserved {
                    hash: block_hash.clone(),
                    observed_at: 102,
                },
            )),
            ApplyOutcome::Applied
        );
        assert_eq!(
            mirror.apply_delta(delta(
                3,
                DeltaKind::BlockInclusion {
                    hash: block_hash.clone(),
                    height: 900_500,
                    txids: vec![tx2.clone()],
                },
            )),
            ApplyOutcome::Applied
        );
        assert_eq!(mirror.known_vbytes(), Some(140));
        assert_eq!(mirror.exact_vbytes(), Some(140));

        assert!(matches!(
            mirror.lookup_tx(&tx1),
            TxLookupStatus::Unconfirmed(ref tx) if tx.txid == tx1 && tx.flags == flags
        ));
        assert_eq!(
            mirror.lookup_tx(&tx2),
            TxLookupStatus::Confirmed {
                txid: tx2,
                block_hash,
                block_height: 900_500,
            }
        );
        assert_eq!(
            mirror.lookup_tx(&tx3),
            TxLookupStatus::Absent {
                coverage: Coverage::Complete,
            }
        );
    }

    #[test]
    fn snapshot_preserves_post_block_add_ordering_across_block_inclusion() {
        let tx_before = hex_id(0x01);
        let tx_after = hex_id(0x02);
        let tx_after_b2 = hex_id(0x03);
        let block_1 = hex_id(0xb1);
        let block_2 = hex_id(0xb2);

        let mut continuous = HeartbeatMirror::default();
        continuous
            .install_snapshot(base_snapshot(
                0,
                vec![CompactTx::pending(tx_before.clone(), 1_700_000_000)],
            ))
            .expect("install initial");

        // Advance through seq 1..3 so BlockObserved(B1) lands at seq 4 and
        // MembershipAdd(tx_after) lands at seq 5.
        for seq in 1..=3u64 {
            assert_eq!(
                continuous.apply_delta(delta(
                    seq,
                    DeltaKind::MembershipRemove { txids: vec![] },
                )),
                ApplyOutcome::Applied
            );
        }
        assert_eq!(
            continuous.apply_delta(delta(
                4,
                DeltaKind::BlockObserved {
                    hash: block_1.clone(),
                    observed_at: 1_700_000_004,
                },
            )),
            ApplyOutcome::Applied
        );
        assert_eq!(
            continuous.apply_delta(delta(
                5,
                DeltaKind::MembershipAdd {
                    txid: tx_after.clone(),
                    first_seen: 1_700_000_005,
                },
            )),
            ApplyOutcome::Applied
        );

        // Snapshot at seq 5 (after BlockObserved(B1) and MembershipAdd(X)),
        // round-tripped through JSON to verify wire fidelity and compactness.
        let snap_5 = continuous
            .to_snapshot("snap-5".to_string(), 1_700_000_005, None)
            .expect("to_snapshot");
        let snap_5_json =
            serde_json::to_string(&snap_5).expect("serialize snap_5");
        let tx_before_in_snap = snap_5
            .transactions
            .iter()
            .find(|t| t.txid == tx_before)
            .expect("tx_before in snap");
        let tx_after_in_snap = snap_5
            .transactions
            .iter()
            .find(|t| t.txid == tx_after)
            .expect("tx_after in snap");
        assert_eq!(tx_before_in_snap.observed_order, 0);
        assert_eq!(tx_after_in_snap.observed_order, 1);
        assert_eq!(snap_5.pending_blocks[0].observed_order, 0);
        assert!(
            snap_5_json.contains(&format!("[\"{tx_before}\",1700000000]")),
            "pre-block tx must serialize with 0 extra bytes: {snap_5_json}"
        );

        let mut rejoining = HeartbeatMirror::default();
        let snap_5_rt: HeartbeatSnapshot =
            serde_json::from_str(&snap_5_json).expect("deserialize snap_5");
        rejoining
            .install_snapshot(snap_5_rt)
            .expect("rejoining install snap_5");
        assert!(continuous.same_observable_state(&rejoining));

        // Seq 6: BlockInclusion(B1, [tx_before, tx_after]).
        // Both mirrors must evict tx_before and KEEP tx_after!
        let inc_b1 = delta(
            6,
            DeltaKind::BlockInclusion {
                hash: block_1.clone(),
                height: 900_001,
                txids: vec![tx_before.clone(), tx_after.clone()],
            },
        );
        assert_eq!(
            continuous.apply_delta(inc_b1.clone()),
            ApplyOutcome::Applied
        );
        assert_eq!(rejoining.apply_delta(inc_b1), ApplyOutcome::Applied);
        assert!(continuous.same_observable_state(&rejoining));
        assert!(!continuous.has_tx(&tx_before));
        assert!(!rejoining.has_tx(&tx_before));
        assert!(continuous.has_tx(&tx_after));
        assert!(rejoining.has_tx(&tx_after));

        // Verify post-snapshot clock initialization: a second pending block B2
        // observed at seq 7 and tx_after_b2 added at seq 8 must preserve order
        // across another snapshot cutpoint too.
        let obs_b2 = delta(
            7,
            DeltaKind::BlockObserved {
                hash: block_2.clone(),
                observed_at: 1_700_000_007,
            },
        );
        let add_after_b2 = delta(
            8,
            DeltaKind::MembershipAdd {
                txid: tx_after_b2.clone(),
                first_seen: 1_700_000_008,
            },
        );
        for d in [obs_b2, add_after_b2] {
            assert_eq!(
                continuous.apply_delta(d.clone()),
                ApplyOutcome::Applied
            );
            assert_eq!(rejoining.apply_delta(d), ApplyOutcome::Applied);
        }

        let snap_8_json = serde_json::to_string(
            &rejoining
                .to_snapshot("snap-8".to_string(), 1_700_000_008, None)
                .expect("snap_8"),
        )
        .expect("serialize snap_8");
        let mut third = HeartbeatMirror::default();
        third
            .install_snapshot(
                serde_json::from_str(&snap_8_json).expect("deserialize snap_8"),
            )
            .expect("install snap_8");

        let inc_b2 = delta(
            9,
            DeltaKind::BlockInclusion {
                hash: block_2,
                height: 900_002,
                txids: vec![tx_after.clone(), tx_after_b2.clone()],
            },
        );
        assert_eq!(
            continuous.apply_delta(inc_b2.clone()),
            ApplyOutcome::Applied
        );
        assert_eq!(
            rejoining.apply_delta(inc_b2.clone()),
            ApplyOutcome::Applied
        );
        assert_eq!(third.apply_delta(inc_b2), ApplyOutcome::Applied);

        assert!(continuous.same_observable_state(&rejoining));
        assert!(continuous.same_observable_state(&third));
        assert!(!third.has_tx(&tx_after));
        assert!(third.has_tx(&tx_after_b2));
    }

    #[test]
    fn rejoining_mirror_after_block_inclusion_preserves_confirmations_and_observable_state(
    ) {
        let tx_mined_1 = hex_id(0x11);
        let tx_mined_2 = hex_id(0x12);
        let tx_remaining = hex_id(0x13);
        let block_1 = sample_block(900_100, 0xb1);

        let mut continuous = HeartbeatMirror::default();
        continuous
            .install_snapshot(base_snapshot(
                0,
                vec![
                    CompactTx::pending(tx_mined_1.clone(), 1_700_000_000),
                    CompactTx::pending(tx_mined_2.clone(), 1_700_000_001),
                    CompactTx::pending(tx_remaining.clone(), 1_700_000_002),
                ],
            ))
            .expect("install initial");

        assert_eq!(
            continuous.apply_delta(delta(
                1,
                DeltaKind::BlockObserved {
                    hash: block_1.hash.clone(),
                    observed_at: 1_700_000_010,
                },
            )),
            ApplyOutcome::Applied
        );
        assert_eq!(
            continuous.apply_delta(delta(
                2,
                DeltaKind::BlockInclusion {
                    hash: block_1.hash.clone(),
                    height: block_1.height,
                    txids: vec![tx_mined_2.clone(), tx_mined_1.clone()],
                },
            )),
            ApplyOutcome::Applied
        );
        assert_eq!(
            continuous.apply_delta(delta(
                3,
                DeltaKind::BlockDetails(block_1.clone())
            )),
            ApplyOutcome::Applied
        );

        // Snapshot taken AFTER BlockInclusion: rejoining mirror installs this
        // snapshot without ever replaying BlockInclusion.
        let snap_after = continuous
            .to_snapshot(
                "snap-after-inclusion".to_string(),
                1_700_000_020,
                None,
            )
            .expect("to_snapshot");
        assert_eq!(snap_after.recent_confirmations.len(), 1);
        assert_eq!(snap_after.recent_confirmations[0].hash, block_1.hash);
        assert_eq!(snap_after.recent_confirmations[0].height, block_1.height);
        // Sorted deterministically by txid.
        assert_eq!(
            snap_after.recent_confirmations[0].txids,
            vec![tx_mined_1.clone(), tx_mined_2.clone()]
        );

        let snap_json =
            serde_json::to_string(&snap_after).expect("serialize snapshot");
        let snap_rt: HeartbeatSnapshot =
            serde_json::from_str(&snap_json).expect("deserialize snapshot");

        let mut rejoining = HeartbeatMirror::default();
        rejoining
            .install_snapshot(snap_rt)
            .expect("install post-inclusion snapshot");

        assert!(continuous.same_observable_state(&rejoining));
        assert_eq!(
            rejoining.confirmed_in(&tx_mined_1),
            Some((block_1.hash.as_str(), block_1.height))
        );
        assert_eq!(
            rejoining.confirmed_in(&tx_mined_2),
            Some((block_1.hash.as_str(), block_1.height))
        );
        assert!(rejoining.has_tx(&tx_remaining));
        assert_eq!(rejoining.confirmed_in(&tx_remaining), None);
    }

    #[test]
    fn block_inclusion_fails_closed_for_unknown_or_disconnected_hash() {
        let tx1 = hex_id(0x21);
        let tx2 = hex_id(0x22);
        let tx3 = hex_id(0x23);
        let unknown_hash = hex_id(0xe1);
        let disconnected_hash = hex_id(0xe2);

        let mut mirror = HeartbeatMirror::default();
        mirror
            .install_snapshot(base_snapshot(
                0,
                vec![
                    CompactTx::pending(tx1.clone(), 1_700_000_000),
                    CompactTx::pending(tx2.clone(), 1_700_000_001),
                ],
            ))
            .expect("install initial");

        // BlockInclusion for an unobserved hash must fail closed while
        // still advancing seq cleanly.
        assert_eq!(
            mirror.apply_delta(delta(
                1,
                DeltaKind::BlockInclusion {
                    hash: unknown_hash,
                    height: 900_200,
                    txids: vec![tx1.clone()],
                },
            )),
            ApplyOutcome::Applied
        );
        assert_eq!(mirror.revision(), Some((EPOCH_A, 1)));
        assert!(mirror.has_tx(&tx1));
        assert!(mirror.has_tx(&tx2));
        assert_eq!(mirror.confirmed_count(), 0);

        // Observe a block, then disconnect it before a late BlockInclusion arrives.
        assert_eq!(
            mirror.apply_delta(delta(
                2,
                DeltaKind::BlockObserved {
                    hash: disconnected_hash.clone(),
                    observed_at: 1_700_000_010,
                },
            )),
            ApplyOutcome::Applied
        );
        assert_eq!(
            mirror.apply_delta(delta(
                3,
                DeltaKind::BlockDisconnected {
                    hash: disconnected_hash.clone(),
                },
            )),
            ApplyOutcome::Applied
        );
        assert_eq!(
            mirror.apply_delta(delta(
                4,
                DeltaKind::BlockInclusion {
                    hash: disconnected_hash,
                    height: 900_201,
                    txids: vec![tx1.clone(), tx2.clone()],
                },
            )),
            ApplyOutcome::Applied
        );
        assert_eq!(mirror.revision(), Some((EPOCH_A, 4)));
        assert!(mirror.has_tx(&tx1));
        assert!(mirror.has_tx(&tx2));
        assert_eq!(mirror.confirmed_count(), 0);

        // Subsequent deltas still apply with no sequence gap.
        assert_eq!(
            mirror.apply_delta(delta(
                5,
                DeltaKind::MembershipAdd {
                    txid: tx3.clone(),
                    first_seen: 1_700_000_020,
                },
            )),
            ApplyOutcome::Applied
        );
        assert_eq!(mirror.revision(), Some((EPOCH_A, 5)));
        assert!(mirror.has_tx(&tx3));
    }

    #[test]
    fn tx_flags_from_notable_type_maps_all_known_variants() {
        assert_eq!(TxFlags::from_notable_type(Some("whale")), TxFlags::WHALE);
        assert_eq!(
            TxFlags::from_notable_type(Some("fee_outlier")),
            TxFlags::FEE_OUTLIER
        );
        assert_eq!(
            TxFlags::from_notable_type(Some("consolidation")),
            TxFlags::CONSOLIDATION
        );
        assert_eq!(
            TxFlags::from_notable_type(Some("fan_out")),
            TxFlags::FAN_OUT
        );
        assert_eq!(
            TxFlags::from_notable_type(Some("large_inscription")),
            TxFlags::LARGE_INSCRIPTION
        );
        assert_eq!(
            TxFlags::from_notable_type(Some("round_number")),
            TxFlags::NONE
        );
        assert_eq!(
            TxFlags::from_notable_type(Some("op_return_msg")),
            TxFlags::OP_RETURN_MSG
        );
        assert_eq!(TxFlags::from_notable_type(Some("unknown")), TxFlags::NONE);
        assert_eq!(TxFlags::from_notable_type(None), TxFlags::NONE);
    }

    #[test]
    fn apply_delta_with_effect_filters_fenced_inclusions_non_members_and_removals(
    ) {
        let mut mirror = HeartbeatMirror::default();
        let tx_before = hex_id(0x01);
        let tx_after = hex_id(0x02);
        let tx_ghost = hex_id(0x03);
        let tx_remove = hex_id(0x04);
        let block_hash = hex_id(0xb1);
        let unknown_hash = hex_id(0xb2);

        mirror
            .install_snapshot(base_snapshot(
                0,
                vec![
                    CompactTx::pending(tx_before.clone(), 100),
                    CompactTx::pending(tx_remove.clone(), 101),
                ],
            ))
            .expect("install");

        // TxDetails for a non-member is ignored and emits no effect.
        let (outcome, effect) = mirror.apply_delta_with_effect(&delta(
            1,
            DeltaKind::TxDetails {
                txid: tx_ghost.clone(),
                fee: 500,
                vsize: 140,
                value: Some(10_000),
                flags: TxFlags::WHALE,
                op_return_text: Some("ghost".to_string()),
                first_seen: None,
            },
        ));
        assert_eq!(outcome, ApplyOutcome::Applied);
        assert_eq!(effect, None);

        // TxDetails for a live member returns the updated CompactTx.
        let (outcome, effect) = mirror.apply_delta_with_effect(&delta(
            2,
            DeltaKind::TxDetails {
                txid: tx_before.clone(),
                fee: 750,
                vsize: 150,
                value: Some(25_000),
                flags: TxFlags::FEE_OUTLIER,
                op_return_text: None,
                first_seen: None,
            },
        ));
        assert_eq!(outcome, ApplyOutcome::Applied);
        assert_eq!(
            effect,
            Some(ApplyEffect::TxDetails {
                tx: CompactTx {
                    txid: tx_before.clone(),
                    first_seen: 100,
                    fee: Some(750),
                    vsize: Some(150),
                    value: Some(25_000),
                    flags: TxFlags::FEE_OUTLIER,
                    op_return_text: None,
                    observed_order: 0,
                },
            })
        );

        // MembershipRemove emits only txids actually removed from self.members.
        let (outcome, effect) = mirror.apply_delta_with_effect(&delta(
            3,
            DeltaKind::MembershipRemove {
                txids: vec![tx_ghost.clone(), tx_remove.clone()],
            },
        ));
        assert_eq!(outcome, ApplyOutcome::Applied);
        assert_eq!(
            effect,
            Some(ApplyEffect::MembershipRemove {
                txids: vec![tx_remove],
            })
        );

        // BlockObserved then MembershipAdd creates a post-block tx that must
        // not be confirmed by BlockInclusion for `block_hash`.
        let (outcome, effect) = mirror.apply_delta_with_effect(&delta(
            4,
            DeltaKind::BlockObserved {
                hash: block_hash.clone(),
                observed_at: 200,
            },
        ));
        assert_eq!(outcome, ApplyOutcome::Applied);
        assert_eq!(
            effect,
            Some(ApplyEffect::BlockObserved {
                hash: block_hash.clone(),
                observed_at: 200,
            })
        );

        let (outcome, effect) = mirror.apply_delta_with_effect(&delta(
            5,
            DeltaKind::MembershipAdd {
                txid: tx_after.clone(),
                first_seen: 205,
            },
        ));
        assert_eq!(outcome, ApplyOutcome::Applied);
        assert_eq!(
            effect,
            Some(ApplyEffect::MembershipAdd {
                txid: tx_after.clone(),
                first_seen: 205,
            })
        );

        // BlockInclusion returns ONLY tx_before (passed fence); tx_after and
        // tx_ghost are excluded.
        let (outcome, effect) = mirror.apply_delta_with_effect(&delta(
            6,
            DeltaKind::BlockInclusion {
                hash: block_hash.clone(),
                height: 900_000,
                txids: vec![tx_before.clone(), tx_after.clone(), tx_ghost],
            },
        ));
        assert_eq!(outcome, ApplyOutcome::Applied);
        assert_eq!(
            effect,
            Some(ApplyEffect::BlockInclusion {
                hash: block_hash,
                height: 900_000,
                confirmed_txids: vec![tx_before],
            })
        );

        // Unknown block hash fails closed with empty confirmed_txids.
        let (outcome, effect) = mirror.apply_delta_with_effect(&delta(
            7,
            DeltaKind::BlockInclusion {
                hash: unknown_hash.clone(),
                height: 900_001,
                txids: vec![tx_after],
            },
        ));
        assert_eq!(outcome, ApplyOutcome::Applied);
        assert_eq!(
            effect,
            Some(ApplyEffect::BlockInclusion {
                hash: unknown_hash,
                height: 900_001,
                confirmed_txids: vec![],
            })
        );

        // Duplicate delta returns no effect.
        let (outcome, effect) = mirror.apply_delta_with_effect(&delta(
            7,
            DeltaKind::CoverageChanged {
                coverage: Coverage::Complete,
            },
        ));
        assert_eq!(outcome, ApplyOutcome::DuplicateIgnored);
        assert_eq!(effect, None);
    }

    #[test]
    fn hydrate_member_details_is_details_only_and_preserves_known_fields() {
        let mut mirror = HeartbeatMirror::default();
        let tx_known = hex_id(0x10);
        let tx_unknown = hex_id(0x20);

        mirror
            .install_snapshot(base_snapshot(
                0,
                vec![CompactTx::pending(tx_known.clone(), 0)],
            ))
            .expect("install");

        // Never admits unknown txids.
        assert!(!mirror.hydrate_member_details(&TxMetadataHydration {
            txid: tx_unknown.clone(),
            first_seen: Some(1_700_000_000),
            fee: Some(500),
            vsize: Some(141),
            value: Some(50_000),
            flags: TxFlags::WHALE,
            op_return_text: Some("ghost".to_string()),
        }));
        assert!(!mirror.has_tx(&tx_unknown));

        // Hydrate fee, vsize, value, flags, op_return_text, and fill first_seen == 0.
        assert!(mirror.hydrate_member_details(&TxMetadataHydration {
            txid: tx_known.clone(),
            first_seen: Some(1_700_000_500),
            fee: Some(1_200),
            vsize: Some(200),
            value: Some(100_000),
            flags: TxFlags::WHALE,
            op_return_text: Some("hello".to_string()),
        }));

        let tx = mirror.get_tx(&tx_known).expect("member exists");
        assert_eq!(tx.first_seen, 1_700_000_500);
        assert_eq!(tx.fee, Some(1_200));
        assert_eq!(tx.vsize, Some(200));
        assert_eq!(tx.value, Some(100_000));
        assert_eq!(tx.flags, TxFlags::WHALE);
        assert_eq!(tx.op_return_text.as_deref(), Some("hello"));

        // Re-hydrating with None value/op_return and later first_seen is a no-op
        // and never overwrites known Some fields with None.
        assert!(!mirror.hydrate_member_details(&TxMetadataHydration {
            txid: tx_known.clone(),
            first_seen: Some(1_700_000_999),
            fee: Some(1_200),
            vsize: Some(200),
            value: None,
            flags: TxFlags::NONE,
            op_return_text: None,
        }));
        let tx = mirror.get_tx(&tx_known).expect("member exists");
        assert_eq!(tx.first_seen, 1_700_000_500);
        assert_eq!(tx.value, Some(100_000));
        assert_eq!(tx.op_return_text.as_deref(), Some("hello"));

        // Earlier first_seen must NEVER pull a known first_seen > 0 earlier,
        // while additional flag bits still merge cleanly.
        assert!(!mirror.hydrate_member_details(&TxMetadataHydration {
            txid: tx_known.clone(),
            first_seen: Some(1_700_000_100),
            fee: None,
            vsize: None,
            value: None,
            flags: TxFlags::NONE,
            op_return_text: None,
        }));
        assert!(mirror.hydrate_member_details(&TxMetadataHydration {
            txid: tx_known.clone(),
            first_seen: Some(1_700_000_100),
            fee: None,
            vsize: None,
            value: None,
            flags: TxFlags::OP_RETURN_MSG,
            op_return_text: None,
        }));
        let tx = mirror.get_tx(&tx_known).expect("member exists");
        assert_eq!(tx.first_seen, 1_700_000_500);
        assert_eq!(tx.flags, TxFlags::WHALE | TxFlags::OP_RETURN_MSG);
        assert_eq!(tx.fee, Some(1_200));
        assert_eq!(tx.vsize, Some(200));
        assert_eq!(tx.value, Some(100_000));
    }

    #[test]
    fn tx_details_delta_supports_optional_value_first_seen_and_merges_flags() {
        let mut mirror = HeartbeatMirror::default();
        let tx1 = hex_id(0x31);
        mirror
            .install_snapshot(base_snapshot(
                0,
                vec![CompactTx::pending(tx1.clone(), 0)],
            ))
            .expect("install");

        // Partial TxDetails without value populates fee, vsize, and first_seen (from 0).
        let (outcome, effect) = mirror.apply_delta_with_effect(&delta(
            1,
            DeltaKind::TxDetails {
                txid: tx1.clone(),
                fee: 500,
                vsize: 140,
                value: None,
                flags: TxFlags::WHALE,
                op_return_text: Some("first".to_string()),
                first_seen: Some(1_700_000_500),
            },
        ));
        assert_eq!(outcome, ApplyOutcome::Applied);
        assert!(effect.is_some());
        let tx = mirror.get_tx(&tx1).unwrap();
        assert_eq!(tx.fee, Some(500));
        assert_eq!(tx.vsize, Some(140));
        assert_eq!(tx.value, None);
        assert_eq!(tx.flags, TxFlags::WHALE);
        assert_eq!(tx.op_return_text.as_deref(), Some("first"));
        assert_eq!(tx.first_seen, 1_700_000_500);

        // Follow-up TxDetails with value: Some, flags, op_return_text: None, and earlier
        // first_seen preserves existing op_return_text and first_seen > 0 while merging flags.
        let (outcome, _) = mirror.apply_delta_with_effect(&delta(
            2,
            DeltaKind::TxDetails {
                txid: tx1.clone(),
                fee: 500,
                vsize: 140,
                value: Some(250_000),
                flags: TxFlags::OP_RETURN_MSG,
                op_return_text: None,
                first_seen: Some(1_700_000_100),
            },
        ));
        assert_eq!(outcome, ApplyOutcome::Applied);
        let tx = mirror.get_tx(&tx1).unwrap();
        assert_eq!(tx.value, Some(250_000));
        assert_eq!(tx.flags, TxFlags::WHALE | TxFlags::OP_RETURN_MSG);
        assert_eq!(tx.op_return_text.as_deref(), Some("first"));
        assert_eq!(tx.first_seen, 1_700_000_500);

        // Follow-up TxDetails with value: None preserves previously known value.
        let (outcome, _) = mirror.apply_delta_with_effect(&delta(
            3,
            DeltaKind::TxDetails {
                txid: tx1.clone(),
                fee: 500,
                vsize: 140,
                value: None,
                flags: TxFlags::NONE,
                op_return_text: None,
                first_seen: None,
            },
        ));
        assert_eq!(outcome, ApplyOutcome::Applied);
        assert_eq!(mirror.get_tx(&tx1).unwrap().value, Some(250_000));
    }

    #[test]
    fn search_tx_supports_exact_prefix_case_and_confirmed_matches() {
        let mut mirror = HeartbeatMirror::default();
        let unconfirmed_a = format!("abcd1234{}", "1".repeat(56));
        let unconfirmed_b = format!("abcd1234{}", "2".repeat(56));
        let confirmed_lo = format!("deadbeef{}", "0".repeat(56));
        let confirmed_hi = format!("deadbeef{}", "f".repeat(56));
        let block_hash = hex_id(0xaa);

        mirror
            .install_snapshot(base_snapshot(
                0,
                vec![
                    CompactTx::pending(unconfirmed_a.clone(), 100),
                    CompactTx::pending(unconfirmed_b.clone(), 101),
                    CompactTx::pending(confirmed_lo.clone(), 102),
                    CompactTx::pending(confirmed_hi.clone(), 103),
                ],
            ))
            .expect("install");

        mirror.apply_delta(delta(
            1,
            DeltaKind::BlockObserved {
                hash: block_hash.clone(),
                observed_at: 200,
            },
        ));
        mirror.apply_delta(delta(
            2,
            DeltaKind::BlockInclusion {
                hash: block_hash.clone(),
                height: 900_123,
                txids: vec![confirmed_hi.clone(), confirmed_lo.clone()],
            },
        ));

        // Invalid queries: empty, whitespace, non-hex, short prefix (< 8 chars).
        assert_eq!(mirror.search_tx(""), None);
        assert_eq!(mirror.search_tx("   "), None);
        assert_eq!(mirror.search_tx("abcd123g"), None);
        assert_eq!(mirror.search_tx("abcd123"), None);
        assert_eq!(mirror.search_tx("deadbee"), None);

        // Exact match with trimming and uppercase normalization.
        assert!(matches!(
            mirror.search_tx(&format!("  {}  ", unconfirmed_b.to_ascii_uppercase())),
            Some(MirrorTxMatch::Unconfirmed(tx)) if tx.txid == unconfirmed_b
        ));
        assert_eq!(
            mirror.search_tx(&confirmed_hi.to_ascii_uppercase()),
            Some(MirrorTxMatch::Confirmed {
                txid: confirmed_hi,
                block_hash: block_hash.clone(),
                block_height: 900_123,
            })
        );

        // Prefix match (>= 8 chars) picks lowest txid deterministically.
        assert!(matches!(
            mirror.search_tx("ABCD1234"),
            Some(MirrorTxMatch::Unconfirmed(tx)) if tx.txid == unconfirmed_a
        ));
        assert_eq!(
            mirror.search_tx("deadbeef"),
            Some(MirrorTxMatch::Confirmed {
                txid: confirmed_lo,
                block_hash,
                block_height: 900_123,
            })
        );

        // Non-matching prefix returns None.
        assert_eq!(mirror.search_tx("cafebabe"), None);
    }

    #[test]
    fn ordered_members_puts_unknown_time_first_then_by_first_seen_and_txid() {
        let mut mirror = HeartbeatMirror::default();
        let tx_u_b = hex_id(0x0b);
        let tx_u_a = hex_id(0x0a);
        let tx_t1_b = hex_id(0x1b);
        let tx_t1_a = hex_id(0x1a);
        let tx_t2 = hex_id(0x20);

        mirror
            .install_snapshot(base_snapshot(
                0,
                vec![
                    CompactTx::pending(tx_t2.clone(), 200),
                    CompactTx::pending(tx_u_b.clone(), 0),
                    CompactTx::pending(tx_t1_b.clone(), 100),
                    CompactTx::pending(tx_u_a.clone(), 0),
                    CompactTx::pending(tx_t1_a.clone(), 100),
                ],
            ))
            .expect("install");

        let ordered: Vec<&str> = mirror
            .ordered_members()
            .into_iter()
            .map(|tx| tx.txid.as_str())
            .collect();
        assert_eq!(
            ordered,
            vec![
                tx_u_a.as_str(),
                tx_u_b.as_str(),
                tx_t1_a.as_str(),
                tx_t1_b.as_str(),
                tx_t2.as_str(),
            ]
        );
    }

    #[test]
    fn queue_position_ranks_by_exact_fee_rate_handles_ties_zero_and_block_boundaries(
    ) {
        let mut mirror = HeartbeatMirror::default();
        let tx_high = hex_id(0x01); // 10 sat/vB, 400_000 vB
        let tx_mid_a = hex_id(0x02); // 5 sat/vB, 600_000 vB
        let tx_mid_b = hex_id(0x03); // 5 sat/vB (tie with mid_a), 200 vB
        let tx_low = hex_id(0x04); // 1 sat/vB, 200 vB
        let tx_zero = hex_id(0x05); // 0 sat/vB (TRUC), 150 vB
        let tx_pending = hex_id(0x06); // fee/vsize unknown

        let make_tx = |id: String, first_seen: u64, fee: u64, vsize: u32| {
            let mut t = CompactTx::pending(id, first_seen);
            t.fee = Some(fee);
            t.vsize = Some(vsize);
            t
        };
        let snap = base_snapshot(
            1,
            vec![
                make_tx(tx_high.clone(), 100, 4_000_000, 400_000),
                make_tx(tx_mid_a.clone(), 101, 3_000_000, 600_000),
                make_tx(tx_mid_b.clone(), 102, 1_000, 200),
                make_tx(tx_low.clone(), 103, 200, 200),
                make_tx(tx_zero.clone(), 104, 0, 150),
                CompactTx::pending(tx_pending.clone(), 105),
            ],
        );
        mirror.install_snapshot(snap).unwrap();

        // Top fee rate: 0 ahead, ~next block, 1 unenriched excluded.
        assert_eq!(
            mirror.queue_position(&tx_high),
            Some(QueuePosition {
                txs_ahead: 0,
                vbytes_ahead: 0,
                est_blocks: 1,
                unenriched_count: 1,
                next_block_status: None,
                projected_block: None,
                projected_horizon: 0,
            })
        );

        // Mid tier (5 sat/vB): only tx_high (400k vB) is strictly ahead;
        // tie tx_mid_a is NOT counted ahead. 400_000 + 200 <= 998_000 -> 1 block.
        assert_eq!(
            mirror.queue_position(&tx_mid_b),
            Some(QueuePosition {
                txs_ahead: 1,
                vbytes_ahead: 400_000,
                est_blocks: 1,
                unenriched_count: 1,
                next_block_status: None,
                projected_block: None,
                projected_horizon: 0,
            })
        );

        // Low tier (1 sat/vB): high (400k) + mid_a (600k) + mid_b (200) = 1_000_200 vB ahead
        // + 200 vB self = 1_000_400 vB -> crosses block boundary into ~2 blocks.
        assert_eq!(
            mirror.queue_position(&tx_low),
            Some(QueuePosition {
                txs_ahead: 3,
                vbytes_ahead: 1_000_200,
                est_blocks: 2,
                unenriched_count: 1,
                next_block_status: None,
                projected_block: None,
                projected_horizon: 0,
            })
        );

        // 0-sat TRUC tx: all 4 positive-fee txs ahead.
        assert_eq!(
            mirror.queue_position(&tx_zero),
            Some(QueuePosition {
                txs_ahead: 4,
                vbytes_ahead: 1_000_400,
                est_blocks: 2,
                unenriched_count: 1,
                next_block_status: None,
                projected_block: None,
                projected_horizon: 0,
            })
        );

        // Pending-fee tx and absent tx return None.
        assert_eq!(mirror.queue_position(&tx_pending), None);
        assert_eq!(mirror.queue_position(&hex_id(0xff)), None);
    }

    #[test]
    fn fee_band_summary_classifies_exact_boundaries_and_sums_vbytes() {
        assert_eq!(fee_band_index(None, Some(200)), 0);
        assert_eq!(fee_band_index(Some(500), None), 0);
        assert_eq!(fee_band_index(Some(500), Some(0)), 0);
        assert_eq!(fee_band_index(Some(0), Some(200)), 1);
        assert_eq!(fee_band_index(Some(199), Some(200)), 1);
        assert_eq!(fee_band_index(Some(200), Some(200)), 2); // exact 1.0 sat/vB -> 1-2
        assert_eq!(fee_band_index(Some(399), Some(200)), 2);
        assert_eq!(fee_band_index(Some(400), Some(200)), 3); // exact 2.0 sat/vB -> 2-5
        assert_eq!(fee_band_index(Some(999), Some(200)), 3);
        assert_eq!(fee_band_index(Some(1_000), Some(200)), 4); // exact 5.0 sat/vB -> 5-15
        assert_eq!(fee_band_index(Some(2_999), Some(200)), 4);
        assert_eq!(fee_band_index(Some(3_000), Some(200)), 5); // exact 15.0 sat/vB -> 15-50
        assert_eq!(fee_band_index(Some(9_999), Some(200)), 5);
        assert_eq!(fee_band_index(Some(10_000), Some(200)), 6); // exact 50.0 sat/vB -> 50-100
        assert_eq!(fee_band_index(Some(19_999), Some(200)), 6);
        assert_eq!(fee_band_index(Some(20_000), Some(200)), 7); // exact 100.0 sat/vB -> 100-300
        assert_eq!(fee_band_index(Some(59_999), Some(200)), 7);
        assert_eq!(fee_band_index(Some(60_000), Some(200)), 8); // exact 300.0 sat/vB -> 300+

        let make = |seed: u8, fee: Option<u64>, vsize: Option<u32>| {
            let mut t = CompactTx::pending(hex_id(seed), 100);
            t.fee = fee;
            t.vsize = vsize;
            t
        };
        let mut mirror = HeartbeatMirror::default();
        mirror
            .install_snapshot(base_snapshot(
                1,
                vec![
                    make(1, None, None),              // band 0 (pending)
                    make(2, Some(100), Some(200)),    // band 1 (< 1)
                    make(3, Some(250), Some(200)),    // band 2 (1-2)
                    make(4, Some(600), Some(200)),    // band 3 (2-5)
                    make(5, Some(1_500), Some(150)),  // band 4 (5-15)
                    make(6, Some(4_000), Some(200)),  // band 5 (15-50)
                    make(7, Some(20_000), Some(300)), // band 6 (50-100, 66.7)
                    make(8, Some(15_000), Some(100)), // band 7 (100-300, 150)
                    make(9, Some(40_000), Some(100)), // band 8 (300+, 400)
                ],
            ))
            .expect("install");

        let s = mirror.fee_band_summary();
        assert_eq!(
            s.bands[0],
            FeeBandStat {
                tx_count: 1,
                vbytes: 0
            }
        );
        assert_eq!(
            s.bands[1],
            FeeBandStat {
                tx_count: 1,
                vbytes: 200
            }
        );
        assert_eq!(
            s.bands[2],
            FeeBandStat {
                tx_count: 1,
                vbytes: 200
            }
        );
        assert_eq!(
            s.bands[3],
            FeeBandStat {
                tx_count: 1,
                vbytes: 200
            }
        );
        assert_eq!(
            s.bands[4],
            FeeBandStat {
                tx_count: 1,
                vbytes: 150
            }
        );
        assert_eq!(
            s.bands[5],
            FeeBandStat {
                tx_count: 1,
                vbytes: 200
            }
        );
        assert_eq!(
            s.bands[6],
            FeeBandStat {
                tx_count: 1,
                vbytes: 300
            }
        );
        assert_eq!(
            s.bands[7],
            FeeBandStat {
                tx_count: 1,
                vbytes: 100
            }
        );
        assert_eq!(
            s.bands[8],
            FeeBandStat {
                tx_count: 1,
                vbytes: 100
            }
        );
    }

    #[test]
    fn mempool_breakdown_and_xray_matches_respect_honesty_bits_and_and_intersection(
    ) {
        let make =
            |seed: u8, fee: Option<u64>, vsize: Option<u32>, flags: u32| {
                let mut t = CompactTx::pending(hex_id(seed), 100);
                t.fee = fee;
                t.vsize = vsize;
                t.flags = flags;
                t
            };
        let mut mirror = HeartbeatMirror::default();
        mirror
            .install_snapshot(base_snapshot(
                1,
                vec![
                    // 1. Unenriched pending tx (META_KNOWN = 0) -> must NOT count as Legacy!
                    make(1, None, None, TxFlags::NONE),
                    // 2. Cold-boot RPC-only Legacy + RBF tx (META_KNOWN = 1, SCRIPT_PARSED = 0)
                    make(
                        2,
                        Some(100),
                        Some(200),
                        TxFlags::from_mempool_meta(true, false),
                    ),
                    // 3. Full rawtx SegWit + Taproot + Runes + OP_RETURN + RBF
                    make(
                        3,
                        Some(150),
                        Some(200),
                        TxFlags::from_mempool_meta(true, true)
                            | TxFlags::SCRIPT_PARSED
                            | TxFlags::TAPROOT
                            | TxFlags::OP_RETURN
                            | TxFlags::RUNES,
                    ),
                    // 4. Full rawtx SegWit + v3/TRUC + P2A + Multisig + Whale
                    make(
                        4,
                        Some(600),
                        Some(200),
                        TxFlags::from_mempool_meta(false, true)
                            | TxFlags::SCRIPT_PARSED
                            | TxFlags::V3_TRUC
                            | TxFlags::P2A
                            | TxFlags::MULTISIG
                            | TxFlags::WHALE,
                    ),
                    // 5. Full rawtx SegWit + Inscription + OP_RETURN
                    make(
                        5,
                        Some(2_000),
                        Some(200),
                        TxFlags::from_mempool_meta(false, true)
                            | TxFlags::SCRIPT_PARSED
                            | TxFlags::INSCRIPTION
                            | TxFlags::OP_RETURN,
                    ),
                ],
            ))
            .expect("install");

        let (bands, xray) = mirror.mempool_breakdown();
        assert_eq!(bands.bands[0].tx_count, 1);
        assert_eq!(bands.bands[1].tx_count, 2);
        assert_eq!(xray.total_txs, 5);
        assert_eq!(xray.meta_known_txs, 4);
        assert_eq!(xray.script_parsed_txs, 3);
        assert_eq!(xray.counts[0], 2); // RBF
        assert_eq!(xray.counts[1], 3); // SegWit
        assert_eq!(xray.counts[2], 1); // Legacy (excludes pending tx #1!)
        assert_eq!(xray.counts[3], 1); // Taproot
        assert_eq!(xray.counts[4], 1); // P2A
        assert_eq!(xray.counts[5], 1); // v3/TRUC
        assert_eq!(xray.counts[6], 2); // OP_RETURN
        assert_eq!(xray.counts[7], 1); // Runes
        assert_eq!(xray.counts[8], 1); // Inscriptions
        assert_eq!(xray.counts[9], 1); // Multisig
        assert_eq!(xray.counts[10], 1); // Notables

        // Multi-pill AND intersection: OP_RETURN (bit 6) + Inscriptions (bit 8) -> only tx #5.
        assert_eq!(mirror.count_matching_spotlight(0, (1 << 6) | (1 << 8)), 1);
        // Composable Fee Band (< 1, band 1) + Runes (bit 7) -> only tx #3.
        assert_eq!(mirror.count_matching_spotlight(1 << 1, 1 << 7), 1);
        // Multi-select Fee Band OR union: Pending (band 0) OR < 1 (band 1) -> 1 + 2 = 3 (O(1) sum).
        assert_eq!(mirror.count_matching_spotlight((1 << 0) | (1 << 1), 0), 3);
        // Multi-select Fee Band OR union + X-Ray AND: (band 0 OR band 1) AND SegWit -> tx #3 only.
        assert_eq!(
            mirror.count_matching_spotlight((1 << 0) | (1 << 1), 1 << 1),
            1
        );
        // v3/TRUC (bit 5) + P2A (bit 4) -> only tx #4.
        assert_eq!(mirror.count_matching_spotlight(0, (1 << 5) | (1 << 4)), 1);
    }

    #[test]
    fn to_snapshot_emits_transactions_in_canonical_first_seen_txid_order() {
        let mut mirror = HeartbeatMirror::default();
        let t_late = CompactTx::pending(hex_id(0x01), 1_700_000_500);
        let t_mid_b = CompactTx::pending(hex_id(0x0b), 1_700_000_200);
        let t_mid_a = CompactTx::pending(hex_id(0x0a), 1_700_000_200);
        let t_zero = CompactTx::pending(hex_id(0xff), 0);

        mirror
            .install_snapshot(base_snapshot(
                10,
                vec![t_late, t_mid_b, t_mid_a, t_zero],
            ))
            .expect("install");

        let snap = mirror
            .to_snapshot("snap-ordered".to_string(), 1_700_000_600, None)
            .expect("snapshot");
        let got: Vec<(u64, String)> = snap
            .transactions
            .into_iter()
            .map(|t| (t.first_seen, t.txid))
            .collect();
        assert_eq!(
            got,
            vec![
                (0, hex_id(0xff)),
                (1_700_000_200, hex_id(0x0a)),
                (1_700_000_200, hex_id(0x0b)),
                (1_700_000_500, hex_id(0x01)),
            ]
        );
    }

    #[test]
    fn incremental_mirror_stats_stay_in_exact_parity_across_all_mutations() {
        let mut mirror = HeartbeatMirror::default();
        let tx_dup = CompactTx {
            txid: hex_id(1),
            first_seen: 100,
            fee: Some(100),
            vsize: Some(200),
            value: Some(10_000),
            flags: TxFlags::META_KNOWN | TxFlags::RBF | TxFlags::SEGWIT,
            op_return_text: None,
            observed_order: 0,
        };
        let tx_dup_updated = CompactTx {
            txid: hex_id(1),
            first_seen: 100,
            fee: Some(2_000),
            vsize: Some(200),
            value: Some(10_000),
            flags: TxFlags::META_KNOWN
                | TxFlags::TAPROOT
                | TxFlags::SCRIPT_PARSED,
            op_return_text: None,
            observed_order: 0,
        };
        let tx2 = CompactTx::pending(hex_id(2), 101);
        let tx3 = CompactTx {
            txid: hex_id(3),
            first_seen: 102,
            fee: Some(20_000),
            vsize: Some(200),
            value: Some(50_000),
            flags: TxFlags::RBF | TxFlags::WHALE, // RBF without META_KNOWN edge case
            op_return_text: None,
            observed_order: 0,
        };

        // Install snapshot containing a duplicate txid to prove no double-counting.
        mirror
            .install_snapshot(base_snapshot(
                1,
                vec![tx_dup, tx_dup_updated, tx2, tx3],
            ))
            .expect("install");

        let assert_parity = |m: &HeartbeatMirror| {
            let mut expected_bands = FeeBandSummary::default();
            let mut expected_xray = XRaySummary {
                total_txs: m.members.len() as u64,
                ..XRaySummary::default()
            };
            let mut expected_vbytes = 0u64;
            let mut expected_known_cnt = 0usize;
            let mut expected_pending = 0usize;
            for mem in m.members.values() {
                let t = &mem.tx;
                let bi = fee_band_index(t.fee, t.vsize);
                expected_bands.bands[bi].tx_count += 1;
                if let Some(v) = t.vsize {
                    expected_bands.bands[bi].vbytes += u64::from(v);
                    expected_vbytes += u64::from(v);
                    expected_known_cnt += 1;
                }
                if !t.has_details() {
                    expected_pending += 1;
                }
                let f = t.flags;
                if (f & TxFlags::META_KNOWN) != 0 {
                    expected_xray.meta_known_txs += 1;
                    if (f & TxFlags::RBF) != 0 {
                        expected_xray.counts[0] += 1;
                    }
                    if (f & TxFlags::SEGWIT) != 0 {
                        expected_xray.counts[1] += 1;
                    } else {
                        expected_xray.counts[2] += 1;
                    }
                }
                if (f & TxFlags::SCRIPT_PARSED) != 0 {
                    expected_xray.script_parsed_txs += 1;
                }
                if (f & TxFlags::TAPROOT) != 0 {
                    expected_xray.counts[3] += 1;
                }
                if (f & TxFlags::P2A) != 0 {
                    expected_xray.counts[4] += 1;
                }
                if (f & TxFlags::V3_TRUC) != 0 {
                    expected_xray.counts[5] += 1;
                }
                if (f & TxFlags::OP_RETURN) != 0 {
                    expected_xray.counts[6] += 1;
                }
                if (f & TxFlags::RUNES) != 0 {
                    expected_xray.counts[7] += 1;
                }
                if (f & TxFlags::INSCRIPTION) != 0 {
                    expected_xray.counts[8] += 1;
                }
                if (f & TxFlags::MULTISIG) != 0 {
                    expected_xray.counts[9] += 1;
                }
                if (f & TxFlags::NOTABLE_MASK) != 0 {
                    expected_xray.counts[10] += 1;
                    for (idx, &(_, tx_flag)) in
                        XRAY_NOTABLE_SUB_FLAGS.iter().enumerate()
                    {
                        if (f & tx_flag) != 0 {
                            expected_xray.notable_counts[idx] += 1;
                        }
                    }
                }
                if (f & TxFlags::PACKAGE) != 0 {
                    expected_xray.counts[11] += 1;
                    if (f & TxFlags::PACKAGE_1P1C) != 0 {
                        expected_xray.pkg_1p1c_count += 1;
                    }
                    if (f & TxFlags::PACKAGE_CPFP) != 0 {
                        expected_xray.pkg_cpfp_count += 1;
                    }
                    if (f & TxFlags::PACKAGE_CHAIN) != 0 {
                        expected_xray.pkg_chain_count += 1;
                    }
                }
                if (f & TxFlags::COINJOIN) != 0 {
                    expected_xray.counts[12] += 1;
                }
            }
            assert_eq!(m.fee_band_summary(), expected_bands);
            assert_eq!(m.mempool_breakdown(), (expected_bands, expected_xray));
            assert_eq!(m.pending_details_count(), expected_pending);
            assert_eq!(
                m.known_vbytes(),
                if m.members.is_empty() {
                    Some(0)
                } else {
                    (expected_known_cnt > 0).then_some(expected_vbytes)
                }
            );
            assert_eq!(
                m.exact_vbytes(),
                (expected_known_cnt == m.members.len())
                    .then_some(expected_vbytes)
            );
            for band in 0..FEE_BAND_COUNT {
                let brute = m
                    .members
                    .values()
                    .filter(|mem| {
                        fee_band_index(mem.tx.fee, mem.tx.vsize) == band
                    })
                    .count() as u64;
                assert_eq!(m.count_matching_spotlight(1u16 << band, 0), brute);
            }
            for multi_mask in [
                (1u16 << 0) | (1u16 << 1),
                (1u16 << 2) | (1u16 << 3) | (1u16 << 4),
                FEE_BAND_ALL_MASK,
            ] {
                let brute = m
                    .members
                    .values()
                    .filter(|mem| {
                        (multi_mask
                            & (1u16
                                << fee_band_index(mem.tx.fee, mem.tx.vsize)))
                            != 0
                    })
                    .count() as u64;
                assert_eq!(m.count_matching_spotlight(multi_mask, 0), brute);
            }
            for pill in 0..XRAY_FILTER_BIT_COUNT {
                let mask = 1u32 << pill;
                let brute = m
                    .members
                    .values()
                    .filter(|mem| xray_matches(mem.tx.flags, mask))
                    .count() as u64;
                assert_eq!(m.count_matching_spotlight(0, mask), brute);
            }
            for sub in
                [XRAY_PKG_BIT_1P1C, XRAY_PKG_BIT_CPFP, XRAY_PKG_BIT_CHAIN]
            {
                let mask = XRAY_PKG_BIT_ALL | sub;
                let brute = m
                    .members
                    .values()
                    .filter(|mem| xray_matches(mem.tx.flags, mask))
                    .count() as u64;
                assert_eq!(m.count_matching_spotlight(0, mask), brute);
            }
        };

        assert_parity(&mirror);
        let epoch = mirror.revision().unwrap().0.to_string();

        // MembershipAdd
        assert_eq!(
            mirror.apply_delta(HeartbeatDelta {
                protocol_version: PROTOCOL_VERSION,
                stream_epoch: epoch.clone(),
                seq: 2,
                observed_at: 105,
                kind: DeltaKind::MembershipAdd {
                    txid: hex_id(4),
                    first_seen: 105,
                },
            }),
            ApplyOutcome::Applied
        );
        assert_parity(&mirror);

        // TxDetails upgrade (Pending -> priced + flags)
        assert_eq!(
            mirror.apply_delta(HeartbeatDelta {
                protocol_version: PROTOCOL_VERSION,
                stream_epoch: epoch.clone(),
                seq: 3,
                observed_at: 106,
                kind: DeltaKind::TxDetails {
                    txid: hex_id(2),
                    fee: 600,
                    vsize: 150,
                    value: Some(25_000),
                    flags: TxFlags::META_KNOWN
                        | TxFlags::SEGWIT
                        | TxFlags::RUNES,
                    op_return_text: None,
                    first_seen: None,
                },
            }),
            ApplyOutcome::Applied
        );
        assert_parity(&mirror);

        // hydrate_member_details in-place upgrade
        assert!(mirror.hydrate_member_details(&TxMetadataHydration {
            txid: hex_id(4),
            first_seen: None,
            fee: Some(300),
            vsize: Some(300),
            value: Some(1_000),
            flags: TxFlags::META_KNOWN
                | TxFlags::INSCRIPTION
                | TxFlags::SCRIPT_PARSED,
            op_return_text: None,
        }));
        assert_parity(&mirror);

        // BlockObserved + BlockInclusion removes confirmed txids
        assert_eq!(
            mirror.apply_delta(HeartbeatDelta {
                protocol_version: PROTOCOL_VERSION,
                stream_epoch: epoch.clone(),
                seq: 4,
                observed_at: 110,
                kind: DeltaKind::BlockObserved {
                    hash: hex_id(90),
                    observed_at: 110,
                },
            }),
            ApplyOutcome::Applied
        );
        assert_eq!(
            mirror.apply_delta(HeartbeatDelta {
                protocol_version: PROTOCOL_VERSION,
                stream_epoch: epoch.clone(),
                seq: 5,
                observed_at: 111,
                kind: DeltaKind::BlockInclusion {
                    hash: hex_id(90),
                    height: 900_000,
                    txids: vec![hex_id(1), hex_id(3)],
                },
            }),
            ApplyOutcome::Applied
        );
        assert_parity(&mirror);

        // MembershipRemove drains remaining txids cleanly back to zero
        assert_eq!(
            mirror.apply_delta(HeartbeatDelta {
                protocol_version: PROTOCOL_VERSION,
                stream_epoch: epoch,
                seq: 6,
                observed_at: 112,
                kind: DeltaKind::MembershipRemove {
                    txids: vec![hex_id(2), hex_id(4)],
                },
            }),
            ApplyOutcome::Applied
        );
        assert_parity(&mirror);
        assert_eq!(mirror.known_vbytes(), Some(0));
        assert_eq!(mirror.exact_vbytes(), Some(0));
        assert_eq!(mirror.pending_details_count(), 0);
    }

    #[test]
    fn packages_xray_pill_and_1p1c_flags_and_parent_upgrade() {
        let standalone =
            TxFlags::from_mempool_entry(true, true, false, false, false, false);
        let pkg =
            TxFlags::from_mempool_entry(true, true, true, false, false, false);
        let pkg_1p1c =
            TxFlags::from_mempool_entry(true, true, true, true, false, false);
        let pkg_cpfp =
            TxFlags::from_mempool_entry(true, true, true, false, true, false);
        let pkg_chain =
            TxFlags::from_mempool_entry(true, true, true, false, false, true);

        assert!(!xray_matches(standalone, XRAY_PKG_BIT_ALL));
        assert!(xray_matches(pkg, XRAY_PKG_BIT_ALL));
        assert!(xray_matches(pkg_1p1c, XRAY_PKG_BIT_ALL | XRAY_PKG_BIT_1P1C));
        assert!(!xray_matches(
            pkg_cpfp,
            XRAY_PKG_BIT_ALL | XRAY_PKG_BIT_1P1C
        ));
        assert!(xray_matches(pkg_cpfp, XRAY_PKG_BIT_ALL | XRAY_PKG_BIT_CPFP));
        assert!(xray_matches(
            pkg_chain,
            XRAY_PKG_BIT_ALL | XRAY_PKG_BIT_CHAIN
        ));
        assert!(xray_matches(pkg_1p1c, (1 << 0) | XRAY_PKG_BIT_1P1C)); // RBF + 1P1C
        assert_eq!(pkg & TxFlags::PACKAGE_1P1C, 0);
        assert_ne!(pkg_1p1c & TxFlags::PACKAGE_1P1C, 0);

        // Standalone parent starts unflagged, then live child arrival upgrades
        // it via hydrate_member_details with PACKAGE | PACKAGE_1P1C without
        // clobbering its existing fee/vsize/value.
        let mut mirror = HeartbeatMirror::default();
        let parent = CompactTx {
            txid: hex_id(10),
            first_seen: 100,
            fee: Some(0),
            vsize: Some(140),
            value: Some(50_000),
            flags: standalone,
            op_return_text: None,
            observed_order: 0,
        };
        let child = CompactTx {
            txid: hex_id(11),
            first_seen: 101,
            fee: Some(560),
            vsize: Some(140),
            value: Some(49_440),
            flags: pkg_1p1c,
            op_return_text: None,
            observed_order: 0,
        };
        let cpfp_tx = CompactTx {
            txid: hex_id(12),
            first_seen: 102,
            fee: Some(1_000),
            vsize: Some(200),
            value: Some(10_000),
            flags: pkg_cpfp,
            op_return_text: None,
            observed_order: 0,
        };
        let chain_tx = CompactTx {
            txid: hex_id(13),
            first_seen: 103,
            fee: Some(200),
            vsize: Some(200),
            value: Some(10_000),
            flags: pkg_chain,
            op_return_text: None,
            observed_order: 0,
        };
        mirror
            .install_snapshot(base_snapshot(
                1,
                vec![parent, child, cpfp_tx, chain_tx],
            ))
            .expect("install");

        let xr = mirror.mempool_breakdown().1;
        assert_eq!(xr.counts[11], 3);
        assert_eq!(xr.pkg_1p1c_count, 1);
        assert_eq!(xr.pkg_cpfp_count, 1);
        assert_eq!(xr.pkg_chain_count, 1);
        assert_eq!(mirror.count_matching_spotlight(0, XRAY_PKG_BIT_ALL), 3);
        assert_eq!(
            mirror.count_matching_spotlight(
                0,
                XRAY_PKG_BIT_ALL | XRAY_PKG_BIT_1P1C
            ),
            1
        );
        assert_eq!(
            mirror.count_matching_spotlight(
                0,
                XRAY_PKG_BIT_ALL | XRAY_PKG_BIT_CPFP
            ),
            1
        );
        assert_eq!(
            mirror.count_matching_spotlight(
                0,
                XRAY_PKG_BIT_ALL | XRAY_PKG_BIT_CHAIN
            ),
            1
        );

        assert!(mirror.hydrate_member_details(&TxMetadataHydration {
            txid: hex_id(10),
            first_seen: None,
            fee: None,
            vsize: None,
            value: None,
            flags: TxFlags::PACKAGE | TxFlags::PACKAGE_1P1C,
            op_return_text: None,
        }));
        assert_eq!(mirror.mempool_breakdown().1.counts[11], 4);
        assert_eq!(mirror.mempool_breakdown().1.pkg_1p1c_count, 2);
        assert_eq!(
            mirror.count_matching_spotlight(
                0,
                XRAY_PKG_BIT_ALL | XRAY_PKG_BIT_1P1C
            ),
            2
        );
        let parent_after = &mirror.members.get(&hex_id(10)).expect("parent").tx;
        assert_eq!(parent_after.fee, Some(0));
        assert_eq!(parent_after.vsize, Some(140));
        assert_eq!(parent_after.value, Some(50_000));
        assert_ne!(parent_after.flags & TxFlags::PACKAGE, 0);
        assert_ne!(parent_after.flags & TxFlags::PACKAGE_1P1C, 0);
    }

    #[test]
    fn xray_notable_sub_filters_support_single_multi_or_and_and_composition() {
        let plain = TxFlags::META_KNOWN | TxFlags::SEGWIT;
        let pq_novel = TxFlags::META_KNOWN
            | TxFlags::SEGWIT
            | TxFlags::SCRIPT_PARSED
            | TxFlags::QUANTUM_SAFE
            | TxFlags::NOVEL_SCRIPT;
        let tapscript_vm = TxFlags::META_KNOWN
            | TxFlags::SEGWIT
            | TxFlags::RBF
            | TxFlags::SCRIPT_PARSED
            | TxFlags::TAPSCRIPT_VM;
        let whale = TxFlags::META_KNOWN | TxFlags::RBF | TxFlags::WHALE;
        let dormant = TxFlags::META_KNOWN | TxFlags::DORMANT_COIN;

        // Isolating PQ Script only
        let pq_only = XRAY_NOTABLE_BIT_ALL | XRAY_NOTABLE_BIT_PQ;
        assert!(!xray_matches(plain, pq_only));
        assert!(xray_matches(pq_novel, pq_only));
        assert!(!xray_matches(tapscript_vm, pq_only));
        assert!(!xray_matches(whale, pq_only));

        // Isolating New Script modifier
        let novel_only = XRAY_NOTABLE_BIT_ALL | XRAY_NOTABLE_BIT_NOVEL_SCRIPT;
        assert!(xray_matches(pq_novel, novel_only));
        assert!(!xray_matches(tapscript_vm, novel_only));

        // Multi-select OR within Notable type (PQ Script OR Tapscript VM)
        let pq_or_vm = XRAY_NOTABLE_BIT_ALL
            | XRAY_NOTABLE_BIT_PQ
            | XRAY_NOTABLE_BIT_TAPSCRIPT_VM;
        assert!(xray_matches(pq_novel, pq_or_vm));
        assert!(xray_matches(tapscript_vm, pq_or_vm));
        assert!(!xray_matches(whale, pq_or_vm));
        assert!(!xray_matches(dormant, pq_or_vm));

        // Composed AND with top-level RBF pill: RBF AND (PQ Script OR Tapscript VM)
        let rbf_and_pq_or_vm = (1 << 0) | pq_or_vm;
        assert!(!xray_matches(pq_novel, rbf_and_pq_or_vm));
        assert!(xray_matches(tapscript_vm, rbf_and_pq_or_vm));
        assert!(!xray_matches(whale, rbf_and_pq_or_vm));

        // Mirror O(1) notable_counts and count_matching_spotlight parity
        let mut mirror = HeartbeatMirror::default();
        let mk = |n: u8, fee: u64, flags: u32| CompactTx {
            txid: hex_id(n),
            first_seen: 1_700_000_000,
            fee: Some(fee),
            vsize: Some(200),
            value: Some(100_000),
            flags,
            op_return_text: None,
            observed_order: 0,
        };
        mirror
            .install_snapshot(base_snapshot(
                1,
                vec![
                    mk(1, 200, plain),
                    mk(2, 200, pq_novel),
                    mk(3, 600, tapscript_vm),
                    mk(4, 200, whale),
                    mk(5, 200, dormant),
                ],
            ))
            .expect("install");

        let xr = mirror.mempool_breakdown().1;
        assert_eq!(xr.counts[10], 4); // All notables
        assert_eq!(xr.notable_counts[0], 1); // PQ Script
        assert_eq!(xr.notable_counts[1], 1); // Tapscript VM
        assert_eq!(xr.notable_counts[2], 1); // New Script
        assert_eq!(xr.notable_counts[3], 1); // Whale
        assert_eq!(xr.notable_counts[4], 1); // Dormant
        assert_eq!(mirror.count_matching_spotlight(0, XRAY_NOTABLE_BIT_ALL), 4);
        assert_eq!(mirror.count_matching_spotlight(0, pq_only), 1);
        assert_eq!(mirror.count_matching_spotlight(0, novel_only), 1);
        assert_eq!(mirror.count_matching_spotlight(0, pq_or_vm), 2);
        assert_eq!(mirror.count_matching_spotlight(0, rbf_and_pq_or_vm), 1);
        // Band 2 (1-2 sat/vB: 200/200 = 1.0) AND (PQ OR Tapscript VM) -> only pq_novel
        assert_eq!(mirror.count_matching_spotlight(1 << 2, pq_or_vm), 1);
        // Band 2 (1-2) OR Band 3 (2-5: 600/200 = 3.0) AND (PQ OR Tapscript VM) -> both pq_novel and tapscript_vm
        assert_eq!(
            mirror.count_matching_spotlight((1 << 2) | (1 << 3), pq_or_vm),
            2
        );

        // Removing pq_novel decrements both counts[10] and notable_counts[0],[2] cleanly
        assert_eq!(
            mirror.apply_delta(HeartbeatDelta {
                protocol_version: PROTOCOL_VERSION,
                stream_epoch: "epoch-2026-11-23-a".to_string(),
                seq: 2,
                observed_at: 1_700_000_010,
                kind: DeltaKind::MembershipRemove {
                    txids: vec![hex_id(2)],
                },
            }),
            ApplyOutcome::Applied
        );
        let xr2 = mirror.mempool_breakdown().1;
        assert_eq!(xr2.counts[10], 3);
        assert_eq!(xr2.notable_counts[0], 0);
        assert_eq!(xr2.notable_counts[2], 0);
        assert_eq!(mirror.count_matching_spotlight(0, pq_only), 0);
        assert_eq!(mirror.count_matching_spotlight(0, pq_or_vm), 1);
    }

    #[test]
    fn same_second_peel_chain_preserves_admission_order_across_snapshot_and_mirror_rejoin(
    ) {
        let mut mirror = HeartbeatMirror::default();
        mirror
            .install_snapshot(base_snapshot(1, Vec::new()))
            .expect("install empty");

        // Admit a 25-tx peel chain inside the exact same Unix second with
        // strictly descending txids so alphabetical sorting would invert every hop.
        let chain_ts = 1_700_000_500;
        let expected_chain: Vec<String> =
            (0..25u8).map(|i| hex_id(0xff - i)).collect();
        for (i, txid) in expected_chain.iter().enumerate() {
            assert_eq!(
                mirror.apply_delta(HeartbeatDelta {
                    protocol_version: PROTOCOL_VERSION,
                    stream_epoch: EPOCH_A.to_string(),
                    seq: (i as u64) + 2,
                    observed_at: chain_ts,
                    kind: DeltaKind::MembershipAdd {
                        txid: txid.clone(),
                        first_seen: chain_ts,
                    },
                }),
                ApplyOutcome::Applied
            );
        }

        let ordered_ids: Vec<String> = mirror
            .ordered_members()
            .into_iter()
            .map(|t| t.txid.clone())
            .collect();
        assert_eq!(ordered_ids, expected_chain);

        let snap = mirror
            .to_snapshot("snap-peel".to_string(), chain_ts + 1, None)
            .expect("snapshot");
        let snap_ids: Vec<String> =
            snap.transactions.iter().map(|t| t.txid.clone()).collect();
        assert_eq!(snap_ids, expected_chain);
        // Zero wire bloat: observed_order stays 0 when no pending blocks exist.
        assert!(snap.transactions.iter().all(|t| t.observed_order == 0));

        // Rejoining mirror installing the server snapshot preserves the exact
        // same-second chain order and appends subsequent same-second descendants.
        let mut rejoining = HeartbeatMirror::default();
        rejoining.install_snapshot(snap).expect("rejoin install");
        let tail_child = hex_id(0x01);
        assert_eq!(
            rejoining.apply_delta(HeartbeatDelta {
                protocol_version: PROTOCOL_VERSION,
                stream_epoch: EPOCH_A.to_string(),
                seq: 27,
                observed_at: chain_ts,
                kind: DeltaKind::MembershipAdd {
                    txid: tail_child.clone(),
                    first_seen: chain_ts,
                },
            }),
            ApplyOutcome::Applied
        );
        let mut expected_with_tail = expected_chain;
        expected_with_tail.push(tail_child);
        let rejoined_ids: Vec<String> = rejoining
            .ordered_members()
            .into_iter()
            .map(|t| t.txid.clone())
            .collect();
        assert_eq!(rejoined_ids, expected_with_tail);
    }

    #[test]
    fn install_snapshot_handles_u64_max_observed_order_pending_blocks_and_zero_first_seen_parity(
    ) {
        // 1. Untrusted/extreme `observed_order == u64::MAX` must not panic in `install_snapshot`.
        let mut tx_a = CompactTx::pending(hex_id(0xfe), 1_700_000_100);
        tx_a.observed_order = u64::MAX;
        let mut tx_b = CompactTx::pending(hex_id(0x01), 1_700_000_100);
        tx_b.observed_order = u64::MAX;
        let mut m_max = HeartbeatMirror::default();
        m_max
            .install_snapshot(base_snapshot(1, vec![tx_a, tx_b]))
            .expect("u64::MAX observed_order must not panic");
        let max_ids: Vec<String> = m_max
            .ordered_members()
            .into_iter()
            .map(|t| t.txid.clone())
            .collect();
        assert_eq!(max_ids, vec![hex_id(0xfe), hex_id(0x01)]);

        // 2. Active pending block + same-second txs before and after BlockObserved
        //    preserves both admission order and BlockInclusion cutoff fences across rejoin.
        let ts = 1_700_000_200;
        let pre_parent = hex_id(0xf0);
        let pre_child = hex_id(0xe0);
        let post_tx = hex_id(0x10);
        let blk_hash = hex_id(0xb1);
        let mut live = HeartbeatMirror::default();
        live.install_snapshot(base_snapshot(1, Vec::new()))
            .expect("init");
        for (seq, kind) in [
            (
                2,
                DeltaKind::MembershipAdd {
                    txid: pre_parent.clone(),
                    first_seen: ts,
                },
            ),
            (
                3,
                DeltaKind::MembershipAdd {
                    txid: pre_child.clone(),
                    first_seen: ts,
                },
            ),
            (
                4,
                DeltaKind::BlockObserved {
                    hash: blk_hash.clone(),
                    observed_at: ts,
                },
            ),
            (
                5,
                DeltaKind::MembershipAdd {
                    txid: post_tx.clone(),
                    first_seen: ts,
                },
            ),
        ] {
            assert_eq!(
                live.apply_delta(HeartbeatDelta {
                    protocol_version: PROTOCOL_VERSION,
                    stream_epoch: EPOCH_A.to_string(),
                    seq,
                    observed_at: ts,
                    kind,
                }),
                ApplyOutcome::Applied
            );
        }
        let pending_snap = live
            .to_snapshot("snap-pending".to_string(), ts + 1, None)
            .expect("pending snapshot");
        let mut rejoined = HeartbeatMirror::default();
        rejoined
            .install_snapshot(pending_snap)
            .expect("rejoin pending snapshot");
        let rejoined_order: Vec<String> = rejoined
            .ordered_members()
            .into_iter()
            .map(|t| t.txid.clone())
            .collect();
        assert_eq!(
            rejoined_order,
            vec![pre_parent.clone(), pre_child.clone(), post_tx.clone()]
        );

        // BlockInclusion mentioning pre_parent and post_tx must evict ONLY pre_parent (pre-cutoff).
        let inc = HeartbeatDelta {
            protocol_version: PROTOCOL_VERSION,
            stream_epoch: EPOCH_A.to_string(),
            seq: 6,
            observed_at: ts + 2,
            kind: DeltaKind::BlockInclusion {
                hash: blk_hash,
                height: 900_001,
                txids: vec![pre_parent, post_tx.clone()],
            },
        };
        assert_eq!(live.apply_delta(inc.clone()), ApplyOutcome::Applied);
        assert_eq!(rejoined.apply_delta(inc), ApplyOutcome::Applied);
        assert_eq!(live.observable_state(), rejoined.observable_state());
        let after_inc: Vec<String> = rejoined
            .ordered_members()
            .into_iter()
            .map(|t| t.txid.clone())
            .collect();
        assert_eq!(after_inc, vec![pre_child, post_tx]);

        // 3. `MembershipAdd { first_seen: 0 }` followed by snapshot rejoin and `TxDetails`
        //    hydrating both to the same `first_seen > 0` must yield identical `ordered_members`.
        let z_hi = hex_id(0xdd);
        let z_lo = hex_id(0x22);
        let mut cont = HeartbeatMirror::default();
        cont.install_snapshot(base_snapshot(1, Vec::new()))
            .expect("cont init");
        for (seq, tid) in [(2, &z_hi), (3, &z_lo)] {
            assert_eq!(
                cont.apply_delta(HeartbeatDelta {
                    protocol_version: PROTOCOL_VERSION,
                    stream_epoch: EPOCH_A.to_string(),
                    seq,
                    observed_at: ts,
                    kind: DeltaKind::MembershipAdd {
                        txid: tid.clone(),
                        first_seen: 0,
                    },
                }),
                ApplyOutcome::Applied
            );
        }
        let z_snap = cont
            .to_snapshot("snap-zero".to_string(), ts + 1, None)
            .expect("zero snap");
        let mut z_rejoin = HeartbeatMirror::default();
        z_rejoin.install_snapshot(z_snap).expect("zero rejoin");
        for (seq, tid) in [(4, &z_hi), (5, &z_lo)] {
            let d = HeartbeatDelta {
                protocol_version: PROTOCOL_VERSION,
                stream_epoch: EPOCH_A.to_string(),
                seq,
                observed_at: ts + 2,
                kind: DeltaKind::TxDetails {
                    txid: tid.clone(),
                    fee: 200,
                    vsize: 180,
                    value: Some(50_000),
                    flags: 0,
                    op_return_text: None,
                    first_seen: Some(ts + 10),
                },
            };
            assert_eq!(cont.apply_delta(d.clone()), ApplyOutcome::Applied);
            assert_eq!(z_rejoin.apply_delta(d), ApplyOutcome::Applied);
        }
        let cont_ids: Vec<String> = cont
            .ordered_members()
            .into_iter()
            .map(|t| t.txid.clone())
            .collect();
        let rejoin_ids: Vec<String> = z_rejoin
            .ordered_members()
            .into_iter()
            .map(|t| t.txid.clone())
            .collect();
        assert_eq!(cont_ids, rejoin_ids);
    }

    #[test]
    fn next_block_updated_delta_matches_snapshot_rejoin_and_spotlight_counts() {
        let mut live = HeartbeatMirror::default();
        let tx_hi = CompactTx {
            txid: hex_id(1),
            first_seen: 1_700_000_001,
            fee: Some(2_000),
            vsize: Some(200), // 10 sat/vB -> band 4 (5-15)
            value: Some(100_000),
            flags: TxFlags::META_KNOWN | TxFlags::RBF,
            op_return_text: None,
            observed_order: 0,
        };
        let tx_cpfp = CompactTx {
            txid: hex_id(2),
            first_seen: 1_700_000_002,
            fee: Some(100),
            vsize: Some(200), // 0.5 sat/vB -> band 1 (<1), rescued by CPFP
            value: Some(100_000),
            flags: TxFlags::META_KNOWN
                | TxFlags::PACKAGE
                | TxFlags::PACKAGE_CPFP,
            op_return_text: None,
            observed_order: 0,
        };
        let tx_blocked = CompactTx {
            txid: hex_id(3),
            first_seen: 1_700_000_003,
            fee: Some(2_000),
            vsize: Some(200), // 10 sat/vB, held out by low parent
            value: Some(100_000),
            flags: TxFlags::META_KNOWN | TxFlags::PACKAGE,
            op_return_text: None,
            observed_order: 0,
        };
        let tx_floor = CompactTx {
            txid: hex_id(4),
            first_seen: 1_700_000_004,
            fee: Some(500),
            vsize: Some(200), // exact 2.5 sat/vB contested floor -> band 3 (2-5)
            value: Some(100_000),
            flags: TxFlags::META_KNOWN,
            op_return_text: None,
            observed_order: 0,
        };
        live.install_snapshot(base_snapshot(
            1,
            vec![tx_hi, tx_cpfp, tx_blocked, tx_floor],
        ))
        .expect("init");

        assert_eq!(
            live.count_matching_spotlight_with_next_block(0, 0, true),
            0
        );

        let proj = NextBlockProjection {
            generation: 1,
            computed_at: 1_700_000_010,
            package_aware: true,
            is_full_block: true,
            cutoff_fee: 500,
            cutoff_vsize: 200,
            cutoff_contested: true,
            contested_through_block: 0,
            contested_dominant_block: 0,
            tied_at_cutoff_count: 10,
            tied_slots_remaining_vb: 500,
            projected_tx_count: 3,
            projected_vbytes: 600,
            projected_weight: 2_400,
            projected_total_fees: 2_600,
            median_fee_rate_x100: 250,
            cpfp_rescued_count: 1,
            parent_blocked_count: 1,
            included_exceptions: vec![hex_id(2)],
            included_tail_exceptions: Vec::new(),
            excluded_exceptions: vec![hex_id(3)],
            excluded_tail_exceptions: Vec::new(),
            later_parent_blocked_exceptions: Vec::new(),
            exceptions_truncated: false,
            recent_match_bps: Some(9810),
            recent_match_blocks: 4,
            upcoming_blocks: Vec::new(),
        };
        let (outcome, effect) = live.apply_delta_with_effect(&delta(
            2,
            DeltaKind::NextBlockUpdated {
                projection: Box::new(proj.clone()),
            },
        ));
        assert_eq!(outcome, ApplyOutcome::Applied);
        assert!(matches!(effect, Some(ApplyEffect::NextBlockUpdated { .. })));

        // Rejoin via snapshot produces identical observable state.
        let snap = live
            .to_snapshot("snap-nb".to_string(), 1_700_000_011, None)
            .expect("snapshot");
        assert_eq!(snap.next_block.as_ref(), Some(&proj));
        let mut rejoined = HeartbeatMirror::default();
        rejoined.install_snapshot(snap).expect("rejoin");
        assert!(live.same_observable_state(&rejoined));

        // Classification + QueuePosition integration
        assert_eq!(
            live.queue_position(&hex_id(1)).unwrap().next_block_status,
            Some(NextBlockStatus::LikelyIn { via_cpfp: false })
        );
        assert_eq!(
            live.queue_position(&hex_id(2)).unwrap().next_block_status,
            Some(NextBlockStatus::LikelyIn { via_cpfp: true })
        );
        assert_eq!(
            live.queue_position(&hex_id(3)).unwrap().next_block_status,
            Some(NextBlockStatus::LaterBlock {
                blocked_by_parent: true
            })
        );
        assert_eq!(
            live.queue_position(&hex_id(4)).unwrap().next_block_status,
            Some(NextBlockStatus::ContestedAtFloor)
        );

        // Next Block spotlight alone: tx_hi (LikelyIn), tx_cpfp (LikelyIn), tx_floor (ContestedAtFloor) = 3
        assert_eq!(
            live.count_matching_spotlight_with_next_block(0, 0, true),
            3
        );
        // Composed with band 4 (5-15 sat/vB): tx_hi only (tx_blocked is excluded!) = 1
        assert_eq!(
            live.count_matching_spotlight_with_next_block(1u16 << 4, 0, true),
            1
        );
        // Composed with RBF (bit 0): tx_hi only = 1
        assert_eq!(
            live.count_matching_spotlight_with_next_block(0, 1u32 << 0, true),
            1
        );
    }

    #[test]
    fn multi_block_bucket_cache_counts_unions_without_double_counting_and_tracks_mutations(
    ) {
        use crate::stats::block_projection::ProjectedBlockSummary;

        let mut live = HeartbeatMirror::default();
        // tx1: 10 sat/vB -> Block +1 (mask 0b0001)
        // tx2:  5 sat/vB -> ContestedFloor(1..=2) (mask 0b0011)
        // tx3:  3 sat/vB -> Block +2 (mask 0b0010)
        // tx4:  2 sat/vB -> Block +3 (mask 0b0100)
        // tx5:  1 sat/vB -> Block +4 (mask 0b1000)
        // tx6: 0.5 sat/vB -> Later (mask 0b0000)
        let mk_tx = |id: u8, fee: u64, vsize: u32, flags: u32| CompactTx {
            txid: hex_id(id),
            fee: Some(fee),
            vsize: Some(vsize),
            value: Some(100_000),
            first_seen: 1_700_000_000 + u64::from(id),
            flags,
            op_return_text: None,
            observed_order: 0,
        };
        live.install_snapshot(base_snapshot(
            1,
            vec![
                mk_tx(1, 2_000, 200, TxFlags::RBF),
                mk_tx(2, 1_000, 200, 0),
                mk_tx(3, 600, 200, TxFlags::RBF),
                mk_tx(4, 400, 200, 0),
                mk_tx(5, 200, 200, 0),
                mk_tx(6, 100, 200, 0),
            ],
        ))
        .expect("init");

        let proj = NextBlockProjection {
            generation: 1,
            computed_at: 1_700_000_010,
            package_aware: true,
            is_full_block: true,
            cutoff_fee: 1_000,
            cutoff_vsize: 200, // 5 sat/vB contested -> spans into Block +2!
            cutoff_contested: true,
            contested_through_block: 0,
            contested_dominant_block: 0,
            tied_at_cutoff_count: 2,
            tied_slots_remaining_vb: 200,
            projected_tx_count: 2,
            projected_vbytes: 400,
            projected_weight: 1_600,
            projected_total_fees: 3_000,
            median_fee_rate_x100: 750,
            cpfp_rescued_count: 0,
            parent_blocked_count: 0,
            included_exceptions: Vec::new(),
            included_tail_exceptions: Vec::new(),
            excluded_exceptions: Vec::new(),
            excluded_tail_exceptions: Vec::new(),
            later_parent_blocked_exceptions: Vec::new(),
            exceptions_truncated: false,
            recent_match_bps: None,
            recent_match_blocks: 0,
            upcoming_blocks: vec![
                ProjectedBlockSummary {
                    block_offset: 2,
                    is_full_block: true,
                    cutoff_fee: 600,
                    cutoff_vsize: 200, // 3 sat/vB uncontested
                    cutoff_contested: false,
                    contested_through_block: 0,
                    contested_dominant_block: 0,
                    tied_at_cutoff_count: 0,
                    tied_slots_remaining_vb: 0,
                    tx_count: 2,
                    vbytes: 400,
                    weight: 1_600,
                    total_fees: 1_600,
                    median_fee_rate_x100: 400,
                    cpfp_rescued_count: 0,
                    included_exceptions: Vec::new(),
                    included_tail_exceptions: Vec::new(),
                    excluded_exceptions: Vec::new(),
                },
                ProjectedBlockSummary {
                    block_offset: 3,
                    is_full_block: true,
                    cutoff_fee: 400,
                    cutoff_vsize: 200, // 2 sat/vB uncontested
                    cutoff_contested: false,
                    contested_through_block: 0,
                    contested_dominant_block: 0,
                    tied_at_cutoff_count: 0,
                    tied_slots_remaining_vb: 0,
                    tx_count: 1,
                    vbytes: 200,
                    weight: 800,
                    total_fees: 400,
                    median_fee_rate_x100: 200,
                    cpfp_rescued_count: 0,
                    included_exceptions: Vec::new(),
                    included_tail_exceptions: Vec::new(),
                    excluded_exceptions: Vec::new(),
                },
                ProjectedBlockSummary {
                    block_offset: 4,
                    is_full_block: true,
                    cutoff_fee: 200,
                    cutoff_vsize: 200, // 1 sat/vB uncontested
                    cutoff_contested: false,
                    contested_through_block: 0,
                    contested_dominant_block: 0,
                    tied_at_cutoff_count: 0,
                    tied_slots_remaining_vb: 0,
                    tx_count: 1,
                    vbytes: 200,
                    weight: 800,
                    total_fees: 200,
                    median_fee_rate_x100: 100,
                    cpfp_rescued_count: 0,
                    included_exceptions: Vec::new(),
                    included_tail_exceptions: Vec::new(),
                    excluded_exceptions: Vec::new(),
                },
            ],
        };
        live.apply_delta(delta(
            2,
            DeltaKind::NextBlockUpdated {
                projection: Box::new(proj),
            },
        ));

        // First solo query populates the 16-bucket cache.
        assert_eq!(
            live.count_matching_spotlight_with_block_mask(0, 0, 0b0001),
            2
        ); // tx1, tx2
        assert_eq!(
            live.count_matching_spotlight_with_block_mask(0, 0, 0b0010),
            2
        ); // tx2, tx3
           // Union +1|+2 must count contested tx2 ONCE -> {tx1, tx2, tx3} = 3!
        assert_eq!(
            live.count_matching_spotlight_with_block_mask(0, 0, 0b0011),
            3
        );
        assert_eq!(
            live.count_matching_spotlight_with_block_mask(0, 0, 0b0100),
            1
        ); // tx4
        assert_eq!(
            live.count_matching_spotlight_with_block_mask(0, 0, 0b1000),
            1
        ); // tx5
        assert_eq!(
            live.count_matching_spotlight_with_block_mask(0, 0, 0b1111),
            5
        ); // tx1..tx5

        // Composed with X-Ray RBF: +1|+2 & RBF -> {tx1, tx3} = 2
        assert_eq!(
            live.count_matching_spotlight_with_block_mask(0, 1u32 << 0, 0b0011),
            2
        );

        // Incremental mutation 1: MembershipAdd (pending -> mask 0) + TxDetails
        // promotes tx7 into Block +3 (2 sat/vB).
        live.apply_delta(delta(
            3,
            DeltaKind::MembershipAdd {
                txid: hex_id(7),
                first_seen: 1_700_000_020,
            },
        ));
        assert_eq!(
            live.count_matching_spotlight_with_block_mask(0, 0, 0b0100),
            1
        );
        live.apply_delta(delta(
            4,
            DeltaKind::TxDetails {
                txid: hex_id(7),
                fee: 400,
                vsize: 200,
                value: Some(50_000),
                flags: 0,
                op_return_text: None,
                first_seen: None,
            },
        ));
        assert_eq!(
            live.count_matching_spotlight_with_block_mask(0, 0, 0b0100),
            2
        );
        assert_eq!(
            live.count_matching_spotlight_with_block_mask(0, 0, 0b1111),
            6
        );

        // Incremental mutation 2: MembershipRemove removes contested tx2 (0b0011).
        live.apply_delta(delta(
            5,
            DeltaKind::MembershipRemove {
                txids: vec![hex_id(2)],
            },
        ));
        assert_eq!(
            live.count_matching_spotlight_with_block_mask(0, 0, 0b0001),
            1
        ); // tx1
        assert_eq!(
            live.count_matching_spotlight_with_block_mask(0, 0, 0b0010),
            1
        ); // tx3
        assert_eq!(
            live.count_matching_spotlight_with_block_mask(0, 0, 0b0011),
            2
        ); // tx1, tx3

        // Incremental mutation 3: BlockObserved + BlockInclusion confirms tx1.
        live.apply_delta(delta(
            6,
            DeltaKind::BlockObserved {
                hash: hex_id(0xaa),
                observed_at: 1_700_000_030,
            },
        ));
        live.apply_delta(delta(
            7,
            DeltaKind::BlockInclusion {
                hash: hex_id(0xaa),
                height: 900_001,
                txids: vec![hex_id(1)],
            },
        ));
        assert_eq!(
            live.count_matching_spotlight_with_block_mask(0, 0, 0b0001),
            0
        );
        assert_eq!(
            live.count_matching_spotlight_with_block_mask(0, 0, 0b1111),
            4
        );
    }

    #[test]
    fn wave2_metadata_only_projection_preserves_counts_and_queue_position_u64_u128(
    ) {
        use crate::stats::block_projection::{
            NextBlockProjection, ProjectedBlockSummary,
        };

        let mut live = HeartbeatMirror::default();
        let tx_small = CompactTx {
            txid: hex_id(0x11),
            first_seen: 1_700_000_000,
            fee: Some(1_000),
            vsize: Some(200), // 5.0 sat/vB
            value: Some(50_000),
            flags: 0,
            op_return_text: None,
            observed_order: 1,
        };
        let tx_huge_fee = CompactTx {
            txid: hex_id(0x22),
            first_seen: 1_700_000_001,
            fee: Some(12_000_000_000), // > 8e9 -> forces u128 fallback
            vsize: Some(1_200_000), // > 1e6 -> forces u128 fallback (10,000 sat/vB)
            value: Some(50_000),
            flags: 0,
            op_return_text: None,
            observed_order: 2,
        };
        let tx_low = CompactTx {
            txid: hex_id(0x33),
            first_seen: 1_700_000_002,
            fee: Some(200),
            vsize: Some(200), // 1.0 sat/vB
            value: Some(50_000),
            flags: 0,
            op_return_text: None,
            observed_order: 3,
        };
        let mut snap = base_snapshot(
            1,
            vec![tx_small.clone(), tx_huge_fee.clone(), tx_low],
        );
        snap.next_block = Some(NextBlockProjection {
            generation: 1,
            computed_at: 1_700_000_010,
            package_aware: true,
            is_full_block: true,
            cutoff_fee: 400,
            cutoff_vsize: 100, // 4 sat/vB
            cutoff_contested: false,
            contested_through_block: 0,
            contested_dominant_block: 0,
            tied_at_cutoff_count: 0,
            tied_slots_remaining_vb: 0,
            projected_tx_count: 2,
            projected_vbytes: 1_200_200,
            projected_weight: 4_800_800,
            projected_total_fees: 12_000_001_000,
            median_fee_rate_x100: 500,
            cpfp_rescued_count: 0,
            parent_blocked_count: 0,
            included_exceptions: Vec::new(),
            included_tail_exceptions: Vec::new(),
            excluded_exceptions: Vec::new(),
            excluded_tail_exceptions: Vec::new(),
            later_parent_blocked_exceptions: Vec::new(),
            exceptions_truncated: false,
            recent_match_bps: Some(9_600),
            recent_match_blocks: 4,
            upcoming_blocks: vec![ProjectedBlockSummary {
                block_offset: 2,
                is_full_block: false,
                cutoff_fee: 0,
                cutoff_vsize: 1,
                cutoff_contested: false,
                contested_through_block: 0,
                contested_dominant_block: 0,
                tied_at_cutoff_count: 0,
                tied_slots_remaining_vb: 0,
                tx_count: 1,
                vbytes: 200,
                weight: 800,
                total_fees: 200,
                median_fee_rate_x100: 100,
                cpfp_rescued_count: 0,
                included_exceptions: Vec::new(),
                included_tail_exceptions: Vec::new(),
                excluded_exceptions: Vec::new(),
            }],
        });
        live.install_snapshot(snap).expect("install");

        // Prime block_mask_match_counts cache
        assert_eq!(
            live.count_matching_spotlight_with_block_mask(0, 0, 0b0001),
            2
        );
        assert_eq!(
            live.count_matching_spotlight_with_block_mask(0, 0, 0b0010),
            1
        );
        assert!(live.block_mask_match_counts.is_valid());

        // Apply metadata-only NextBlockUpdated -> cache must remain valid and accurate
        let mut meta_proj =
            live.next_block.as_ref().unwrap().projection().clone();
        meta_proj.generation = 2;
        meta_proj.computed_at += 5;
        meta_proj.recent_match_bps = Some(9_750);
        live.apply_delta(delta(
            2,
            DeltaKind::NextBlockUpdated {
                projection: Box::new(meta_proj),
            },
        ));
        assert!(
            live.block_mask_match_counts.is_valid(),
            "metadata-only NextBlockUpdated must preserve block_mask_match_counts cache"
        );
        assert_eq!(
            live.next_block.as_ref().unwrap().projection().generation,
            2
        );
        assert_eq!(
            live.next_block
                .as_ref()
                .unwrap()
                .projection()
                .recent_match_bps,
            Some(9_750)
        );
        assert_eq!(
            live.count_matching_spotlight_with_block_mask(0, 0, 0b0001),
            2
        );

        // Verify queue_position_for_rate across both u64 fast path and u128 overflow path
        // plus O(1) pointer self-exclude.
        let pos_small = live
            .queue_position_for_rate(1_000, 200, Some(&tx_small.txid))
            .expect("pos_small");
        assert_eq!(pos_small.txs_ahead, 1); // only tx_huge_fee (10,000 sat/vB) is ahead
        assert_eq!(pos_small.vbytes_ahead, 1_200_000);

        let pos_huge = live
            .queue_position_for_rate(
                12_000_000_000,
                1_200_000,
                Some(&tx_huge_fee.txid),
            )
            .expect("pos_huge");
        assert_eq!(pos_huge.txs_ahead, 0);
        assert_eq!(pos_huge.vbytes_ahead, 0);
    }

    #[test]
    fn wave3_apply_delta_discard_effects_matches_apply_delta_with_effect() {
        use crate::stats::block_projection::NextBlockProjection;

        let snap = base_snapshot(0, vec![CompactTx::pending(hex_id(1), 100)]);
        let mut with_eff = HeartbeatMirror::default();
        let mut no_eff = HeartbeatMirror::default();
        with_eff.install_snapshot(snap.clone()).unwrap();
        no_eff.install_snapshot(snap).unwrap();

        let deltas = vec![
            delta(
                1,
                DeltaKind::MembershipAdd {
                    txid: hex_id(2),
                    first_seen: 101,
                },
            ),
            delta(
                2,
                DeltaKind::TxDetails {
                    txid: hex_id(2),
                    fee: 600,
                    vsize: 200,
                    value: Some(90_000),
                    flags: TxFlags::SEGWIT | TxFlags::RBF,
                    op_return_text: Some("hi".to_string()),
                    first_seen: None,
                },
            ),
            delta(
                3,
                DeltaKind::NextBlockUpdated {
                    projection: Box::new(NextBlockProjection::empty(
                        1, 102, true,
                    )),
                },
            ),
            delta(
                4,
                DeltaKind::BlockObserved {
                    hash: hex_id(99),
                    observed_at: 103,
                },
            ),
            delta(
                5,
                DeltaKind::BlockInclusion {
                    hash: hex_id(99),
                    height: 900_001,
                    txids: vec![hex_id(2)],
                },
            ),
            delta(6, DeltaKind::BlockDetails(sample_block(900_001, 99))),
            delta(
                7,
                DeltaKind::MembershipRemove {
                    txids: vec![hex_id(1)],
                },
            ),
            delta(
                8,
                DeltaKind::CoverageChanged {
                    coverage: Coverage::Partial {
                        reason: "test".to_string(),
                    },
                },
            ),
            delta(9, DeltaKind::MetricsUpdated { node_mempool: None }),
            delta(10, DeltaKind::BlockDisconnected { hash: hex_id(99) }),
        ];

        for d in deltas {
            let (out1, _) = with_eff.apply_delta_with_effect(&d);
            let out2 = no_eff.apply_delta_discard_effects(d);
            assert_eq!(out1, out2);
            assert_eq!(with_eff.observable_state(), no_eff.observable_state());
        }
    }
}
