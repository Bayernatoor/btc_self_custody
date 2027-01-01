//! Bitcoin Core JSON-RPC client.
//!
//! Thin wrapper over reqwest that handles HTTP Basic authentication and the
//! JSON-RPC 1.0 protocol used by Bitcoin Core. The primary data extraction
//! method is [`BitcoinRpc::get_block`] which fetches a block at verbosity=2
//! (full transaction data) and computes all metrics in a single pass:
//!
//! - Block metadata (size, weight, difficulty, version)
//! - Fee statistics (total fees, median fee, median/p10/p90 fee rates in sat/vB)
//! - OP_RETURN classification (Runes, Omni, Counterparty, generic data carriers)
//! - Output script type counts (P2PKH, P2SH, P2WPKH, P2WSH, P2TR, multisig, etc.)
//! - Miner identification (from coinbase scriptSig and OP_RETURN outputs)
//! - BIP-54 signaling (coinbase nLockTime and nSequence)
//! - Taproot key-path vs script-path spend detection
//! - Ordinals inscription and BRC-20 detection in witness data
//! - Stamps protocol detection (bare multisig with fake pubkeys)
//!
//! Also provides methods for mempool queries, network stats, UTXO set info,
//! and price data from external APIs.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use reqwest::Client;
use serde::Deserialize;
use serde_json::{json, Value};

use super::classifier::{self, OpReturnType};
use super::db::BlockExtendedStats;
use super::error::StatsError;
use super::rpc_cache::{CachedSlot, LruSlot, LruStats, SlotStats};
use super::script_parse;
use super::utxo_snapshot::{self, ScriptKind};

/// Calculate the encoded size of a Bitcoin CompactSize (varint) for a given value.
/// Used to accurately count witness byte overhead.
pub(crate) fn varint_size(n: u64) -> u64 {
    if n < 0xFD {
        1
    } else if n <= 0xFFFF {
        3
    } else if n <= 0xFFFF_FFFF {
        5
    } else {
        9
    }
}

/// Core's `IsUnspendable`: a script starting with `OP_RETURN`, or one larger
/// than `MAX_SCRIPT_SIZE`. Such an output never enters the UTXO set.
///
/// Not the same as the `nulldata` Solver label, which additionally requires
/// the remainder to be push-only. Block 470,000's coinbase holds an
/// `OP_RETURN "RSKBLOCK:"` that fails that extra test and is `nonstandard`,
/// yet is still unspendable.
#[cfg(test)]
fn is_unspendable(hex: &str) -> bool {
    hex.starts_with("6a") || hex.len() > 20_000
}

/// Core's `CPubKey::ValidSize`: the header byte must agree with the length.
///
/// 33 bytes means a compressed key and the header must be 0x02 or 0x03.
/// 65 bytes means an uncompressed key and the header must be 0x04, 0x06 or
/// 0x07. Anything else is not a key as far as Core is concerned, however well
/// it fits the surrounding script.
///
/// This is the check `rust-bitcoin`'s `is_p2pk` does not do, and the omission
/// was not academic: the 2012-era outputs that embedded English text where a
/// public key belongs match the *shape* of P2PK exactly. Height 181,732 has
/// three in one transaction, which Core calls `nonstandard` and a shape-only
/// classifier calls `pubkey`.
fn valid_pubkey_size(k: &[u8]) -> bool {
    match k.first() {
        Some(0x02 | 0x03) => k.len() == 33,
        Some(0x04 | 0x06 | 0x07) => k.len() == 65,
        _ => false,
    }
}

/// Core's `MatchPayToPubkey`: `<push 33|65> <key> OP_CHECKSIG`, with the key
/// passing `ValidSize`.
fn is_core_p2pk(s: &bitcoin::Script) -> bool {
    use bitcoin::opcodes::all::OP_CHECKSIG;
    let b = s.as_bytes();
    for len in [65usize, 33] {
        if b.len() == len + 2
            && b[0] as usize == len
            && b[len + 1] == OP_CHECKSIG.to_u8()
            && valid_pubkey_size(&b[1..=len])
        {
            return true;
        }
    }
    false
}

/// Core's `TxoutType::NULL_DATA`: `OP_RETURN` followed by a **push-only**
/// remainder.
///
/// `rust-bitcoin`'s `is_op_return` tests the first byte alone, so it accepts
/// scripts Core rejects: `6a76` is `OP_RETURN OP_DUP`, and `6a02ff` is a
/// truncated push. Core labels both `nonstandard`, which matters because they
/// would otherwise be counted and classified as embedded data.
fn is_core_nulldata(s: &bitcoin::Script) -> bool {
    use bitcoin::opcodes::all::OP_RETURN;
    use bitcoin::script::Instruction;
    let b = s.as_bytes();
    if b.first() != Some(&OP_RETURN.to_u8()) {
        return false;
    }
    let rest = bitcoin::Script::from_bytes(&b[1..]);
    // `IsPushOnly`: every opcode must parse and be no greater than OP_16. A
    // parse failure is itself a rejection, which is what makes a truncated
    // push non-standard.
    for ins in rest.instructions() {
        match ins {
            Ok(Instruction::PushBytes(_)) => {}
            Ok(Instruction::Op(op)) if op.to_u8() <= 0x60 => {}
            _ => return false,
        }
    }
    true
}

/// Core's `GetScriptNumber` plus `CheckMinimalPush`, taking the opcode that
/// actually encoded the number rather than only its value.
///
/// Takes `(offset, instruction)` because `instructions()` alone collapses a
/// direct push and a `PUSHDATA1` of the same bytes into one `PushBytes`, and
/// Core rejects the second. A value-only version of this rule still called
/// `OP_1 <17 keys> PUSHDATA1(0x11) OP_CHECKMULTISIG` a multisig where Core
/// says `nonstandard`. The script byte at `offset` is the opcode, which
/// closes that.
fn script_number_at(
    script: &bitcoin::Script,
    offset: usize,
    ins: &bitcoin::script::Instruction,
) -> Option<i64> {
    use bitcoin::script::Instruction;
    match ins {
        Instruction::Op(op) => {
            let n = op.to_u8();
            match n {
                0x00 => Some(0),
                0x51..=0x60 => Some(i64::from(n - 0x50)),
                _ => None,
            }
        }
        Instruction::PushBytes(b) => {
            let d = b.as_bytes();
            let opcode = *script.as_bytes().get(offset)?;
            if d.is_empty() {
                return None;
            }
            // A value a small-integer opcode could express must use it.
            if d.len() == 1 && (d[0] <= 16 || d[0] == 0x81) {
                return None;
            }
            // Up to 75 bytes Core requires a direct push, so the opcode is
            // the length. This is what rejects the PUSHDATA1 forms.
            if opcode as usize != d.len() || d.len() > 4 {
                return None;
            }
            if d[d.len() - 1] & 0x7f == 0 {
                return None;
            }
            let mut v: i64 = 0;
            for (i, byte) in d.iter().enumerate() {
                v |= i64::from(*byte) << (8 * i);
            }
            if d[d.len() - 1] & 0x80 != 0 {
                v &= !(0x80i64 << (8 * (d.len() - 1)));
                v = -v;
            }
            Some(v)
        }
    }
}

/// Core's `MatchMultisig`: `<m> <key>..<key> <n> OP_CHECKMULTISIG`, every key
/// passing `ValidSize`, `n` matching the key count, `m <= n`, and at most
/// `MAX_PUBKEYS_PER_MULTISIG` keys.
///
/// Bare multisig is the encoding the Stamps protocol abuses, so
/// `multisig_count` feeds the embedded-data charts rather than being a
/// curiosity. An independent review found the previous implementation both
/// too strict, rejecting the 1-of-17 that Core accepts, and too lax, taking
/// any 33- or 65-byte push as a key.
fn is_bare_multisig(s: &bitcoin::Script) -> bool {
    use bitcoin::opcodes::all::OP_CHECKMULTISIG;
    use bitcoin::script::Instruction;

    const MAX_PUBKEYS_PER_MULTISIG: i64 = 20;

    let pairs: Vec<(usize, Instruction)> =
        match s.instruction_indices().collect() {
            Ok(v) => v,
            Err(_) => return false,
        };
    if pairs.len() < 4 {
        return false;
    }
    let ins: Vec<Instruction> = pairs.iter().map(|(_, i)| *i).collect();
    if !matches!(ins.last(), Some(Instruction::Op(op)) if *op == OP_CHECKMULTISIG)
    {
        return false;
    }
    let last_n = pairs.len() - 2;
    let (Some(m), Some(n)) = (
        script_number_at(s, pairs[0].0, &pairs[0].1),
        script_number_at(s, pairs[last_n].0, &pairs[last_n].1),
    ) else {
        return false;
    };
    let keys = &ins[1..ins.len() - 2];
    if n != keys.len() as i64 || m < 1 || m > n || n > MAX_PUBKEYS_PER_MULTISIG
    {
        return false;
    }
    keys.iter().all(|i| {
        matches!(i, Instruction::PushBytes(b) if valid_pubkey_size(b.as_bytes()))
    })
}

/// Core's `TxoutType::ANCHOR`: witness v1 with the exact two-byte program
/// `0x4e73`, standardised in Core 28 as the ephemeral anchor and used by
/// Lightning for CPFP fee bumping.
///
/// `rust-bitcoin`'s `is_p2tr` requires a 32-byte program, so this does not
/// collide with Taproot; matched on the whole script because the pattern is
/// four bytes and exact.
fn is_p2a(s: &bitcoin::Script) -> bool {
    s.as_bytes() == [0x51, 0x02, 0x4e, 0x73]
}

/// The string Core would put in `scriptPubKey.type`.
///
/// Only the labels `parse_block_value` actually branches on need to be exact.
/// Everything else falls through its `_` arm into `unknown_script_count`, and
/// Core's `nonstandard`, `witness_unknown` and `anchor` all land there too, so
/// returning `"other"` for them is identical in effect rather than merely
/// close.
pub(crate) fn script_type(s: &bitcoin::Script) -> &'static str {
    if is_bare_multisig(s) {
        "multisig"
    } else if is_p2a(s) {
        "anchor"
    } else if is_core_nulldata(s) {
        "nulldata"
    } else if is_core_p2pk(s) {
        "pubkey"
    } else if s.is_p2pkh() {
        "pubkeyhash"
    } else if s.is_p2sh() {
        "scripthash"
    } else if s.is_p2wpkh() {
        "witness_v0_keyhash"
    } else if s.is_p2wsh() {
        "witness_v0_scripthash"
    } else if s.is_p2tr() {
        "witness_v1_taproot"
    } else {
        "other"
    }
}

/// Core's `asm` for a bare multisig script, which is the only script whose
/// `asm` anything reads: the Stamps detector splits it on whitespace looking
/// for 33-byte pushes that are not real compressed pubkeys. Emitted in Core's
/// shape, `M <key> <key> .. N OP_CHECKMULTISIG`, so that detector behaves
/// identically rather than merely seeing a plausible string.
fn multisig_asm(s: &bitcoin::Script) -> String {
    use bitcoin::script::Instruction;
    let mut parts: Vec<String> = Vec::new();
    for ins in s.instructions().flatten() {
        match ins {
            Instruction::PushBytes(b) => {
                parts.push(
                    b.as_bytes()
                        .iter()
                        .map(|x| format!("{x:02x}"))
                        .collect::<String>(),
                );
            }
            Instruction::Op(op) => {
                let n = op.to_u8();
                if (0x51..=0x60).contains(&n) {
                    parts.push((n - 0x50).to_string());
                } else {
                    parts.push(format!("{op:?}"));
                }
            }
        }
    }
    parts.join(" ")
}

/// Bitcoin Core's `GetDifficulty`, reproduced exactly.
///
/// `rust-bitcoin`'s `difficulty_float` differs from Core in the last few ULP,
/// which showed up as 14 of 28 blocks disagreeing in the raw-parity test at a
/// relative error of about 3e-16. That is far too small to matter for any
/// chart, and `difficulty` is one of the columns no sweep writes, so a
/// tolerance would have been defensible. This is ten lines and lets the test
/// assert exact equality on every column instead, which is worth more than
/// the tolerance would have saved.
pub(crate) fn core_difficulty(bits: u32) -> f64 {
    let mut shift = (bits >> 24) & 0xff;
    let mut diff = f64::from(0x0000ffffu32) / f64::from(bits & 0x00ff_ffff);
    while shift < 29 {
        diff *= 256.0;
        shift += 1;
    }
    while shift > 29 {
        diff /= 256.0;
        shift -= 1;
    }
    diff
}

/// Build the subset of a verbosity-2 `getblock` response that
/// `parse_block_value` reads, from a consensus-decoded block.
///
/// **Synthesising the old input rather than porting the parser is the whole
/// point.** `parse_block_value` is 450 lines of classification that took a
/// long time to get right; a second implementation of it reading bytes would
/// be two code paths that must agree about what 51 columns mean forever. The
/// OP_RETURN two-rule defect is exactly what that costs when they drift. So
/// the only new surface is this function, and the differential test has one
/// thing to check rather than fifty.
///
/// `height` is passed in because a block does not carry its own height except
/// via BIP34, which pre-dates block 227,836.
fn synthesize_block_value(block: &bitcoin::Block, height: u64) -> Value {
    let txs: Vec<Value> = block
        .txdata
        .iter()
        .enumerate()
        .map(|(i, tx)| {
            let vin: Vec<Value> = tx
                .input
                .iter()
                .map(|txin| {
                    let witness: Vec<Value> = txin
                        .witness
                        .iter()
                        .map(|w| {
                            json!(w
                                .iter()
                                .map(|x| format!("{x:02x}"))
                                .collect::<String>())
                        })
                        .collect();
                    let mut v = json!({ "sequence": txin.sequence.0 });
                    // Core omits `txinwitness` entirely on a non-witness
                    // input, and `parse_block_value` keys witness detection
                    // off the field being *present* rather than non-empty.
                    // Emitting an empty array made every transaction look
                    // like a SegWit spend: legacy_tx_count went to zero and
                    // witness_bytes gained the 2-byte marker for every tx in
                    // the chain.
                    if !witness.is_empty() {
                        v["txinwitness"] = json!(witness);
                    }
                    // Core marks the coinbase input with a `coinbase` field
                    // holding the scriptSig hex, in place of txid/vout.
                    if i == 0 {
                        v["coinbase"] = json!(txin
                            .script_sig
                            .as_bytes()
                            .iter()
                            .map(|x| format!("{x:02x}"))
                            .collect::<String>());
                    } else {
                        v["txid"] =
                            json!(txin.previous_output.txid.to_string());
                        v["scriptSig"] = json!({
                            "hex": txin
                                .script_sig
                                .as_bytes()
                                .iter()
                                .map(|x| format!("{x:02x}"))
                                .collect::<String>()
                        });
                    }
                    v
                })
                .collect();

            let vout: Vec<Value> = tx
                .output
                .iter()
                .map(|o| {
                    let ty = script_type(&o.script_pubkey);
                    let hex: String = o
                        .script_pubkey
                        .as_bytes()
                        .iter()
                        .map(|x| format!("{x:02x}"))
                        .collect();
                    let mut spk = json!({ "type": ty, "hex": hex });
                    if ty == "multisig" {
                        spk["asm"] = json!(multisig_asm(&o.script_pubkey));
                    }
                    // Core emits `address` on any output it can render one
                    // for. Without it the sweep path produced an empty
                    // `coinbase_payout_address` on every block while the
                    // verbosity-2 path filled it, which is the two-paths-
                    // disagree defect this synthesiser exists to prevent.
                    // Absent for bare public keys and other scripts with no
                    // address form, which is what Core does too.
                    if let Ok(addr) = bitcoin::Address::from_script(
                        &o.script_pubkey,
                        bitcoin::Network::Bitcoin,
                    ) {
                        spk["address"] = json!(addr.to_string());
                    }
                    json!({
                        // Core reports value in BTC, and the parser converts
                        // back to sats. Kept in BTC so the arithmetic is the
                        // same one, rounding included.
                        "value": o.value.to_sat() as f64 / 100_000_000.0,
                        "scriptPubKey": spk,
                    })
                })
                .collect();

            json!({
                "version": tx.version.0,
                "size": tx.total_size(),
                "vsize": tx.vsize(),
                "weight": tx.weight().to_wu(),
                "locktime": tx.lock_time.to_consensus_u32(),
                "vin": vin,
                "vout": vout,
            })
        })
        .collect();

    json!({
        "hash": block.block_hash().to_string(),
        "height": height,
        "time": block.header.time,
        "nTx": block.txdata.len(),
        "size": block.total_size(),
        "weight": block.weight().to_wu(),
        "difficulty": core_difficulty(block.header.bits.to_consensus()),
        "version": block.header.version.to_consensus(),
        "tx": txs,
    })
}

/// JSON-RPC response envelope for [`BitcoinRpc::call_typed`]. `result` is
/// deserialized straight into the caller's `T`; `result` is `None` on an error
/// response (Core sets it null), which is why it's `Option`.
#[derive(serde::Deserialize)]
struct RpcResponse<T> {
    result: Option<T>,
    error: Option<Value>,
}

/// Minimal subset of a `getrawmempool true` entry: only the fields the
/// Typed subset of a `getrawmempool true` entry containing only the fields
/// heartbeat seed/backfill and server-side next-block packing need (`vsize`,
/// `weight`, `fees`, `time`, `wtxid`, `bip125-replaceable`, ancestor/descendant
/// counts, and `depends`). serde skips the remaining fields (`spentby`,
/// `unbroadcast`, `height`, etc.) without allocating them, so deserializing
/// into this via [`BitcoinRpc::call_typed`] avoids building a full `Value` tree.
#[derive(serde::Deserialize)]
struct RawMempoolEntry {
    vsize: u32,
    #[serde(default)]
    weight: u32,
    fees: RawMempoolFees,
    #[serde(default)]
    time: u64,
    #[serde(default)]
    wtxid: String,
    #[serde(default, rename = "bip125-replaceable")]
    bip125_replaceable: bool,
    #[serde(default)]
    ancestorcount: u32,
    #[serde(default)]
    ancestorsize: u32,
    #[serde(default)]
    descendantcount: u32,
    #[serde(default)]
    descendantsize: u32,
    #[serde(default)]
    depends: Vec<String>,
}

#[derive(serde::Deserialize)]
struct RawMempoolFees {
    base: f64,
    #[serde(default)]
    ancestor: Option<f64>,
    #[serde(default)]
    descendant: Option<f64>,
}

/// Breakdown of a mempool transaction's unconfirmed package membership computed
/// directly from Bitcoin Core's `getrawmempool(true)` / `getmempoolentry` fields.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PackageFlags {
    /// Any unconfirmed parent/child relationship (`ancestorcount > 1 || descendantcount > 1`).
    pub is_package: bool,
    /// Provable 0-fee BIP-331 1P1C rescue (0-sat parent with descendant, or child
    /// paying 100% of a 0-fee ancestor package).
    pub is_1p1c: bool,
    /// Meaningful non-zero-fee CPFP boost (`>= 1.5x` and `>= +1.0 sat/vB` effective
    /// lift over the parent/ancestor rate, symmetric on both parent and child).
    pub is_cpfp: bool,
    /// Multi-hop unconfirmed chain or cluster of 3+ transactions
    /// (`ancestorcount + descendantcount > 3`).
    pub is_chain: bool,
}

/// Classify a mempool entry into All Packages, 0-fee 1P1C rescue, CPFP fee-rate
/// boost, and 3+ tx unconfirmed chain using only fields Core already returns.
#[allow(clippy::too_many_arguments)]
pub fn classify_mempool_package(
    fee_sats: u64,
    vsize: u32,
    ancestor_count: u32,
    ancestor_vsize: u32,
    ancestor_fee_sats: Option<u64>,
    descendant_count: u32,
    descendant_vsize: u32,
    descendant_fee_sats: Option<u64>,
) -> PackageFlags {
    let is_package = ancestor_count > 1 || descendant_count > 1;
    if !is_package {
        return PackageFlags::default();
    }
    let zero_fee_parent = descendant_count > 1
        && fee_sats == 0
        && descendant_fee_sats.is_none_or(|d| d > 0);
    let rescuing_child = ancestor_count > 1
        && fee_sats > 0
        && ancestor_fee_sats.is_some_and(|anc| anc == fee_sats);
    let is_1p1c = zero_fee_parent || rescuing_child;

    // Symmetric CPFP boost check: require both a >= 1.5x relative multiplier
    // AND >= +1.0 sat/vB absolute lift so flat-rate Runes chains with 1.00 vs
    // 1.02 sat/vB rounding jitter never false-positive as CPFP rescues.
    let mut is_cpfp = false;
    if !is_1p1c && vsize > 0 {
        let own_rate = fee_sats as f64 / vsize as f64;
        // Parent side: descendant package lifts this parent's effective rate.
        if descendant_count > 1 && fee_sats > 0 && descendant_vsize > vsize {
            if let Some(desc_fee) = descendant_fee_sats {
                let desc_pkg_rate = desc_fee as f64 / descendant_vsize as f64;
                if desc_pkg_rate >= own_rate * 1.5
                    && (desc_pkg_rate - own_rate) >= 1.0
                {
                    is_cpfp = true;
                }
            }
        }
        // Child side: this child lifts its non-zero-fee ancestors' effective rate.
        if !is_cpfp && ancestor_count > 1 && ancestor_vsize > vsize {
            if let Some(anc_fee) = ancestor_fee_sats {
                let anc_only_fee = anc_fee.saturating_sub(fee_sats);
                let anc_only_vsize = ancestor_vsize.saturating_sub(vsize);
                if anc_only_fee > 0 && anc_only_vsize > 0 {
                    let anc_only_rate =
                        anc_only_fee as f64 / anc_only_vsize as f64;
                    let anc_pkg_rate = anc_fee as f64 / ancestor_vsize as f64;
                    if anc_pkg_rate >= anc_only_rate * 1.5
                        && (anc_pkg_rate - anc_only_rate) >= 1.0
                    {
                        is_cpfp = true;
                    }
                }
            }
        }
    }

    // Core counts the tx itself in both ancestorcount and descendantcount, so
    // an isolated 2-tx pair has anc+desc == 3 while any 3+ tx chain/cluster
    // has anc+desc >= 4.
    let is_chain = ancestor_count.saturating_add(descendant_count) > 3;

    PackageFlags {
        is_package,
        is_1p1c,
        is_cpfp,
        is_chain,
    }
}

/// Typed entry returned by [`BitcoinRpc::get_raw_mempool_verbose`].
#[derive(Debug, Clone)]
pub struct VerboseMempoolEntry {
    pub txid: String,
    pub fee: u64,
    pub vsize: u32,
    /// Exact BIP-141 weight in weight units (WU), falling back to `vsize * 4`
    /// if omitted by an older node.
    pub weight: u32,
    pub time: u64,
    pub is_rbf: bool,
    pub is_segwit: bool,
    pub is_package: bool,
    pub is_1p1c: bool,
    pub is_cpfp: bool,
    pub is_chain: bool,
    /// Direct unconfirmed parent txids (`depends` from `getrawmempool true`),
    /// kept server-side for the next-block package DAG.
    pub depends: Vec<String>,
}

/// Core captures both fields under the mempool lock. `mempool_sequence` is
/// the number of the *next* change, not the last change in the set.
#[derive(Debug, Deserialize)]
pub(crate) struct MembershipCheckpoint {
    pub txids: Vec<String>,
    pub mempool_sequence: u64,
}

fn valid_id_list(ids: &[String]) -> bool {
    let mut unique = std::collections::HashSet::with_capacity(ids.len());
    ids.iter().all(|id| {
        id.len() == 64
            && id.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
            && unique.insert(id)
    })
}

/// Bitcoin Core JSON-RPC client. Holds a persistent HTTP client with
/// connection pooling, configurable timeouts, and per-method response caches
/// (see [`rpc_cache`](super::rpc_cache)) that protect Core from request floods
/// during `cs_main` stalls at block validation time.
/// Lock-free cumulative JSON-RPC counters exported by the private `/metrics`
/// and `/ops` endpoints.
#[derive(Default)]
struct RpcTelemetry {
    requests: std::sync::atomic::AtomicU64,
    errors: std::sync::atomic::AtomicU64,
    duration_ms_total: std::sync::atomic::AtomicU64,
}

/// Snapshot of cumulative Bitcoin Core JSON-RPC telemetry.
#[derive(Clone, Copy, Debug, Default, serde::Serialize)]
pub struct RpcTelemetrySnapshot {
    pub requests_total: u64,
    pub errors_total: u64,
    pub duration_ms_total: u64,
}

#[derive(Clone)]
pub struct BitcoinRpc {
    client: Client,
    long_client: Client,
    request_timeout: Duration,
    url: String,
    user: String,
    password: String,
    telemetry: Arc<RpcTelemetry>,
    // Cache slots for the hot read-only RPCs polled by the dashboard.
    // Each slot holds the last successful response, gates concurrent fetches
    // via singleflight, and falls back to stale-on-error when upstream fails.
    mempool_info_cache: Arc<CachedSlot<MempoolInfo>>,
    blockchain_info_cache: Arc<CachedSlot<BlockchainInfo>>,
    network_hashps_cache: Arc<CachedSlot<f64>>,
    price_slot: Arc<CachedSlot<PriceInfo>>,
    // estimate_smart_fee is parameterized by target blocks, so one slot is
    // held per observed target. Lazily created on first call per target.
    smart_fee_caches: Arc<Mutex<HashMap<u64, Arc<CachedSlot<f64>>>>>,
    // LRU caches for immutable block data. Blocks at confirmed heights never
    // change their content, so they can stay cached indefinitely, only
    // capacity pressure evicts. On reorg detection, specific entries are invalidated
    // explicitly by the reorg handler.
    block_hash_cache: Arc<LruSlot<u64, String>>,
    block_data_cache: Arc<LruSlot<String, Block>>,
}

// Per-method TTLs. Tuned to balance data freshness against load reduction.
// See src/stats/rpc_cache.rs for the rationale on why "short" TTLs still
// produce high hit rates under real request volume.

// 13s: spans two full 6-second poll intervals, producing a cached
// miss-hit-hit pattern (67% hit rate single-tab, higher under load).
// Mempool tx count isn't critical data like the chain tip; users who
// want up-to-the-second values can click the manual Refresh. The
// real-time heartbeat SSE continues to stream per-tx arrivals with
// no delay regardless of this TTL.
const MEMPOOL_INFO_TTL: Duration = Duration::from_secs(13);

// 30s: `getblockchaininfo` returns data that only changes when a new
// block arrives. The ZMQ `hashblock` handler in zmq_subscriber::subscribe_blocks
// calls `BitcoinRpc::invalidate_tip_caches()` on every new block so the next
// poll picks up the fresh tip. 30s is a safety backstop for the rare case
// where a ZMQ message is dropped (network blip, subscriber restart), worst
// case the user sees tip height stale for 30s until the backstop kicks in.
const BLOCKCHAIN_INFO_TTL: Duration = Duration::from_secs(30);

const NETWORK_HASHPS_TTL: Duration = Duration::from_secs(60);
const SMART_FEE_TTL: Duration = Duration::from_secs(10);

// Depth (in blocks) over which the reorg detector in ingest::verify_recent_blocks
// compares stored hashes against canonical. Kept in sync with the `depth`
// argument passed from startup.rs. invalidate_tip_caches below uses this to
// clear block_hash_cache entries in the same window on every hashblock event,
// so the next reorg sweep sees fresh canonical data, without this, a reorg
// against a still-cached stale (height → hash) pair would be silently missed.
pub const REORG_DETECTION_DEPTH: u64 = 6;

// Bounded LRU capacities for immutable block data. Block hashes are tiny
// (~80 bytes each: HashMap overhead + u64 key + heap-allocated hex string),
// so 10k fits in well under 1 MB. Parsed Block structs are heavier,
// ~40 scalar fields plus a few heap strings (hash, miner, coinbase_text),
// typically 500 bytes to 2 KB depending on coinbase_text length. 500 entries
// caps worst-case at ~1 MB. These serve the block detail modal, Lookout tx
// lookups, and any Observatory path that navigates to a specific confirmed
// block. If a new feature causes heavy block-browsing traffic, bump the
// data capacity before the hash capacity: each Block use touches both but
// block_data is the more expensive one to miss.
const BLOCK_HASH_CACHE_CAPACITY: usize = 10_000;
const BLOCK_DATA_CACHE_CAPACITY: usize = 500;

/// Response from `getblockchaininfo` RPC.
#[derive(Debug, Clone, Deserialize, serde::Serialize)]
pub struct BlockchainInfo {
    pub blocks: u64,
    pub chain: String,
    pub difficulty: f64,
    #[serde(rename = "verificationprogress")]
    pub verification_progress: f64,
    pub size_on_disk: u64,
    pub bestblockhash: String,
    #[serde(default)]
    pub time: u64,
}

#[derive(Debug, Clone, Deserialize, serde::Serialize)]
pub struct MempoolInfo {
    pub size: u64,
    pub bytes: u64,
    pub usage: u64,
    #[serde(default)]
    pub total_fee: f64,
    pub maxmempool: u64,
    pub mempoolminfee: f64,
}

/// Response from `getmempoolentry` RPC (typed to avoid `serde_json::Value` overhead).
#[derive(Debug, Clone, Default, Deserialize)]
pub struct MempoolEntryFees {
    #[serde(default)]
    pub base: f64,
    #[serde(default)]
    pub ancestor: f64,
    #[serde(default)]
    pub descendant: f64,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct MempoolEntry {
    #[serde(default)]
    pub vsize: u64,
    #[serde(default)]
    pub time: u64,
    #[serde(default)]
    pub fees: MempoolEntryFees,
    #[serde(default)]
    pub ancestorcount: u64,
    #[serde(default)]
    pub ancestorsize: u64,
    #[serde(default)]
    pub descendantcount: u64,
    #[serde(default)]
    pub descendantsize: u64,
    #[serde(default)]
    pub depends: Vec<String>,
    #[serde(default)]
    pub spentby: Vec<String>,
}

/// Response from `gettxoutsetinfo` RPC. Used to get the total UTXO count.
#[derive(Debug, Deserialize)]
#[allow(dead_code)]
pub struct TxoutSetInfo {
    /// Total number of unspent transaction outputs.
    pub txouts: u64,
    /// Total value of all UTXOs in BTC.
    pub total_amount: f64,
}

/// BTC/USD price from mempool.space `/api/v1/prices` endpoint.
#[derive(Debug, Clone, Deserialize, serde::Serialize)]
pub struct PriceInfo {
    #[serde(rename = "USD")]
    pub usd: f64,
    pub time: u64,
}

/// Fee, size, weight, and package membership data for a single mempool
/// transaction from `getmempoolentry` RPC.
#[derive(Debug, Clone)]
pub struct MempoolEntryInfo {
    /// Transaction fee in satoshis.
    pub fee: u64,
    /// Virtual size in vbytes.
    pub vsize: u32,
    /// Exact BIP-141 weight in weight units (WU), falling back to `vsize * 4`
    /// if omitted.
    pub weight: u32,
    /// BIP-125 replaceability from Core's `bip125-replaceable` field.
    pub is_rbf: bool,
    /// SegWit witness presence (`wtxid != txid`).
    pub is_segwit: bool,
    /// Belongs to a multi-tx unconfirmed package (`ancestorcount > 1 || descendantcount > 1`).
    pub is_package: bool,
    /// Provably entered via 0-fee BIP-331 1P1C package relay.
    pub is_1p1c: bool,
    /// Non-zero-fee CPFP fee-rate boost (`>= 1.5x` and `+1 sat/vB` effective lift).
    pub is_cpfp: bool,
    /// Multi-hop unconfirmed chain or cluster of 3+ transactions.
    pub is_chain: bool,
    /// Direct unconfirmed parent txids (`depends` from `getmempoolentry`), used to
    /// propagate package flags onto already-mirrored parents in real time.
    pub depends: Vec<String>,
}

/// Confirmed UTXO metadata returned by a single `gettxout(..., false)` RPC.
#[derive(Debug, Clone)]
pub struct TxOutPrevoutMeta {
    pub spk_hex: String,
    pub spk_type: String,
    pub value_sats: u64,
    pub confirmations: u64,
    pub coinbase: bool,
}

/// Typed `scriptPubKey` fields returned by `gettxout(..., false)` batches.
#[derive(Debug, Clone, Deserialize)]
pub(crate) struct GetTxOutScriptPubKey {
    #[serde(rename = "type", default)]
    pub script_type: String,
    #[serde(default)]
    pub address: Option<String>,
    #[serde(default)]
    pub asm: Option<String>,
    #[serde(default)]
    pub hex: Option<String>,
}

/// Typed confirmed UTXO entry returned by `BitcoinRpc::get_tx_outs_batch`.
#[derive(Debug, Clone)]
pub(crate) struct GetTxOutEntry {
    pub value_sats: u64,
    pub script_pub_key: GetTxOutScriptPubKey,
}

/// Block metadata and transaction ID list from `getblock` verbosity=1.
/// Used by ZMQ block handler for fast block processing without full tx data.
#[derive(Debug, Deserialize)]
pub struct BlockTxids {
    pub hash: String,
    pub confirmations: i64,
    pub height: u64,
    #[serde(rename = "time")]
    pub timestamp: u64,
    /// Whole-block size in bytes, including the coinbase.
    pub size: u64,
    /// Whole-block weight in weight units.
    pub weight: u64,
    #[serde(rename = "nTx")]
    pub tx_count: u64,
    /// Complete ordered list, including the coinbase.
    #[serde(rename = "tx")]
    pub txids: Vec<String>,
}

impl BlockTxids {
    pub(crate) fn validate(self, hash: &str) -> Result<Self, StatsError> {
        if self.hash != hash
            || self.confirmations < 1
            || self.tx_count == 0
            || self.size == 0
            || self.weight == 0
            || self.tx_count != self.txids.len() as u64
            || !valid_id_list(&self.txids)
        {
            return Err(StatsError::Rpc(
                "incomplete or non-active getblock response".into(),
            ));
        }
        Ok(self)
    }
}

/// Fully parsed block data from `getblock` verbosity=2.
/// Contains all metrics computed in a single pass over the block's transactions.
///
/// `Default` exists so tests can build a block by naming only the fields under
/// test; every field is a number or a String, so the derived zero value is
/// meaningful rather than a placeholder for something unrepresentable.
///
/// `Serialize` is here for `raw_parity::raw_matches_json`, which compares two
/// `Block`s field by field through `serde_json`. Doing it reflectively rather
/// than by naming 55 fields means a column added later is compared without
/// anyone remembering to add it.
#[derive(Debug, Clone, Default, serde::Serialize)]
pub struct Block {
    pub hash: String,
    pub height: u64,
    pub time: u64,
    pub n_tx: u64,
    pub size: u64,
    pub weight: u64,
    pub difficulty: f64,
    pub op_return_count: u64,
    pub op_return_bytes: u64,
    pub runes_count: u64,
    pub runes_bytes: u64,
    pub omni_count: u64,
    pub omni_bytes: u64,
    pub counterparty_count: u64,
    pub counterparty_bytes: u64,
    pub data_carrier_count: u64,
    pub data_carrier_bytes: u64,
    pub version: u32,
    pub total_fees: u64,
    pub median_fee: u64,
    pub median_fee_rate: f64,
    pub coinbase_locktime: u64,
    pub coinbase_sequence: u64,
    pub miner: String,
    pub segwit_spend_count: u64,
    /// Taproot v1 witness outputs created (not spends). Named _spend_ for historical reasons.
    pub taproot_spend_count: u64,
    /// Pay-to-anchor outputs (`OP_1 PUSH2 0x4e73`), the ephemeral anchor
    /// standardised in Core 28 and used by Lightning for CPFP fee bumping.
    /// Core labels these `anchor`.
    ///
    /// **A subset of `unknown_script_count`, not a sibling.** Anchors are
    /// still counted there too, so that the eight-type denominator used
    /// across the chart builders does not shrink by ~7% and inflate every
    /// other share. Promoting them to a ninth classified type is an open
    /// decision; see the parser for the full reasoning.
    pub p2a_count: u64,
    /// Largest single OP_RETURN script in the block, in bytes.
    ///
    /// `op_return_bytes` is a total and so cannot separate "more OP_RETURNs"
    /// from "bigger OP_RETURNs". This separates them, which is what makes the
    /// effect of a datacarrier policy change visible at all.
    ///
    /// **It does not prove v30 was used, and an earlier version of this
    /// comment claimed it did.** 83 bytes was the *standardness* ceiling, not
    /// a consensus one, so oversized OP_RETURNs predate v30: height 244,591
    /// carries a 137-byte `nulldata`. What this measures is a threshold being
    /// crossed, which is a weaker and truer claim.
    ///
    /// Non-coinbase only, like every other counter in this loop.
    pub op_return_max_bytes: u64,
    /// OP_RETURN outputs whose **script** exceeds 83 bytes.
    ///
    /// Script bytes, not payload bytes, and the distinction is not pedantic:
    /// an 80-byte payload pushed with PUSHDATA2 occupies 84 script bytes and
    /// trips this counter. 83 is `OP_RETURN` + a one-byte push + 80 payload,
    /// and `>` rather than `>=` matches Core's `IsStandard`, which compares
    /// the whole script size against the limit with `>`.
    pub op_return_over_80_count: u64,
    /// Non-coinbase transactions by version. v3 is TRUC.
    pub tx_v1_count: u64,
    pub tx_v2_count: u64,
    pub tx_v3_count: u64,
    /// Satoshis created into output types whose public key is exposed by
    /// construction, for the post-quantum section. Creation, not holdings:
    /// current exposed supply needs a UTXO snapshot.
    pub p2pk_value: u64,
    pub p2tr_value: u64,
    pub multisig_value: u64,
    /// Every output the coinbase transaction creates, OP_RETURN included.
    ///
    /// `output_count` is now every output in the block, which is
    /// structurally true but is not what every consumer wants. Batching
    /// measures outputs per *user* transaction, so it needs
    /// `output_count - coinbase_output_count`. Without this column that
    /// subtraction is unrecoverable after a sweep, because nothing else
    /// stored distinguishes the coinbase's share.
    pub coinbase_output_count: u64,
    /// Outputs that can never be spent, by Core's `IsUnspendable`: the
    /// script begins with `OP_RETURN`, or exceeds `MAX_SCRIPT_SIZE`.
    ///
    /// Counted over **every** output, coinbase included, and deliberately
    /// not derived from the `nulldata` label. Those are different sets, and
    /// the difference is real chain data: block 470,000's coinbase carries
    /// `OP_RETURN "RSKBLOCK:"`, which is not push-only, so Core's Solver
    /// calls it `nonstandard` while `IsUnspendable` still excludes it from
    /// the UTXO set. Counting by label gave -4,297 there against Core's
    /// -4,298.
    ///
    /// UTXO growth is `output_count - unspendable_output_count -
    /// input_count`. Keeping this separate from `op_return_count` is what
    /// lets that stay true: `op_return_count` answers a question about user
    /// data and carries policy decisions, while this answers a question
    /// about the UTXO set and carries none.
    pub unspendable_output_count: u64,
    /// Estimated BRC-20 payload, after envelope overhead is subtracted.
    ///
    /// **The same basis as `inscription_bytes`**, and the same expression:
    /// `item_bytes.saturating_sub(overhead)`. This comment said "whole witness
    /// items" until 2026-10-21, having gone stale when the accumulator changed
    /// on 2026-10-11, and a reader who trusted it over the code concluded the
    /// opposite of the truth about which residual is safe.
    ///
    /// So `inscription_bytes - brc20_bytes` is the sound subtraction, and it
    /// is sound **structurally** rather than by luck: the BRC-20 marker test
    /// is nested inside the inscription test, over the same item, accumulating
    /// the same quantity. BRC-20 items are a subset of inscription items by
    /// construction.
    ///
    /// Do not subtract it from `inscription_envelope_bytes`. Both residuals
    /// happen to be non-negative on current data, so measuring one proves
    /// nothing about the other, but that one mixes payload against whole
    /// items and charges 13.9% of envelope overhead to the wrong band.
    ///
    /// A cost-basis BRC-20 figure needs a new `brc20_envelope_bytes` column
    /// and a sweep; it is the one embedded type that cannot reach that basis
    /// from what is stored today.
    ///
    /// Two envelopes inside one item count once, and an item mixing BRC-20
    /// with unrelated data counts in full; a substring test cannot partition
    /// either case.
    pub brc20_bytes: u64,
    // Output script type counts
    pub p2pk_count: u64,
    pub p2pkh_count: u64,
    pub p2sh_count: u64,
    pub p2wpkh_count: u64,
    pub p2wsh_count: u64,
    pub p2tr_count: u64,
    pub multisig_count: u64,
    pub unknown_script_count: u64,
    // Taproot spend type counts (inputs spending P2TR outputs)
    pub taproot_keypath_count: u64,
    pub taproot_scriptpath_count: u64,
    // Transaction-level metrics
    pub input_count: u64,
    pub output_count: u64,
    pub rbf_count: u64,
    // Size breakdown
    pub witness_bytes: u64,
    // Ordinals inscriptions
    pub inscription_count: u64,
    pub inscription_bytes: u64, // payload only (envelope overhead subtracted)
    pub inscription_envelope_bytes: u64, // full witness item bytes including envelope
    pub brc20_count: u64,
    // Total value of non-coinbase outputs (satoshis)
    pub total_output_value: u64,
    // Total value of non-coinbase inputs (satoshis)
    pub total_input_value: u64,
    // Fee rate percentiles (sat/vB)
    pub fee_rate_p10: f64,
    pub fee_rate_p90: f64,
    // Stamps protocol (bare multisig encoding with specific pattern)
    pub stamps_count: u64,
    // Largest transaction in the block (bytes)
    pub largest_tx_size: u64,
    // --- Backfill v10 fields ---
    /// Largest individual transaction fee in satoshis.
    pub max_tx_fee: u64,
    /// Total fees from transactions containing Ordinals inscriptions (sats).
    pub inscription_fees: u64,
    /// Total fees from transactions containing Runes protocol outputs (sats).
    pub runes_fees: u64,
    /// Number of transactions with only legacy (non-witness) inputs.
    pub legacy_tx_count: u64,
    /// Number of transactions with any SegWit v0 input (but no Taproot).
    pub segwit_tx_count: u64,
    /// Number of transactions with any Taproot (v1) input.
    pub taproot_tx_count: u64,
    /// Decoded ASCII text from the coinbase scriptSig.
    pub coinbase_text: String,
    /// Address the coinbase pays its largest output to.
    ///
    /// Empty when the output is not address-shaped, which is normal for the
    /// earliest blocks: they pay bare public keys. Stored rather than mapped
    /// to a pool, because an address identifies a payout destination and only
    /// a curated list turns that into a pool name.
    pub coinbase_payout_address: String,
    /// 25th percentile fee rate in sat/vB.
    pub fee_rate_p25: f64,
    /// 75th percentile fee rate in sat/vB.
    pub fee_rate_p75: f64,
    // --- Sweep 16 fields ---
    /// Exact byte span of BRC-20 inscription envelopes (`OP_FALSE..OP_ENDIF`).
    pub brc20_envelope_bytes: u64,
    /// Total fees (sats) from transactions carrying both inscriptions and Runes.
    pub protocol_overlap_fees: u64,
    /// Count of non-commitment `OP_RETURN` outputs in the coinbase tx.
    pub coinbase_op_return_count: u64,
    /// Total scriptPubKey bytes of non-commitment coinbase `OP_RETURN` outputs.
    pub coinbase_op_return_bytes: u64,
    /// 1 if the coinbase carries a BIP-141 witness commitment (`6a24aa21a9ed`), else 0.
    pub coinbase_has_witness_commitment: u64,
    /// Comma-separated normalized tags extracted from non-commitment coinbase
    /// `OP_RETURN` outputs (max 8 tags, max 16 chars each).
    pub coinbase_op_return_tags: String,
    /// Weight-weighted fee rate percentiles (sat/vB), matching Core `getblockstats`
    /// weight distribution with floating-point precision.
    pub weighted_fee_rate_p10: f64,
    pub weighted_fee_rate_p25: f64,
    pub weighted_median_fee_rate: f64,
    pub weighted_fee_rate_p75: f64,
    pub weighted_fee_rate_p90: f64,
}

/// Immutable polled-block payload handed from `ingest.rs` (`getblock` verbosity 2)
/// to `heartbeat_block_jobs.rs` so stalled ZMQ RPCs can resolve immediately without
/// waiting 45s on `getblock(hash, 1)` or `getblockstats`.
#[derive(Debug)]
pub(crate) struct PolledBlockSeed {
    pub ids: BlockTxids,
    /// Exact sum of per-tx `fee` fields across all non-coinbase txs (`Some` only
    /// when Core populated `fee` on every non-coinbase tx, guaranteeing exact
    /// parity with `getblockstats.totalfee` with zero coinbase-minus-subsidy drift).
    pub exact_fees: Option<u64>,
    pub miner: Option<String>,
}

/// Whether raw `scriptPubKey` bytes are unspendable per Core's `IsUnspendable`.
#[inline]
pub(crate) fn is_unspendable_bytes(spk: &[u8]) -> bool {
    spk.first() == Some(&0x6a) || spk.len() > 10_000
}

/// Extract a normalized merge-mining / commitment tag from a non-commitment
/// coinbase `OP_RETURN` scriptPubKey (capped at 16 printable chars).
pub(crate) fn extract_coinbase_op_return_tag(spk: &[u8]) -> Option<String> {
    if spk.first() != Some(&0x6a) || spk.len() < 2 {
        return None;
    }
    // Skip BIP-141 witness commitment (`6a24aa21a9ed`).
    if spk.len() >= 6 && spk[1] == 0x24 && spk[2..6] == [0xaa, 0x21, 0xa9, 0xed]
    {
        return None;
    }
    let pushes = script_parse::extract_op_return_pushes(spk);
    let payload: &[u8] = pushes
        .as_deref()
        .and_then(|v| v.first().map(Vec::as_slice))
        .filter(|p| !p.is_empty())
        .unwrap_or(&spk[1..]);

    // Recognize canonical merge-mining / sidechain commitment prefixes first so
    // trailing random hash bytes that happen to be printable ASCII don't pollute tags.
    if payload.starts_with(b"RSKBLOCK:") {
        return Some("RSKBLOCK".to_string());
    }
    if payload.starts_with(b"CORE") {
        return Some("CORE".to_string());
    }
    if payload.starts_with(b"EXSAT") {
        return Some("EXSAT".to_string());
    }
    if payload.starts_with(b"Hath") {
        return Some("Hathor".to_string());
    }
    if payload.starts_with(b"sys") && payload.len() >= 35 {
        return Some("Syscoin".to_string());
    }
    if payload.starts_with(b"ELA") && payload.len() >= 35 {
        return Some("Elastos".to_string());
    }
    if payload.starts_with(b"VCASH") {
        return Some("VCash".to_string());
    }
    if payload.starts_with(&[0xfa, 0xbe, 0x6d, 0x6d]) {
        return Some("AuxPoW".to_string());
    }
    if payload.starts_with(b"omni") {
        return Some("Omni".to_string());
    }
    if payload.starts_with(b"X2") {
        return Some("Stacks".to_string());
    }
    if payload.starts_with(b"BBN") || payload.starts_with(b"bbn") {
        return Some("Babylon".to_string());
    }

    // Fallback: leading printable ASCII token (excluding commas, capped at 16 chars).
    let tag: String = payload
        .iter()
        .take_while(|&&b| {
            b.is_ascii_alphanumeric()
                || matches!(b, b'_' | b'-' | b':' | b'.' | b'/')
        })
        .take(16)
        .map(|&b| b as char)
        .collect();
    let trimmed = tag.trim();
    if trimmed.len() >= 3 {
        Some(trimmed.to_string())
    } else {
        None
    }
}

/// Compute Bitcoin Core `getblockstats`-style weight-weighted fee rate
/// percentiles `(p10, p25, p50, p75, p90)` from `(fee_rate_sat_vb, weight)` pairs,
/// preserving floating-point precision so sub-1 sat/vB blocks remain visible.
pub(crate) fn compute_weighted_fee_percentiles(
    entries: &mut [(f64, u64)],
) -> (f64, f64, f64, f64, f64) {
    if entries.is_empty() {
        return (0.0, 0.0, 0.0, 0.0, 0.0);
    }
    entries.sort_unstable_by(|a, b| {
        a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal)
    });
    let total_weight: u64 = entries.iter().map(|&(_, w)| w).sum();
    if total_weight == 0 {
        return (0.0, 0.0, 0.0, 0.0, 0.0);
    }
    let targets = [
        (total_weight * 10) / 100,
        (total_weight * 25) / 100,
        (total_weight * 50) / 100,
        (total_weight * 75) / 100,
        (total_weight * 90) / 100,
    ];
    let mut out = [0.0f64; 5];
    let mut t_idx = 0usize;
    let mut acc: u64 = 0;
    for &(rate, w) in entries.iter() {
        acc += w;
        while t_idx < 5 && acc >= targets[t_idx] {
            out[t_idx] = rate;
            t_idx += 1;
        }
        if t_idx == 5 {
            break;
        }
    }
    (out[0], out[1], out[2], out[3], out[4])
}

/// Classify raw uncompressed `scriptPubKey` bytes into [`ScriptKind`],
/// matching Core's `CScriptCompressor` + [`utxo_snapshot::classify`] taxonomy
/// exactly so `SUM(net_*)` matches `dumptxoutset` to the exact UTXO and satoshi.
///
/// Core only compresses valid secp256k1 compressed (`0x02`/`0x03`) and
/// uncompressed (`0x04`) P2PK keys into special tags `2..=5`. Hybrid keys
/// (`0x06`/`0x07`) and off-curve keys are stored raw in `dumptxoutset` and
/// classified as [`ScriptKind::Other`] by `utxo_snapshot::classify`, so we
/// validate the point with `secp256k1::PublicKey::from_slice` here too.
#[inline]
pub(crate) fn classify_raw_script_kind(spk: &[u8]) -> ScriptKind {
    // P2PKH: OP_DUP OP_HASH160 <20B> OP_EQUALVERIFY OP_CHECKSIG
    if spk.len() == 25
        && spk[0] == 0x76
        && spk[1] == 0xa9
        && spk[2] == 0x14
        && spk[23] == 0x88
        && spk[24] == 0xac
    {
        return ScriptKind::P2PKH;
    }
    // P2SH: OP_HASH160 <20B> OP_EQUAL
    if spk.len() == 23 && spk[0] == 0xa9 && spk[1] == 0x14 && spk[22] == 0x87 {
        return ScriptKind::P2SH;
    }
    // P2PK compressed: <33B 0x02|0x03> OP_CHECKSIG (valid curve point only)
    if spk.len() == 35
        && spk[0] == 0x21
        && (spk[1] == 0x02 || spk[1] == 0x03)
        && spk[34] == 0xac
        && bitcoin::secp256k1::PublicKey::from_slice(&spk[1..34]).is_ok()
    {
        return ScriptKind::P2PK;
    }
    // P2PK uncompressed: <65B 0x04> OP_CHECKSIG (valid curve point only;
    // hybrid 0x06/0x07 and off-curve keys stay ScriptKind::Other like dumptxoutset).
    if spk.len() == 67
        && spk[0] == 0x41
        && spk[1] == 0x04
        && spk[66] == 0xac
        && bitcoin::secp256k1::PublicKey::from_slice(&spk[1..66]).is_ok()
    {
        return ScriptKind::P2PK;
    }
    utxo_snapshot::classify(None, spk)
}

/// Apply a `+1` (created UTXO) or `-1` (spent prevout) delta to `ext.net_*`
/// using the exact `utxo_snapshot::ScriptKind` taxonomy so cumulative sums
/// match `dumptxoutset` to the exact UTXO and satoshi.
#[inline]
pub(crate) fn apply_utxo_delta(
    ext: &mut BlockExtendedStats,
    spk: &[u8],
    sats: u64,
    sign: i64,
) {
    if is_unspendable_bytes(spk) {
        return;
    }
    let dv = (sats as i64) * sign;
    match classify_raw_script_kind(spk) {
        ScriptKind::P2PK => {
            ext.net_p2pk_count += sign;
            ext.net_p2pk_value += dv;
        }
        ScriptKind::P2TR => {
            ext.net_p2tr_count += sign;
            ext.net_p2tr_value += dv;
        }
        ScriptKind::BareMultisig => {
            ext.net_multisig_count += sign;
            ext.net_multisig_value += dv;
        }
        ScriptKind::P2PKH => {
            ext.net_p2pkh_count += sign;
            ext.net_p2pkh_value += dv;
        }
        ScriptKind::P2SH => {
            ext.net_p2sh_count += sign;
            ext.net_p2sh_value += dv;
        }
        ScriptKind::P2WPKH => {
            ext.net_p2wpkh_count += sign;
            ext.net_p2wpkh_value += dv;
        }
        ScriptKind::P2WSH => {
            ext.net_p2wsh_count += sign;
            ext.net_p2wsh_value += dv;
        }
        ScriptKind::P2A => {
            ext.net_p2a_count += sign;
            ext.net_p2a_value += dv;
        }
        ScriptKind::OtherWitness | ScriptKind::Other => {
            ext.net_other_count += sign;
            ext.net_other_value += dv;
        }
    }
}

/// Inspect a standard 2-push P2PKH `scriptSig` (`<sig> <pubkey>`) for an
/// uncompressed 65-byte (`0x04...`) public key and/or non-`SIGHASH_ALL` sighash.
/// Returns `(uncompressed_pubkey, non_all_sighash)`.
#[inline]
pub(crate) fn inspect_p2pkh_scriptsig(script_sig: &[u8]) -> (bool, bool) {
    if script_sig.len() < 40 {
        return (false, false);
    }
    let sig_len = script_sig[0] as usize;
    if !(64..=73).contains(&sig_len) || 1 + sig_len >= script_sig.len() {
        return (false, false);
    }
    let sig = &script_sig[1..1 + sig_len];
    if sig[0] != 0x30 {
        return (false, false);
    }
    let pk_pos = 1 + sig_len;
    let pk_len = script_sig[pk_pos] as usize;
    if (pk_len != 33 && pk_len != 65) || pk_pos + 1 + pk_len != script_sig.len()
    {
        return (false, false);
    }
    let pk = &script_sig[pk_pos + 1..];
    let uncompressed = pk_len == 65 && pk[0] == 0x04;
    let non_all = sig.last().copied().unwrap_or(0x01) != 0x01;
    (uncompressed, non_all)
}

/// Check if an input witness stack contains a non-`SIGHASH_ALL` signature
/// (Taproot 65-byte Schnorr key-path sig or P2WPKH 2-item DER sig).
#[inline]
pub(crate) fn is_non_all_sighash_in_witness(witness: &[&[u8]]) -> bool {
    match witness.len() {
        // Taproot key-path: 64 bytes = SIGHASH_DEFAULT (ALL); 65 bytes = explicit sighash byte.
        1 => {
            let item = witness[0];
            item.len() == 65 && item[64] != 0x00 && item[64] != 0x01
        }
        // P2WPKH: [DER sig (64..=73B), compressed pubkey (33B)].
        2 => {
            let sig = witness[0];
            let pk = witness[1];
            (64..=73).contains(&sig.len())
                && sig[0] == 0x30
                && pk.len() == 33
                && (pk[0] == 0x02 || pk[0] == 0x03)
                && sig[sig.len() - 1] != 0x01
        }
        _ => false,
    }
}

/// Check if a witness stack carries a BIP-341 Taproot annex (`0x50` trailing item
/// on a valid script-path spend with `>= 3` items).
#[inline]
pub(crate) fn has_taproot_annex(witness: &[&[u8]]) -> bool {
    if witness.len() < 3 {
        return false;
    }
    if witness.last().and_then(|w| w.first().copied()) != Some(0x50) {
        return false;
    }
    script_parse::is_valid_taproot_control_block(witness[witness.len() - 2])
}

/// Structural CoinJoin heuristic combining equal-denomination detection with
/// mempool.space's anti-false-positive guards:
/// - `>= 5` inputs and `>= 5` spendable outputs
/// - Balanced I/O ratio (`input_count < 5 * total_output_count && total_output_count < 5 * input_count`),
///   excluding `>= 5:1` consolidations and `<= 1:5` exchange batch payouts
/// - Not token/data-related (`!has_op_return_or_inscription`)
/// - Zero address reuse: no duplicate `scriptPubKey` among spendable outputs
///   (and no input-to-output script reuse when known via `has_input_output_reuse`)
/// - At least 5 spendable outputs sharing an exact value `>= 10_000` sats
///
/// Returns `Some(equal_pool_sats)` (sum of outputs at the largest qualifying
/// equal denomination). Preserves Whirlpool, WabiSabi, and JoinMarket rounds
/// (including remixes whose inputs share a prior CoinJoin txid).
pub(crate) fn detect_coinjoin(
    input_count: usize,
    total_output_count: usize,
    spendable_outputs: &[(u64, [u8; 32])],
    has_op_return_or_inscription: bool,
    has_input_output_reuse: bool,
) -> Option<u64> {
    if has_op_return_or_inscription
        || has_input_output_reuse
        || input_count < 5
        || total_output_count < 5
        || spendable_outputs.len() < 5
        || input_count >= total_output_count.saturating_mul(5)
        || total_output_count >= input_count.saturating_mul(5)
    {
        return None;
    }

    // Zero output address reuse anywhere in the transaction (even on dust).
    let mut spk_hashes: Vec<[u8; 32]> =
        spendable_outputs.iter().map(|&(_, h)| h).collect();
    spk_hashes.sort_unstable();
    if spk_hashes.windows(2).any(|w| w[0] == w[1]) {
        return None;
    }

    // All spendable scripts are unique, so equal-value runs >= 10,000 sats
    // directly measure distinct-script equal denominations.
    let mut vals: Vec<u64> = spendable_outputs
        .iter()
        .map(|&(v, _)| v)
        .filter(|&v| v >= 10_000)
        .collect();
    if vals.len() < 5 {
        return None;
    }
    vals.sort_unstable();
    let mut best_pool = 0u64;
    let mut i = 0;
    while i < vals.len() {
        let v = vals[i];
        let mut j = i + 1;
        while j < vals.len() && vals[j] == v {
            j += 1;
        }
        let run = j - i;
        if run >= 5 {
            let pool = v.saturating_mul(run as u64);
            if pool > best_pool {
                best_pool = pool;
            }
        }
        i = j;
    }
    (best_pool > 0).then_some(best_pool)
}

/// Decode a lowercase/uppercase even-length ASCII hex string into raw bytes.
fn decode_hex_bytes(hex: &str) -> Option<Vec<u8>> {
    let bytes = hex.as_bytes();
    if bytes.is_empty() || !bytes.len().is_multiple_of(2) {
        return None;
    }
    let mut out = Vec::with_capacity(bytes.len() / 2);
    for pair in bytes.chunks_exact(2) {
        let hi = (pair[0] as char).to_digit(16)?;
        let lo = (pair[1] as char).to_digit(16)?;
        out.push(((hi << 4) | lo) as u8);
    }
    Some(out)
}

impl BitcoinRpc {
    /// Create a new RPC client.
    ///
    /// Timeout strategy:
    /// - `timeout(30s)`: per-request total budget. Bitcoin Core can stall up to
    ///   several seconds during block validation; 30s gives comfortable headroom
    ///   without letting a dead upstream hang a handler indefinitely.
    /// - `connect_timeout(10s)`: fail fast when the TCP handshake can't complete
    ///   (e.g. WireGuard tunnel renegotiating, node offline, routing broken).
    /// - `pool_idle_timeout(30s)`: drop keep-alive sockets after 30s idle. Without
    ///   this, if Bitcoin Core's container restarts and its internal IP shifts,
    ///   the NAT on the intermediate router quietly blackholes our pooled
    ///   connections: subsequent reuses hit a dead socket and the per-request
    ///   30s timeout kicks in on EVERY new request. With a 30s pool idle cap,
    ///   worst-case dead-pool lifetime is bounded.
    /// - `tcp_keepalive(30s)`: kernel-level probe interval. If the path
    ///   silently drops (common with NAT table churn), the OS detects a dead
    ///   socket and marks it ERROR, so reqwest's pool stops handing it out.
    pub fn new(url: String, user: String, password: String) -> Self {
        Self::with_timeout(url, user, password, Duration::from_secs(30))
    }

    /// Same client with a caller-chosen request timeout.
    ///
    /// 30s is right for live operation, where a slow response means something
    /// is wrong and failing fast is the correct answer. It is too tight for
    /// bulk work against verbosity 2: a 4 MB block becomes ~26 MB of JSON
    /// that the node emits at about 1.1 MB/s, which exceeds 30s on its own.
    /// Measured 2026-10-09; the same blocks come back in under 1.4s at
    /// verbosity 0.
    pub fn with_timeout(
        url: String,
        user: String,
        password: String,
        timeout: Duration,
    ) -> Self {
        Self {
            client: Client::builder()
                .timeout(timeout)
                .connect_timeout(std::time::Duration::from_secs(5))
                .pool_idle_timeout(std::time::Duration::from_secs(8))
                .tcp_keepalive(std::time::Duration::from_secs(10))
                // Bind the local socket to IPv4, which confines every
                // connection to IPv4.
                //
                // hyper does not implement happy eyeballs: it tries resolved
                // addresses in order and does not race or fall back, so a
                // blackholed AAAA route stalls the whole request until the
                // timeout. curl falls back and succeeds, which is what made
                // this look like a server-side problem for four wrong
                // hypotheses on 2026-09-08. Both external APIs are dual-stack
                // and the Bitcoin node is reached over IPv4 on the LAN, so
                // nothing here needs IPv6.
                //
                // The trigger on that box was ProtonVPN's IPv6 leak
                // protection, but the point is not to depend on the host
                // having a working IPv6 route for an outbound call that does
                // not need one.
                .local_address(std::net::IpAddr::V4(
                    std::net::Ipv4Addr::UNSPECIFIED,
                ))
                .build()
                .expect("Failed to build HTTP client"),
            long_client: Client::builder()
                .timeout(std::time::Duration::from_secs(300))
                .connect_timeout(std::time::Duration::from_secs(10))
                .pool_idle_timeout(std::time::Duration::from_secs(30))
                .tcp_keepalive(std::time::Duration::from_secs(15))
                .local_address(std::net::IpAddr::V4(
                    std::net::Ipv4Addr::UNSPECIFIED,
                ))
                .build()
                .expect("Failed to build long-timeout HTTP client"),
            request_timeout: timeout,
            url,
            user,
            password,
            telemetry: Arc::new(RpcTelemetry::default()),
            mempool_info_cache: Arc::new(CachedSlot::new()),
            blockchain_info_cache: Arc::new(CachedSlot::new()),
            network_hashps_cache: Arc::new(CachedSlot::new()),
            price_slot: Arc::new(CachedSlot::new()),
            smart_fee_caches: Arc::new(Mutex::new(HashMap::new())),
            block_hash_cache: Arc::new(LruSlot::new(BLOCK_HASH_CACHE_CAPACITY)),
            block_data_cache: Arc::new(LruSlot::new(BLOCK_DATA_CACHE_CAPACITY)),
        }
    }

    /// Invalidate caches whose values change with every new block.
    ///
    /// Called from the ZMQ `hashblock` handler with the new block's height.
    /// Invalidates:
    /// - `blockchain_info_cache` so the next `/api/stats/live` poll picks up
    ///   the fresh tip height / difficulty / best block hash. Without this,
    ///   the 30s backstop TTL would hold stale tip data for up to 30s.
    /// - `block_hash_cache` entries within the reorg-detection window
    ///   `[height - REORG_DETECTION_DEPTH ..= height]`. The reorg detector
    ///   compares DB's stored hashes against canonical via `get_block_hash`.
    ///   If a reorged height's cached entry is stale, the comparison silently
    ///   returns "no reorg": a correctness bug. Invalidating here forces
    ///   the next sweep to fetch fresh canonical data.
    ///
    /// Not invalidated (and why):
    /// - `smart_fee`: smoothed across many blocks, one-block staleness invisible.
    /// - `network_hashps`: long moving average, same reasoning.
    /// - `block_data_cache`: keyed by hash, not height. Historical block data
    ///   for hashes that still exist is still valid. Reorged hashes are
    ///   explicitly invalidated via `invalidate_block_caches` when the reorg
    ///   detector catches them in `ingest::verify_recent_blocks`.
    ///
    /// Also invalidates `mempool_info_cache` so the Heartbeat HUD and
    /// Temperature tile reflect the post-block mempool drop immediately once
    /// the next poll lands instead of lagging up to `MEMPOOL_INFO_TTL` (13s).
    pub fn invalidate_tip_caches(&self, new_tip_height: u64) {
        self.blockchain_info_cache.invalidate();
        self.mempool_info_cache.invalidate();
        let low = new_tip_height.saturating_sub(REORG_DETECTION_DEPTH);
        for h in low..=new_tip_height {
            self.block_hash_cache.remove(&h);
        }
    }

    /// Proactively warm already-populated `getblockchaininfo` and
    /// `getmempoolinfo` slots after [`Self::invalidate_tip_caches`] so the
    /// immediate post-block `/api/stats/live` poll receives fresh post-block
    /// counts instead of an SWR-stale pre-block reading. Skips cold slots so
    /// tests and idle nodes issue zero extra RPCs.
    pub fn warm_tip_caches_async(&self) {
        let warm_chain =
            self.blockchain_info_cache.stats().age_seconds.is_some();
        let warm_mempool =
            self.mempool_info_cache.stats().age_seconds.is_some();
        if !warm_chain && !warm_mempool {
            return;
        }
        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let rpc = self.clone();
        handle.spawn(async move {
            if warm_chain {
                let _ = rpc.get_blockchain_info().await;
            }
            if warm_mempool {
                let _ = rpc.get_mempool_info().await;
            }
        });
    }

    /// Drop cached entries for a block that's been reorged away. Called from
    /// `ingest::verify_recent_blocks` after it detects a stored hash no longer
    /// matches the canonical chain. Without this, subsequent lookups at the
    /// affected height / old hash would return the stale pre-reorg data from
    /// the block-hash and block-data LRUs.
    pub fn invalidate_block_caches(&self, height: u64, hash: &str) {
        self.block_hash_cache.remove(&height);
        self.block_data_cache.remove(&hash.to_string());
    }

    /// Snapshot of block-cache LRU counters for `/api/stats/cache-stats`.
    /// Reports hits, misses, current size, and capacity per LRU.
    pub fn block_cache_stats(&self) -> Vec<(&'static str, LruStats)> {
        vec![
            ("getblockhash", self.block_hash_cache.stats()),
            ("getblock", self.block_data_cache.stats()),
        ]
    }

    /// Age in seconds of the cached `getmempoolinfo` reading, if populated.
    pub fn mempool_cache_age_secs(&self) -> Option<u64> {
        self.mempool_info_cache.stats().age_seconds
    }

    /// Snapshot of cumulative JSON-RPC requests, errors, and total latency (ms).
    pub fn telemetry_snapshot(&self) -> RpcTelemetrySnapshot {
        use std::sync::atomic::Ordering::Relaxed;
        RpcTelemetrySnapshot {
            requests_total: self.telemetry.requests.load(Relaxed),
            errors_total: self.telemetry.errors.load(Relaxed),
            duration_ms_total: self.telemetry.duration_ms_total.load(Relaxed),
        }
    }

    /// Snapshot of per-slot cache counters for `/api/stats/cache-stats`.
    /// Returns `(method, stats)` tuples. Methods not listed aren't cached.
    pub fn cache_stats(&self) -> Vec<(String, SlotStats)> {
        let mut stats = vec![
            (
                "getmempoolinfo".to_string(),
                self.mempool_info_cache.stats(),
            ),
            (
                "getblockchaininfo".to_string(),
                self.blockchain_info_cache.stats(),
            ),
            (
                "getnetworkhashps".to_string(),
                self.network_hashps_cache.stats(),
            ),
        ];
        // Each per-target smart-fee slot appears with its target in the key
        // (e.g. "estimatesmartfee:1") so the endpoint surfaces each one.
        let map = self
            .smart_fee_caches
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        for (target, slot) in map.iter() {
            stats.push((format!("estimatesmartfee:{target}"), slot.stats()));
        }
        stats
    }

    fn smart_fee_slot(&self, target: u64) -> Arc<CachedSlot<f64>> {
        let mut map = self
            .smart_fee_caches
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        map.entry(target)
            .or_insert_with(|| Arc::new(CachedSlot::new()))
            .clone()
    }

    /// Per-attempt timeout cap for lightweight interactive read RPCs
    /// (`getblockcount`, `getblockchaininfo`, `getmempoolinfo`,
    /// `estimatesmartfee`, `getrawtransaction`, etc.). Bounds dead-socket
    /// hangs to 10s so a single fresh-socket retry recovers quickly instead of
    /// stalling the caller for a full 30s.
    const LIGHTWEIGHT_RPC_TIMEOUT: Duration = Duration::from_secs(10);

    /// Extended request timeout for `getrawmempool true`, which returns tens
    /// of MB of uncompressed JSON (~70-90 MB at 130k-150k+ txs) and can exceed
    /// the default 30s client timeout over WireGuard or remote SSH tunnels.
    const VERBOSE_MEMPOOL_RPC_TIMEOUT: Duration = Duration::from_secs(120);

    /// Extended request timeout for `getblock` verbosity 2 and 3, which return
    /// ~15-50 MB of uncompressed JSON for modern 4 MWU blocks and routinely
    /// exceed the default 30s client timeout over WireGuard / SSH tunnels or
    /// concurrent catch-up load.
    const VERBOSE_BLOCK_RPC_TIMEOUT: Duration = Duration::from_secs(120);

    /// Offload JSON deserialization above 256 KiB (`getblock` v2/v3,
    /// `getrawmempool`) onto Tokio's blocking pool so multi-megabyte parses
    /// never starve Axum request workers on the 2-vCPU droplet.
    const OFFLOAD_JSON_THRESHOLD_BYTES: usize = 256 * 1024;

    fn is_lightweight_rpc(method: &str) -> bool {
        !matches!(
            method,
            "getblock" | "getrawmempool" | "gettxoutsetinfo" | "scantxoutset"
        )
    }

    async fn parse_json_bytes<T, B>(bytes: B) -> Result<T, StatsError>
    where
        T: serde::de::DeserializeOwned + Send + 'static,
        B: AsRef<[u8]> + Send + 'static,
    {
        if bytes.as_ref().len() > Self::OFFLOAD_JSON_THRESHOLD_BYTES {
            tokio::task::spawn_blocking(move || {
                serde_json::from_slice::<T>(bytes.as_ref())
            })
            .await
            .map_err(|e| {
                StatsError::Rpc(format!("RPC JSON parse task failed: {e}"))
            })?
            .map_err(|e| StatsError::Rpc(format!("invalid RPC JSON: {e}")))
        } else {
            serde_json::from_slice::<T>(bytes.as_ref())
                .map_err(|e| StatsError::Rpc(format!("invalid RPC JSON: {e}")))
        }
    }

    /// Execute one read-only JSON-RPC HTTP POST, returning the raw response
    /// bytes. Retries once on a fresh TCP connection (`Connection: close`)
    /// ONLY for fast transport errors (`elapsed < 2s`, never after a full
    /// timeout, so stalled Start9 RPC queues are never double-submitted).
    ///
    /// On non-2xx HTTP statuses (Bitcoin Core returns HTTP 500 with a JSON-RPC
    /// error body such as `{"error":{"code":-5,...}}`), reads up to 64 KiB of
    /// the error body so callers see the exact JSON-RPC error code instead of
    /// a generic status failure.
    async fn send_rpc_bytes_with_limit(
        &self,
        method: &str,
        body: &Value,
        limit: Option<(usize, bool)>,
    ) -> Result<Vec<u8>, StatsError> {
        self.send_rpc_bytes_with_options(method, body, limit, None)
            .await
    }

    async fn send_rpc_bytes_with_options(
        &self,
        method: &str,
        body: &Value,
        limit: Option<(usize, bool)>,
        timeout_override: Option<Duration>,
    ) -> Result<Vec<u8>, StatsError> {
        use std::sync::atomic::Ordering::Relaxed;
        let started = std::time::Instant::now();
        let res = self
            .send_rpc_bytes_with_limit_inner(
                method,
                body,
                limit,
                timeout_override,
            )
            .await;
        let elapsed_ms =
            u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
        self.telemetry.requests.fetch_add(1, Relaxed);
        self.telemetry
            .duration_ms_total
            .fetch_add(elapsed_ms, Relaxed);
        if res.is_err() {
            self.telemetry.errors.fetch_add(1, Relaxed);
        }
        res
    }

    async fn send_rpc_bytes_with_limit_inner(
        &self,
        method: &str,
        body: &Value,
        limit: Option<(usize, bool)>,
        timeout_override: Option<Duration>,
    ) -> Result<Vec<u8>, StatsError> {
        const MAX_ERROR_BODY_BYTES: usize = 64 * 1024;
        const FAST_RETRY_MAX_ELAPSED: Duration = Duration::from_secs(2);

        let lightweight = Self::is_lightweight_rpc(method);
        let (http_client, attempt_timeout) = if let Some(dur) = timeout_override
        {
            (&self.long_client, dur)
        } else if lightweight {
            (
                &self.client,
                self.request_timeout.min(Self::LIGHTWEIGHT_RPC_TIMEOUT),
            )
        } else {
            (&self.client, self.request_timeout)
        };

        let mut fresh_connection = false;
        for attempt in 0..2u8 {
            let started = std::time::Instant::now();
            let mut req = http_client
                .post(&self.url)
                .basic_auth(&self.user, Some(&self.password))
                .timeout(attempt_timeout)
                .json(body);
            if fresh_connection {
                req = req.header(reqwest::header::CONNECTION, "close");
            }
            match req.send().await {
                Ok(mut resp) => {
                    let status = resp.status();
                    if !status.is_success() {
                        let mut err_buf = Vec::new();
                        while let Ok(Some(chunk)) = resp.chunk().await {
                            let rem = MAX_ERROR_BODY_BYTES
                                .saturating_sub(err_buf.len());
                            if rem == 0 {
                                break;
                            }
                            let take = chunk.len().min(rem);
                            err_buf.extend_from_slice(&chunk[..take]);
                            if err_buf.len() >= MAX_ERROR_BODY_BYTES {
                                break;
                            }
                        }
                        if let Ok(val) =
                            serde_json::from_slice::<Value>(&err_buf)
                        {
                            if let Some(error) = val.get("error") {
                                if !error.is_null() {
                                    return Err(StatsError::Rpc(format!(
                                        "RPC error: {error}"
                                    )));
                                }
                            }
                        }
                        return Err(StatsError::Rpc(format!(
                            "RPC returned status {status}"
                        )));
                    }

                    if let Some((max_bytes, is_checkpoint)) = limit {
                        let initial_cap = match resp.content_length() {
                            Some(len) if len > max_bytes as u64 => {
                                return Err(if is_checkpoint {
                                    StatsError::CheckpointCapacity
                                } else {
                                    StatsError::Rpc(format!(
                                        "{method} response exceeded {max_bytes} byte limit"
                                    ))
                                });
                            }
                            Some(len) => len as usize,
                            None => 0,
                        };
                        let mut bytes = Vec::with_capacity(initial_cap);
                        let read_err = loop {
                            match resp.chunk().await {
                                Ok(Some(chunk)) => {
                                    if chunk.len()
                                        > max_bytes.saturating_sub(bytes.len())
                                    {
                                        return Err(if is_checkpoint {
                                            StatsError::CheckpointCapacity
                                        } else {
                                            StatsError::Rpc(format!(
                                                "{method} response exceeded {max_bytes} byte limit"
                                            ))
                                        });
                                    }
                                    bytes.extend_from_slice(&chunk);
                                }
                                Ok(None) => return Ok(bytes),
                                Err(e) => break e,
                            }
                        };
                        if attempt == 0
                            && !read_err.is_timeout()
                            && started.elapsed() < FAST_RETRY_MAX_ELAPSED
                        {
                            tracing::debug!(
                                method,
                                elapsed_ms = started.elapsed().as_millis(),
                                "RPC chunk read failed ({read_err}); retrying on fresh connection"
                            );
                            fresh_connection = true;
                            continue;
                        }
                        return Err(StatsError::Http(read_err));
                    } else {
                        match resp.bytes().await {
                            Ok(bytes) => return Ok(bytes.to_vec()),
                            Err(e)
                                if attempt == 0
                                    && !e.is_timeout()
                                    && started.elapsed()
                                        < FAST_RETRY_MAX_ELAPSED =>
                            {
                                tracing::debug!(
                                    method,
                                    elapsed_ms = started.elapsed().as_millis(),
                                    "RPC body read failed ({e}); retrying on fresh connection"
                                );
                                fresh_connection = true;
                            }
                            Err(e) => return Err(StatsError::Http(e)),
                        }
                    }
                }
                Err(e)
                    if attempt == 0
                        && !e.is_timeout()
                        && (e.is_connect()
                            || e.is_request()
                            || e.is_body())
                        && started.elapsed() < FAST_RETRY_MAX_ELAPSED =>
                {
                    tracing::debug!(
                        method,
                        elapsed_ms = started.elapsed().as_millis(),
                        connect = e.is_connect(),
                        "RPC transport error ({e}); retrying on fresh connection"
                    );
                    fresh_connection = true;
                }
                Err(e) => return Err(StatsError::Http(e)),
            }
        }
        unreachable!("loop returns on attempt 1")
    }

    /// Send a JSON-RPC 1.0 request to Bitcoin Core.
    async fn call(
        &self,
        method: &str,
        params: &[Value],
    ) -> Result<Value, StatsError> {
        self.call_with_timeout(method, params, None).await
    }

    async fn call_with_timeout(
        &self,
        method: &str,
        params: &[Value],
        timeout_override: Option<Duration>,
    ) -> Result<Value, StatsError> {
        let body = json!({
            "jsonrpc": "1.0",
            "id": "bitcoin_stats",
            "method": method,
            "params": params,
        });

        let bytes = self
            .send_rpc_bytes_with_options(method, &body, None, timeout_override)
            .await?;
        let mut result: Value = Self::parse_json_bytes(bytes).await?;

        if let Some(error) = result.get("error") {
            if !error.is_null() {
                return Err(StatsError::Rpc(format!("RPC error: {error}")));
            }
        }

        Ok(result["result"].take())
    }

    /// Like [`Self::call`] but deserializes the response body DIRECTLY into `T`
    /// instead of into a generic `serde_json::Value` first. For a large,
    /// known-shape response this avoids materializing a Value node per field:
    /// serde only allocates what `T` declares and silently skips the rest. Used
    /// for `getrawmempool verbose`, which is tens of MB of mostly-discarded
    /// fields: a full Value tree of that is a ~50-90MB transient spike on the
    /// memory-tight droplet. `call` stays for the small / dynamically-shaped
    /// responses where a Value is fine.
    async fn call_typed<T: serde::de::DeserializeOwned + Send + 'static>(
        &self,
        method: &str,
        params: &[Value],
    ) -> Result<T, StatsError> {
        self.call_typed_with_timeout(method, params, None).await
    }

    async fn call_typed_with_timeout<
        T: serde::de::DeserializeOwned + Send + 'static,
    >(
        &self,
        method: &str,
        params: &[Value],
        timeout_override: Option<Duration>,
    ) -> Result<T, StatsError> {
        let body = json!({
            "jsonrpc": "1.0",
            "id": "bitcoin_stats",
            "method": method,
            "params": params,
        });

        let bytes = self
            .send_rpc_bytes_with_options(method, &body, None, timeout_override)
            .await?;
        let parsed: RpcResponse<T> = Self::parse_json_bytes(bytes).await?;
        if let Some(error) = parsed.error {
            if !error.is_null() {
                return Err(StatsError::Rpc(format!("RPC error: {error}")));
            }
        }
        parsed.result.ok_or_else(|| {
            StatsError::Rpc("RPC response missing result".to_string())
        })
    }

    /// Pre-warm all five live dashboard RPC slots once at startup so the first
    /// visitor after a restart never waits on a cold upstream fetch.
    pub async fn warm_live_caches(&self) {
        let _ = tokio::join!(
            self.get_blockchain_info(),
            self.get_mempool_info(),
            self.get_network_hashps(),
            self.estimate_smart_fee(1),
            self.estimate_smart_fee(6),
        );
    }

    /// Call `getblockchaininfo` - returns chain state, tip height, difficulty.
    /// Cached with a 30s TTL + non-blocking stale-while-revalidate; ZMQ
    /// `hashblock` marks the slot stale via [`Self::invalidate_tip_caches`]
    /// without discarding the last reading. Use [`Self::get_blockchain_info_fresh`]
    /// for paths that must bypass the cache (ingest, ZMQ refreshes).
    pub async fn get_blockchain_info(
        &self,
    ) -> Result<(BlockchainInfo, bool), StatsError> {
        let rpc = self.clone();
        self.blockchain_info_cache
            .get_or_fetch_swr(BLOCKCHAIN_INFO_TTL, move || async move {
                rpc.get_blockchain_info_fresh().await
            })
            .await
    }

    /// Force-refresh `getblockchaininfo`, bypassing the cache.
    pub async fn get_blockchain_info_fresh(
        &self,
    ) -> Result<BlockchainInfo, StatsError> {
        let result = self.call("getblockchaininfo", &[]).await?;
        serde_json::from_value(result)
            .map_err(|e| StatsError::Rpc(e.to_string()))
    }

    /// Estimated network hash rate (hashes per second). Cached with a 60s TTL
    /// and non-blocking stale-while-revalidate. Returns `(hashrate, is_stale)`.
    pub async fn get_network_hashps(&self) -> Result<(f64, bool), StatsError> {
        let rpc = self.clone();
        self.network_hashps_cache
            .get_or_fetch_swr(NETWORK_HASHPS_TTL, move || async move {
                rpc.get_network_hashps_fresh().await
            })
            .await
    }

    /// Force-refresh `getnetworkhashps`, bypassing the cache.
    pub async fn get_network_hashps_fresh(&self) -> Result<f64, StatsError> {
        let result = self.call("getnetworkhashps", &[]).await?;
        result.as_f64().ok_or_else(|| {
            StatsError::Rpc("Expected number for hashps".to_string())
        })
    }

    /// Estimate fee rate (sat/vB) to confirm within `target` blocks.
    /// Cached per target with a 10s TTL and non-blocking stale-while-revalidate.
    /// Returns `(rate, is_stale)`.
    pub async fn estimate_smart_fee(
        &self,
        target: u64,
    ) -> Result<(f64, bool), StatsError> {
        let slot = self.smart_fee_slot(target);
        let rpc = self.clone();
        slot.get_or_fetch_swr(SMART_FEE_TTL, move || async move {
            rpc.estimate_smart_fee_fresh(target).await
        })
        .await
    }

    /// Force-refresh `estimatesmartfee`, bypassing the cache.
    pub async fn estimate_smart_fee_fresh(
        &self,
        target: u64,
    ) -> Result<f64, StatsError> {
        let result = self.call("estimatesmartfee", &[json!(target)]).await?;
        // Returns feerate in BTC/kvB, convert to sat/vB: * 1e8 / 1000
        let btc_per_kvb = result["feerate"].as_f64().unwrap_or(0.0);
        Ok(btc_per_kvb * 100_000.0) // BTC/kvB -> sat/vB
    }

    /// Call `getblockhash` - returns the block hash at a given height.
    ///
    /// Cached via [`LruSlot`] since the hash at a given height is immutable
    /// (absent a reorg, which is handled by explicit invalidation, see
    /// [`Self::invalidate_block_caches`]). Capacity is 10k entries, enough
    /// to hold hashes for the last ~70 days of blocks.
    pub async fn get_block_hash(
        &self,
        height: u64,
    ) -> Result<String, StatsError> {
        if let Some(hash) = self.block_hash_cache.get(&height) {
            return Ok(hash);
        }
        let hash = self.get_block_hash_fresh(height).await?;
        self.block_hash_cache.put(height, hash.clone());
        Ok(hash)
    }

    /// Put a known-wrong hash in the cache, to stand in for a pre-reorg
    /// response landing after invalidation. Tests only.
    #[cfg(test)]
    pub fn poison_block_hash_cache_for_test(&self, height: u64, hash: String) {
        self.block_hash_cache.put(height, hash);
    }

    /// Force-refresh `getblockhash`, bypassing the cache.
    pub async fn get_block_hash_fresh(
        &self,
        height: u64,
    ) -> Result<String, StatsError> {
        let result = self.call("getblockhash", &[json!(height)]).await?;
        result.as_str().map(|s| s.to_string()).ok_or_else(|| {
            StatsError::Rpc("Expected string for block hash".to_string())
        })
    }

    /// Walk the ancestry of one specific polled tip, not a series of heights
    /// which might resolve against different branches during a reorganization.
    pub(crate) async fn poll_parent(
        &self,
        hash: &str,
        height: u64,
    ) -> Result<String, StatsError> {
        #[derive(Deserialize)]
        struct Header {
            hash: String,
            height: u64,
            previousblockhash: String,
        }
        let h: Header =
            self.call_typed("getblockheader", &[json!(hash)]).await?;
        if h.hash != hash || h.height != height {
            return Err(StatsError::Rpc(
                "polled header identity mismatch".into(),
            ));
        }
        Ok(h.previousblockhash)
    }

    /// Fetch a block by hash, preferring the LRU cache for previously-seen
    /// blocks. Confirmed blocks are immutable, so a cache hit saves a full
    /// verbosity=2 RPC call and the subsequent single-pass parser. Call
    /// [`Self::get_block_fresh`] to bypass the cache, or
    /// [`Self::invalidate_block_caches`] on reorg to drop affected entries.
    /// The forks this node currently tracks, including the active tip.
    ///
    /// Deliberately uncached: the set changes as the node accepts and forgets
    /// forks, and a stale answer here is a stale block we fail to record.
    ///
    /// Three non-active statuses, and they are not interchangeable. Measured
    /// 2026-10-18: `valid-fork` and `valid-headers` both answer `getblock`,
    /// while `headers-only` returns "Block not available (not fully
    /// downloaded)". Treating `valid-headers` as dataless would silently drop
    /// the majority of recoverable orphans.
    pub async fn get_chain_tips(
        &self,
    ) -> Result<Vec<serde_json::Value>, StatsError> {
        let v = self.call("getchaintips", &[]).await?;
        Ok(v.as_array().cloned().unwrap_or_default())
    }

    pub async fn get_block(&self, hash: &str) -> Result<Block, StatsError> {
        if let Some(block) = self.block_data_cache.get(&hash.to_string()) {
            return Ok(block);
        }
        let block = self.get_block_fresh(hash).await?;
        self.block_data_cache.put(block.hash.clone(), block.clone());
        Ok(block)
    }

    /// Force-refresh a block, bypassing the cache. The core data extraction
    /// function: parses the full verbosity=2 JSON response to compute fees,
    /// median stats, OP_RETURN classification, and miner ID in a single pass.
    pub async fn get_block_fresh(
        &self,
        hash: &str,
    ) -> Result<Block, StatsError> {
        let timeout = self.request_timeout.max(Self::VERBOSE_BLOCK_RPC_TIMEOUT);
        let result = self
            .call_with_timeout(
                "getblock",
                &[json!(hash), json!(2)],
                Some(timeout),
            )
            .await?;
        Ok(Self::parse_block_value(&result))
    }

    /// Fetch a block as raw consensus bytes and derive the same `Block`.
    ///
    /// `getblock` verbosity 2 makes the node decode every transaction into
    /// JSON, expanding a 1.6 MB block to about 10 MB. Measured 2026-10-09
    /// against the Start9 over LAN, that caps a full-chain sweep at ~3 MB/s,
    /// or roughly 16 days. Verbosity 0 ships the block as hex and does almost
    /// no work on the node: 35 MB/s, and it scales with concurrency where
    /// verbosity 2 does not. Details in `notes/raw-block-sweep-scope.md`.
    ///
    /// **`fee` is the one thing lost.** Core computes per-transaction fees
    /// from its undo data, which is not in the block, so every fee-derived
    /// field here reads zero. Callers must not write those columns from this
    /// path; `getblockstats` is the cheap source for the block-level ones.
    pub async fn get_block_raw(
        &self,
        hash: &str,
        height: u64,
    ) -> Result<Block, StatsError> {
        use bitcoin::consensus::encode::deserialize;
        use bitcoin::hex::FromHex;

        let result = self.call("getblock", &[json!(hash), json!(0)]).await?;
        let hex = result.as_str().ok_or_else(|| {
            StatsError::Rpc(
                "getblock verbosity 0 did not return a string".into(),
            )
        })?;
        let bytes = Vec::<u8>::from_hex(hex)
            .map_err(|e| StatsError::Rpc(format!("block hex: {e}")))?;
        let block: bitcoin::Block = deserialize(&bytes)
            .map_err(|e| StatsError::Rpc(format!("block decode: {e}")))?;
        Ok(Self::parse_block_value(&synthesize_block_value(
            &block, height,
        )))
    }

    /// Everything a verbosity-2 `getblock` response means, with no I/O.
    ///
    /// Split out of `get_block_fresh` so a second fetch path can reuse it
    /// verbatim. This is 450 lines of classification that took a long time to
    /// get right, and the one thing a raw-block parser must not do is grow a
    /// second copy of it: the OP_RETURN two-rule defect is what happens when
    /// two code paths disagree about what a column means.
    ///
    /// Total and infallible by construction. Every field reads through
    /// `unwrap_or`, so a malformed response yields zeros rather than an
    /// error, which is why callers get a `Block` and not a `Result`.
    pub(crate) fn parse_block_value(result: &Value) -> Block {
        Self::parse_block_and_extended(result).0
    }

    /// Parse a `getblock` verbosity 2 or 3 JSON response into both the lean
    /// `Block` row and the 1:1 `BlockExtendedStats` satellite row.
    ///
    /// When verbosity 3 (`vin.prevout`) is present, `ext` also populates
    /// same-transaction address reuse, P2A spends, and real-time UTXO stock
    /// spend deltas.
    pub fn parse_block_and_extended(
        result: &Value,
    ) -> (Block, BlockExtendedStats) {
        // Hoisted: the coinbase section below is the first to touch it.
        let mut largest_tx_size = 0u64;
        // Hoisted above the coinbase section, which is now the first
        // place these are touched: coinbase outputs are classified by
        // script type like any other.
        let mut p2pk_count = 0u64;
        let mut p2pkh_count = 0u64;
        let mut p2sh_count = 0u64;
        let mut p2wpkh_count = 0u64;
        let mut p2wsh_count = 0u64;
        let mut p2tr_count = 0u64;
        let mut multisig_count = 0u64;
        let mut unknown_script_count = 0u64;
        let mut p2a_count = 0u64;
        let mut output_count = 0u64;
        let mut coinbase_output_count = 0u64;
        let mut unspendable_output_count = 0u64;
        let mut taproot_spend_count = 0u64;
        let mut p2pk_value = 0u64;
        let mut p2tr_value = 0u64;
        let mut multisig_value = 0u64;
        let hash = result["hash"].as_str().unwrap_or_default().to_string();
        let height = result["height"].as_u64().unwrap_or(0);
        let time = result["time"].as_u64().unwrap_or(0);
        let n_tx = result["nTx"].as_u64().unwrap_or(0);
        let size = result["size"].as_u64().unwrap_or(0);
        let weight = result["weight"].as_u64().unwrap_or(0);
        let difficulty = result["difficulty"].as_f64().unwrap_or(0.0);
        let version = result["version"].as_u64().unwrap_or(0) as u32;

        let mut ext = BlockExtendedStats {
            height,
            ..Default::default()
        };

        // === Coinbase extraction: fees, miner ID, locktime, text, OP_RETURNs ===
        let mut total_fees = 0u64;
        let mut coinbase_value = 0u64;
        let mut coinbase_text = String::new();
        let mut coinbase_payout_address = String::new();
        let mut coinbase_locktime = 0u64;
        let mut coinbase_sequence = 0xFFFF_FFFFu64;
        let mut miner = String::from("Unknown");
        let mut coinbase_op_return_count = 0u64;
        let mut coinbase_op_return_bytes = 0u64;
        let mut coinbase_has_witness_commitment = 0u64;
        let mut cb_tags: Vec<String> = Vec::new();
        let subsidy = classifier::block_subsidy(height);

        if let Some(txs) = result["tx"].as_array() {
            if let Some(coinbase_tx) = txs.first() {
                // BIP-54 signaling: coinbase nLockTime == height - 1 AND nSequence != 0xffffffff
                coinbase_locktime =
                    coinbase_tx["locktime"].as_u64().unwrap_or(0);
                if let Some(vin) = coinbase_tx["vin"].as_array() {
                    if let Some(first_vin) = vin.first() {
                        coinbase_sequence = first_vin["sequence"]
                            .as_u64()
                            .unwrap_or(0xFFFF_FFFF);
                    }
                }

                let mut best_payout_sats = 0u64;
                let mut coinbase_payout_addrs: Vec<&str> = Vec::new();
                if let Some(vouts) = coinbase_tx["vout"].as_array() {
                    for (vout_idx, vout) in vouts.iter().enumerate() {
                        let sats = vout["value"]
                            .as_f64()
                            .map(|v| (v * 100_000_000.0).round() as u64)
                            .unwrap_or(0);
                        coinbase_value += sats;

                        if let Some(addr) =
                            vout["scriptPubKey"]["address"].as_str()
                        {
                            coinbase_payout_addrs.push(addr);
                            if sats > best_payout_sats {
                                best_payout_sats = sats;
                                coinbase_payout_address = addr.to_string();
                            }
                        }
                        coinbase_output_count += 1;
                        let spk_hex =
                            vout["scriptPubKey"]["hex"].as_str().unwrap_or("");
                        let raw_spk = script_parse::decode_hex(spk_hex)
                            .unwrap_or_default();
                        if is_unspendable_bytes(&raw_spk) {
                            unspendable_output_count += 1;
                        }
                        // Real-time UTXO stock delta (skip Genesis and BIP-30 duplicate coinbase vout[0]).
                        let skip_utxo = height == 0
                            || ((height == 91_842 || height == 91_880)
                                && vout_idx == 0);
                        if !skip_utxo {
                            apply_utxo_delta(&mut ext, &raw_spk, sats, 1);
                        }
                        // Uncompressed 65-byte P2PK coinbase output.
                        if raw_spk.len() == 67
                            && raw_spk[0] == 0x41
                            && raw_spk[1] == 0x04
                            && raw_spk[66] == 0xac
                        {
                            ext.uncompressed_pubkey_count += 1;
                        }
                        // Coinbase OP_RETURN tracking (raw 0x6a opcode so non-push-only
                        // commitments like block 470,000's RSKBLOCK are also captured).
                        if raw_spk.first() == Some(&0x6a) {
                            if raw_spk.len() >= 6
                                && raw_spk[1] == 0x24
                                && raw_spk[2..6] == [0xaa, 0x21, 0xa9, 0xed]
                            {
                                coinbase_has_witness_commitment = 1;
                            } else {
                                coinbase_op_return_count += 1;
                                coinbase_op_return_bytes +=
                                    raw_spk.len() as u64;
                                if cb_tags.len() < 8 {
                                    if let Some(tag) =
                                        extract_coinbase_op_return_tag(&raw_spk)
                                    {
                                        if !cb_tags.contains(&tag) {
                                            cb_tags.push(tag);
                                        }
                                    }
                                }
                            }
                        }

                        match vout["scriptPubKey"]["type"].as_str() {
                            Some("pubkey") => {
                                p2pk_count += 1;
                                p2pk_value += sats;
                                output_count += 1;
                            }
                            Some("pubkeyhash") => {
                                p2pkh_count += 1;
                                ext.p2pkh_value += sats;
                                output_count += 1;
                            }
                            Some("scripthash") => {
                                p2sh_count += 1;
                                ext.p2sh_value += sats;
                                output_count += 1;
                            }
                            Some("witness_v0_keyhash") => {
                                p2wpkh_count += 1;
                                ext.p2wpkh_value += sats;
                                output_count += 1;
                            }
                            Some("witness_v0_scripthash") => {
                                p2wsh_count += 1;
                                ext.p2wsh_value += sats;
                                output_count += 1;
                            }
                            Some("witness_v1_taproot") => {
                                p2tr_count += 1;
                                p2tr_value += sats;
                                taproot_spend_count += 1;
                                output_count += 1;
                            }
                            Some("multisig") => {
                                multisig_count += 1;
                                multisig_value += sats;
                                output_count += 1;
                            }
                            Some("anchor") => {
                                p2a_count += 1;
                                unknown_script_count += 1;
                                output_count += 1;
                            }
                            Some("nulldata") => output_count += 1,
                            _ => {
                                unknown_script_count += 1;
                                output_count += 1;
                            }
                        }
                    }
                }
                if let Some(sz) = coinbase_tx["size"].as_u64() {
                    if sz > largest_tx_size {
                        largest_tx_size = sz;
                    }
                }

                total_fees = coinbase_value.saturating_sub(subsidy);

                // Miner ID: coinbase scriptSig tags (longest-match) + payout address fallback.
                if let Some(vin) = coinbase_tx["vin"].as_array() {
                    if let Some(first_vin) = vin.first() {
                        if let Some(coinbase_hex) =
                            first_vin["coinbase"].as_str()
                        {
                            miner = classifier::identify_miner_with_addresses(
                                coinbase_hex,
                                &coinbase_payout_addrs,
                            );
                            let cb_bytes =
                                script_parse::decode_hex(coinbase_hex)
                                    .unwrap_or_default();
                            coinbase_text = cb_bytes
                                .iter()
                                .filter(|&&b| (0x20..=0x7e).contains(&b))
                                .map(|&b| b as char)
                                .collect::<String>()
                                .trim()
                                .chars()
                                .take(200)
                                .collect();
                        }
                    }
                }

                // Fallback: check coinbase OP_RETURN outputs for miner tag
                if miner == "Unknown" {
                    if let Some(vouts) = coinbase_tx["vout"].as_array() {
                        for vout in vouts {
                            if vout["scriptPubKey"]["type"].as_str()
                                == Some("nulldata")
                            {
                                if let Some(hex) =
                                    vout["scriptPubKey"]["hex"].as_str()
                                {
                                    let found = classifier::identify_miner(hex);
                                    if found != "Unknown" {
                                        miner = found;
                                        break;
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
        let coinbase_op_return_tags = cb_tags.join(",");

        // === Single pass over non-coinbase txs ===
        let mut inscription_count = 0u64;
        let mut inscription_bytes = 0u64;
        let mut inscription_envelope_bytes = 0u64;
        let mut brc20_count = 0u64;
        let mut brc20_envelope_bytes = 0u64;
        let mut protocol_overlap_fees = 0u64;

        let cap = n_tx.saturating_sub(1) as usize;
        let mut tx_fees: Vec<u64> = Vec::with_capacity(cap);
        let mut tx_fee_rates: Vec<f64> = Vec::with_capacity(cap);
        let mut tx_weighted_fee_rates: Vec<(f64, u64)> =
            Vec::with_capacity(cap);
        let mut exact_fee_sum = 0u64;
        let mut exact_fee_count = 0u64;
        let mut op_return_count = 0u64;
        let mut op_return_bytes = 0u64;
        let mut runes_count = 0u64;
        let mut runes_bytes = 0u64;
        let mut omni_count = 0u64;
        let mut omni_bytes = 0u64;
        let mut counterparty_count = 0u64;
        let mut counterparty_bytes = 0u64;
        let mut data_carrier_count = 0u64;
        let mut data_carrier_bytes = 0u64;
        let mut segwit_spend_count = 0u64;
        let mut op_return_max_bytes = 0u64;
        let mut op_return_over_80_count = 0u64;
        let mut tx_v1_count = 0u64;
        let mut tx_v2_count = 0u64;
        let mut tx_v3_count = 0u64;
        let mut brc20_bytes = 0u64;
        let mut input_count = 0u64;
        let mut rbf_count = 0u64;
        let mut witness_bytes = 0u64;
        let mut taproot_keypath_count = 0u64;
        let mut taproot_scriptpath_count = 0u64;
        let mut total_output_value = 0u64;
        let mut stamps_count = 0u64;
        let mut max_tx_fee = 0u64;
        let mut inscription_fees = 0u64;
        let mut runes_fees = 0u64;
        let mut legacy_tx_count = 0u64;
        let mut segwit_tx_count = 0u64;
        let mut taproot_tx_count = 0u64;

        if let Some(txs) = result["tx"].as_array() {
            for tx in txs.iter().skip(1) {
                let tx_version = tx["version"].as_u64().unwrap_or(0);
                match tx_version {
                    1 => tx_v1_count += 1,
                    2 => tx_v2_count += 1,
                    3 => tx_v3_count += 1,
                    _ => {}
                }
                let locktime = tx["locktime"].as_u64().unwrap_or(0);
                if locktime > 0 && locktime < 500_000_000 {
                    ext.timelock_height_count += 1;
                } else if locktime >= 500_000_000 {
                    ext.timelock_time_count += 1;
                }

                // --- Fees ---
                let mut this_fee_sats = 0u64;
                if let Some(fee_btc) = tx["fee"].as_f64() {
                    this_fee_sats = (fee_btc * 100_000_000.0).round() as u64;
                    tx_fees.push(this_fee_sats);
                    exact_fee_sum = exact_fee_sum.saturating_add(this_fee_sats);
                    exact_fee_count += 1;
                    if this_fee_sats == 0 {
                        ext.zero_fee_tx_count += 1;
                    }
                    if this_fee_sats > max_tx_fee {
                        max_tx_fee = this_fee_sats;
                    }
                    let tx_vsize = tx["vsize"].as_u64().unwrap_or(0);
                    let tx_weight =
                        tx["weight"].as_u64().unwrap_or(tx_vsize * 4);
                    if tx_vsize > 0 {
                        let rate = this_fee_sats as f64 / tx_vsize as f64;
                        tx_fee_rates.push(rate);
                        if tx_weight > 0 {
                            tx_weighted_fee_rates.push((rate, tx_weight));
                        }
                        if this_fee_sats > 0 && this_fee_sats < tx_vsize {
                            ext.sub1_satvb_tx_count += 1;
                        }
                    }
                }

                let mut tx_has_inscription = false;
                let mut tx_has_runes = false;
                let mut tx_has_stamps = false;
                let mut tx_has_taproot_input = false;
                let mut inputs_without_witness = 0u64;

                if let Some(sz) = tx["size"].as_u64() {
                    if sz > largest_tx_size {
                        largest_tx_size = sz;
                    }
                }

                let first_input_txid = tx["vin"]
                    .as_array()
                    .and_then(|v| v.first())
                    .and_then(|vin| vin["txid"].as_str());
                let first_input_txid_bytes =
                    first_input_txid.and_then(script_parse::decode_hex);
                let mut has_witness = false;
                let mut is_rbf = false;
                let mut tx_input_spks: Vec<Vec<u8>> = Vec::new();
                let mut tx_in_count = 0usize;

                if let Some(vins) = tx["vin"].as_array() {
                    tx_in_count = vins.len();
                    input_count += vins.len() as u64;
                    for vin in vins {
                        // Prevout inspection (verbosity 3): UTXO deltas, P2A spends, same-tx reuse.
                        if let Some(prevout) = vin["prevout"].as_object() {
                            let prev_sats = prevout
                                .get("value")
                                .and_then(|v| v.as_f64())
                                .map(|v| (v * 100_000_000.0).round() as u64)
                                .unwrap_or(0);
                            if let Some(prev_hex) = prevout
                                .get("scriptPubKey")
                                .and_then(|s| s["hex"].as_str())
                            {
                                if let Some(prev_spk) =
                                    script_parse::decode_hex(prev_hex)
                                {
                                    apply_utxo_delta(
                                        &mut ext, &prev_spk, prev_sats, -1,
                                    );
                                    if prev_spk == [0x51, 0x02, 0x4e, 0x73] {
                                        ext.p2a_spend_count += 1;
                                    }
                                    tx_input_spks.push(prev_spk);
                                }
                            }
                        }

                        // Legacy P2PKH scriptSig inspection: uncompressed pubkeys & non-ALL sighashes.
                        if let Some(ss_hex) = vin["scriptSig"]["hex"].as_str() {
                            if !ss_hex.is_empty() {
                                if let Some(ss_bytes) =
                                    script_parse::decode_hex(ss_hex)
                                {
                                    let (uncomp, non_all) =
                                        inspect_p2pkh_scriptsig(&ss_bytes);
                                    if uncomp {
                                        ext.uncompressed_pubkey_count += 1;
                                    }
                                    if non_all {
                                        ext.sighash_non_all_count += 1;
                                    }
                                }
                            }
                        }

                        // Witness detection + byte counting + exact Taproot inscription parsing
                        if vin["txinwitness"].as_array().is_none() {
                            inputs_without_witness += 1;
                        }
                        if let Some(wit) = vin["txinwitness"].as_array() {
                            has_witness = true;
                            let wit_items_len = wit.len() as u64;
                            let mut this_in_wit_bytes =
                                varint_size(wit_items_len);
                            let mut decoded_items: Vec<Vec<u8>> =
                                Vec::with_capacity(wit.len());
                            for item in wit {
                                if let Some(hex) = item.as_str() {
                                    let raw = script_parse::decode_hex(hex)
                                        .unwrap_or_default();
                                    let item_bytes = raw.len() as u64;
                                    this_in_wit_bytes +=
                                        varint_size(item_bytes) + item_bytes;
                                    decoded_items.push(raw);
                                }
                            }
                            witness_bytes += this_in_wit_bytes;

                            let wit_slices: Vec<&[u8]> = decoded_items
                                .iter()
                                .map(Vec::as_slice)
                                .collect();

                            let mut is_taproot_input = false;
                            if wit_slices.len() == 1
                                && (wit_slices[0].len() == 64
                                    || wit_slices[0].len() == 65)
                            {
                                taproot_keypath_count += 1;
                                tx_has_taproot_input = true;
                                is_taproot_input = true;
                            } else if let Some(tapscript) =
                                script_parse::extract_tapscript(&wit_slices)
                            {
                                taproot_scriptpath_count += 1;
                                tx_has_taproot_input = true;
                                is_taproot_input = true;
                                if has_taproot_annex(&wit_slices) {
                                    ext.taproot_annex_count += 1;
                                }
                                let envelopes =
                                    script_parse::parse_inscriptions_in_tapscript(
                                        tapscript,
                                    );
                                if !envelopes.is_empty() {
                                    inscription_count += envelopes.len() as u64;
                                    inscription_envelope_bytes +=
                                        tapscript.len() as u64;
                                    tx_has_inscription = true;
                                    for env in envelopes {
                                        inscription_bytes +=
                                            env.payload_bytes as u64;
                                        if env.is_brc20 {
                                            brc20_count += 1;
                                            brc20_bytes +=
                                                env.payload_bytes as u64;
                                            brc20_envelope_bytes +=
                                                env.envelope_bytes as u64;
                                        }
                                    }
                                }
                            }
                            if is_non_all_sighash_in_witness(&wit_slices) {
                                ext.sighash_non_all_count += 1;
                            }
                            if is_taproot_input {
                                ext.taproot_witness_bytes += this_in_wit_bytes;
                            } else {
                                ext.segwit_v0_witness_bytes +=
                                    this_in_wit_bytes;
                            }
                        }

                        if let Some(seq) = vin["sequence"].as_u64() {
                            if seq < 0xFFFF_FFFE {
                                is_rbf = true;
                            }
                            // BIP-68 relative locktime active on tx v2+:
                            // bit 31 clear and 16-bit value > 0.
                            if tx_version >= 2
                                && (seq & (1 << 31)) == 0
                                && (seq & 0xFFFF) > 0
                            {
                                ext.csv_input_count += 1;
                            }
                        }
                    }
                }
                if has_witness {
                    segwit_spend_count += 1;
                    witness_bytes += 2;
                    witness_bytes += inputs_without_witness;
                }
                if is_rbf {
                    rbf_count += 1;
                }

                // --- Outputs ---
                let vout_len = tx["vout"].as_array().map_or(0, Vec::len);
                let cj_eligible = !tx_has_inscription
                    && tx_in_count >= 5
                    && vout_len >= 5
                    && tx_in_count < vout_len.saturating_mul(5)
                    && vout_len < tx_in_count.saturating_mul(5);
                let mut tx_spendable_outputs: Vec<(u64, [u8; 32])> =
                    if cj_eligible {
                        Vec::with_capacity(vout_len)
                    } else {
                        Vec::new()
                    };
                let mut tx_has_op_return = false;
                let mut tx_has_reuse = false;
                let mut tx_reuse_value = 0u64;
                if let Some(vouts) = tx["vout"].as_array() {
                    output_count += vouts.len() as u64;
                    for vout in vouts {
                        let spk_hex =
                            vout["scriptPubKey"]["hex"].as_str().unwrap_or("");
                        let raw_spk = script_parse::decode_hex(spk_hex)
                            .unwrap_or_default();
                        if raw_spk.first() == Some(&0x6a) {
                            tx_has_op_return = true;
                        }
                        let unspendable = is_unspendable_bytes(&raw_spk);
                        if unspendable {
                            unspendable_output_count += 1;
                        }
                        let sats = vout["value"]
                            .as_f64()
                            .map(|v| (v * 100_000_000.0).round() as u64)
                            .unwrap_or(0);
                        total_output_value += sats;
                        if !unspendable {
                            apply_utxo_delta(&mut ext, &raw_spk, sats, 1);
                            if cj_eligible && !tx_has_op_return {
                                tx_spendable_outputs.push((
                                    sats,
                                    super::notable::hash_script_pubkey(
                                        &raw_spk,
                                    ),
                                ));
                            }
                            if sats <= 546 {
                                ext.dust_output_count += 1;
                            }
                            if !tx_input_spks.is_empty()
                                && tx_input_spks
                                    .iter()
                                    .any(|in_spk| in_spk == &raw_spk)
                            {
                                tx_has_reuse = true;
                                tx_reuse_value += sats;
                            }
                        }
                        if raw_spk.len() == 67
                            && raw_spk[0] == 0x41
                            && raw_spk[1] == 0x04
                            && raw_spk[66] == 0xac
                        {
                            ext.uncompressed_pubkey_count += 1;
                        }

                        match vout["scriptPubKey"]["type"].as_str() {
                            Some("pubkey") => {
                                p2pk_count += 1;
                                p2pk_value += sats;
                            }
                            Some("pubkeyhash") => {
                                p2pkh_count += 1;
                                ext.p2pkh_value += sats;
                            }
                            Some("scripthash") => {
                                p2sh_count += 1;
                                ext.p2sh_value += sats;
                            }
                            Some("witness_v0_keyhash") => {
                                p2wpkh_count += 1;
                                ext.p2wpkh_value += sats;
                            }
                            Some("witness_v0_scripthash") => {
                                p2wsh_count += 1;
                                ext.p2wsh_value += sats;
                            }
                            Some("anchor") => {
                                p2a_count += 1;
                                unknown_script_count += 1;
                            }
                            Some("witness_v1_taproot") => {
                                p2tr_count += 1;
                                p2tr_value += sats;
                                taproot_spend_count += 1;
                            }
                            Some("nulldata") => {
                                if !spk_hex.is_empty() {
                                    let bytes = raw_spk.len() as u64;
                                    if bytes > op_return_max_bytes {
                                        op_return_max_bytes = bytes;
                                    }
                                    if bytes > 83 {
                                        op_return_over_80_count += 1;
                                    }
                                    let classification = classifier::classify(
                                        spk_hex,
                                        height,
                                        first_input_txid,
                                    );
                                    match classification {
                                        OpReturnType::SegwitCommit => continue,
                                        OpReturnType::Runes => {
                                            runes_count += 1;
                                            runes_bytes += bytes;
                                            tx_has_runes = true;
                                        }
                                        OpReturnType::Omni => {
                                            omni_count += 1;
                                            omni_bytes += bytes;
                                        }
                                        OpReturnType::Counterparty => {
                                            counterparty_count += 1;
                                            counterparty_bytes += bytes;
                                        }
                                        OpReturnType::DataCarrier => {
                                            data_carrier_count += 1;
                                            data_carrier_bytes += bytes;
                                        }
                                    }
                                    op_return_count += 1;
                                    op_return_bytes += bytes;
                                }
                            }
                            Some("multisig") => {
                                multisig_count += 1;
                                multisig_value += sats;
                                if !tx_has_stamps
                                    && classifier::is_bitcoin_stamp_output(
                                        &raw_spk,
                                        height,
                                        first_input_txid_bytes.as_deref(),
                                    )
                                {
                                    stamps_count += 1;
                                    tx_has_stamps = true;
                                }
                            }
                            Some("nonstandard") => {
                                unknown_script_count += 1;
                            }
                            _ => unknown_script_count += 1,
                        }
                    }
                }

                if tx_has_reuse {
                    ext.same_tx_reuse_tx_count += 1;
                    ext.same_tx_reuse_value += tx_reuse_value;
                }
                if let Some(pool) = detect_coinjoin(
                    tx_in_count,
                    vout_len,
                    &tx_spendable_outputs,
                    tx_has_op_return || tx_has_inscription,
                    tx_has_reuse,
                ) {
                    ext.coinjoin_tx_count += 1;
                    ext.coinjoin_value += pool;
                }

                // Per-tx fee attribution by protocol + exact overlap
                if tx_has_inscription {
                    inscription_fees += this_fee_sats;
                }
                if tx_has_runes {
                    runes_fees += this_fee_sats;
                }
                if tx_has_inscription && tx_has_runes {
                    protocol_overlap_fees += this_fee_sats;
                }

                // Classify tx by input type (taproot > segwit > legacy)
                if tx_has_taproot_input {
                    taproot_tx_count += 1;
                } else if has_witness {
                    segwit_tx_count += 1;
                } else {
                    legacy_tx_count += 1;
                }
            }
        }

        if exact_fee_count == n_tx.saturating_sub(1) && n_tx > 0 {
            ext.unclaimed_reward_sats = subsidy
                .saturating_add(exact_fee_sum)
                .saturating_sub(coinbase_value);
        }

        tx_fees.sort_unstable();
        tx_fee_rates.sort_unstable_by(|a, b| {
            a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal)
        });
        let median_fee = if tx_fees.is_empty() {
            0
        } else {
            tx_fees[(tx_fees.len() - 1) / 2]
        };
        let median_fee_rate = if tx_fee_rates.is_empty() {
            0.0
        } else {
            tx_fee_rates[(tx_fee_rates.len() - 1) / 2]
        };
        let fee_rate_p10 = if tx_fee_rates.len() >= 10 {
            tx_fee_rates[tx_fee_rates.len() / 10]
        } else {
            0.0
        };
        let fee_rate_p25 = if tx_fee_rates.len() >= 4 {
            tx_fee_rates[tx_fee_rates.len() / 4]
        } else {
            0.0
        };
        let fee_rate_p75 = if tx_fee_rates.len() >= 4 {
            tx_fee_rates[tx_fee_rates.len() * 3 / 4]
        } else {
            0.0
        };
        let fee_rate_p90 = if tx_fee_rates.len() >= 10 {
            tx_fee_rates[tx_fee_rates.len() * 9 / 10]
        } else {
            0.0
        };
        let (
            weighted_fee_rate_p10,
            weighted_fee_rate_p25,
            weighted_median_fee_rate,
            weighted_fee_rate_p75,
            weighted_fee_rate_p90,
        ) = compute_weighted_fee_percentiles(&mut tx_weighted_fee_rates);

        let block = Block {
            hash,
            height,
            time,
            n_tx,
            size,
            weight,
            difficulty,
            op_return_count,
            op_return_bytes,
            runes_count,
            runes_bytes,
            omni_count,
            omni_bytes,
            counterparty_count,
            counterparty_bytes,
            data_carrier_count,
            data_carrier_bytes,
            version,
            total_fees,
            median_fee,
            median_fee_rate,
            coinbase_locktime,
            coinbase_sequence,
            miner,
            segwit_spend_count,
            taproot_spend_count,
            p2a_count,
            op_return_max_bytes,
            op_return_over_80_count,
            tx_v1_count,
            tx_v2_count,
            tx_v3_count,
            p2pk_value,
            p2tr_value,
            multisig_value,
            brc20_bytes,
            coinbase_output_count,
            unspendable_output_count,
            taproot_keypath_count,
            taproot_scriptpath_count,
            p2pk_count,
            p2pkh_count,
            p2sh_count,
            p2wpkh_count,
            p2wsh_count,
            p2tr_count,
            multisig_count,
            unknown_script_count,
            input_count,
            output_count,
            rbf_count,
            witness_bytes,
            inscription_count,
            inscription_bytes,
            inscription_envelope_bytes,
            brc20_count,
            total_output_value,
            total_input_value: total_output_value + total_fees,
            fee_rate_p10,
            fee_rate_p90,
            stamps_count,
            largest_tx_size,
            max_tx_fee,
            inscription_fees,
            runes_fees,
            legacy_tx_count,
            segwit_tx_count,
            taproot_tx_count,
            coinbase_text,
            coinbase_payout_address,
            fee_rate_p25,
            fee_rate_p75,
            brc20_envelope_bytes,
            protocol_overlap_fees,
            coinbase_op_return_count,
            coinbase_op_return_bytes,
            coinbase_has_witness_commitment,
            coinbase_op_return_tags,
            weighted_fee_rate_p10,
            weighted_fee_rate_p25,
            weighted_median_fee_rate,
            weighted_fee_rate_p75,
            weighted_fee_rate_p90,
        };
        (block, ext)
    }

    /// Fetch a block by height over the raw path.
    ///
    /// The sweep's fetch. Costs one `getblockhash` plus one `getblock`
    /// verbosity 0, against the ~10 MB of JSON verbosity 2 makes the node
    /// build. Forward ingestion deliberately keeps the JSON path, because it
    /// needs per-transaction fees and runs once per block rather than a
    /// million times.
    pub async fn fetch_block_raw_by_height(
        &self,
        height: u64,
    ) -> Result<Block, StatsError> {
        // The hash is fetched fresh, deliberately, not through the cache.
        //
        // `invalidate_block_caches` clears a height on reorg, but a
        // `getblockhash` issued before that can land after it and reinstall
        // the orphan. The sweep would then fetch the orphan block, match the
        // not-yet-repaired stored row, and stamp it as swept; the verifier
        // reads the same poisoned cache and agrees. At the edge of the
        // six-block verification window the row is never revisited.
        //
        // A hash response is tens of bytes against a block of megabytes, so
        // skipping the cache costs essentially nothing here, and the sweep is
        // the one caller that reads every height exactly once anyway.
        let hash = self.get_block_hash_fresh(height).await?;
        self.get_block_raw(&hash, height).await
    }

    /// Convenience method: fetch a block by height (calls getblockhash then getblock).
    pub async fn fetch_block_by_height(
        &self,
        height: u64,
    ) -> Result<Block, StatsError> {
        let hash = self.get_block_hash(height).await?;
        self.get_block(&hash).await
    }

    fn parse_mempool_entry(
        txid: &str,
        result: &Value,
    ) -> Result<MempoolEntryInfo, StatsError> {
        let fee_btc = result["fees"]["base"]
            .as_f64()
            .or_else(|| result["fee"].as_f64())
            .ok_or_else(|| {
                StatsError::Rpc(format!(
                    "No fee field in mempool entry for {txid}"
                ))
            })?;
        let fee_sats = (fee_btc.max(0.0) * 100_000_000.0).round() as u64;
        let vsize = result["vsize"].as_u64().unwrap_or(0) as u32;
        let weight = result["weight"]
            .as_u64()
            .filter(|&w| w > 0)
            .map(|w| w.min(u32::MAX as u64) as u32)
            .unwrap_or_else(|| vsize.saturating_mul(4));
        let is_rbf = result["bip125-replaceable"].as_bool().unwrap_or(false);
        let is_segwit = result["wtxid"]
            .as_str()
            .is_some_and(|w| !w.is_empty() && w != txid);
        let ancestor_count =
            result["ancestorcount"].as_u64().unwrap_or(1) as u32;
        let ancestor_vsize =
            result["ancestorsize"].as_u64().unwrap_or(vsize as u64) as u32;
        let descendant_count =
            result["descendantcount"].as_u64().unwrap_or(1) as u32;
        let descendant_vsize =
            result["descendantsize"].as_u64().unwrap_or(vsize as u64) as u32;
        let ancestor_fee_sats = result["fees"]["ancestor"]
            .as_f64()
            .map(|b| (b.max(0.0) * 100_000_000.0).round() as u64);
        let descendant_fee_sats = result["fees"]["descendant"]
            .as_f64()
            .map(|b| (b.max(0.0) * 100_000_000.0).round() as u64);
        let pkg = classify_mempool_package(
            fee_sats,
            vsize,
            ancestor_count,
            ancestor_vsize,
            ancestor_fee_sats,
            descendant_count,
            descendant_vsize,
            descendant_fee_sats,
        );
        let depends: Vec<String> = result["depends"]
            .as_array()
            .map(|arr| {
                arr.iter()
                    .filter_map(|v| v.as_str().map(String::from))
                    .collect()
            })
            .unwrap_or_default();
        Ok(MempoolEntryInfo {
            fee: fee_sats,
            vsize,
            weight,
            is_rbf,
            is_segwit,
            is_package: pkg.is_package,
            is_1p1c: pkg.is_1p1c,
            is_cpfp: pkg.is_cpfp,
            is_chain: pkg.is_chain,
            depends,
        })
    }

    /// Get mempool entry for a specific txid. Returns fee (sats) and vsize.
    pub async fn get_mempool_entry(
        &self,
        txid: &str,
    ) -> Result<MempoolEntryInfo, StatsError> {
        let result = self.call("getmempoolentry", &[json!(txid)]).await?;
        Self::parse_mempool_entry(txid, &result)
    }

    /// Fetch `getmempoolentry` metadata for a batch of txids in one JSON-RPC
    /// HTTP round-trip. Missing/evicted txids return `None` in their slot.
    pub(crate) async fn get_mempool_entries_batch(
        &self,
        txids: &[String],
    ) -> Result<Vec<(String, Option<MempoolEntryInfo>)>, StatsError> {
        if txids.is_empty() {
            return Ok(Vec::new());
        }
        #[derive(Deserialize)]
        struct EntryReply {
            #[serde(default)]
            id: Option<usize>,
            #[serde(default)]
            result: Option<Value>,
            #[serde(default)]
            error: Option<Value>,
        }
        let batch: Vec<Value> = txids
            .iter()
            .enumerate()
            .map(|(i, txid)| {
                json!({
                    "jsonrpc": "1.0",
                    "id": i,
                    "method": "getmempoolentry",
                    "params": [txid]
                })
            })
            .collect();
        const LIMIT: usize = 4 * 1024 * 1024;
        let bytes = self
            .send_rpc_bytes_with_limit(
                "getmempoolentry",
                &Value::Array(batch),
                Some((LIMIT, false)),
            )
            .await?;
        let replies: Vec<EntryReply> = serde_json::from_slice(&bytes)
            .map_err(|e| StatsError::Rpc(e.to_string()))?;
        let mut out: Vec<(String, Option<MempoolEntryInfo>)> =
            txids.iter().map(|id| (id.clone(), None)).collect();
        for reply in replies {
            let Some(id) = reply.id else {
                continue;
            };
            if reply.error.is_some() || id >= out.len() {
                continue;
            }
            if let Some(val) = reply.result {
                if let Ok(parsed) = Self::parse_mempool_entry(&out[id].0, &val)
                {
                    out[id].1 = Some(parsed);
                }
            }
        }
        Ok(out)
    }

    /// Get block metadata + txid list (verbosity=1, no full tx data).
    pub async fn get_block_txids(
        &self,
        hash: &str,
    ) -> Result<BlockTxids, StatsError> {
        let block: BlockTxids = self
            .call_typed("getblock", &[json!(hash), json!(1)])
            .await?;
        block.validate(hash)
    }

    /// Live poll ingestion already needs verbosity 2. Reuse its txids (plus exact
    /// per-tx fee sum and miner when available) instead of making a second large
    /// call or stalling live Heartbeat reveals if `getblockstats` hangs.
    /// Parse a verbosity-2 or verbosity-3 `getblock` JSON payload into a
    /// [`Block`] and [`PolledBlockSeed`] without mutating `raw`, so callers
    /// that fetched verbosity 3 can hand the exact same JSON straight to
    /// Lookout / `block_extended_stats` reconciliation without a second RPC.
    #[cfg(test)]
    fn parse_polled_block_json(
        raw: &Value,
        height: u64,
        hash: &str,
    ) -> Result<(Block, PolledBlockSeed), StatsError> {
        let block = Self::parse_block_value(raw);
        let exact_fees = raw["tx"].as_array().and_then(|txs| {
            let mut sum: u64 = 0;
            for tx in txs.iter().skip(1) {
                let fee_btc = tx["fee"].as_f64()?;
                if !fee_btc.is_finite()
                    || !(0.0..=21_000_000.0).contains(&fee_btc)
                {
                    return None;
                }
                sum =
                    sum.checked_add((fee_btc * 100_000_000.0).round() as u64)?;
            }
            Some(sum)
        });
        let miner = (!block.miner.is_empty() && block.miner != "Unknown")
            .then(|| block.miner.clone());
        let txids: Vec<String> = raw["tx"]
            .as_array()
            .ok_or_else(|| StatsError::Rpc("getblock missing tx array".into()))?
            .iter()
            .map(|tx| {
                tx["txid"]
                    .as_str()
                    .map(str::to_string)
                    .ok_or_else(|| StatsError::Rpc("tx missing txid".into()))
            })
            .collect::<Result<Vec<_>, _>>()?;
        let exact = BlockTxids {
            hash: raw["hash"]
                .as_str()
                .ok_or_else(|| StatsError::Rpc("getblock missing hash".into()))?
                .to_string(),
            confirmations: raw["confirmations"].as_i64().unwrap_or(0),
            height: raw["height"].as_u64().unwrap_or(0),
            timestamp: raw["time"].as_u64().unwrap_or(0),
            size: raw["size"].as_u64().unwrap_or(0),
            weight: raw["weight"].as_u64().unwrap_or(0),
            tx_count: raw["nTx"].as_u64().unwrap_or(0),
            txids,
        }
        .validate(hash)?;
        if exact.height != height {
            return Err(StatsError::Rpc(
                "unexpected polled block height".into(),
            ));
        }
        Ok((
            block,
            PolledBlockSeed {
                ids: exact,
                exact_fees,
                miner,
            },
        ))
    }

    /// Fetch a live tip block once at verbosity 3 (`getblock(hash, 3)`),
    /// deserializing directly into a lean typed `RawBlockV3` (skipping the
    /// ~150–200 MB untyped `serde_json::Value` DOM tree) and parsing all
    /// consumers (`Block`, `PolledBlockSeed`, `BlockExtendedStats`, and
    /// Lookout `TxView`s) in a single pass off the Tokio worker pool.
    ///
    /// Does not short-circuit on `block_data_cache` (which holds only bare
    /// `Block` without `BlockExtendedStats`/`TxView`s), ensuring every live
    /// polled block flows through the single atomic commit in strict ascending
    /// height order.
    pub(crate) async fn fetch_polled_block_v3(
        &self,
        height: u64,
    ) -> Result<super::typed_block_v3::ParsedLiveBlockV3, StatsError> {
        let hash = self.get_block_hash_fresh(height).await?;
        let timeout = self.request_timeout.max(Self::VERBOSE_BLOCK_RPC_TIMEOUT);
        let raw: super::typed_block_v3::RawBlockV3 = self
            .call_typed_with_timeout(
                "getblock",
                &[json!(&hash), json!(3)],
                Some(timeout),
            )
            .await?;
        let hash_for_parse = hash.clone();
        let parsed = tokio::task::spawn_blocking(move || {
            let res = super::typed_block_v3::parse_typed_block_v3(
                &raw,
                Some((height, &hash_for_parse)),
            );
            drop(raw);
            res
        })
        .await
        .map_err(|e| {
            StatsError::Rpc(format!("block parse task failed: {e}"))
        })??;
        self.block_data_cache.put(hash, parsed.block.clone());
        Ok(parsed)
    }

    /// Fetch and single-pass parse a confirmed block at verbosity 3 by hash
    /// using the lean typed `RawBlockV3` path (used by reorg reconciliation,
    /// startup `PeelTracker` warmup, and gap/extended-stats healing).
    pub(crate) async fn fetch_parsed_block_v3_by_hash(
        &self,
        hash: &str,
    ) -> Result<super::typed_block_v3::ParsedLiveBlockV3, StatsError> {
        let timeout = self.request_timeout.max(Self::VERBOSE_BLOCK_RPC_TIMEOUT);
        let raw: super::typed_block_v3::RawBlockV3 = self
            .call_typed_with_timeout(
                "getblock",
                &[json!(hash), json!(3)],
                Some(timeout),
            )
            .await?;
        let expected_hash = hash.to_string();
        tokio::task::spawn_blocking(move || {
            let res = super::typed_block_v3::parse_typed_block_v3(&raw, None);
            drop(raw);
            let parsed = res?;
            if parsed.block.hash != expected_hash {
                return Err(StatsError::Rpc(
                    "getblock(v3) returned mismatched block hash".into(),
                ));
            }
            Ok(parsed)
        })
        .await
        .map_err(|e| StatsError::Rpc(format!("block parse task failed: {e}")))?
    }

    #[cfg(test)]
    pub(crate) async fn fetch_polled_block(
        &self,
        height: u64,
    ) -> Result<(Block, Option<PolledBlockSeed>), StatsError> {
        let hash = self.get_block_hash_fresh(height).await?;
        if let Some(block) = self.block_data_cache.get(&hash) {
            return Ok((block, None));
        }
        let timeout = self.request_timeout.max(Self::VERBOSE_BLOCK_RPC_TIMEOUT);
        let raw = self
            .call_with_timeout(
                "getblock",
                &[json!(&hash), json!(2)],
                Some(timeout),
            )
            .await?;
        let (block, seed) = Self::parse_polled_block_json(&raw, height, &hash)?;
        self.block_data_cache.put(hash, block.clone());
        Ok((block, Some(seed)))
    }

    /// A restart between two independent RPCs can pair the old process's
    /// readiness with the new process's loading mempool. Core v29.3's
    /// `HTTPReq_JSONRPC` (src/httprpc.cpp) executes a batch in array order in
    /// one process. `loaded` is monotonic within that process. The set and its
    /// sequence still come from the single atomic getrawmempool operation.
    pub(crate) async fn membership_checkpoint(
        &self,
        preflight_capacity: bool,
    ) -> Result<MembershipCheckpoint, StatsError> {
        if preflight_capacity {
            self.check_checkpoint_capacity().await?;
        }
        #[derive(Deserialize)]
        struct Readiness {
            loaded: bool,
        }
        #[derive(Deserialize)]
        struct Reply<T> {
            id: u8,
            result: Option<T>,
            error: Option<Value>,
        }
        let batch = json!([
            {"jsonrpc":"1.0", "id":1, "method":"getmempoolinfo", "params":[]},
            {"jsonrpc":"1.0", "id":2, "method":"getrawmempool", "params":[false, true]}
        ]);
        // Bound even chunked bodies before decoding. A cap is an incomplete
        // observation, never a truncated checkpoint substituted for Core's set.
        const LIMIT: usize =
            super::heartbeat_membership::MAX_MEMBERS * 70 + 16_384;
        let bytes = self
            .send_rpc_bytes_with_limit(
                "getrawmempool",
                &batch,
                Some((LIMIT, true)),
            )
            .await?;
        let (ready, checkpoint): (
            Reply<Readiness>,
            Reply<MembershipCheckpoint>,
        ) = serde_json::from_slice(&bytes)
            .map_err(|e| StatsError::Rpc(e.to_string()))?;
        if ready.id != 1
            || checkpoint.id != 2
            || ready.error.is_some()
            || checkpoint.error.is_some()
            || !ready.result.is_some_and(|r| r.loaded)
        {
            return Err(StatsError::Rpc(
                "unavailable or unloaded mempool checkpoint".into(),
            ));
        }
        let checkpoint = checkpoint.result.ok_or_else(|| {
            StatsError::Rpc("missing mempool checkpoint result".into())
        })?;
        if checkpoint.txids.len() > super::heartbeat_membership::MAX_MEMBERS {
            return Err(StatsError::CheckpointCapacity);
        }
        Ok(checkpoint)
    }

    async fn check_checkpoint_capacity(&self) -> Result<(), StatsError> {
        #[derive(Deserialize)]
        struct Count {
            size: usize,
        }
        let info: Count = self.call_typed("getmempoolinfo", &[]).await?;
        if info.size > super::heartbeat_membership::MAX_MEMBERS {
            return Err(StatsError::CheckpointCapacity);
        }
        Ok(())
    }

    /// Get all mempool entries with fee/vsize/time data (verbose=true).
    /// Used on startup to seed the mempool_txs table and hydrate HeartbeatStore.
    pub async fn get_raw_mempool_verbose(
        &self,
    ) -> Result<Vec<VerboseMempoolEntry>, StatsError> {
        // Deserialize straight into the typed subset (RawMempoolEntry) via
        // call_typed rather than a serde_json::Value: the verbose response is
        // tens of MB of mostly-discarded fields, and a full Value tree of that
        // is a ~50-90MB transient allocation spike on the memory-tight droplet.
        // This keeps only vsize + fees.base + time.
        // Use the extended 120s budget on `long_client` (10s connect timeout)
        // so large 130k-200k+ tx mempools (~70-120 MB uncompressed JSON) finish
        // streaming over WireGuard or remote tunnels instead of timing out at 30s.
        let timeout =
            self.request_timeout.max(Self::VERBOSE_MEMPOOL_RPC_TIMEOUT);
        let map: std::collections::HashMap<String, RawMempoolEntry> = self
            .call_typed_with_timeout(
                "getrawmempool",
                &[json!(true)],
                Some(timeout),
            )
            .await?;
        let mut entries = Vec::with_capacity(map.len());
        for (txid, entry) in map {
            let fee_sats =
                (entry.fees.base.max(0.0) * 100_000_000.0).round() as u64;
            if entry.vsize > 0 {
                // BIP-141: a transaction carries witness data iff `wtxid != txid`.
                let is_segwit = !entry.wtxid.is_empty() && entry.wtxid != txid;
                let ancestor_fee_sats = entry
                    .fees
                    .ancestor
                    .map(|b| (b.max(0.0) * 100_000_000.0).round() as u64);
                let descendant_fee_sats = entry
                    .fees
                    .descendant
                    .map(|b| (b.max(0.0) * 100_000_000.0).round() as u64);
                let pkg = classify_mempool_package(
                    fee_sats,
                    entry.vsize,
                    entry.ancestorcount,
                    entry.ancestorsize,
                    ancestor_fee_sats,
                    entry.descendantcount,
                    entry.descendantsize,
                    descendant_fee_sats,
                );
                let weight = if entry.weight > 0 {
                    entry.weight
                } else {
                    entry.vsize.saturating_mul(4)
                };
                entries.push(VerboseMempoolEntry {
                    txid,
                    fee: fee_sats,
                    vsize: entry.vsize,
                    weight,
                    time: entry.time,
                    is_rbf: entry.bip125_replaceable,
                    is_segwit,
                    is_package: pkg.is_package,
                    is_1p1c: pkg.is_1p1c,
                    is_cpfp: pkg.is_cpfp,
                    is_chain: pkg.is_chain,
                    depends: entry.depends,
                });
            }
        }
        Ok(entries)
    }

    /// Test-only helper calling `getblocktemplate '{"rules":["segwit"]}'` via
    /// typed deserialization (skipping raw hex `"data"` fields zero-alloc) so
    /// offline oracle tests can compare our native `GreedyAncestorPacker`
    /// directly against Bitcoin Core's own `BlockAssembler`.
    #[cfg(test)]
    pub async fn get_block_template_txids(
        &self,
    ) -> Result<Vec<String>, StatsError> {
        #[derive(serde::Deserialize)]
        struct GbtTx {
            txid: String,
        }
        #[derive(serde::Deserialize)]
        struct GbtResponse {
            #[serde(default)]
            transactions: Vec<GbtTx>,
        }
        let resp: GbtResponse = self
            .call_typed("getblocktemplate", &[json!({ "rules": ["segwit"] })])
            .await?;
        Ok(resp.transactions.into_iter().map(|t| t.txid).collect())
    }

    /// Get the current mempool as a plain txid list (`getrawmempool false`).
    /// Much lighter than the verbose form: used to reconcile the mempool_txs
    /// table against the node's real mempool (prune txs that left via RBF /
    /// eviction / confirmation).
    pub async fn get_raw_mempool(&self) -> Result<Vec<String>, StatsError> {
        let result = self.call("getrawmempool", &[json!(false)]).await?;
        let arr = result
            .as_array()
            .ok_or_else(|| StatsError::Rpc("expected array".to_string()))?;
        let mut txids = Vec::with_capacity(arr.len());
        for v in arr {
            if let Some(s) = v.as_str() {
                txids.push(s.to_string());
            }
        }
        Ok(txids)
    }

    /// The fee is a getblockstats fact; its size/weight totals exclude the
    /// coinbase and must never stand in for the whole block's dimensions.
    pub(crate) async fn get_block_fees(
        &self,
        hash: &str,
    ) -> Result<u64, StatsError> {
        #[derive(Deserialize)]
        struct Fees {
            blockhash: String,
            totalfee: u64,
        }
        let fees: Fees = self
            .call_typed(
                "getblockstats",
                &[json!(hash), json!(["blockhash", "totalfee"])],
            )
            .await?;
        if fees.blockhash != hash {
            return Err(StatsError::Rpc(
                "getblockstats returned a different hash".into(),
            ));
        }
        Ok(fees.totalfee)
    }

    /// Call `getmempoolinfo` - returns mempool size, fee stats, memory usage.
    /// Cached with a 13s TTL. Mempool contents change every second as new
    /// txs arrive, but tx count drifting by 13s is imperceptible in the UI
    /// and the real-time heartbeat SSE streams per-tx arrivals instantly.
    /// 13s spans two full 6-second dashboard poll intervals, producing a
    /// ~67% hit rate for single-tab traffic and higher under concurrent load.
    /// Returns `(info, is_stale)`.
    pub async fn get_mempool_info(
        &self,
    ) -> Result<(MempoolInfo, bool), StatsError> {
        let rpc = self.clone();
        self.mempool_info_cache
            .get_or_fetch_swr(MEMPOOL_INFO_TTL, move || async move {
                rpc.get_mempool_info_fresh().await
            })
            .await
    }

    /// Force-refresh `getmempoolinfo`, bypassing the cache.
    pub async fn get_mempool_info_fresh(
        &self,
    ) -> Result<MempoolInfo, StatsError> {
        let result = self.call("getmempoolinfo", &[]).await?;
        serde_json::from_value(result)
            .map_err(|e| StatsError::Rpc(e.to_string()))
    }

    /// Fetch UTXO set info with hash_type="none" (faster, skips hash computation).
    pub async fn get_txout_set_info(&self) -> Result<TxoutSetInfo, StatsError> {
        // gettxoutsetinfo scans the entire UTXO set (~165M entries).
        // Takes 60-120s on fast hardware, up to 5-10 min on a Raspberry Pi.
        // Uses the shared IPv4-bound `long_client` (300s timeout).
        let body = serde_json::json!({
            "jsonrpc": "1.0",
            "id": "utxo",
            "method": "gettxoutsetinfo",
            "params": [json!("none")]
        });
        let resp = self
            .long_client
            .post(&self.url)
            .basic_auth(&self.user, Some(&self.password))
            .json(&body)
            .send()
            .await
            .map_err(StatsError::Http)?;
        let status = resp.status();
        let bytes = resp.bytes().await.map_err(StatsError::Http)?;
        if !status.is_success() {
            if let Ok(val) = serde_json::from_slice::<Value>(&bytes) {
                if let Some(error) = val.get("error") {
                    if !error.is_null() {
                        return Err(StatsError::Rpc(format!(
                            "RPC error: {error}"
                        )));
                    }
                }
            }
            return Err(StatsError::Rpc(format!(
                "RPC returned status {status}"
            )));
        }
        let json: serde_json::Value = serde_json::from_slice(&bytes)
            .map_err(|e| StatsError::Rpc(format!("invalid RPC JSON: {e}")))?;
        if let Some(error) = json.get("error") {
            if !error.is_null() {
                return Err(StatsError::Rpc(format!("RPC error: {error}")));
            }
        }
        serde_json::from_value(json["result"].clone())
            .map_err(|e| StatsError::Rpc(e.to_string()))
    }

    /// Fetch a transaction by txid using `getrawtransaction` at verbosity 2
    /// (which includes `fee` and `vin[].prevout` for both mempool and confirmed
    /// blocks on archival nodes), falling back to verbosity 1 only for
    /// compatibility errors (never retrying RPC `-5` not-found / genesis coinbase).
    /// Requires `txindex=1` for historical confirmed transactions.
    pub async fn get_raw_transaction(
        &self,
        txid: &str,
    ) -> Result<Value, StatsError> {
        match self
            .call("getrawtransaction", &[json!(txid), json!(2)])
            .await
        {
            Ok(v) => Ok(v),
            Err(e) => {
                // Only fall back to verbosity=true for RPC-level compatibility errors
                // (never turn an HTTP timeout, 503 work-queue overflow, or -5 missing-tx
                // error into a second RPC that also strips prevout metadata).
                let msg = e.to_string();
                let is_verbosity_compat = matches!(e, StatsError::Rpc(_))
                    && (msg.contains("-8")
                        || msg.contains("Invalid parameter")
                        || msg.contains("verbosity")
                        || msg.contains("expected boolean"));
                if !is_verbosity_compat {
                    return Err(e);
                }
                self.call("getrawtransaction", &[json!(txid), json!(true)])
                    .await
            }
        }
    }

    /// Fetch a transaction inside a specific block using getrawtransaction's
    /// 3rd `blockhash` argument. Works immediately on block connect even when
    /// `txindex=0` or while `txindex` is still catching up asynchronously.
    pub async fn get_raw_transaction_in_block(
        &self,
        txid: &str,
        blockhash: &str,
    ) -> Result<Value, StatsError> {
        self.call(
            "getrawtransaction",
            &[json!(txid), json!(true), json!(blockhash)],
        )
        .await
    }

    /// Fetch a single unconfirmed transaction's mempool package metadata
    /// (`depends`, `spentby`, ancestor/descendant counts, sizes, and fees).
    pub async fn get_mempool_entry_lineage(
        &self,
        txid: &str,
    ) -> Result<MempoolEntry, StatsError> {
        self.call_typed("getmempoolentry", &[json!(txid)]).await
    }

    /// Fetch the complete unconfirmed ancestor and/or descendant sets for `txid`
    /// in a single JSON-RPC batch using Bitcoin Core's verbose
    /// `getmempoolancestors(txid, true)` and `getmempooldescendants(txid, true)`.
    ///
    /// Replaces multi-round BFS `getmempoolentry` walks (up to 5 WireGuard RTTs)
    /// with 1 single batch round-trip while capturing the full package (Core's
    /// default policy caps packages at 25 ancestors / 25 descendants).
    pub async fn get_mempool_family_verbose(
        &self,
        txid: &str,
        fetch_ancestors: bool,
        fetch_descendants: bool,
    ) -> Result<
        (HashMap<String, MempoolEntry>, HashMap<String, MempoolEntry>),
        StatsError,
    > {
        if !fetch_ancestors && !fetch_descendants {
            return Ok((HashMap::new(), HashMap::new()));
        }
        #[derive(Deserialize)]
        struct FamilyReply {
            id: usize,
            #[serde(default)]
            result: Option<HashMap<String, MempoolEntry>>,
        }
        let mut batch: Vec<Value> = Vec::with_capacity(2);
        if fetch_ancestors {
            batch.push(json!({
                "jsonrpc": "1.0",
                "id": 0usize,
                "method": "getmempoolancestors",
                "params": [txid, true]
            }));
        }
        if fetch_descendants {
            batch.push(json!({
                "jsonrpc": "1.0",
                "id": 1usize,
                "method": "getmempooldescendants",
                "params": [txid, true]
            }));
        }
        const LIMIT: usize = 4 * 1024 * 1024;
        let bytes = self
            .send_rpc_bytes_with_limit(
                "getmempoolancestors",
                &Value::Array(batch),
                Some((LIMIT, false)),
            )
            .await?;
        let replies: Vec<FamilyReply> = serde_json::from_slice(&bytes)
            .map_err(|e| StatsError::Rpc(format!("family batch parse: {e}")))?;
        let mut ancestors = HashMap::new();
        let mut descendants = HashMap::new();
        for r in replies {
            match (r.id, r.result) {
                (0, Some(map)) => ancestors = map,
                (1, Some(map)) => descendants = map,
                _ => {}
            }
        }
        Ok((ancestors, descendants))
    }

    /// Fetch raw hex bytes for a small batch of mempool transactions in a
    /// single JSON-RPC batch (`getrawtransaction(txid, false)`). Used by the
    /// polite background X-Ray script backfill so pre-deploy mempool txs gain
    /// full script/protocol flags without individual per-tx HTTP round-trips.
    pub(crate) async fn get_raw_transactions_hex_batch(
        &self,
        txids: &[String],
    ) -> Result<Vec<(String, Option<Vec<u8>>)>, StatsError> {
        if txids.is_empty() {
            return Ok(Vec::new());
        }
        #[derive(Deserialize)]
        struct RawHexReply {
            id: usize,
            #[serde(default)]
            result: Option<String>,
            #[serde(default)]
            error: Option<Value>,
        }
        let batch: Vec<Value> = txids
            .iter()
            .enumerate()
            .map(|(i, txid)| {
                json!({
                    "jsonrpc": "1.0",
                    "id": i,
                    "method": "getrawtransaction",
                    "params": [txid, false]
                })
            })
            .collect();
        // Cap batch response at 8 MiB (10 normal mempool txs are ~3-10 KiB;
        // even several 400 KiB inscription txs stay well below this bound).
        const LIMIT: usize = 8 * 1024 * 1024;
        let bytes = self
            .send_rpc_bytes_with_limit(
                "getrawtransaction",
                &Value::Array(batch),
                Some((LIMIT, false)),
            )
            .await?;
        let replies: Vec<RawHexReply> = serde_json::from_slice(&bytes)
            .map_err(|e| StatsError::Rpc(e.to_string()))?;
        let mut out: Vec<(String, Option<Vec<u8>>)> =
            txids.iter().map(|id| (id.clone(), None)).collect();
        for reply in replies {
            if reply.error.is_some() || reply.id >= out.len() {
                continue;
            }
            if let Some(hex_str) = reply.result {
                if let Some(decoded) = decode_hex_bytes(&hex_str) {
                    out[reply.id].1 = Some(decoded);
                }
            }
        }
        Ok(out)
    }

    /// Fetch confirmed UTXO entries for a small batch of outpoints in a single
    /// JSON-RPC batch (`gettxout(txid, vout, false)`).
    ///
    /// Uses `include_mempool = false` so UTXOs currently being spent by an
    /// unconfirmed transaction in the mempool still resolve from Core's
    /// in-memory chainstate (`include_mempool = true` would treat them as
    /// already spent and return `null`). Replies are correlated by `id` and
    /// response bytes are capped at 2 MiB.
    pub(crate) async fn get_tx_outs_batch(
        &self,
        outpoints: &[(String, u32)],
    ) -> Result<Vec<Option<GetTxOutEntry>>, StatsError> {
        if outpoints.is_empty() {
            return Ok(Vec::new());
        }
        #[derive(Deserialize)]
        struct RawTxOutResult {
            value: f64,
            #[serde(rename = "scriptPubKey")]
            script_pub_key: GetTxOutScriptPubKey,
        }
        #[derive(Deserialize)]
        struct TxOutBatchReply {
            id: usize,
            #[serde(default)]
            result: Option<RawTxOutResult>,
            #[serde(default)]
            error: Option<Value>,
        }
        let batch: Vec<Value> = outpoints
            .iter()
            .enumerate()
            .map(|(i, (txid, vout))| {
                json!({
                    "jsonrpc": "1.0",
                    "id": i,
                    "method": "gettxout",
                    "params": [txid, vout, false]
                })
            })
            .collect();
        const LIMIT: usize = 2 * 1024 * 1024;
        let bytes = self
            .send_rpc_bytes_with_limit(
                "gettxout",
                &Value::Array(batch),
                Some((LIMIT, false)),
            )
            .await?;
        let replies: Vec<TxOutBatchReply> = serde_json::from_slice(&bytes)
            .map_err(|e| StatsError::Rpc(e.to_string()))?;
        let mut out: Vec<Option<GetTxOutEntry>> = vec![None; outpoints.len()];
        for reply in replies {
            if reply.error.is_some() || reply.id >= out.len() {
                continue;
            }
            if let Some(res) = reply.result {
                if res.value.is_finite() && res.value >= 0.0 {
                    out[reply.id] = Some(GetTxOutEntry {
                        value_sats: (res.value * 100_000_000.0).round() as u64,
                        script_pub_key: res.script_pub_key,
                    });
                }
            }
        }
        Ok(out)
    }

    /// Check UTXO unspent status for a batch of output indices on one
    /// transaction via a single JSON-RPC batch of `gettxout(txid, n, true)`
    /// (`include_mempool = true`). Returns `vout -> true` (currently unspent in
    /// the UTXO set or mempool) and `vout -> false` (spent). Entries whose
    /// individual RPC reply errored are omitted so callers never guess.
    pub(crate) async fn check_outputs_unspent_batch(
        &self,
        txid: &str,
        vouts: &[u32],
    ) -> Result<std::collections::HashMap<u32, bool>, StatsError> {
        let mut map = std::collections::HashMap::new();
        if vouts.is_empty() {
            return Ok(map);
        }
        #[derive(Deserialize)]
        struct TxOutPresenceReply {
            id: usize,
            #[serde(default)]
            result: Option<Value>,
            #[serde(default)]
            error: Option<Value>,
        }
        let batch: Vec<Value> = vouts
            .iter()
            .enumerate()
            .map(|(i, &vout)| {
                json!({
                    "jsonrpc": "1.0",
                    "id": i,
                    "method": "gettxout",
                    "params": [txid, vout, true]
                })
            })
            .collect();
        const LIMIT: usize = 2 * 1024 * 1024;
        let bytes = self
            .send_rpc_bytes_with_limit(
                "gettxout",
                &Value::Array(batch),
                Some((LIMIT, false)),
            )
            .await?;
        let replies: Vec<TxOutPresenceReply> =
            serde_json::from_slice(&bytes)
                .map_err(|e| StatsError::Rpc(e.to_string()))?;
        for reply in replies {
            if reply.error.is_some() {
                continue;
            }
            if let Some(&vout) = vouts.get(reply.id) {
                let is_unspent =
                    reply.result.as_ref().is_some_and(|v| !v.is_null());
                map.insert(vout, is_unspent);
            }
        }
        Ok(map)
    }

    /// Fetch full block JSON at verbosity 3 (includes `vin[].prevout` and
    /// per-tx `fee`, available on Bitcoin Core >= 24.0). Kept separate from
    /// `get_block_fresh` (verbosity 2) so Lookout v2 does not conflict with
    /// Observatory `parse_block_value` changes.
    pub async fn get_block_v3(
        &self,
        hash: &str,
    ) -> Result<serde_json::Value, StatsError> {
        let timeout = self.request_timeout.max(Self::VERBOSE_BLOCK_RPC_TIMEOUT);
        self.call_with_timeout(
            "getblock",
            &[json!(hash), json!(3)],
            Some(timeout),
        )
        .await
    }

    /// Fetch raw serialized block hex (`getblock(hash, 0)`). Used by node-backed
    /// raw-vs-v3 parity tests.
    /// Fetch Core's `getblockstats(height, ["feerate_percentiles"])` array
    /// (`[p10, p25, p50, p75, p90]` in truncated integer sat/vB) for parity checks.
    pub async fn get_block_feerate_percentiles(
        &self,
        height: u64,
    ) -> Result<[u64; 5], StatsError> {
        let v = self
            .call(
                "getblockstats",
                &[json!(height), json!(["feerate_percentiles"])],
            )
            .await?;
        let arr = v["feerate_percentiles"].as_array().ok_or_else(|| {
            StatsError::Rpc(
                "getblockstats missing feerate_percentiles array".into(),
            )
        })?;
        if arr.len() < 5 {
            return Err(StatsError::Rpc(
                "getblockstats feerate_percentiles shorter than 5".into(),
            ));
        }
        Ok([
            arr[0].as_u64().unwrap_or(0),
            arr[1].as_u64().unwrap_or(0),
            arr[2].as_u64().unwrap_or(0),
            arr[3].as_u64().unwrap_or(0),
            arr[4].as_u64().unwrap_or(0),
        ])
    }

    pub async fn get_block_raw_hex(
        &self,
        hash: &str,
    ) -> Result<String, StatsError> {
        let v = self.call("getblock", &[json!(hash), json!(0)]).await?;
        v.as_str().map(str::to_string).ok_or_else(|| {
            StatsError::Rpc(
                "getblock verbosity 0 did not return a string".into(),
            )
        })
    }

    /// Look up a single UTXO's `scriptPubKey.hex` via `gettxout(..., false)`
    /// (confirmed chainstate only). Using `include_mempool = false` is required
    /// because the live ZMQ whale tx calling this has already entered the
    /// mempool and spent `(txid, vout)`; `include_mempool = true` would hide it
    /// and return `null`.
    pub async fn get_txout_spk_hex(
        &self,
        txid: &str,
        vout: u32,
    ) -> Result<Option<String>, StatsError> {
        Ok(self
            .get_txout_prevout_meta(txid, vout)
            .await?
            .map(|m| m.spk_hex))
    }

    /// Look up a confirmed UTXO's prevout metadata (`scriptPubKey.hex`,
    /// `scriptPubKey.type`, `value`, `confirmations`, `coinbase`) in a single
    /// `gettxout(..., false)` call. Used by live ZMQ whale self-change
    /// subtraction and P2PK / Satoshi-era dormant coin wake detection.
    pub async fn get_txout_prevout_meta(
        &self,
        txid: &str,
        vout: u32,
    ) -> Result<Option<TxOutPrevoutMeta>, StatsError> {
        let res = self
            .call("gettxout", &[json!(txid), json!(vout), json!(false)])
            .await?;
        if res.is_null() {
            return Ok(None);
        }
        let Some(spk_hex) = res["scriptPubKey"]["hex"].as_str() else {
            return Ok(None);
        };
        let spk_type = res["scriptPubKey"]["type"]
            .as_str()
            .unwrap_or("nonstandard")
            .to_string();
        let value_sats = res["value"]
            .as_f64()
            .map(|v| (v * 100_000_000.0).round().max(0.0) as u64)
            .unwrap_or(0);
        let confirmations = res["confirmations"].as_u64().unwrap_or(0);
        let coinbase = res["coinbase"].as_bool().unwrap_or(false);
        Ok(Some(TxOutPrevoutMeta {
            spk_hex: spk_hex.to_string(),
            spk_type,
            value_sats,
            confirmations,
            coinbase,
        }))
    }

    /// Fetch BTC/USD price from mempool.space API with a tight 5s timeout so
    /// an external API stall can never cascade into `/api/stats/live` hangs.
    pub async fn fetch_price(&self) -> Result<PriceInfo, StatsError> {
        let resp = self
            .client
            .get("https://mempool.space/api/v1/prices")
            .timeout(Duration::from_secs(5))
            .send()
            .await?;
        if !resp.status().is_success() {
            return Err(StatsError::Rpc(format!(
                "mempool.space price API returned {}",
                resp.status()
            )));
        }
        let price: PriceInfo = resp.json().await?;
        self.price_slot.seed(price.clone());
        Ok(price)
    }

    /// Fetch BTC/USD price via `CachedSlot` SWR (60s TTL + stale-on-error) so
    /// `/api/stats/live` and `fetch_live_stats` never block on `mempool.space`
    /// once warm and gracefully serve the last known price during outages.
    pub async fn fetch_price_cached_swr(
        &self,
    ) -> Result<(PriceInfo, bool), StatsError> {
        let client = self.client.clone();
        self.price_slot
            .get_or_fetch_swr(Duration::from_secs(60), move || async move {
                let resp = client
                    .get("https://mempool.space/api/v1/prices")
                    .timeout(Duration::from_secs(5))
                    .send()
                    .await?;
                if !resp.status().is_success() {
                    return Err(StatsError::Rpc(format!(
                        "mempool.space price API returned {}",
                        resp.status()
                    )));
                }
                let price: PriceInfo = resp.json().await?;
                Ok(price)
            })
            .await
    }

    /// Seed the SWR price slot from an externally fetched price.
    pub fn seed_price_cache(&self, price: PriceInfo) {
        self.price_slot.seed(price);
    }

    /// Fetch full historical daily BTC/USD prices from blockchain.info.
    /// Returns Vec of (timestamp_ms, price_usd) covering all available history.
    pub async fn fetch_price_history_all(
        &self,
    ) -> Result<Vec<(u64, f64)>, StatsError> {
        let url =
            "https://api.blockchain.info/charts/market-price?timespan=all&format=json";
        let resp = self.client.get(url).send().await?;

        if !resp.status().is_success() {
            return Err(StatsError::Rpc(format!(
                "blockchain.info returned {}",
                resp.status()
            )));
        }

        // Read as text and parse explicitly, rather than `resp.json()`.
        //
        // A 200 from this endpoint does not guarantee JSON: it can carry a
        // rate-limit notice, an interstitial page, or compressed bytes we did
        // not ask for. `resp.json()` collapses every one of those into
        // reqwest's "error decoding response body", which says nothing about
        // what arrived, and the caller then logs a generic 500. Diagnosing the
        // 2026-09-08 outage took several round trips for exactly that reason.
        // Quoting a prefix of the body makes the next failure self-explaining.
        let content_type = resp
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("(none)")
            .to_string();
        let encoding = resp
            .headers()
            .get(reqwest::header::CONTENT_ENCODING)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("identity")
            .to_string();
        let text = resp.text().await?;
        let body: serde_json::Value =
            serde_json::from_str(&text).map_err(|e| {
                StatsError::Rpc(format!(
                    "blockchain.info body is not JSON ({e}); \
                     content-type={content_type} \
                     content-encoding={encoding} len={} \
                     first 200 chars: {:?}",
                    text.len(),
                    text.chars().take(200).collect::<String>()
                ))
            })?;
        let values = body["values"].as_array().ok_or_else(|| {
            StatsError::Rpc(format!(
                "blockchain.info JSON has no values array; top-level keys: {:?}",
                body.as_object()
                    .map(|o| o.keys().cloned().collect::<Vec<_>>())
                    .unwrap_or_default()
            ))
        })?;

        let result: Vec<(u64, f64)> = values
            .iter()
            .filter_map(|p| {
                let obj = p.as_object()?;
                let ts = obj.get("x")?.as_u64()?;
                let price = obj.get("y")?.as_f64()?;
                Some((ts * 1000, price))
            })
            .collect();

        Ok(result)
    }
}

#[cfg(test)]
mod raw_parity {
    use super::*;
    use bitcoin::ScriptBuf;

    /// Heights chosen for the awkward cases, not for coverage.
    ///
    /// A uniform sample is almost all modern P2WPKH-heavy blocks and would
    /// miss every format transition. These are the places where a parser is
    /// most likely to disagree with Core: before BIP34 put height in the
    /// coinbase, the 2015 stress test, the first SegWit and Taproot blocks,
    /// the first inscription and the first Runes block, either side of the
    /// OP_RETURN rule change at ~942,000, and the largest block in the chain.
    const HEIGHTS: &[u64] = &[
        1, 57043, 170000, 227835, 227836, 227837, 278000, 364292, 367853,
        481823, 481824, 481825, 709631, 709632, 709633, 767430, 775000, 836964,
        839842, 840000, 892279, 900000, 930000, 941999, 942000, 942001, 960000,
        968000,
        // Recent blocks, and not for coverage. Without these the sample held
        // no pay-to-anchor outputs and no OP_RETURN above 83 bytes, so
        // `p2a_count`, `op_return_max_bytes` and `op_return_over_80_count`
        // compared zero against zero and asserted nothing. Both phenomena
        // post-date 968,000.
        969000, 970000, 970500, 970800,
        // Added 2026-10-11 after an independent review found a classifier
        // disagreement the 28-block sample could not see. 181,732 carries
        // three outputs that embed text where a public key belongs, which
        // Core calls `nonstandard` and a shape-only check called `pubkey`.
        // 244,591 carries a 137-byte OP_RETURN, which disproves the claim
        // that 83 bytes was an absolute ceiling before v30.
        181732, 244591,
        // Broader era coverage, since the sample was thin between 2012 and
        // 2015 and held almost no P2PK or bare multisig.
        1000, 120000, 200000, 230000, 300000, 350000, 400000, 500000, 600000,
        650000, 800000, 850000, 880000,
    ];

    fn rpc_from_env() -> Option<BitcoinRpc> {
        let url = std::env::var("BITCOIN_STATS_RPC_URL").ok()?;
        let user = std::env::var("BITCOIN_STATS_RPC_USER").ok()?;
        let pass = std::env::var("BITCOIN_STATS_RPC_PASSWORD").ok()?;
        // Generous, because the verbosity-2 side of the comparison is the
        // slow one: the largest blocks exceed the production 30s timeout on
        // their own.
        Some(BitcoinRpc::with_timeout(
            url,
            user,
            pass,
            Duration::from_secs(300),
        ))
    }

    /// Fields a raw block cannot carry, because Core derives them from its
    /// undo data rather than from the block. Compared and reported, never
    /// asserted, and a sweep over this path must not write their columns.
    fn fee_derived(name: &str) -> bool {
        matches!(
            name,
            "total_fees"
                | "median_fee"
                | "median_fee_rate"
                | "fee_rate_p10"
                | "fee_rate_p25"
                | "fee_rate_p75"
                | "fee_rate_p90"
                | "max_tx_fee"
                | "inscription_fees"
                | "runes_fees"
                | "protocol_overlap_fees"
                | "weighted_fee_rate_p10"
                | "weighted_fee_rate_p25"
                | "weighted_median_fee_rate"
                | "weighted_fee_rate_p75"
                | "weighted_fee_rate_p90"
                | "total_input_value"
        )
    }

    /// Every field of two `Block`s, as (name, json) pairs, so the comparison
    /// is exhaustive by construction. Adding a column to `Block` makes it
    /// compared here without anyone remembering to.
    fn fields(b: &Block) -> Vec<(String, Value)> {
        let v = serde_json::to_value(b).expect("Block serializes");
        match v {
            Value::Object(m) => m.into_iter().collect(),
            _ => panic!("Block is not an object"),
        }
    }

    /// Independent oracle: the new columns computed from the node by a
    /// second implementation, compared against what the parser produces.
    ///
    /// `raw_matches_json` cannot do this job. For nine of the ten new columns
    /// both of its paths run the same `parse_block_value`, so a wrong
    /// threshold or a wrong population is wrong identically on both sides and
    /// passes green. The fixture is built by a Python implementation written
    /// from each column's definition rather than from this code, and carries
    /// both population variants so the coinbase question is visible rather
    /// than assumed.
    ///
    /// ```text
    /// cargo test --features ssr oracle_new_columns -- --ignored --nocapture
    /// ```
    #[tokio::test]
    #[ignore]
    async fn oracle_new_columns() {
        let rpc = rpc_from_env().expect("env");
        let path = std::env::var("ORACLE_FIXTURE")
            .unwrap_or_else(|_| "/tmp/claude-1000/oracle.json".into());
        let raw = std::fs::read_to_string(&path).expect("oracle fixture");
        let fx: Value = serde_json::from_str(&raw).expect("fixture json");

        // This gate passed on a fixture of `{}` until 2026-10-11, checking
        // zero heights and zero values, and it accepted *either* population
        // for every field, which is the exact regression it exists to catch.
        // An independent review demonstrated both. The floor and the required
        // heights below are what stop it being vacuous again.
        let n = fx.as_object().map(|o| o.len()).unwrap_or(0);
        assert!(
            n >= 10,
            "oracle fixture holds {n} heights; too few to assert anything"
        );
        for required in ["1", "57043", "970800"] {
            assert!(
                fx.get(required).is_some(),
                "oracle fixture is missing height {required}, which is the \
                 case that gives this gate its meaning"
            );
        }

        println!(
            "{:>8} {:>22} {:>12} {:>12} {:>12}",
            "height", "column", "ours", "oracle_nocb", "oracle_all"
        );
        // Fields whose population is every output, coinbase included. The
        // rest are non-coinbase by design; see the parser for each decision.
        const ALL_OUTPUT_FIELDS: &[&str] =
            &["p2a_count", "p2pk_value", "p2tr_value", "multisig_value"];

        let mut disagree_both = Vec::new();
        for (h, v) in fx.as_object().expect("obj") {
            let height: u64 = h.parse().unwrap();
            let hash = rpc.get_block_hash(height).await.unwrap();
            let b = rpc.get_block_fresh(&hash).await.unwrap();
            let pairs: &[(&str, u64, &str)] = &[
                ("p2a_count", b.p2a_count, "p2a"),
                ("op_return_max_bytes", b.op_return_max_bytes, "or_max"),
                (
                    "op_return_over_80_count",
                    b.op_return_over_80_count,
                    "or_gt83",
                ),
                ("tx_v1_count", b.tx_v1_count, "v1"),
                ("tx_v2_count", b.tx_v2_count, "v2"),
                ("tx_v3_count", b.tx_v3_count, "v3"),
                ("p2pk_value", b.p2pk_value, "p2pk_val"),
                ("p2tr_value", b.p2tr_value, "p2tr_val"),
                ("multisig_value", b.multisig_value, "ms_val"),
                ("brc20_bytes", b.brc20_bytes, "brc20_bytes"),
            ];
            for (name, ours, key) in pairs {
                // Missing keys must not read as zero, or a fixture that
                // simply lacks a field silently agrees with everything.
                let nocb = v["nocb"][key].as_u64().unwrap_or_else(|| {
                    panic!("fixture height {height} has no nocb.{key}")
                });
                let all = v["all"][key].as_u64().unwrap_or_else(|| {
                    panic!("fixture height {height} has no all.{key}")
                });
                if *ours != nocb || nocb != all {
                    println!("{height:>8} {name:>22} {ours:>12} {nocb:>12} {all:>12}");
                }
                // One population per field, named here, rather than "either
                // will do". `p2pk_value` matching `nocb` is precisely the bug
                // that shipped: 0 where the answer was 50 BTC.
                let want = if ALL_OUTPUT_FIELDS.contains(name) {
                    all
                } else {
                    nocb
                };
                if *ours != want {
                    disagree_both.push(format!(
                        "height {height} {name}: ours={ours} expected={want} \
                         (nocb={nocb} all={all})"
                    ));
                }
            }
        }
        println!("\nrows above are where ours != nocb, or the two populations differ");
        assert!(
            disagree_both.is_empty(),
            "parser disagrees with the population each field is supposed \
             to measure:\n  {}",
            disagree_both.join("\n  ")
        );
    }

    /// Our script classifier must agree with Core's, script for script.
    ///
    /// The spike this replaces sampled 2,459 outputs and **printed** its
    /// disagreement count rather than asserting it, so it could not fail. Its
    /// fixture also held only three `pubkey` scripts, which is why it missed
    /// that `rust-bitcoin`'s `is_p2pk` checks shape without validating the
    /// key header: the 2012-era outputs embedding text where a key belongs
    /// match the shape exactly and Core calls them `nonstandard`.
    ///
    /// The fixture is (script hex, Core's label) from real blocks spanning
    /// 2009 to 2026, weighted toward the rare types rather than uniformly,
    /// plus adversarial scripts labelled by Core's own `decodescript`.
    ///
    /// ```text
    /// cargo test --features ssr the_classifier_agrees_with_core -- --ignored --nocapture
    /// ```
    #[test]
    #[ignore]
    fn the_classifier_agrees_with_core() {
        use bitcoin::hex::FromHex;
        use std::collections::BTreeMap;

        let path = std::env::var("SCRIPT_ORACLE")
            .unwrap_or_else(|_| "/tmp/claude-1000/script_oracle.json".into());
        let raw = std::fs::read_to_string(&path)
            .unwrap_or_else(|e| panic!("fixture {path}: {e}"));
        let rows: Vec<Value> =
            serde_json::from_str(&raw).expect("fixture json");
        assert!(
            rows.len() > 500,
            "fixture holds only {} scripts; too small to mean anything",
            rows.len()
        );

        // Core labels we do not model, every one of which our `_` arm sends
        // to `unknown_script_count` exactly as Core's would. Agreeing on the
        // bucket is what matters, not on the string.
        let unmodelled = |t: &str| {
            matches!(t, "nonstandard" | "witness_unknown" | "witness_v1_anchor")
        };

        let mut agree: BTreeMap<String, u64> = BTreeMap::new();
        let mut bad: Vec<String> = Vec::new();
        for r in &rows {
            let core = r["type"].as_str().unwrap_or("?");
            let hex = r["hex"].as_str().unwrap_or("");
            let bytes = Vec::<u8>::from_hex(hex).expect("fixture hex");
            let script = ScriptBuf::from_bytes(bytes);
            let mine = script_type(&script);
            let ok = mine == core || (unmodelled(core) && mine == "other");
            if ok {
                *agree.entry(core.to_string()).or_default() += 1;
            } else {
                bad.push(format!("core={core:<18} ours={mine:<18} {hex}"));
            }
        }
        println!("\nagreed:");
        for (t, n) in &agree {
            println!("  {n:6}  {t}");
        }
        assert!(
            bad.is_empty(),
            "{} of {} scripts classified differently from Core:\n  {}",
            bad.len(),
            rows.len(),
            bad.join("\n  ")
        );
        println!("\n{} scripts, zero disagreements", rows.len());
    }

    /// Coinbase outputs are classified, and the classified types plus
    /// OP_RETURN account for every output in a block.
    ///
    /// Two properties, checked against the node rather than against
    /// ourselves. The early chain is the case that matters: block 1 is a
    /// single P2PK coinbase output and used to report nothing at all.
    #[tokio::test]
    #[ignore]
    async fn the_classified_types_account_for_every_output() {
        let rpc = rpc_from_env().expect("env");
        for h in [1u64, 57043, 170000, 481824, 900000, 970800] {
            let hash = rpc.get_block_hash(h).await.unwrap();
            let b = rpc.get_block_fresh(&hash).await.unwrap();
            // Core's own count of OP_RETURN outputs, which sit inside
            // `output_count` but outside the nine classified types.
            let blk = rpc
                .call("getblock", &[json!(hash), json!(2)])
                .await
                .unwrap();
            let nulldata: u64 = blk["tx"]
                .as_array()
                .unwrap()
                .iter()
                .flat_map(|t| t["vout"].as_array().unwrap())
                .filter(|v| {
                    v["scriptPubKey"]["type"].as_str() == Some("nulldata")
                })
                .count() as u64;
            let classified = b.p2pk_count
                + b.p2pkh_count
                + b.p2sh_count
                + b.p2wpkh_count
                + b.p2wsh_count
                + b.p2tr_count
                + b.multisig_count
                // `p2a_count` is deliberately absent: it is a subset of
                // `unknown_script_count` until the chart denominators carry
                // it, so adding it here would double-count anchors.
                + b.unknown_script_count;
            println!(
                "h={h:>7} output_count={:>6} classified={classified:>6}                  p2pk={:>5} p2a={:>5} unknown={:>5}",
                b.output_count, b.p2pk_count, b.p2a_count, b.unknown_script_count
            );
            assert_eq!(
                classified + nulldata,
                b.output_count,
                "height {h}: the nine classified types plus OP_RETURN outputs must account for every output in the block"
            );
        }
        // Anchors are a subset of the unknown bucket, not a sibling of it.
        // This is the invariant that makes the sum above correct, and it is
        // what must be removed when anchors become a ninth classified type.
        for h in [970800u64, 969000] {
            let hash = rpc.get_block_hash(h).await.unwrap();
            let b = rpc.get_block_fresh(&hash).await.unwrap();
            assert!(
                b.p2a_count > 0,
                "height {h} should carry anchors, or this asserts nothing"
            );
            assert!(
                b.p2a_count <= b.unknown_script_count,
                "height {h}: p2a_count {} exceeds unknown_script_count {}, \
                 so anchors are no longer a subset",
                b.p2a_count,
                b.unknown_script_count
            );
        }

        // Block 1 is one P2PK coinbase output and nothing else. Before
        // coinbase outputs were classified this reported zero.
        let hash = rpc.get_block_hash(1).await.unwrap();
        let b = rpc.get_block_fresh(&hash).await.unwrap();
        assert_eq!(b.p2pk_count, 1, "block 1 is a single P2PK coinbase output");
        assert_eq!(b.output_count, 1, "and it is the block's only output");
        assert_eq!(b.p2pk_value, 5_000_000_000, "worth the 50 BTC subsidy");
    }

    /// What the sweep will write, checked against the node before 970,000
    /// rows are rewritten.
    ///
    /// **This is the gate the sweep's purpose demanded and did not have.**
    /// `raw_matches_json` compares a fresh JSON parse against a fresh raw
    /// parse; both run `parse_block_value`, so both apply the *current* rule
    /// and agree. Nothing was checking that the current rule is the right one
    /// against the chain, nor what the sweep would do to the stored values.
    ///
    /// For every column whose meaning this change moves, the expectation is
    /// computed here from Core's own classification rather than from our
    /// parser, and asserted. The stored value is read alongside and reported,
    /// so the size and shape of the rewrite is visible in advance.
    ///
    /// ```text
    /// set -a; source .env; set +a
    /// cargo test --features ssr what_the_sweep_will_write -- --ignored --nocapture
    /// ```
    #[tokio::test]
    #[ignore]
    async fn what_the_sweep_will_write() {
        let rpc = rpc_from_env().expect("env");
        let conn = rusqlite::Connection::open_with_flags(
            "bitcoin_stats.db",
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )
        .expect("bitcoin_stats.db");

        // Dense either side of the OP_RETURN rule boundary, measured between
        // 941,875 and 942,171, plus every era and the awkward blocks.
        let mut heights: Vec<u64> = vec![
            1, 1000, 57043, 120000, 170000, 181732, 200000, 244591, 278000,
            350000, 400000, 481824, 500000, 600000, 709632, 767430, 800000,
            840000, 900000, 930000, 960000, 968000, 970800,
        ];
        heights.extend((941_800..=942_300).step_by(50));
        // Named by the third independent review: 470,000 carries a coinbase
        // OP_RETURN that is `nonstandard` yet unspendable, and the other
        // three are the consensus exceptions where a coinbase adds no UTXO.
        heights.extend([0u64, 91_842, 91_880, 470_000]);
        heights.sort_unstable();

        // The witness commitment is an OP_RETURN the parser deliberately
        // never counts, in either rule.
        const COMMIT: &str = "6a24aa21a9ed";

        let mut mismatches: Vec<String> = Vec::new();
        let mut op_return_delta = 0i64;
        let mut output_delta = 0i64;
        let mut rows = 0u64;

        for h in heights {
            let hash = rpc.get_block_hash(h).await.unwrap();
            let blk = rpc
                .call("getblock", &[json!(hash), json!(2)])
                .await
                .unwrap();
            let got = rpc.get_block_raw(&hash, h).await.unwrap();

            // ---- expectation, from Core's labels only ----
            let txs = blk["tx"].as_array().unwrap();
            let mut want: std::collections::BTreeMap<&str, u64> =
                Default::default();
            let mut want_or_count = 0u64;
            let mut want_or_bytes = 0u64;
            for (i, tx) in txs.iter().enumerate() {
                for vo in tx["vout"].as_array().unwrap() {
                    let spk = &vo["scriptPubKey"];
                    let ty = spk["type"].as_str().unwrap_or("?");
                    let hex = spk["hex"].as_str().unwrap_or("");
                    *want.entry("output_count").or_default() += 1;
                    match ty {
                        "pubkey" => *want.entry("p2pk").or_default() += 1,
                        "pubkeyhash" => *want.entry("p2pkh").or_default() += 1,
                        "scripthash" => *want.entry("p2sh").or_default() += 1,
                        "witness_v0_keyhash" => {
                            *want.entry("p2wpkh").or_default() += 1
                        }
                        "witness_v0_scripthash" => {
                            *want.entry("p2wsh").or_default() += 1
                        }
                        "witness_v1_taproot" => {
                            *want.entry("p2tr").or_default() += 1
                        }
                        "multisig" => *want.entry("multisig").or_default() += 1,
                        // Anchors are still a subset of the unknown bucket.
                        "anchor" => {
                            *want.entry("p2a").or_default() += 1;
                            *want.entry("unknown").or_default() += 1;
                        }
                        "nulldata" => {
                            // Non-coinbase only, commitment excluded: the
                            // rule the sweep exists to apply everywhere.
                            if i > 0 && !hex.starts_with(COMMIT) {
                                want_or_count += 1;
                                want_or_bytes += (hex.len() / 2) as u64;
                            }
                        }
                        _ => *want.entry("unknown").or_default() += 1,
                    }
                }
            }
            let g = |k: &str| want.get(k).copied().unwrap_or(0);

            // UTXO growth, compared against Core's own answer.
            //
            // This previously recomputed `outputs - nulldata - inputs` from
            // Core's labels, which is the same wrong spendability assumption
            // the code had, so the gate agreed with the bug. An independent
            // review passed height 470,000 through it unchanged despite a
            // proven disagreement, and made all five gates pass an erroneous
            // parser by doubling one column and subtracting it from another,
            // because only the combination was asserted.
            //
            // So: ask `getblockstats`, and assert the inputs to the formula
            // independently as well as its result.
            let stats = rpc.call("getblockstats", &[json!(h)]).await.unwrap();
            let core_utxo = stats["utxo_increase_actual"].as_i64().unwrap();

            let want_unspendable: u64 = txs
                .iter()
                .flat_map(|t| t["vout"].as_array().unwrap())
                .filter(|v| {
                    v["scriptPubKey"]["hex"]
                        .as_str()
                        .map(is_unspendable)
                        .unwrap_or(false)
                })
                .count() as u64;
            let want_spent: u64 = txs
                .iter()
                .skip(1)
                .map(|t| t["vin"].as_array().unwrap().len() as u64)
                .sum();

            // Each component on its own, so two errors cannot cancel.
            for (name, ours, expected) in [
                (
                    "unspendable_output_count",
                    got.unspendable_output_count,
                    want_unspendable,
                ),
                ("input_count", got.input_count, want_spent),
            ] {
                if ours != expected {
                    mismatches.push(format!(
                        "height {h:>7} {name:<22} parser={ours} node={expected}"
                    ));
                }
            }

            const NO_UTXO_FROM_COINBASE: &[u64] = &[0, 91_842, 91_880];
            let adjust = i64::from(NO_UTXO_FROM_COINBASE.contains(&h))
                * got.coinbase_output_count as i64;
            let ours_utxo = got.output_count as i64
                - got.unspendable_output_count as i64
                - got.input_count as i64
                - adjust;
            if ours_utxo != core_utxo {
                mismatches.push(format!(
                    "height {h:>7} utxo_increase_actual   formula={ours_utxo} core={core_utxo}"
                ));
            }

            let checks: &[(&str, u64, u64)] = &[
                ("output_count", got.output_count, g("output_count")),
                ("p2pk_count", got.p2pk_count, g("p2pk")),
                ("p2pkh_count", got.p2pkh_count, g("p2pkh")),
                ("p2sh_count", got.p2sh_count, g("p2sh")),
                ("p2wpkh_count", got.p2wpkh_count, g("p2wpkh")),
                ("p2wsh_count", got.p2wsh_count, g("p2wsh")),
                ("p2tr_count", got.p2tr_count, g("p2tr")),
                ("multisig_count", got.multisig_count, g("multisig")),
                (
                    "unknown_script_count",
                    got.unknown_script_count,
                    g("unknown"),
                ),
                ("p2a_count", got.p2a_count, g("p2a")),
                ("op_return_count", got.op_return_count, want_or_count),
                ("op_return_bytes", got.op_return_bytes, want_or_bytes),
                // Serialized witness bytes, derived from Core's own size and
                // weight rather than from the witness arrays it reports.
                // `size - (weight - size) / 3` is the witness portion by
                // definition, and it counts the empty stacks Core omits from
                // `txinwitness`.
                (
                    "witness_bytes",
                    got.witness_bytes,
                    txs.iter()
                        .skip(1)
                        .map(|t| {
                            let sz = t["size"].as_u64().unwrap_or(0);
                            let wt = t["weight"].as_u64().unwrap_or(0);
                            sz.saturating_sub(wt.saturating_sub(sz) / 3)
                        })
                        .sum::<u64>(),
                ),
                // A coinbase is a transaction, so it counts toward the
                // block's largest.
                (
                    "largest_tx_size",
                    got.largest_tx_size,
                    txs.iter()
                        .map(|t| t["size"].as_u64().unwrap_or(0))
                        .max()
                        .unwrap_or(0),
                ),
                (
                    "coinbase_output_count",
                    got.coinbase_output_count,
                    txs[0]["vout"].as_array().unwrap().len() as u64,
                ),
            ];
            for (name, ours, expected) in checks {
                if ours != expected {
                    mismatches.push(format!(
                        "height {h:>7} {name:<22} parser={ours} node={expected}"
                    ));
                }
            }

            // ---- what the rewrite does to the stored row ----
            let stored: (i64, i64, i64) = conn
                .query_row(
                    "SELECT op_return_count, output_count, backfill_version \
                     FROM blocks WHERE height = ?1",
                    [h],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )
                .unwrap_or((-1, -1, -1));
            if stored.0 >= 0 {
                rows += 1;
                op_return_delta += got.op_return_count as i64 - stored.0;
                output_delta += got.output_count as i64 - stored.1;
            }
        }

        println!(
            "\nsampled {rows} stored rows\n  op_return_count total change: \
             {op_return_delta:+}\n  output_count total change:    {output_delta:+}"
        );
        assert!(
            mismatches.is_empty(),
            "the parser disagrees with the node on {} value(s); the sweep \
             would write these:\n  {}",
            mismatches.len(),
            mismatches.join("\n  ")
        );
    }

    /// A bounded dry run of the sweep, against a copy of the real database.
    ///
    /// Everything else proves the raw writer's SQL *cannot* reach the fee
    /// columns. This proves the writer *does not*, by running it and reading
    /// the rows back. It also exercises `init_schema` against the schema
    /// actually on disk, which is the only way the dead daily migration was
    /// visible: a freshly created database takes the CREATE TABLE path and
    /// looks fine.
    ///
    /// Copy the database first; this writes.
    ///
    /// ```text
    /// cp bitcoin_stats.db "$TMPDIR/dry.db"
    /// set -a; source .env; set +a
    /// SWEEP_DRY_DB="$TMPDIR/dry.db" \
    ///   cargo test --features ssr the_sweep_dry_run -- --ignored --nocapture
    /// ```
    #[tokio::test]
    #[ignore]
    async fn the_sweep_dry_run() {
        let path = match std::env::var("SWEEP_DRY_DB") {
            Ok(p) => p,
            Err(_) => panic!("set SWEEP_DRY_DB to a COPY of the database"),
        };
        assert!(
            !path.ends_with("bitcoin_stats.db"),
            "refusing to run against what looks like the live database"
        );
        let rpc = rpc_from_env().expect("env");

        // `open_pool` runs `init_schema`, so the migrations are under test
        // here too, against a real schema rather than an empty one.
        let pool = crate::stats::db::open_pool(std::path::Path::new(&path), 2)
            .expect("open the copy");
        let conn = pool.get().expect("conn");

        // Rows the sweep will actually change, not whichever come first.
        //
        // `heights_needing_backfill` returns newest-first, and the newest
        // rows here already carried post-sweep values: written at v13
        // semantics by a server start, then reset to v12. Sweeping them was a
        // no-op, so "fees preserved" and "rollup refreshed" were both
        // satisfied by nothing happening. Picking rows still on the old
        // semantics is what makes this test mean anything.
        let heights: Vec<u64> = {
            let mut st = conn
                .prepare(
                    "SELECT height FROM blocks WHERE backfill_version <= 11 \
                     ORDER BY height DESC LIMIT 40",
                )
                .unwrap();
            st.query_map([], |r| r.get::<_, u64>(0))
                .unwrap()
                .filter_map(Result::ok)
                .collect()
        };
        let outputs_before: Vec<(u64, u64)> = heights
            .iter()
            .map(|h| {
                let v: u64 = conn
                    .query_row(
                        "SELECT output_count FROM blocks WHERE height = ?1",
                        [*h],
                        |r| r.get(0),
                    )
                    .unwrap();
                (*h, v)
            })
            .collect();
        assert!(
            heights.len() >= 20,
            "expected work to do, got {}",
            heights.len()
        );

        // Fee columns before, for exactly the rows about to be rewritten.
        let fee_cols = "median_fee, median_fee_rate, fee_rate_p10, fee_rate_p25, \
                        fee_rate_p75, fee_rate_p90, max_tx_fee, inscription_fees, \
                        runes_fees";
        let snapshot = |c: &rusqlite::Connection, h: u64| -> Vec<f64> {
            c.query_row(
                &format!("SELECT {fee_cols} FROM blocks WHERE height = ?1"),
                [h],
                |r| {
                    Ok((0..9)
                        .map(|i| r.get::<_, f64>(i).unwrap_or(-1.0))
                        .collect::<Vec<f64>>())
                },
            )
            .unwrap_or_default()
        };
        let before: Vec<(u64, Vec<f64>)> =
            heights.iter().map(|h| (*h, snapshot(&conn, *h))).collect();
        let nonzero_fees = before
            .iter()
            .filter(|(_, v)| v.iter().any(|x| *x > 0.0))
            .count();
        assert!(
            nonzero_fees >= 5,
            "only {nonzero_fees} sampled rows carry fee data, so preserving \
             it would prove nothing"
        );

        // Fetch and write exactly as the sweep does.
        let mut blocks = Vec::new();
        for h in &heights {
            blocks.push(
                rpc.fetch_block_raw_by_height(*h).await.expect("raw fetch"),
            );
        }
        for b in &blocks {
            assert_eq!(
                b.median_fee, 0,
                "raw blocks carry no fees by definition"
            );
        }
        crate::stats::db::update_block_extras_raw(&conn, &blocks)
            .expect("the raw writer");

        // Fees survived, version moved, structure was rewritten.
        let mut preserved = 0;
        for (h, was) in &before {
            let now = snapshot(&conn, *h);
            assert_eq!(
                *was, now,
                "height {h}: the sweep changed fee data it must not touch"
            );
            preserved += 1;
        }
        for h in &heights {
            let v: u64 = conn
                .query_row(
                    "SELECT backfill_version FROM blocks WHERE height = ?1",
                    [*h],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(
                v,
                crate::stats::db::BACKFILL_VERSION,
                "height {h} was not stamped as swept"
            );
        }
        let written: u64 = conn
            .query_row(
                "SELECT COUNT(*) FROM blocks WHERE height IN \
                 (SELECT height FROM blocks WHERE backfill_version = ?1)",
                [crate::stats::db::BACKFILL_VERSION],
                |r| r.get(0),
            )
            .unwrap();
        // The sweep must have actually changed something, or everything
        // below is satisfied by a no-op.
        let changed = outputs_before
            .iter()
            .filter(|(h, was)| {
                let now: u64 = conn
                    .query_row(
                        "SELECT output_count FROM blocks WHERE height = ?1",
                        [*h],
                        |r| r.get(0),
                    )
                    .unwrap();
                now != *was
            })
            .count();
        assert!(
            changed >= heights.len() / 2,
            "only {changed} of {} rows changed output_count; the sample is \
             already swept and this test asserts nothing",
            heights.len()
        );

        // The daily rollup must have been refreshed inside the writer's
        // transaction. Removing that call passed every gate until a review
        // demonstrated it, because nothing read daily_blocks back.
        let days: Vec<String> = {
            let mut st = conn
                .prepare(
                    "SELECT DISTINCT date(timestamp,'unixepoch') FROM blocks \
                     WHERE height IN (SELECT value FROM json_each(?1))",
                )
                .unwrap();
            let ids = serde_json::to_string(&heights).unwrap();
            let rows = st
                .query_map([ids], |r| r.get::<_, String>(0))
                .unwrap()
                .filter_map(Result::ok)
                .collect();
            rows
        };
        assert!(!days.is_empty(), "swept blocks resolved to no days");
        for day in &days {
            let (blocks_in_day, rolled): (u64, f64) = conn
                .query_row(
                    "SELECT (SELECT COUNT(*) FROM blocks WHERE \
                     date(timestamp,'unixepoch') = ?1), \
                     (SELECT avg_output_count FROM daily_blocks WHERE day = ?1)",
                    [day],
                    |r| Ok((r.get(0)?, r.get::<_, Option<f64>>(1)?.unwrap_or(-1.0))),
                )
                .unwrap_or((0, -1.0));
            let direct: f64 = conn
                .query_row(
                    "SELECT AVG(output_count) FROM blocks WHERE \
                     date(timestamp,'unixepoch') = ?1",
                    [day],
                    |r| r.get::<_, Option<f64>>(0).map(|v| v.unwrap_or(-1.0)),
                )
                .unwrap_or(-1.0);
            assert!(
                (rolled - direct).abs() < 0.001,
                "day {day}: daily_blocks holds avg_output_count {rolled} \
                 against {direct} aggregated directly from {blocks_in_day} \
                 blocks, so the rollup did not refresh"
            );
        }

        println!(
            "\ndry run: {} blocks swept, fee data preserved on {preserved} rows \
             ({nonzero_fees} of them carrying real fees), {written} rows now at \
             version {}, {} daily rollups verified against direct aggregation",
            heights.len(),
            crate::stats::db::BACKFILL_VERSION,
            days.len()
        );
    }

    /// A reorg cannot graft stale-fork data onto a canonical row.
    ///
    /// The sweep fetches by height and writes minutes later. If that height
    /// reorgs in between, `verify_recent_blocks` replaces the row, and a
    /// height-only WHERE would paste the stale fork's metrics onto it:
    /// canonical hash, canonical fees, wrong structure, stamped as swept, and
    /// invisible to the hash check because the hash was never wrong.
    ///
    /// Simulated rather than argued: take a real block, change the stored
    /// hash to stand for a reorged replacement, run the writer, and assert it
    /// touched nothing.
    #[tokio::test]
    #[ignore]
    async fn a_reorg_cannot_corrupt_a_swept_row() {
        let path = std::env::var("SWEEP_DRY_DB")
            .expect("set SWEEP_DRY_DB to a COPY of the database");
        assert!(
            !path.ends_with("bitcoin_stats.db"),
            "refusing the live database"
        );
        let rpc = rpc_from_env().expect("env");
        let pool = crate::stats::db::open_pool(std::path::Path::new(&path), 2)
            .expect("open the copy");
        let conn = pool.get().expect("conn");

        let h: u64 = conn
            .query_row("SELECT MAX(height) FROM blocks", [], |r| r.get(0))
            .unwrap();
        let block = rpc.fetch_block_raw_by_height(h).await.expect("fetch");

        // Stand in for a reorg: the row at this height now holds a different
        // block, exactly as it would after verify_recent_blocks replaced it.
        conn.execute(
            "UPDATE blocks SET hash = ?1, backfill_version = 0, output_count = \
             999999 WHERE height = ?2",
            rusqlite::params!["0000reorged", h],
        )
        .unwrap();

        crate::stats::db::update_block_extras_raw(&conn, &[block])
            .expect("writer must not error, only decline to match");

        let (ver, outs): (u64, u64) = conn
            .query_row(
                "SELECT backfill_version, output_count FROM blocks WHERE height = ?1",
                [h],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(
            outs, 999_999,
            "the writer overwrote a row whose hash had changed under it"
        );
        assert_eq!(
            ver, 0,
            "the row was stamped as swept despite not being written, so no \
             later pass would ever revisit it"
        );
        println!("\nreorged row at {h} left untouched and still eligible");
    }

    /// The three fixes made on 2026-10-11 after the fifth review, each
    /// pinned so reverting it fails here.
    ///
    /// Two of that review's four findings were defects in fixes from the
    /// review before it. Fixes need tests as much as features do.
    mod fifth_review_fixes {
        use super::*;

        /// The sweep resolves hashes fresh, not through the cache.
        ///
        /// A `getblockhash` issued before a reorg can land after
        /// `invalidate_block_caches` and reinstall the orphan. The sweep
        /// would then fetch the orphan, match the not-yet-repaired row, and
        /// stamp it swept. Poisoning the cache here stands in for that.
        #[tokio::test]
        #[ignore]
        async fn the_sweep_does_not_trust_the_hash_cache() {
            let rpc = rpc_from_env().expect("env");
            let h: u64 = 800_000;
            let canonical = rpc.get_block_hash_fresh(h).await.unwrap();

            // Warm the cache, then poison it the way a late response would.
            let _ = rpc.get_block_hash(h).await.unwrap();
            rpc.poison_block_hash_cache_for_test(h, "deadbeef".repeat(8));

            let got = rpc.fetch_block_raw_by_height(h).await.expect("fetch");
            assert_eq!(
                got.hash, canonical,
                "the sweep read a poisoned cache entry instead of asking the \
                 node, so a reorg could hand it an orphan block"
            );
        }

        /// A sweep against an unreachable node stops instead of spinning.
        ///
        /// The earlier guard only fired when a batch fetched blocks and wrote
        /// none. With every fetch failing, `blocks` is empty, the guard was
        /// skipped, and the loop retried with no backoff: a controlled
        /// responder saw 893 requests in 250ms.
        #[tokio::test]
        #[ignore]
        async fn a_dead_node_stops_the_sweep_rather_than_spinning() {
            let path = std::env::var("SWEEP_DRY_DB")
                .expect("set SWEEP_DRY_DB to a COPY of the database");
            assert!(!path.ends_with("bitcoin_stats.db"), "refusing live db");
            let pool =
                crate::stats::db::open_pool(std::path::Path::new(&path), 2)
                    .expect("open copy");
            // Port 1 refuses instantly, so every fetch fails.
            let dead = BitcoinRpc::new(
                "http://127.0.0.1:1/".into(),
                "x".into(),
                "x".into(),
            );
            let start = std::time::Instant::now();
            tokio::time::timeout(
                std::time::Duration::from_secs(120),
                crate::stats::ingest::backfill_extras(&dead, &pool),
            )
            .await
            .expect("the sweep must return, not spin until killed");
            println!(
                "\nsweep against a dead node returned in {:.1}s",
                start.elapsed().as_secs_f64()
            );
        }
    }

    /// The payout address is the coinbase's largest output, not its first.
    ///
    /// Measured against the node on 2026-11-17: over 120 blocks from
    /// 976,000 the first output was the largest only 66 times, so a
    /// first-output reading is wrong for 45% of modern blocks. Over 120
    /// blocks from 367,800 it was right 112 times, which is why spot
    /// checks in the 2015 era that motivated this column missed it.
    ///
    /// Both paths are checked. The raw sweep builds its own
    /// verbosity-2-shaped value, and an earlier version of this change
    /// emitted no address there at all while the JSON path worked.
    ///
    /// ```text
    /// set -a; source .env; set +a
    /// cargo test --features ssr payout_address_is_the_largest -- --ignored --nocapture
    /// ```
    #[tokio::test]
    #[ignore]
    async fn payout_address_is_the_largest_output() {
        let Some(rpc) = rpc_from_env() else {
            panic!("set BITCOIN_STATS_RPC_URL/USER/PASSWORD; source .env first")
        };
        // Heights chosen for shape, not for era: a bare-pubkey coinbase with
        // no address at all, the F2Pool blocks whose tag the matcher misses,
        // and multi-output modern blocks where the first output is not the
        // payout.
        let cases: &[(u64, &str)] = &[
            (1, ""),
            (360_138, "1KFHE7w8BhaENAswwryaoccDb6qcT6DbYY"),
            (367_853, "1KFHE7w8BhaENAswwryaoccDb6qcT6DbYY"),
            (367_885, "1KFHE7w8BhaENAswwryaoccDb6qcT6DbYY"),
        ];
        let mut bad = Vec::new();
        for &(h, want) in cases {
            let hash = rpc.get_block_hash(h).await.expect("getblockhash");
            let json = rpc.get_block_fresh(&hash).await.expect("verbosity 2");
            let raw = rpc.get_block_raw(&hash, h).await.expect("verbosity 0");
            println!(
                "  {h:>7}  json={:<44} raw={}",
                json.coinbase_payout_address, raw.coinbase_payout_address
            );
            if json.coinbase_payout_address != want {
                bad.push(format!(
                    "{h}: json gave {:?}, want {want:?}",
                    json.coinbase_payout_address
                ));
            }
            if raw.coinbase_payout_address != json.coinbase_payout_address {
                bad.push(format!(
                    "{h}: raw {:?} != json {:?}",
                    raw.coinbase_payout_address, json.coinbase_payout_address
                ));
            }
        }

        // And the property itself, over a live window: whatever is stored
        // must be the address of the largest coinbase output.
        let tip = rpc
            .get_blockchain_info_fresh()
            .await
            .expect("getblockchaininfo")
            .blocks;
        for h in (tip - 40)..tip {
            let hash = rpc.get_block_hash(h).await.expect("getblockhash");
            let b = rpc.get_block_raw(&hash, h).await.expect("verbosity 0");
            let v = rpc.get_block_fresh(&hash).await.expect("verbosity 2");
            if b.coinbase_payout_address != v.coinbase_payout_address {
                bad.push(format!("{h}: raw/json disagree"));
            }
        }
        assert!(bad.is_empty(), "{bad:#?}");
    }

    /// The raw path must agree with the verbosity-2 path on every column a
    /// sweep would write.
    ///
    /// ```text
    /// set -a; source .env; set +a
    /// cargo test --features ssr raw_matches_json -- --ignored --nocapture
    /// ```
    #[tokio::test]
    #[ignore]
    async fn raw_matches_json() {
        let Some(rpc) = rpc_from_env() else {
            panic!(
                "set BITCOIN_STATS_RPC_URL/USER/PASSWORD; source .env first"
            );
        };

        let mut mismatches: Vec<String> = Vec::new();
        let mut fee_gap: std::collections::BTreeSet<String> =
            Default::default();
        let mut checked = 0u64;

        for &h in HEIGHTS {
            let hash = rpc.get_block_hash(h).await.expect("getblockhash");
            let from_json =
                rpc.get_block_fresh(&hash).await.expect("verbosity 2");
            let from_raw =
                rpc.get_block_raw(&hash, h).await.expect("verbosity 0");

            for ((n1, v1), (n2, v2)) in
                fields(&from_json).into_iter().zip(fields(&from_raw))
            {
                assert_eq!(n1, n2, "field order diverged");
                checked += 1;
                if v1 == v2 {
                    continue;
                }
                if fee_derived(&n1) {
                    fee_gap.insert(n1);
                    continue;
                }
                // `difficulty` is compared within a few ULP, because our
                // own JSON parse is the inexact step.
                //
                // Probed 2026-10-10 at block 481,823. Core reports
                // 923233068448.9053 identically from getblockheader,
                // getblock verbosity 1 and verbosity 2, and
                // `core_difficulty` reproduces that double bit for bit. But
                // `serde_json` parses that text to 0x426ade9f54b41cf7 where
                // `str::parse::<f64>` gives 0x426ade9f54b41cf8, one ULP
                // higher and correct:
                //
                //     serde_json::from_str::<f64>("923233068448.9053")
                //         != "923233068448.9053".parse::<f64>()
                //
                // So the verbosity-2 path carries a value one ULP below the
                // truth and the raw path is the more accurate of the two.
                // An earlier version of this comment blamed Core for
                // disagreeing with itself across two RPCs. That was wrong: it
                // compared a string slice of the wire text against a parsed
                // value and charged our own rounding to the node.
                //
                // 1e-15 is about four ULP here, far below anything a chart
                // renders, and no sweep writes this column.
                if n1 == "difficulty" {
                    if let (Some(a), Some(b)) = (v1.as_f64(), v2.as_f64()) {
                        let rel =
                            (a - b).abs() / a.abs().max(f64::MIN_POSITIVE);
                        if rel <= 1e-15 {
                            continue;
                        }
                    }
                }
                mismatches.push(format!(
                    "height {h:>7}  {n1:<28} json={v1}  raw={v2}"
                ));
            }
        }

        println!(
            "\ncompared {checked} field values across {} blocks",
            HEIGHTS.len()
        );
        println!(
            "fee-derived fields differing as expected: {}",
            fee_gap.iter().cloned().collect::<Vec<_>>().join(", ")
        );
        if !mismatches.is_empty() {
            println!("\n--- MISMATCHES ---");
            for m in &mismatches {
                println!("{m}");
            }
        }
        assert!(
            mismatches.is_empty(),
            "{} field(s) differ between the raw and JSON paths",
            mismatches.len()
        );
    }

    #[test]
    fn classify_mempool_package_cases() {
        // Standalone priced tx
        assert_eq!(
            classify_mempool_package(
                500,
                200,
                1,
                200,
                Some(500),
                1,
                200,
                Some(500)
            ),
            PackageFlags::default()
        );
        // Standalone 0-fee tx (not a package)
        assert_eq!(
            classify_mempool_package(0, 200, 1, 200, Some(0), 1, 200, Some(0)),
            PackageFlags::default()
        );
        // Flat-rate 2-tx pair (1.0 vs 1.02 sat/vB) -> All Packages only, not CPFP/1P1C/Chain
        assert_eq!(
            classify_mempool_package(
                200,
                200,
                1,
                200,
                Some(200),
                2,
                400,
                Some(404)
            ),
            PackageFlags {
                is_package: true,
                is_1p1c: false,
                is_cpfp: false,
                is_chain: false,
            }
        );
        // Symmetric CPFP boost: parent 1 sat/vB (200 sat/200 vB), child 5 sat/vB (1000 sat/200 vB)
        // Combined = 3.0 sat/vB (>= 1.5x and +2.0 >= +1.0 sat/vB) -> BOTH parent and child get is_cpfp
        let cpfp_parent = classify_mempool_package(
            200,
            200,
            1,
            200,
            Some(200),
            2,
            400,
            Some(1_200),
        );
        let cpfp_child = classify_mempool_package(
            1_000,
            200,
            2,
            400,
            Some(1_200),
            1,
            200,
            Some(1_000),
        );
        assert_eq!(
            cpfp_parent,
            PackageFlags {
                is_package: true,
                is_1p1c: false,
                is_cpfp: true,
                is_chain: false,
            }
        );
        assert_eq!(cpfp_child, cpfp_parent);

        // BIP-331 0-fee 1P1C parent & child -> is_1p1c = true, is_cpfp = false (distinct)
        let p1c_parent = classify_mempool_package(
            0,
            140,
            1,
            140,
            Some(0),
            2,
            280,
            Some(650),
        );
        let p1c_child = classify_mempool_package(
            650,
            140,
            2,
            280,
            Some(650),
            1,
            140,
            Some(650),
        );
        assert_eq!(
            p1c_parent,
            PackageFlags {
                is_package: true,
                is_1p1c: true,
                is_cpfp: false,
                is_chain: false,
            }
        );
        assert_eq!(p1c_child, p1c_parent);

        // 0-fee parent + 0-fee child (no fee paid at all) must NOT claim 1P1C rescue
        assert_eq!(
            classify_mempool_package(0, 140, 1, 140, Some(0), 2, 280, Some(0)),
            PackageFlags {
                is_package: true,
                is_1p1c: false,
                is_cpfp: false,
                is_chain: false,
            }
        );

        // 3-tx flat-rate Runes chain (middle tx: anc=2, desc=2 -> anc+desc == 4 > 3)
        let runes_chain = classify_mempool_package(
            200,
            200,
            2,
            400,
            Some(400),
            2,
            400,
            Some(400),
        );
        assert_eq!(
            runes_chain,
            PackageFlags {
                is_package: true,
                is_1p1c: false,
                is_cpfp: false,
                is_chain: true,
            }
        );
    }

    #[tokio::test]
    async fn call_retries_once_on_dropped_connection() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let listener =
            tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            // Connection 1: accept and drop immediately (simulates dead keep-alive / NAT reset).
            if let Ok((mut s1, _)) = listener.accept().await {
                let mut buf = [0u8; 512];
                let _ = s1.read(&mut buf).await;
                drop(s1);
            }
            // Connection 2: respond cleanly with a valid JSON-RPC reply.
            if let Ok((mut s2, _)) = listener.accept().await {
                let mut buf = [0u8; 1024];
                let _ = s2.read(&mut buf).await;
                let body =
                    r#"{"result":978774,"error":null,"id":"bitcoin_stats"}"#;
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = s2.write_all(resp.as_bytes()).await;
                let _ = s2.shutdown().await;
            }
        });

        let rpc = BitcoinRpc::new(
            format!("http://{addr}"),
            String::new(),
            String::new(),
        );
        let tip = rpc.call("getblockcount", &[]).await.expect(
            "retry on fresh connection should recover from dropped socket",
        );
        assert_eq!(tip.as_u64(), Some(978_774));
        server.await.unwrap();
    }

    #[test]
    fn detect_coinjoin_requires_distinct_scripts() {
        let spk = |id: u8| [id; 32];

        // 5 inputs + 5 equal >= 10k outputs to distinct scripts -> matches.
        let distinct = [
            (900_000, spk(1)),
            (900_000, spk(2)),
            (900_000, spk(3)),
            (900_000, spk(4)),
            (900_000, spk(5)),
            (26_495, spk(6)),
        ];
        assert_eq!(
            detect_coinjoin(5, distinct.len(), &distinct, false, false),
            Some(4_500_000)
        );

        // Single-address UTXO splitter (7 x 900k to the same script) -> rejected.
        let same_addr = [
            (900_000, spk(1)),
            (900_000, spk(1)),
            (900_000, spk(1)),
            (900_000, spk(1)),
            (900_000, spk(1)),
            (900_000, spk(1)),
            (900_000, spk(1)),
        ];
        assert_eq!(
            detect_coinjoin(22, same_addr.len(), &same_addr, false, false),
            None
        );

        // 5 distinct equal outputs + duplicate dust change script -> rejected (zero output reuse).
        let dup_dust = [
            (900_000, spk(1)),
            (900_000, spk(2)),
            (900_000, spk(3)),
            (900_000, spk(4)),
            (900_000, spk(5)),
            (330, spk(9)),
            (330, spk(9)),
        ];
        assert_eq!(
            detect_coinjoin(7, dup_dust.len(), &dup_dust, false, false),
            None
        );

        // OP_RETURN / inscription present -> rejected.
        assert_eq!(
            detect_coinjoin(5, distinct.len(), &distinct, true, false),
            None
        );

        // Input-to-output address reuse -> rejected.
        assert_eq!(
            detect_coinjoin(5, distinct.len(), &distinct, false, true),
            None
        );

        // Consolidation ratio (>= 5:1 inputs:outputs, e.g. 30 in -> 6 out) -> rejected.
        assert_eq!(
            detect_coinjoin(30, distinct.len(), &distinct, false, false),
            None
        );

        // Batch payout ratio (<= 1:5 inputs:outputs, e.g. 5 in -> 25 out) -> rejected.
        let mut batch_outs = Vec::with_capacity(25);
        for i in 1..=25u8 {
            batch_outs.push((
                if i <= 5 { 100_000 } else { 50_000 + i as u64 },
                spk(i),
            ));
        }
        assert_eq!(
            detect_coinjoin(5, batch_outs.len(), &batch_outs, false, false),
            None
        );

        // Equal outputs below 10,000 sats even to distinct scripts -> rejected.
        let sub_threshold = [
            (9_999, spk(1)),
            (9_999, spk(2)),
            (9_999, spk(3)),
            (9_999, spk(4)),
            (9_999, spk(5)),
        ];
        assert_eq!(
            detect_coinjoin(
                5,
                sub_threshold.len(),
                &sub_threshold,
                false,
                false
            ),
            None
        );
    }

    #[tokio::test]
    async fn verbose_mempool_uses_extended_timeout_past_default_client_budget()
    {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let listener =
            tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            if let Ok((mut s, _)) = listener.accept().await {
                let mut buf = [0u8; 1024];
                let _ = s.read(&mut buf).await;
                // Delay longer than the 80ms default client timeout to prove
                // `get_raw_mempool_verbose` routes through the extended budget.
                tokio::time::sleep(Duration::from_millis(160)).await;
                let txid = "aa".repeat(32);
                let body = format!(
                    r#"{{"result":{{"{txid}":{{"vsize":200,"weight":800,"fees":{{"base":0.00001}},"time":1700000000,"wtxid":"{txid}"}}}},"error":null,"id":"bitcoin_stats"}}"#
                );
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = s.write_all(resp.as_bytes()).await;
                let _ = s.shutdown().await;
            }
        });

        let rpc = BitcoinRpc::with_timeout(
            format!("http://{addr}"),
            String::new(),
            String::new(),
            Duration::from_millis(80),
        );
        let entries = rpc.get_raw_mempool_verbose().await.expect(
            "verbose mempool should survive past default 80ms client timeout",
        );
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].vsize, 200);
        assert_eq!(entries[0].fee, 1000);
        server.await.unwrap();
    }

    #[tokio::test]
    async fn verbose_block_uses_extended_timeout_past_default_client_budget() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let hash = "00".repeat(32);
        let hash_srv = hash.clone();
        let listener =
            tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            // Serve two delayed verbose getblock requests (v2 then v3).
            for _ in 0..2 {
                if let Ok((mut s, _)) = listener.accept().await {
                    let mut buf = [0u8; 1024];
                    let _ = s.read(&mut buf).await;
                    tokio::time::sleep(Duration::from_millis(160)).await;
                    let body = format!(
                        r#"{{"result":{{"hash":"{hash_srv}","height":982451,"time":1798700000,"nTx":1,"size":285,"weight":1140,"difficulty":1.0,"version":536870912,"tx":[{{"txid":"{}","size":204,"vsize":204,"weight":816,"version":2,"locktime":0,"vin":[{{"coinbase":"03f3fd0e"}}],"vout":[{{"value":3.125,"n":0,"scriptPubKey":{{"hex":"5120{}","type":"witness_v1_taproot"}}}}]}}]}},"error":null,"id":"bitcoin_stats"}}"#,
                        "11".repeat(32),
                        "22".repeat(32),
                    );
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    );
                    let _ = s.write_all(resp.as_bytes()).await;
                    let _ = s.shutdown().await;
                }
            }
        });

        let rpc = BitcoinRpc::with_timeout(
            format!("http://{addr}"),
            String::new(),
            String::new(),
            Duration::from_millis(80),
        );
        let blk_v2 = rpc.get_block_fresh(&hash).await.expect(
            "getblock verbosity 2 should survive past default 80ms client timeout",
        );
        assert_eq!(blk_v2.height, 982451);

        let parsed_v3 = rpc.fetch_parsed_block_v3_by_hash(&hash).await.expect(
            "getblock verbosity 3 should survive past default 80ms client timeout",
        );
        assert_eq!(parsed_v3.block.height, 982451);
        server.await.unwrap();
    }
}
