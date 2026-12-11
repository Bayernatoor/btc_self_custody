//! Pure-Rust Bitcoin Transaction Anatomy synthesizer & BIP-144 Raw Hex tokenizer.
//!
//! Turns Bitcoin Core's `getrawtransaction(txid, true)` JSON (already fetched by
//! `/api/stats/tx/{txid}`) into an educational, consensus-accurate breakdown:
//!
//! - Exact BIP-141 Base vs Witness byte & weight accounting (including the 2-byte
//!   marker/flag in witness weight) and SegWit virtual-size/fee savings
//! - Per-input spend path classification, witness stack dissection, BIP-341
//!   Taproot control-block decoding (leaf version, parity, NUMS internal key,
//!   Merkle depth), sighash decoding, BIP-68 relative locktimes, and capped
//!   script disassembly
//! - Per-output locking script disassembly and post-quantum key-exposure status
//! - Contiguous Sparrow-style Raw Hex byte-range map (Base 4 WU/B vs Witness
//!   1 WU/B) with safe middle-elision for mega-witness scripts (e.g. 945 KB
//!   BitVM2 leaves or 390 KB inscriptions)
//! - Provable self-custody & privacy audit checks (self-change address reuse,
//!   BIP-125 RBF, nLockTime/anti-fee-sniping, SegWit efficiency, uncompressed
//!   pubkeys, script-type change fingerprint, v3/TRUC, PQ/BitVM distinction)
//!
//! Zero RPCs, zero DB queries, zero I/O.

use std::collections::{HashMap, HashSet};

use serde::Serialize;
use serde_json::Value;
use sha2::{Digest, Sha256};

use super::script_parse::{
    classify_pq_script, decode_hex, extract_op_return_pushes,
    is_valid_taproot_control_block, parse_inscriptions_in_tapscript,
    PqScriptFamily,
};

/// Max inputs/outputs given full per-I/O dissection in the JSON payload.
const MAX_DISSECTED_IO: usize = 25;

/// Max inputs/outputs expanded into individual byte slices in Raw Hex; larger
/// fan-in/fan-out txs group remaining entries into one exact-offset slice.
const MAX_HEX_DETAILED_IO: usize = 20;

/// Max opcode/push tokens emitted per disassembled script so 945 KB BitVM2
/// leaves never spike VPS RAM or browser DOM size while keeping exact counts.
const MAX_ASM_TOKENS: usize = 128;

/// Max raw hex bytes shown verbatim inside a single Raw Hex or stack slice
/// before middle-elision (`first 16 B ... [N B] ... last 12 B`).
/// Set to 128 B so every standard signature (64 B Schnorr, 71-73 B ECDSA),
/// pubkey (33/65 B), and normal P2TR/P2WPKH witness (66-108 B) displays in full.
const MAX_HEX_SLICE_DISPLAY_BYTES: usize = 128;

/// BIP-341 recommended provably-unspendable NUMS internal public key (x-only):
/// lift_x(SHA256("TapTweak" ...)) = 0x50929b74c1a04954b78b4b6035e97a5e078a5a0f28ec96d547bfee9ace803ac0.
const BIP341_NUMS_KEY: [u8; 32] = [
    0x50, 0x92, 0x9b, 0x74, 0xc1, 0xa0, 0x49, 0x54, 0xb7, 0x8b, 0x4b, 0x60,
    0x35, 0xe9, 0x7a, 0x5e, 0x07, 0x8a, 0x5a, 0x0f, 0x28, 0xec, 0x96, 0xd5,
    0x47, 0xbf, 0xee, 0x9a, 0xce, 0x80, 0x3a, 0xc0,
];

/// Prevout context resolved from Core verbosity-2 or `resolve_missing_prevouts`.
#[derive(Debug, Clone)]
pub struct PrevoutRef {
    pub script_type: String,
    pub address: Option<String>,
    pub script_hex: Option<String>,
    pub value_sats: Option<u64>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ScriptTypeCount {
    pub label: String,
    pub count: usize,
}

/// Complete Transaction Anatomy payload attached to `/api/stats/tx/{txid}`.
#[derive(Debug, Clone, Serialize)]
pub struct TxAnatomy {
    pub summary: String,
    pub primary_spend_path: String,
    pub primary_spend_sub: String,
    pub locktime_label: String,
    pub locktime_sub: String,
    pub weight_breakdown: WeightBreakdown,
    pub inputs: Vec<DissectedInput>,
    pub outputs: Vec<DissectedOutput>,
    pub total_inputs: usize,
    pub total_outputs: usize,
    pub input_type_counts: Vec<ScriptTypeCount>,
    pub output_type_counts: Vec<ScriptTypeCount>,
    pub wire_hex: Option<WireHexMap>,
    pub audit: Vec<AuditCheck>,
}

#[derive(Debug, Clone, Serialize)]
pub struct WeightBreakdown {
    pub is_segwit: bool,
    pub base_bytes: usize,
    pub witness_bytes: usize,
    pub total_bytes: usize,
    pub weight: u64,
    pub vsize: u64,
    pub saved_vb: u64,
    pub saved_pct: u8,
    pub saved_sats: Option<u64>,
}

#[derive(Debug, Clone, Serialize)]
pub struct AsmToken {
    /// CSS class category: `op`, `op-hash`, `op-sig`, `op-push`, `op-trunc`.
    pub kind: &'static str,
    /// Display text for this token.
    pub text: String,
    /// Canonical opcode name when clickable for educational explanation.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub op: Option<String>,
    /// Full hex bytes for clickable data pushes (capped at 520 B consensus element limit).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub push_hex: Option<String>,
    /// Exact byte length of pushed data (when `kind == "op-push"`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub push_bytes: Option<usize>,
    /// Plain-English explanation for clickable data pushes.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub push_explain: Option<String>,
}

impl AsmToken {
    fn note(kind: &'static str, text: impl Into<String>) -> Self {
        Self {
            kind,
            text: text.into(),
            op: None,
            push_hex: None,
            push_bytes: None,
            push_explain: None,
        }
    }
}

/// Bounded page of disassembled script tokens returned by `/api/stats/tx/{txid}/script`.
#[derive(Debug, Clone, Serialize)]
pub struct ScriptPage {
    pub tokens: Vec<AsmToken>,
    pub offset: usize,
    pub returned: usize,
    pub total_ops: usize,
    pub remaining: usize,
    pub script_bytes: usize,
}

/// Bounded page of dissected inputs or outputs returned by `/api/stats/tx/{txid}/io`.
#[derive(Debug, Clone, Serialize)]
pub struct IoPage {
    pub inputs: Vec<DissectedInput>,
    pub outputs: Vec<DissectedOutput>,
    pub offset: usize,
    pub total: usize,
    pub remaining: usize,
}

/// Bounded page of decoded witness / scriptSig stack items returned by
/// `/api/stats/tx/{txid}/stack`.
#[derive(Debug, Clone, Serialize)]
pub struct StackPage {
    pub items: Vec<StackItemNote>,
    pub offset: usize,
    pub returned: usize,
    pub total: usize,
    pub remaining: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct StackItemNote {
    pub index: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub index_end: Option<usize>,
    pub label: String,
    pub size_label: String,
    pub explain: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub display_hex: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub copy_hex: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expandable_count: Option<usize>,
}

impl StackItemNote {
    fn with_bytes(
        index: usize,
        label: impl Into<String>,
        size_label: impl Into<String>,
        explain: impl Into<String>,
        bytes: &[u8],
    ) -> Self {
        let display_hex = if bytes.is_empty() {
            None
        } else {
            Some(display_hex_slice(bytes))
        };
        let copy_hex = if !bytes.is_empty() && bytes.len() <= 520 {
            Some(encode_hex(bytes))
        } else {
            None
        };
        Self {
            index,
            index_end: None,
            label: label.into(),
            size_label: size_label.into(),
            explain: explain.into(),
            display_hex,
            copy_hex,
            expandable_count: None,
        }
    }

    fn group(
        index: usize,
        index_end: usize,
        label: impl Into<String>,
        size_label: impl Into<String>,
        explain: impl Into<String>,
        expandable_count: usize,
    ) -> Self {
        Self {
            index,
            index_end: Some(index_end),
            label: label.into(),
            size_label: size_label.into(),
            explain: explain.into(),
            display_hex: None,
            copy_hex: None,
            expandable_count: Some(expandable_count),
        }
    }
}

/// Whole-script opcode composition summary computed over the complete raw script
/// bytes (not truncated at `MAX_ASM_TOKENS`) so large folded PQ/BitVM scripts
/// always report exact totals in the Transaction Anatomy summary bar.
#[derive(Debug, Clone, Default, Serialize, PartialEq, Eq)]
pub struct ScriptOpSummary {
    pub sig_ops: usize,
    pub hash_ops: usize,
    pub branches: usize,
    pub cltv: bool,
    pub csv: bool,
    pub special_ops: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct DissectedInput {
    pub index: usize,
    pub badge: String,
    pub address: Option<String>,
    pub value_sats: Option<u64>,
    pub prevout_txid: Option<String>,
    pub prevout_vout: Option<u32>,
    pub sequence_hex: String,
    pub sequence_label: String,
    pub sighash_label: String,
    pub pq_status: &'static str, // "ok" | "warn" | "danger" | "neutral"
    pub pq_note: String,
    pub stack: Vec<StackItemNote>,
    pub stack_total: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub script_label: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub script_explain: Option<String>,
    pub asm: Vec<AsmToken>,
    /// Mononaut-style run-length-folded script view (e.g. `<20B> × 120`,
    /// `OP_2DROP × 29`), present when folding meaningfully compresses the script.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub folded_asm: Option<Vec<AsmToken>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub script_summary: Option<ScriptOpSummary>,
    pub total_ops: usize,
    pub script_bytes: usize,
    pub truncated_ops: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct DissectedOutput {
    pub index: usize,
    pub badge: String,
    pub address: Option<String>,
    pub value_sats: u64,
    pub pq_status: &'static str, // "ok" | "warn" | "danger" | "neutral"
    pub pq_note: String,
    pub is_reused: bool,
    /// Live UTXO spend status from Bitcoin Core `gettxout(txid, n, true)`:
    /// `Some(false)` = Unspent, `Some(true)` = Spent, `None` = unspendable
    /// (`OP_RETURN`, Genesis coinbase) or unknown.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub spent: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub script_explain: Option<String>,
    pub asm: Vec<AsmToken>,
    /// Mononaut-style run-length-folded script view when compression applies.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub folded_asm: Option<Vec<AsmToken>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub script_summary: Option<ScriptOpSummary>,
    pub total_ops: usize,
    pub script_bytes: usize,
    pub truncated_ops: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct WireHexMap {
    pub total_bytes: usize,
    pub is_segwit: bool,
    pub slices: Vec<WireHexSlice>,
    /// Full raw hex when <= 16 KB so "Copy raw hex" works with zero extra fetch;
    /// `None` on oversized transactions (caller can still fetch or copy summary).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub copy_hex: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct WireHexSlice {
    /// Category: `meta`, `marker`, `in`, `out`, `wit`, `lock`.
    pub kind: &'static str,
    /// Display hex string (middle-elided when > 48 B).
    pub display_hex: String,
    pub byte_start: usize,
    pub byte_len: usize,
    /// `true` if counted at 1 WU/B (BIP-144 marker/flag + witness), `false` if Base 4 WU/B.
    pub is_witness: bool,
    pub title: String,
    pub desc: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct AuditCheck {
    /// `pass` | `warn` | `info`
    pub level: &'static str,
    pub tag: String,
    pub text: String,
}

/// Synthesize the full `TxAnatomy` from Bitcoin Core's verbose transaction JSON
/// plus any externally resolved prevouts (for unconfirmed mempool txs).
#[allow(clippy::too_many_arguments)]
pub fn build_tx_anatomy(
    tx: &Value,
    resolved_prevouts: &HashMap<(String, u32), PrevoutRef>,
    fee_opt: Option<u64>,
    block_height: Option<u64>,
    all_prevouts_present: bool,
) -> TxAnatomy {
    let vin = tx["vin"].as_array().map(|v| v.as_slice()).unwrap_or(&[]);
    let vout = tx["vout"].as_array().map(|v| v.as_slice()).unwrap_or(&[]);
    let is_coinbase = vin.iter().any(|i| !i["coinbase"].is_null());
    let version = tx["version"].as_i64().unwrap_or(1);
    let locktime = tx["locktime"].as_u64().unwrap_or(0);
    let rpc_size = tx["size"].as_u64().unwrap_or(0) as usize;
    let rpc_weight = tx["weight"].as_u64().unwrap_or(0);
    let rpc_vsize = tx["vsize"].as_u64().unwrap_or(0);

    // Parse raw wire hex (if present) for exact BIP-144 byte/weight breakdown and
    // Sparrow-style Raw Hex byte map.
    let raw_hex_str = tx["hex"].as_str();
    let raw_bytes = raw_hex_str.and_then(decode_hex);
    let parsed_wire = raw_bytes.as_deref().and_then(|bytes| {
        parse_wire_hex(
            bytes,
            version,
            locktime,
            block_height,
            is_coinbase,
            raw_hex_str,
        )
    });

    // Exact BIP-141 weight breakdown: prefer parsed wire byte counts when verified
    // against Core's weight, otherwise derive mathematically from Core's size & weight.
    let weight_breakdown = compute_weight_breakdown(
        parsed_wire
            .as_ref()
            .map(|w| (w.is_segwit, w.base_bytes, w.total_bytes)),
        rpc_size,
        rpc_weight,
        rpc_vsize,
        fee_opt,
    );

    // Collect every resolved input prevout scriptPubKey hex for exact address-reuse
    // detection (self-change) and script-type fingerprinting.
    let mut input_spk_hexes: HashSet<String> = HashSet::new();
    let mut input_script_types: Vec<String> = Vec::new();
    for inp in vin {
        if !inp["coinbase"].is_null() {
            continue;
        }
        let prev = resolve_input_prevout(inp, resolved_prevouts);
        if let Some(ref p) = prev {
            if let Some(ref hex) = p.script_hex {
                if !hex.is_empty() {
                    input_spk_hexes.insert(hex.to_ascii_lowercase());
                }
            }
            if !p.script_type.is_empty() {
                input_script_types.push(p.script_type.clone());
            }
        }
    }

    // Also inspect output scriptPubKey hexes to detect self-reuse on inputs too.
    let mut output_spk_hexes: HashSet<String> = HashSet::new();
    for out in vout {
        if let Some(h) = out["scriptPubKey"]["hex"].as_str() {
            if !h.is_empty() {
                output_spk_hexes.insert(h.to_ascii_lowercase());
            }
        }
    }

    // Dissect inputs (up to MAX_DISSECTED_IO)
    let mut dissected_inputs =
        Vec::with_capacity(vin.len().min(MAX_DISSECTED_IO));
    let mut explicit_seq_rbf = false;
    let mut all_final = !vin.is_empty();
    let mut first_seq: Option<u32> = None;
    let mut csv_block_locks: Vec<(usize, u32)> = Vec::new();
    let mut csv_time_locks: Vec<(usize, u64)> = Vec::new();
    let mut any_uncompressed_pubkey = false;
    let mut detected_pq_family: Option<PqScriptFamily> = None;
    let mut detected_pq_details: Option<(usize, usize)> = None; // (bytes, ops)
    let mut detected_inscription: Option<(Option<String>, usize)> = None;
    let mut detected_multisig: Option<(u8, u8)> = None;
    let mut spend_path_counts: HashMap<String, usize> = HashMap::new();

    for (idx, inp) in vin.iter().enumerate() {
        let seq = inp["sequence"].as_u64().unwrap_or(0xffff_ffff) as u32;
        if idx == 0 {
            first_seq = Some(seq);
        }
        if !is_coinbase && seq < 0xffff_fffe {
            explicit_seq_rbf = true;
        }
        if seq != 0xffff_ffff {
            all_final = false;
        }
        // Active BIP-68 relative locktime: strictly v2+, non-coinbase, bit 31 clear,
        // and non-zero masked lock value (sequence 0x00000000 enforces 0 delay and is
        // commonly used for RBF/legacy wallets, so we ignore 0-delay sequences).
        if !is_coinbase && version >= 2 && (seq & 0x8000_0000) == 0 {
            let masked = seq & 0x0000_ffff;
            if masked > 0 {
                if (seq & 0x0040_0000) != 0 {
                    csv_time_locks.push((idx, (masked as u64) * 512));
                } else {
                    csv_block_locks.push((idx, masked));
                }
            }
        }

        // Only build full dissected struct for the first MAX_DISSECTED_IO inputs,
        // while still scanning lightweight flags across all inputs.
        if idx < MAX_DISSECTED_IO {
            let prev = resolve_input_prevout(inp, resolved_prevouts);
            let di = dissect_input(
                idx,
                inp,
                prev.as_ref(),
                version,
                block_height,
                &output_spk_hexes,
                &mut any_uncompressed_pubkey,
                &mut detected_pq_family,
                &mut detected_pq_details,
                &mut detected_inscription,
                &mut detected_multisig,
            );
            *spend_path_counts.entry(di.badge.clone()).or_insert(0) += 1;
            dissected_inputs.push(di);
        } else if !is_coinbase {
            // Lightweight scan on remaining inputs for uncompressed pubkeys
            if let Some(hex) = inp["scriptSig"]["hex"].as_str() {
                if let Some(bytes) = decode_hex(hex) {
                    if scriptsig_contains_uncompressed_pubkey(&bytes) {
                        any_uncompressed_pubkey = true;
                    }
                }
            }
        }
    }

    // Dissect outputs (up to MAX_DISSECTED_IO) and gather output-level audit facts
    let mut dissected_outputs =
        Vec::with_capacity(vout.len().min(MAX_DISSECTED_IO));
    let mut reused_output_indices: Vec<usize> = Vec::new();
    let mut has_p2tr_output = false;
    let mut has_p2pk_output = false;
    let mut has_bare_multisig_output = false;
    let mut has_op_return = false;
    let mut has_runes_op_return = false;
    let mut non_opret_output_types: Vec<(usize, String)> = Vec::new();
    let mut output_type_map: HashMap<String, usize> = HashMap::new();
    let mut spendable_outputs_for_cj: Vec<(u64, [u8; 32])> =
        Vec::with_capacity(vout.len());

    for (idx, out) in vout.iter().enumerate() {
        let spk = &out["scriptPubKey"];
        let spk_hex = spk["hex"].as_str().unwrap_or("");
        let spk_hex_lower = spk_hex.to_ascii_lowercase();
        let is_reused = !is_coinbase
            && !spk_hex_lower.is_empty()
            && input_spk_hexes.contains(&spk_hex_lower);
        if is_reused {
            reused_output_indices.push(idx);
        }

        let core_type = spk["type"].as_str().unwrap_or("nonstandard");
        let mut pretty_type = pretty_output_type(core_type, spk_hex);
        if pretty_type == "Non-Standard" {
            if let Some(spk_bytes) = decode_hex(spk_hex) {
                if let Some(m) = classify_pq_script(&spk_bytes, false) {
                    pretty_type = format!("Bare · {}", m.family.label());
                }
            }
        }
        *output_type_map.entry(pretty_type.clone()).or_insert(0) += 1;
        match pretty_type.as_str() {
            "P2TR" => has_p2tr_output = true,
            "P2PK" => has_p2pk_output = true,
            "Bare Multisig" => has_bare_multisig_output = true,
            "OP_RETURN" | "OP_RETURN · Runes" => {
                has_op_return = true;
                if pretty_type == "OP_RETURN · Runes" {
                    has_runes_op_return = true;
                }
            }
            _ => {}
        }
        if !pretty_type.starts_with("OP_RETURN") {
            let val_sats = out["value"]
                .as_f64()
                .filter(|v| v.is_finite() && *v >= 0.0)
                .map(|v| (v * 100_000_000.0).round() as u64)
                .unwrap_or(0);
            let spk_bytes_cj = decode_hex(spk_hex).unwrap_or_default();
            let digest: [u8; 32] = Sha256::digest(&spk_bytes_cj).into();
            spendable_outputs_for_cj.push((val_sats, digest));
        }
        // Only treat normal payment/vault outputs as change-fingerprint candidates
        // (never OP_RETURN data carriers, keyless P2A anchors, or Non-Standard burns).
        if !pretty_type.starts_with("OP_RETURN")
            && pretty_type != "P2A (Anchor)"
            && pretty_type != "Non-Standard"
        {
            non_opret_output_types.push((idx, pretty_type.clone()));
        }

        if idx < MAX_DISSECTED_IO {
            dissected_outputs.push(dissect_output(idx, out, is_reused));
        }
    }

    // Aggregate script-type breakdown pills across ALL inputs & outputs (sorted desc)
    let input_type_counts = if is_coinbase {
        vec![ScriptTypeCount {
            label: "Coinbase".to_string(),
            count: vin.len(),
        }]
    } else if !input_script_types.is_empty()
        && input_script_types.len() == vin.len()
    {
        let mut map: HashMap<String, usize> = HashMap::new();
        for t in &input_script_types {
            *map.entry(t.clone()).or_insert(0) += 1;
        }
        sorted_script_counts(map)
    } else {
        sorted_script_counts(
            spend_path_counts
                .iter()
                .map(|(k, &c)| {
                    (k.split(" · ").next().unwrap_or(k).to_string(), c)
                })
                .fold(HashMap::new(), |mut acc, (k, c)| {
                    *acc.entry(k).or_insert(0) += c;
                    acc
                }),
        )
    };
    let output_type_counts = sorted_script_counts(output_type_map);

    // BIP-431 (TRUC / v3) transactions are always replaceable by relay policy
    // regardless of input nSequence values.
    let any_rbf = explicit_seq_rbf || (!is_coinbase && version == 3);

    // Primary spend path metric card
    let (primary_spend_path, primary_spend_sub) = summarize_spend_path(
        is_coinbase,
        &dissected_inputs,
        &spend_path_counts,
        detected_pq_family,
        detected_inscription.as_ref(),
        detected_multisig,
    );

    // BOLT #3 obscured Lightning commitment encoding check
    let bolt3_obscured = detect_bolt3_commitment_tx(
        version,
        locktime,
        vin.len(),
        first_seq,
        is_coinbase,
    );

    // LockTime metric card
    let (locktime_label, locktime_sub) = summarize_locktime(
        locktime,
        block_height,
        is_coinbase,
        all_final,
        bolt3_obscured,
    );

    // Shared CoinJoin heuristic (exact same rules as Sweep 16 & Heartbeat X-Ray)
    let coinjoin_info: Option<(usize, u64)> = if !is_coinbase {
        super::rpc::detect_coinjoin(
            vin.len(),
            vout.len(),
            &spendable_outputs_for_cj,
            has_op_return || detected_inscription.is_some(),
            !reused_output_indices.is_empty(),
        )
        .and_then(|_| {
            // Find the largest equal-value non-dust pool (>= 5 outputs) for the chip copy
            let mut vals: Vec<u64> = spendable_outputs_for_cj
                .iter()
                .map(|&(v, _)| v)
                .filter(|&v| v >= 10_000)
                .collect();
            vals.sort_unstable();
            let mut best: Option<(usize, u64, u64)> = None;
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
                    if best.is_none_or(|(_, _, bp)| pool > bp) {
                        best = Some((run, v, pool));
                    }
                }
                i = j;
            }
            best.map(|(run, denom, _)| (run, denom))
        })
    } else {
        None
    };

    // Custom non-SIGHASH_ALL flags across dissected inputs
    let mut custom_sighashes: Vec<String> = Vec::new();
    for di in &dissected_inputs {
        let lbl = di.sighash_label.as_str();
        let is_custom = lbl.contains("SIGHASH_NONE")
            || lbl.contains("SIGHASH_SINGLE")
            || lbl.contains("ANYONECANPAY")
            || lbl.contains("SIGHASH(0x");
        if is_custom && !custom_sighashes.iter().any(|s| s == lbl) {
            custom_sighashes.push(lbl.to_string());
        }
    }

    // Plain-English Anatomy summary sentence
    let summary = build_summary_sentence(
        is_coinbase,
        vin.len(),
        vout.len(),
        &dissected_inputs,
        &dissected_outputs,
        &spend_path_counts,
        &weight_breakdown,
        detected_pq_family,
        detected_pq_details,
        detected_inscription.as_ref(),
        detected_multisig,
        has_runes_op_return,
        has_op_return,
        !reused_output_indices.is_empty(),
    );

    // Self-custody & privacy audit chips
    let audit = build_audit_checks(
        is_coinbase,
        version,
        locktime,
        block_height,
        all_final,
        bolt3_obscured,
        any_rbf,
        explicit_seq_rbf,
        all_prevouts_present,
        &weight_breakdown,
        &reused_output_indices,
        any_uncompressed_pubkey,
        &input_script_types,
        &non_opret_output_types,
        detected_pq_family,
        has_p2tr_output,
        has_p2pk_output,
        has_bare_multisig_output,
        vin.len(),
        coinjoin_info,
        &custom_sighashes,
        &csv_block_locks,
        &csv_time_locks,
    );

    TxAnatomy {
        summary,
        primary_spend_path,
        primary_spend_sub,
        locktime_label,
        locktime_sub,
        weight_breakdown,
        inputs: dissected_inputs,
        outputs: dissected_outputs,
        total_inputs: vin.len(),
        total_outputs: vout.len(),
        input_type_counts,
        output_type_counts,
        wire_hex: parsed_wire.map(|w| w.map),
        audit,
    }
}

/// On-demand bounded opcode disassembly page for a single input or output script.
/// Supports revealing every opcode in large WitnessScripts / Tapscripts / scriptPubKeys
/// without inflating the initial `/api/stats/tx/{txid}` payload.
pub fn dissect_script_page(
    tx: &Value,
    resolved_prevouts: &HashMap<(String, u32), PrevoutRef>,
    side: &str,
    index: usize,
    offset: usize,
    limit: usize,
) -> Option<ScriptPage> {
    let clamped_limit = limit.clamp(1, 512);
    match side {
        "out" => {
            let out = tx["vout"].as_array()?.get(index)?;
            let spk_hex = out["scriptPubKey"]["hex"].as_str().unwrap_or("");
            let spk_bytes = decode_hex(spk_hex).unwrap_or_default();
            Some(disassemble_script_range(
                &spk_bytes,
                false,
                offset,
                clamped_limit,
            ))
        }
        "in" => {
            let inp = tx["vin"].as_array()?.get(index)?;
            if !inp["coinbase"].is_null() {
                let cb_bytes = inp["coinbase"]
                    .as_str()
                    .and_then(decode_hex)
                    .unwrap_or_default();
                return Some(disassemble_script_range(
                    &cb_bytes,
                    false,
                    offset,
                    clamped_limit,
                ));
            }
            let prev = resolve_input_prevout(inp, resolved_prevouts);
            let prev_type =
                prev.as_ref().map(|p| p.script_type.as_str()).unwrap_or("");
            let ss_bytes = inp["scriptSig"]["hex"]
                .as_str()
                .and_then(decode_hex)
                .unwrap_or_default();
            let wit_items: Vec<Vec<u8>> = inp["txinwitness"]
                .as_array()
                .map(|arr| {
                    arr.iter()
                        .filter_map(|v| v.as_str().and_then(decode_hex))
                        .collect()
                })
                .unwrap_or_default();

            let is_p2tr = prev_type == "P2TR"
                || (prev_type.is_empty()
                    && ss_bytes.is_empty()
                    && ((wit_items.len() == 1
                        && (wit_items[0].len() == 64
                            || wit_items[0].len() == 65))
                        || (wit_items.len() >= 2 && {
                            let slices: Vec<&[u8]> =
                                wit_items.iter().map(Vec::as_slice).collect();
                            super::script_parse::extract_tapscript(&slices)
                                .is_some()
                        })));
            let is_p2wpkh = prev_type == "P2WPKH"
                || (prev_type.is_empty()
                    && ss_bytes.is_empty()
                    && wit_items.len() == 2
                    && wit_items[1].len() == 33
                    && (wit_items[1][0] == 0x02 || wit_items[1][0] == 0x03)
                    && decode_ecdsa_sighash(&wit_items[0]).is_some());
            let is_p2wsh = prev_type == "P2WSH"
                || (prev_type.is_empty()
                    && ss_bytes.is_empty()
                    && !is_p2tr
                    && !is_p2wpkh
                    && !wit_items.is_empty());
            let is_nested_p2wpkh = (prev_type == "P2SH"
                || prev_type.is_empty())
                && is_p2sh_p2wpkh_scriptsig(&ss_bytes)
                && !wit_items.is_empty();
            let is_nested_p2wsh = (prev_type == "P2SH" || prev_type.is_empty())
                && is_p2sh_p2wsh_scriptsig(&ss_bytes)
                && !wit_items.is_empty();

            if is_p2tr {
                let has_annex = wit_items.len() >= 2
                    && wit_items
                        .last()
                        .is_some_and(|w| w.first() == Some(&0x50));
                let eff_len = if has_annex {
                    wit_items.len() - 1
                } else {
                    wit_items.len()
                };
                if eff_len >= 2
                    && wit_items[eff_len - 1].len() >= 33
                    && (wit_items[eff_len - 1].len() - 33).is_multiple_of(32)
                    && wit_items[eff_len - 1].len() <= 33 + 128 * 32
                    && (wit_items[eff_len - 1][0] & 0xfe) == 0xc0
                {
                    let leaf = &wit_items[eff_len - 2];
                    return Some(disassemble_script_range(
                        leaf,
                        true,
                        offset,
                        clamped_limit,
                    ));
                }
                return Some(ScriptPage {
                    tokens: Vec::new(),
                    offset,
                    returned: 0,
                    total_ops: 0,
                    remaining: 0,
                    script_bytes: 0,
                });
            }

            if is_p2wpkh || is_nested_p2wpkh || prev_type == "P2A (Anchor)" {
                return Some(ScriptPage {
                    tokens: Vec::new(),
                    offset,
                    returned: 0,
                    total_ops: 0,
                    remaining: 0,
                    script_bytes: 0,
                });
            }

            if is_p2wsh || is_nested_p2wsh {
                if let Some(ws) = wit_items.last() {
                    return Some(disassemble_script_range(
                        ws,
                        false,
                        offset,
                        clamped_limit,
                    ));
                }
            }

            if prev_type == "P2SH" {
                let items =
                    parse_push_only_items(&ss_bytes).unwrap_or_default();
                if let Some(rs) = items.last() {
                    return Some(disassemble_script_range(
                        rs,
                        false,
                        offset,
                        clamped_limit,
                    ));
                }
            }

            Some(disassemble_script_range(
                &ss_bytes,
                false,
                offset,
                clamped_limit,
            ))
        }
        _ => None,
    }
}

/// On-demand bounded page of dissected inputs or outputs for large transactions
/// (e.g. 131-input consolidations or 3,000-output fan-outs).
pub fn dissect_io_page(
    tx: &Value,
    resolved_prevouts: &HashMap<(String, u32), PrevoutRef>,
    block_height: Option<u64>,
    side: &str,
    offset: usize,
    limit: usize,
) -> Option<IoPage> {
    let clamped_limit = limit.clamp(1, 50);
    let vin = tx["vin"].as_array().map(|v| v.as_slice()).unwrap_or(&[]);
    let vout = tx["vout"].as_array().map(|v| v.as_slice()).unwrap_or(&[]);
    let version = tx["version"].as_i64().unwrap_or(1);

    match side {
        "in" => {
            let total = vin.len();
            let start = offset.min(total);
            let end = start.saturating_add(clamped_limit).min(total);
            let mut output_spk_hexes: HashSet<String> = HashSet::new();
            for out in vout {
                if let Some(h) = out["scriptPubKey"]["hex"].as_str() {
                    if !h.is_empty() {
                        output_spk_hexes.insert(h.to_ascii_lowercase());
                    }
                }
            }
            let mut inputs = Vec::with_capacity(end - start);
            let mut dummy_uncomp = false;
            let mut dummy_pq = None;
            let mut dummy_pq_det = None;
            let mut dummy_ins = None;
            let mut dummy_msig = None;
            for (idx, inp) in vin[start..end].iter().enumerate() {
                let abs_idx = start + idx;
                let prev = resolve_input_prevout(inp, resolved_prevouts);
                inputs.push(dissect_input(
                    abs_idx,
                    inp,
                    prev.as_ref(),
                    version,
                    block_height,
                    &output_spk_hexes,
                    &mut dummy_uncomp,
                    &mut dummy_pq,
                    &mut dummy_pq_det,
                    &mut dummy_ins,
                    &mut dummy_msig,
                ));
            }
            Some(IoPage {
                remaining: total.saturating_sub(end),
                inputs,
                outputs: Vec::new(),
                offset: start,
                total,
            })
        }
        "out" => {
            let total = vout.len();
            let start = offset.min(total);
            let end = start.saturating_add(clamped_limit).min(total);
            let mut input_spk_hexes: HashSet<String> = HashSet::new();
            for inp in vin {
                if let Some(prev) =
                    resolve_input_prevout(inp, resolved_prevouts)
                {
                    if let Some(h) = prev.script_hex {
                        if !h.is_empty() {
                            input_spk_hexes.insert(h.to_ascii_lowercase());
                        }
                    }
                }
            }
            let mut outputs = Vec::with_capacity(end - start);
            for (idx, out) in vout[start..end].iter().enumerate() {
                let abs_idx = start + idx;
                let spk_hex = out["scriptPubKey"]["hex"]
                    .as_str()
                    .unwrap_or("")
                    .to_ascii_lowercase();
                let is_reused =
                    !spk_hex.is_empty() && input_spk_hexes.contains(&spk_hex);
                outputs.push(dissect_output(abs_idx, out, is_reused));
            }
            Some(IoPage {
                remaining: total.saturating_sub(end),
                inputs: Vec::new(),
                outputs,
                offset: start,
                total,
            })
        }
        _ => None,
    }
}

/// Populate `DissectedOutput::spent` from Bitcoin Core's `gettxout(..., true)`
/// presence map (`vout -> is_unspent`). Skips `OP_RETURN` outputs (provably
/// unspendable) and leaves any missing entries as `None` (never guesses).
pub fn apply_output_spent_status(
    outputs: &mut [DissectedOutput],
    unspent_map: &HashMap<u32, bool>,
) {
    for out in outputs {
        if out.badge.starts_with("OP_RETURN") {
            out.spent = None;
            continue;
        }
        if let Ok(vout) = u32::try_from(out.index) {
            if let Some(&is_unspent) = unspent_map.get(&vout) {
                let is_spent = !is_unspent;
                out.spent = Some(is_spent);
                if is_spent && !out.is_reused {
                    match out.pq_note.as_str() {
                        "Key hashed until spent (HASH160)." => {
                            out.pq_note = "Key was hashed (HASH160) while unspent; revealed when spent."
                                .to_string();
                        }
                        "Script hashed until spent (SHA-256)." => {
                            out.pq_note = "Script was hashed (SHA-256) while unspent; revealed when spent."
                                .to_string();
                        }
                        "RedeemScript hashed until spent (HASH160)." => {
                            out.pq_note = "RedeemScript was hashed (HASH160) while unspent; revealed when spent."
                                .to_string();
                        }
                        _ => {}
                    }
                }
            }
        }
    }
}

/// On-demand bounded page of individual decoded witness / scriptSig unlocking
/// stack arguments for a single input (used when expanding a collapsed
/// `[0..N-1]` argument group in the Transaction Anatomy modal).
pub fn dissect_stack_page(
    tx: &Value,
    resolved_prevouts: &HashMap<(String, u32), PrevoutRef>,
    input_index: usize,
    offset: usize,
    limit: usize,
) -> Option<StackPage> {
    let clamped_limit = limit.clamp(1, 128);
    let inp = tx["vin"].as_array()?.get(input_index)?;
    if !inp["coinbase"].is_null() {
        return Some(StackPage {
            items: Vec::new(),
            offset,
            returned: 0,
            total: 0,
            remaining: 0,
        });
    }
    let prev = resolve_input_prevout(inp, resolved_prevouts);
    let prev_type = prev.as_ref().map(|p| p.script_type.as_str()).unwrap_or("");
    let ss_bytes = inp["scriptSig"]["hex"]
        .as_str()
        .and_then(decode_hex)
        .unwrap_or_default();
    let wit_items: Vec<Vec<u8>> = inp["txinwitness"]
        .as_array()
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str().and_then(decode_hex))
                .collect()
        })
        .unwrap_or_default();

    let is_p2tr = prev_type == "P2TR"
        || (prev_type.is_empty()
            && ss_bytes.is_empty()
            && ((wit_items.len() == 1
                && (wit_items[0].len() == 64 || wit_items[0].len() == 65))
                || (wit_items.len() >= 2 && {
                    let slices: Vec<&[u8]> =
                        wit_items.iter().map(Vec::as_slice).collect();
                    super::script_parse::extract_tapscript(&slices).is_some()
                })));
    let is_p2wpkh = prev_type == "P2WPKH"
        || (prev_type.is_empty()
            && ss_bytes.is_empty()
            && wit_items.len() == 2
            && wit_items[1].len() == 33
            && (wit_items[1][0] == 0x02 || wit_items[1][0] == 0x03)
            && decode_ecdsa_sighash(&wit_items[0]).is_some());
    let is_p2wsh = prev_type == "P2WSH"
        || (prev_type.is_empty()
            && ss_bytes.is_empty()
            && !is_p2tr
            && !is_p2wpkh
            && !wit_items.is_empty());
    let is_nested_p2wsh = (prev_type == "P2SH" || prev_type.is_empty())
        && is_p2sh_p2wsh_scriptsig(&ss_bytes)
        && !wit_items.is_empty();

    let (args, is_tapscript, is_multisig, is_pq): (
        Vec<Vec<u8>>,
        bool,
        bool,
        bool,
    ) = if is_p2tr {
        let has_annex = wit_items.len() >= 2
            && wit_items.last().is_some_and(|w| w.first() == Some(&0x50));
        let eff_len = if has_annex {
            wit_items.len() - 1
        } else {
            wit_items.len()
        };
        if eff_len >= 2
            && is_valid_taproot_control_block(&wit_items[eff_len - 1])
        {
            let leaf = &wit_items[eff_len - 2];
            let pq = classify_pq_script(leaf, true).is_some();
            let msig = detect_tapscript_multisig(leaf).is_some();
            (wit_items[..eff_len - 2].to_vec(), true, msig, pq)
        } else {
            (wit_items, true, false, false)
        }
    } else if is_p2wsh || is_nested_p2wsh {
        if let Some(ws) = wit_items.last() {
            let pq = classify_pq_script(ws, false).is_some();
            let msig = detect_bare_or_redeem_multisig(ws).is_some();
            (wit_items[..wit_items.len() - 1].to_vec(), false, msig, pq)
        } else {
            (Vec::new(), false, false, false)
        }
    } else if prev_type == "P2SH" {
        let items = parse_push_only_items(&ss_bytes).unwrap_or_default();
        if let Some(rs) = items.last() {
            let pq = classify_pq_script(rs, false).is_some();
            let msig = detect_bare_or_redeem_multisig(rs).is_some();
            (items[..items.len() - 1].to_vec(), false, msig, pq)
        } else {
            (Vec::new(), false, false, false)
        }
    } else if !wit_items.is_empty() {
        (wit_items, false, false, false)
    } else {
        let items = parse_push_only_items(&ss_bytes).unwrap_or_default();
        (items, false, prev_type == "Bare Multisig", false)
    };

    let total = args.len();
    let start = offset.min(total);
    let end = start.saturating_add(clamped_limit).min(total);
    let items: Vec<StackItemNote> = args[start..end]
        .iter()
        .enumerate()
        .map(|(i, raw)| {
            describe_witness_arg_item(
                start + i,
                raw,
                is_tapscript,
                is_multisig,
                is_pq,
            )
        })
        .collect();
    let returned = items.len();
    Some(StackPage {
        items,
        offset: start,
        returned,
        total,
        remaining: total.saturating_sub(end),
    })
}

fn sorted_script_counts(map: HashMap<String, usize>) -> Vec<ScriptTypeCount> {
    let mut list: Vec<ScriptTypeCount> = map
        .into_iter()
        .map(|(label, count)| ScriptTypeCount { label, count })
        .collect();
    list.sort_by(|a, b| {
        b.count.cmp(&a.count).then_with(|| a.label.cmp(&b.label))
    });
    list
}

fn resolve_input_prevout(
    inp: &Value,
    resolved_prevouts: &HashMap<(String, u32), PrevoutRef>,
) -> Option<PrevoutRef> {
    if !inp["prevout"].is_null() {
        let spk = &inp["prevout"]["scriptPubKey"];
        let core_type = spk["type"].as_str().unwrap_or("");
        let spk_hex = spk["hex"].as_str().map(str::to_string);
        let address = spk["address"].as_str().map(str::to_string);
        let value_sats = inp["prevout"]["value"]
            .as_f64()
            .filter(|v| v.is_finite() && *v >= 0.0)
            .map(|v| (v * 100_000_000.0).round() as u64);
        let script_type =
            pretty_output_type(core_type, spk_hex.as_deref().unwrap_or(""));
        return Some(PrevoutRef {
            script_type,
            address,
            script_hex: spk_hex,
            value_sats,
        });
    }
    let prev_tx = inp["txid"].as_str()?;
    let prev_vout = u32::try_from(inp["vout"].as_u64()?).ok()?;
    let mut p = resolved_prevouts
        .get(&(prev_tx.to_string(), prev_vout))?
        .clone();
    p.script_type = pretty_output_type(
        &p.script_type,
        p.script_hex.as_deref().unwrap_or(""),
    );
    Some(p)
}

/// Compute exact BIP-141 Base vs Witness byte & weight breakdown.
fn compute_weight_breakdown(
    parsed_wire: Option<(bool, usize, usize)>,
    rpc_size: usize,
    rpc_weight: u64,
    rpc_vsize: u64,
    fee_opt: Option<u64>,
) -> WeightBreakdown {
    let (is_segwit, base_bytes, total_bytes) = if let Some((sw, base, tot)) =
        parsed_wire.filter(|&(_, base, tot)| {
            rpc_weight == 0
                || (base * 4 + tot.saturating_sub(base)) as u64 == rpc_weight
        }) {
        (sw, base, tot)
    } else if rpc_size > 0 && rpc_weight > 0 {
        // BIP-141 identity: weight = 3 * base_bytes + total_bytes
        // => base_bytes = (weight - total_bytes) / 3
        let tot = rpc_size;
        let w = rpc_weight as usize;
        if w >= tot && (w - tot).is_multiple_of(3) {
            let base = (w - tot) / 3;
            (base < tot, base.min(tot), tot)
        } else {
            (false, tot, tot)
        }
    } else {
        (false, rpc_size, rpc_size)
    };

    let witness_bytes = total_bytes.saturating_sub(base_bytes);
    let weight = if rpc_weight > 0 {
        rpc_weight
    } else {
        (base_bytes as u64) * 4 + (witness_bytes as u64)
    };
    let vsize = if rpc_vsize > 0 {
        rpc_vsize
    } else {
        weight.div_ceil(4)
    };
    let saved_vb = (total_bytes as u64).saturating_sub(vsize);
    let saved_pct = if total_bytes > 0 {
        ((saved_vb as f64 / total_bytes as f64) * 100.0)
            .round()
            .clamp(0.0, 100.0) as u8
    } else {
        0
    };
    let saved_sats = if saved_vb > 0 {
        fee_opt.and_then(|fee| {
            if vsize > 0 {
                let rate = fee as f64 / vsize as f64;
                Some((saved_vb as f64 * rate).round() as u64)
            } else {
                None
            }
        })
    } else if fee_opt.is_some() {
        Some(0)
    } else {
        None
    };

    WeightBreakdown {
        is_segwit,
        base_bytes,
        witness_bytes,
        total_bytes,
        weight,
        vsize,
        saved_vb,
        saved_pct,
        saved_sats,
    }
}

/// Format a byte slice as lowercase hex.
fn encode_hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

/// Display hex for a Raw Hex slice, middle-eliding long payloads safely.
fn display_hex_slice(bytes: &[u8]) -> String {
    if bytes.len() <= MAX_HEX_SLICE_DISPLAY_BYTES {
        return encode_hex(bytes);
    }
    let head = encode_hex(&bytes[..16]);
    let tail = encode_hex(&bytes[bytes.len() - 12..]);
    let omitted = bytes.len() - 28;
    format!("{head}... [{omitted} B omitted] ...{tail}")
}

fn read_compact_size(data: &[u8], pos: &mut usize) -> Option<(u64, usize)> {
    let start = *pos;
    let first = *data.get(*pos)?;
    *pos += 1;
    let val = match first {
        0x00..=0xfc => first as u64,
        0xfd => {
            let b: [u8; 2] = data.get(*pos..*pos + 2)?.try_into().ok()?;
            *pos += 2;
            u16::from_le_bytes(b) as u64
        }
        0xfe => {
            let b: [u8; 4] = data.get(*pos..*pos + 4)?.try_into().ok()?;
            *pos += 4;
            u32::from_le_bytes(b) as u64
        }
        0xff => {
            let b: [u8; 8] = data.get(*pos..*pos + 8)?.try_into().ok()?;
            *pos += 8;
            u64::from_le_bytes(b)
        }
    };
    Some((val, *pos - start))
}

struct ParsedWire {
    is_segwit: bool,
    base_bytes: usize,
    total_bytes: usize,
    map: WireHexMap,
}

/// Parse raw Bitcoin transaction bytes (legacy or BIP-144 SegWit) into a
/// contiguous, byte-exact `WireHexMap` plus exact `base_bytes`.
fn parse_wire_hex(
    raw: &[u8],
    _version_hint: i64,
    _locktime_hint: u64,
    block_height: Option<u64>,
    is_coinbase: bool,
    raw_hex_str: Option<&str>,
) -> Option<ParsedWire> {
    if raw.len() < 10 {
        return None;
    }
    let mut slices = Vec::new();
    let mut base_bytes = 0usize;

    // 1. nVersion (4 bytes, Base)
    let ver_bytes: [u8; 4] = raw.get(0..4)?.try_into().ok()?;
    let ver = i32::from_le_bytes(ver_bytes);
    let ver_desc = match ver {
        1 => "4-byte little-endian transaction version 1 (original Bitcoin format).".to_string(),
        2 => "4-byte little-endian transaction version 2 (enables BIP-68 relative timelocks).".to_string(),
        3 => "4-byte little-endian transaction version 3 (BIP-431 TRUC package relay policy).".to_string(),
        other => format!("4-byte little-endian transaction version {other} (non-standard version)."),
    };
    slices.push(WireHexSlice {
        kind: "meta",
        display_hex: encode_hex(&raw[0..4]),
        byte_start: 0,
        byte_len: 4,
        is_witness: false,
        title: format!("nVersion = {ver}"),
        desc: ver_desc,
    });
    let mut pos = 4usize;
    base_bytes += 4;

    // 2. Optional BIP-144 SegWit marker (0x00) + flag (0x01) — counts as Witness (1 WU/B)!
    let is_segwit = raw.get(pos) == Some(&0x00)
        && raw.get(pos + 1).is_some_and(|&f| f != 0x00);
    if is_segwit {
        let flag = raw[pos + 1];
        slices.push(WireHexSlice {
            kind: "marker",
            display_hex: encode_hex(&raw[pos..pos + 2]),
            byte_start: pos,
            byte_len: 2,
            is_witness: true,
            title: format!("SegWit Marker (0x00) + Flag (0x{flag:02x})"),
            desc: "BIP-144 header signaling witness data follows the outputs and receives the 75% weight discount (1 WU/B).".to_string(),
        });
        pos += 2;
    }

    // 3. Input count (CompactSize, Base)
    let in_cnt_start = pos;
    let (in_count_u64, in_cnt_len) = read_compact_size(raw, &mut pos)?;
    let in_count = usize::try_from(in_count_u64).ok()?;
    // Every Bitcoin input is at least 41 bytes (32 txid + 4 vout + 1 ss_len + 4 seq)
    if in_count == 0
        || in_count.saturating_mul(41) > raw.len().saturating_sub(pos)
    {
        return None;
    }
    base_bytes += in_cnt_len;
    slices.push(WireHexSlice {
        kind: "in",
        display_hex: encode_hex(&raw[in_cnt_start..pos]),
        byte_start: in_cnt_start,
        byte_len: in_cnt_len,
        is_witness: false,
        title: format!("Input Count = {in_count}"),
        desc: format!(
            "CompactSize varint specifying {} input{} spent by this transaction.",
            in_count,
            if in_count == 1 { "" } else { "s" }
        ),
    });

    // 4. Inputs (all Base)
    let mut grouped_in_start: Option<usize> = None;
    let mut all_final = in_count > 0;
    let mut first_seq: Option<u32> = None;
    for i in 0..in_count {
        let inp_start = pos;
        if i == MAX_HEX_DETAILED_IO {
            grouped_in_start = Some(inp_start);
        }
        // Prevout txid (32 B)
        let prev_txid_slice = raw.get(pos..pos + 32)?;
        pos += 32;
        // Prevout vout (4 B)
        let vout_bytes: [u8; 4] = raw.get(pos..pos + 4)?.try_into().ok()?;
        let vout_idx = u32::from_le_bytes(vout_bytes);
        pos += 4;
        // scriptSig length + bytes
        let ss_start = pos;
        let (ss_len_u64, _) = read_compact_size(raw, &mut pos)?;
        let ss_len = usize::try_from(ss_len_u64).ok()?;
        let ss_end = pos.checked_add(ss_len)?;
        let ss_bytes = raw.get(pos..ss_end)?;
        pos = ss_end;
        // nSequence (4 B)
        let seq_start = pos;
        let seq_bytes: [u8; 4] = raw.get(pos..pos + 4)?.try_into().ok()?;
        let seq = u32::from_le_bytes(seq_bytes);
        pos += 4;
        if i == 0 {
            first_seq = Some(seq);
        }
        if seq != 0xffff_ffff {
            all_final = false;
        }

        base_bytes += pos - inp_start;

        if i < MAX_HEX_DETAILED_IO {
            let is_cb_in = is_coinbase
                && vout_idx == 0xffff_ffff
                && prev_txid_slice.iter().all(|&b| b == 0);
            if is_cb_in {
                slices.push(WireHexSlice {
                    kind: "in",
                    display_hex: display_hex_slice(prev_txid_slice),
                    byte_start: inp_start,
                    byte_len: 32,
                    is_witness: false,
                    title: format!("Input #{i} · Coinbase Null Prevout"),
                    desc: "32 zero bytes: coinbase transactions mint new bitcoin instead of spending a previous UTXO.".to_string(),
                });
                slices.push(WireHexSlice {
                    kind: "in",
                    display_hex: encode_hex(&vout_bytes),
                    byte_start: inp_start + 32,
                    byte_len: 4,
                    is_witness: false,
                    title: format!("Input #{i} · Coinbase vout (0xffffffff)"),
                    desc: "Consensus marker (0xffffffff) identifying a coinbase input.".to_string(),
                });
            } else {
                let mut rev_txid = [0u8; 32];
                for (k, b) in prev_txid_slice.iter().rev().enumerate() {
                    rev_txid[k] = *b;
                }
                let disp_txid = encode_hex(&rev_txid);
                let short_txid =
                    format!("{}...{}", &disp_txid[..8], &disp_txid[56..]);
                slices.push(WireHexSlice {
                    kind: "in",
                    display_hex: display_hex_slice(prev_txid_slice),
                    byte_start: inp_start,
                    byte_len: 32,
                    is_witness: false,
                    title: format!("Input #{i} · Prevout TXID (byte-reversed)"),
                    desc: format!("Parent txid {short_txid} serialized in Bitcoin internal little-endian byte order."),
                });
                slices.push(WireHexSlice {
                    kind: "in",
                    display_hex: encode_hex(&vout_bytes),
                    byte_start: inp_start + 32,
                    byte_len: 4,
                    is_witness: false,
                    title: format!("Input #{i} · Prevout vout = {vout_idx}"),
                    desc: format!("Spends output index #{vout_idx} from the parent transaction (little-endian uint32)."),
                });
            }

            let ss_total_len = ss_end - ss_start;
            let ss_desc = if is_cb_in {
                format!("Coinbase scriptSig ({ss_len} B): carries BIP-34 block height, extra nonce, and mining pool tag.")
            } else if ss_len == 0 {
                "Empty scriptSig (0 B): Native SegWit and Taproot place unlocking data in the witness stack.".to_string()
            } else if is_p2sh_p2wpkh_scriptsig(ss_bytes) {
                "Nested SegWit (P2SH-P2WPKH) redeemScript pushing OP_0 <20B_pubkey_hash>.".to_string()
            } else if is_p2sh_p2wsh_scriptsig(ss_bytes) {
                "Nested SegWit (P2SH-P2WSH) redeemScript pushing OP_0 <32B_witness_script_hash>.".to_string()
            } else {
                format!("Unlocking scriptSig ({ss_len} B) serialized in base bytes (pays full 4 WU/B).")
            };
            slices.push(WireHexSlice {
                kind: "in",
                display_hex: display_hex_slice(&raw[ss_start..ss_end]),
                byte_start: ss_start,
                byte_len: ss_total_len,
                is_witness: false,
                title: format!("Input #{i} · scriptSig ({ss_len} B)"),
                desc: ss_desc,
            });

            slices.push(WireHexSlice {
                kind: "in",
                display_hex: encode_hex(&seq_bytes),
                byte_start: seq_start,
                byte_len: 4,
                is_witness: false,
                title: format!("Input #{i} · nSequence = 0x{seq:08x}"),
                desc: explain_sequence(seq, ver as i64, is_cb_in),
            });
        }
    }
    if let Some(g_start) = grouped_in_start {
        let remaining = in_count - MAX_HEX_DETAILED_IO;
        slices.push(WireHexSlice {
            kind: "in",
            display_hex: display_hex_slice(&raw[g_start..pos]),
            byte_start: g_start,
            byte_len: pos - g_start,
            is_witness: false,
            title: format!("Inputs #{MAX_HEX_DETAILED_IO}..#{} ({remaining} more)", in_count - 1),
            desc: format!("Remaining {remaining} inputs grouped for compact display ({} base bytes).", pos - g_start),
        });
    }

    // 5. Output count (CompactSize, Base)
    let out_cnt_start = pos;
    let (out_count_u64, out_cnt_len) = read_compact_size(raw, &mut pos)?;
    let out_count = usize::try_from(out_count_u64).ok()?;
    // Every Bitcoin output is at least 9 bytes (8 value + 1 spk_len)
    if out_count.saturating_mul(9) > raw.len().saturating_sub(pos) {
        return None;
    }
    base_bytes += out_cnt_len;
    slices.push(WireHexSlice {
        kind: "out",
        display_hex: encode_hex(&raw[out_cnt_start..pos]),
        byte_start: out_cnt_start,
        byte_len: out_cnt_len,
        is_witness: false,
        title: format!("Output Count = {out_count}"),
        desc: format!(
            "CompactSize varint specifying {} output{} created by this transaction.",
            out_count,
            if out_count == 1 { "" } else { "s" }
        ),
    });

    // 6. Outputs (all Base)
    let mut grouped_out_start: Option<usize> = None;
    for o in 0..out_count {
        let out_start = pos;
        if o == MAX_HEX_DETAILED_IO {
            grouped_out_start = Some(out_start);
        }
        let val_bytes: [u8; 8] = raw.get(pos..pos + 8)?.try_into().ok()?;
        let sats = u64::from_le_bytes(val_bytes);
        pos += 8;
        let spk_start = pos;
        let (spk_len_u64, _) = read_compact_size(raw, &mut pos)?;
        let spk_len = usize::try_from(spk_len_u64).ok()?;
        let spk_end = pos.checked_add(spk_len)?;
        let spk_bytes = raw.get(pos..spk_end)?;
        pos = spk_end;

        base_bytes += pos - out_start;

        if o < MAX_HEX_DETAILED_IO {
            let btc = sats as f64 / 100_000_000.0;
            slices.push(WireHexSlice {
                kind: "out",
                display_hex: encode_hex(&val_bytes),
                byte_start: out_start,
                byte_len: 8,
                is_witness: false,
                title: format!("Output #{o} · Value = {} sats", fmt_u64(sats)),
                desc: format!("{btc:.8} BTC encoded as an 8-byte little-endian uint64 in satoshis."),
            });
            let spk_kind = classify_spk_bytes(spk_bytes);
            slices.push(WireHexSlice {
                kind: "out",
                display_hex: display_hex_slice(&raw[spk_start..spk_end]),
                byte_start: spk_start,
                byte_len: spk_end - spk_start,
                is_witness: false,
                title: format!(
                    "Output #{o} · scriptPubKey ({spk_kind}, {spk_len} B)"
                ),
                desc: explain_spk_bytes(spk_bytes, &spk_kind),
            });
        }
    }
    if let Some(g_start) = grouped_out_start {
        let remaining = out_count - MAX_HEX_DETAILED_IO;
        slices.push(WireHexSlice {
            kind: "out",
            display_hex: display_hex_slice(&raw[g_start..pos]),
            byte_start: g_start,
            byte_len: pos - g_start,
            is_witness: false,
            title: format!("Outputs #{MAX_HEX_DETAILED_IO}..#{} ({remaining} more)", out_count - 1),
            desc: format!("Remaining {remaining} outputs grouped for compact display ({} base bytes).", pos - g_start),
        });
    }

    // 7. Witness stacks (if BIP-144 SegWit — all Witness, 1 WU/B!)
    if is_segwit {
        let mut grouped_wit_start: Option<usize> = None;
        for i in 0..in_count {
            let wit_start = pos;
            if i == MAX_HEX_DETAILED_IO {
                grouped_wit_start = Some(wit_start);
            }
            let (item_cnt_u64, _) = read_compact_size(raw, &mut pos)?;
            let item_cnt = usize::try_from(item_cnt_u64).ok()?;
            // Each witness item needs at least 1 byte for its CompactSize length
            if item_cnt > raw.len().saturating_sub(pos) {
                return None;
            }
            for _ in 0..item_cnt {
                let (ilen_u64, _) = read_compact_size(raw, &mut pos)?;
                let ilen = usize::try_from(ilen_u64).ok()?;
                pos = pos.checked_add(ilen)?;
                if pos > raw.len() {
                    return None;
                }
            }
            if i < MAX_HEX_DETAILED_IO {
                let wlen = pos - wit_start;
                let title = if item_cnt == 0 {
                    format!("Input #{i} · Empty Witness (0 items)")
                } else {
                    format!(
                        "Input #{i} · Witness Stack ({item_cnt} {}, {} B)",
                        if item_cnt == 1 { "item" } else { "items" },
                        fmt_u64(wlen as u64)
                    )
                };
                let desc = if item_cnt == 0 {
                    "No witness items for this legacy input (0x00 count byte)."
                        .to_string()
                } else if is_coinbase && item_cnt == 1 && wlen == 34 {
                    "32-byte coinbase witness reserved value (BIP-141 witness commitment nonce).".to_string()
                } else {
                    format!(
                        "SegWit witness data for input #{i} ({} B). Counts at 1 WU/B (75% weight discount vs base bytes).",
                        fmt_u64(wlen as u64)
                    )
                };
                slices.push(WireHexSlice {
                    kind: "wit",
                    display_hex: display_hex_slice(&raw[wit_start..pos]),
                    byte_start: wit_start,
                    byte_len: wlen,
                    is_witness: true,
                    title,
                    desc,
                });
            }
        }
        if let Some(g_start) = grouped_wit_start {
            let remaining = in_count - MAX_HEX_DETAILED_IO;
            slices.push(WireHexSlice {
                kind: "wit",
                display_hex: display_hex_slice(&raw[g_start..pos]),
                byte_start: g_start,
                byte_len: pos - g_start,
                is_witness: true,
                title: format!("Witness Stacks #{MAX_HEX_DETAILED_IO}..#{} ({remaining} more)", in_count - 1),
                desc: format!(
                    "Remaining {remaining} witness stacks grouped ({} B at 1 WU/B).",
                    fmt_u64((pos - g_start) as u64)
                ),
            });
        }
    }

    // 8. nLockTime (4 bytes, Base)
    let lock_bytes: [u8; 4] = raw.get(pos..pos + 4)?.try_into().ok()?;
    let lt = u32::from_le_bytes(lock_bytes) as u64;
    pos += 4;
    base_bytes += 4;

    // Must consume the exact byte length of the serialized transaction!
    if pos != raw.len() {
        return None;
    }

    let bolt3_obscured = detect_bolt3_commitment_tx(
        ver as i64,
        lt,
        in_count,
        first_seq,
        is_coinbase,
    );
    let (lt_label, lt_sub) = summarize_locktime(
        lt,
        block_height,
        is_coinbase,
        all_final,
        bolt3_obscured,
    );
    slices.push(WireHexSlice {
        kind: "lock",
        display_hex: encode_hex(&lock_bytes),
        byte_start: pos - 4,
        byte_len: 4,
        is_witness: false,
        title: format!("nLockTime = {lt_label}"),
        desc: format!("4-byte little-endian locktime ({lt_sub})."),
    });

    // Embed full copyable hex for normal-sized transactions (<= 16 KB raw = 32 KB hex).
    let copy_hex = raw_hex_str
        .filter(|h| h.len() <= 32_768)
        .map(str::to_string);

    Some(ParsedWire {
        is_segwit,
        base_bytes,
        total_bytes: raw.len(),
        map: WireHexMap {
            total_bytes: raw.len(),
            is_segwit,
            slices,
            copy_hex,
        },
    })
}

fn fmt_u64(n: u64) -> String {
    let s = n.to_string();
    let bytes = s.as_bytes();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (i, &b) in bytes.iter().enumerate() {
        if i > 0 && (bytes.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(b as char);
    }
    out
}

fn is_p2sh_p2wpkh_scriptsig(ss: &[u8]) -> bool {
    ss.len() == 23 && ss[0] == 0x16 && ss[1] == 0x00 && ss[2] == 0x14
}

fn is_p2sh_p2wsh_scriptsig(ss: &[u8]) -> bool {
    ss.len() == 35 && ss[0] == 0x22 && ss[1] == 0x00 && ss[2] == 0x20
}

fn classify_spk_bytes(spk: &[u8]) -> String {
    if spk.len() == 34 && spk[0] == 0x51 && spk[1] == 0x20 {
        "P2TR".to_string()
    } else if spk.len() == 22 && spk[0] == 0x00 && spk[1] == 0x14 {
        "P2WPKH".to_string()
    } else if spk.len() == 34 && spk[0] == 0x00 && spk[1] == 0x20 {
        "P2WSH".to_string()
    } else if spk.len() == 25
        && spk[0] == 0x76
        && spk[1] == 0xa9
        && spk[2] == 0x14
        && spk[23] == 0x88
        && spk[24] == 0xac
    {
        "P2PKH".to_string()
    } else if spk.len() == 23
        && spk[0] == 0xa9
        && spk[1] == 0x14
        && spk[22] == 0x87
    {
        "P2SH".to_string()
    } else if spk.first() == Some(&0x6a) {
        if spk.get(1) == Some(&0x5d) {
            "OP_RETURN · Runes".to_string()
        } else {
            "OP_RETURN".to_string()
        }
    } else if (spk.len() == 35 && spk[0] == 0x21 && spk[34] == 0xac)
        || (spk.len() == 67 && spk[0] == 0x41 && spk[66] == 0xac)
    {
        "P2PK".to_string()
    } else if detect_bare_or_redeem_multisig(spk).is_some() {
        "Bare Multisig".to_string()
    } else if spk.len() == 4 && spk == [0x51, 0x02, 0x4e, 0x73] {
        "P2A (Anchor)".to_string()
    } else if spk.len() >= 4
        && spk.len() <= 42
        && (0x52..=0x60).contains(&spk[0])
        && spk[1] as usize == spk.len() - 2
    {
        format!("Witness v{}", spk[0] - 0x50)
    } else {
        "Non-Standard".to_string()
    }
}

fn pretty_output_type(core_type: &str, spk_hex: &str) -> String {
    if !spk_hex.is_empty() {
        if let Some(bytes) = decode_hex(spk_hex) {
            let detected = classify_spk_bytes(&bytes);
            if detected != "Non-Standard" {
                return detected;
            }
        }
    }
    match core_type {
        "witness_v1_taproot" => "P2TR".to_string(),
        "witness_v0_keyhash" => "P2WPKH".to_string(),
        "witness_v0_scripthash" => "P2WSH".to_string(),
        "pubkeyhash" => "P2PKH".to_string(),
        "scripthash" => "P2SH".to_string(),
        "pubkey" => "P2PK".to_string(),
        "multisig" => "Bare Multisig".to_string(),
        "nulldata" => "OP_RETURN".to_string(),
        "anchor" => "P2A (Anchor)".to_string(),
        "witness_unknown" => "Witness Unknown".to_string(),
        "nonstandard" => "Non-Standard".to_string(),
        other if !other.is_empty() => other.to_string(),
        _ => "Non-Standard".to_string(),
    }
}

/// Parse an undefined SegWit witness program (`OP_1..=OP_16 <2..=40B>`,
/// excluding Taproot `OP_1 <32B>` and P2A `OP_1 0x4e73`) as `(version, prog_len)`.
///
/// Deliberately excludes SegWit v0 (`0x00`) with non-20/32-byte length: under
/// BIP-141 wrong-length v0 programs fail unconditionally (provably unspendable),
/// whereas undefined v1–v16 programs evaluate as anyone-can-spend.
fn parse_witness_unknown(spk: &[u8]) -> Option<(u8, usize)> {
    if spk.len() < 4 || spk.len() > 42 {
        return None;
    }
    let ver = match spk[0] {
        0x51..=0x60 => spk[0] - 0x50,
        _ => return None,
    };
    let prog_len = spk[1] as usize;
    if !(2..=40).contains(&prog_len) || spk.len() != 2 + prog_len {
        return None;
    }
    // Exclude defined v1 witness programs (Taproot P2TR 32B and P2A 0x4e73).
    if ver == 1
        && (prog_len == 32
            || (prog_len == 2 && spk[2] == 0x4e && spk[3] == 0x73))
    {
        return None;
    }
    Some((ver, prog_len))
}

fn is_unknown_witness_kind(kind: &str) -> bool {
    kind == "Witness Unknown" || kind.starts_with("Witness v")
}

fn explain_spk_bytes(spk: &[u8], kind: &str) -> String {
    match kind {
        "P2TR" => "OP_1 (0x51) followed by a 32-byte x-only Taproot public key (BIP-341).".to_string(),
        "P2WPKH" => "OP_0 (0x00) followed by a 20-byte HASH160 of a compressed public key (Native SegWit v0).".to_string(),
        "P2WSH" => "OP_0 (0x00) followed by a 32-byte SHA-256 hash of the witnessScript (Native SegWit v0 script).".to_string(),
        "P2PKH" => "Legacy Pay-to-Public-Key-Hash: OP_DUP OP_HASH160 <20B_hash> OP_EQUALVERIFY OP_CHECKSIG.".to_string(),
        "P2SH" => "Pay-to-Script-Hash: OP_HASH160 <20B_script_hash> OP_EQUAL (BIP-16).".to_string(),
        "P2PK" => "Legacy Pay-to-Public-Key: embeds a raw public key directly in the output script.".to_string(),
        "OP_RETURN · Runes" => "Provably unspendable OP_RETURN OP_13 (0x6a5d) Runes protocol Runestone payload.".to_string(),
        "OP_RETURN" => format!("Provably unspendable data output carrying {} bytes.", spk.len().saturating_sub(1)),
        "P2A (Anchor)" => "BIP-431 Pay-to-Anchor (OP_1 0x4e73): keyless anyone-can-spend CPFP fee-bumping output.".to_string(),
        "Bare Multisig" => "Legacy bare multisig publishing raw public keys directly inside scriptPubKey.".to_string(),
        k if is_unknown_witness_kind(k) => match parse_witness_unknown(spk) {
            Some((ver, len)) => format!(
                "Undefined SegWit v{ver} witness program ({len} B): anyone-can-spend under current consensus rules (non-standard to spend via default relay)."
            ),
            None => "Undefined SegWit witness program: anyone-can-spend under current consensus rules (non-standard to spend via default relay).".to_string(),
        },
        _ => format!("Custom or non-standard locking script ({} B).", spk.len()),
    }
}

fn explain_sequence(seq: u32, version: i64, is_coinbase: bool) -> String {
    if is_coinbase {
        return format!("Coinbase input sequence 0x{seq:08x} (unused by consensus for coinbase).");
    }
    match seq {
        0xffff_ffff if version == 3 => {
            "Final nSequence (disables nLockTime), but BIP-431 v3 (TRUC) transactions remain replaceable by policy.".to_string()
        }
        0xffff_ffff => "Final nSequence: disables nLockTime and omits BIP-125 opt-in RBF signaling (Full RBF still applies on modern nodes).".to_string(),
        0xffff_fffe if version == 3 => {
            "Enables transaction nLockTime; BIP-431 v3 (TRUC) transactions remain replaceable by policy.".to_string()
        }
        0xffff_fffe => "Enables transaction nLockTime without signaling BIP-125 opt-in RBF (Full RBF still applies on modern nodes).".to_string(),
        0xffff_fffd => "Signals BIP-125 opt-in Replace-By-Fee (RBF) and enables nLockTime (no relative delay).".to_string(),
        s if version >= 2 && (s & 0x8000_0000) == 0 => {
            let masked = s & 0x0000_ffff;
            if (s & 0x0040_0000) != 0 {
                let secs = (masked as u64) * 512;
                format!(
                    "BIP-68 relative time lock ({} s, ~{:.1} min) and signals BIP-125 RBF.",
                    fmt_u64(secs),
                    secs as f64 / 60.0
                )
            } else {
                format!("BIP-68 relative block lock ({masked} blocks) and signals BIP-125 RBF.")
            }
        }
        _ if version < 2 => {
            "Signals BIP-125 opt-in Replace-By-Fee (RBF) and enables nLockTime (relative locktimes require version 2+)."
                .to_string()
        }
        _ => "Signals BIP-125 opt-in Replace-By-Fee (RBF) and enables nLockTime (relative locktime disabled)."
            .to_string(),
    }
}

fn short_sequence_label(seq: u32, version: i64, is_coinbase: bool) -> String {
    if is_coinbase {
        return "Coinbase".to_string();
    }
    match seq {
        0xffff_ffff if version == 3 => "Final (RBF via v3/TRUC)".to_string(),
        0xffff_ffff => "Final (no BIP-125 signal)".to_string(),
        0xffff_fffe if version == 3 => "LockTime · RBF via v3/TRUC".to_string(),
        0xffff_fffe => "LockTime · no BIP-125 signal".to_string(),
        0xffff_fffd => "BIP-125 RBF".to_string(),
        s if version >= 2 && (s & 0x8000_0000) == 0 => {
            let masked = s & 0x0000_ffff;
            if (s & 0x0040_0000) != 0 {
                format!("BIP-68 +{}s · RBF", (masked as u64) * 512)
            } else {
                format!("BIP-68 +{masked} blk · RBF")
            }
        }
        _ => "BIP-125 RBF".to_string(),
    }
}

/// 21-byte x-coordinate of the half-generator point `G/2` used in short-`R`
/// ECDSA signature-grinding schemes (e.g. Grind-PQ).
const HALF_GENERATOR_R_PREFIX: [u8; 23] = [
    0x02, 0x15, 0x3b, 0x78, 0xce, 0x56, 0x3f, 0x89, 0xa0, 0xed, 0x94, 0x14,
    0xf5, 0xaa, 0x28, 0xad, 0x0d, 0x96, 0xd6, 0x79, 0x5f, 0x9c, 0x63,
];

fn is_half_generator_r_sig(sig: &[u8]) -> bool {
    sig.len() >= 26 && sig[0] == 0x30 && sig[2..25] == HALF_GENERATOR_R_PREFIX
}

/// Decode a Bitcoin Script CScriptNum (1..=4 byte little-endian sign-magnitude).
fn decode_cscript_num(data: &[u8]) -> Option<i64> {
    if data.is_empty() || data.len() > 4 {
        return None;
    }
    let last = data[data.len() - 1];
    let negative = (last & 0x80) != 0;
    let mut mag: i64 = 0;
    for (i, &b) in data.iter().enumerate() {
        let byte = if i == data.len() - 1 { b & 0x7f } else { b };
        mag |= (byte as i64) << (8 * i);
    }
    Some(if negative { -mag } else { mag })
}

/// Classify and describe an individual witness or scriptSig unlocking argument
/// so expanded stacks read like a guided decoded transaction.
fn describe_witness_arg_item(
    idx: usize,
    raw: &[u8],
    is_tapscript: bool,
    is_multisig: bool,
    is_pq: bool,
) -> StackItemNote {
    if raw.is_empty() {
        let (label, explain) = if is_multisig && idx == 0 {
            (
                "Empty Dummy Element (0x00)",
                "Required by Bitcoin consensus due to the historic off-by-one stack pop bug in OP_CHECKMULTISIG.",
            )
        } else {
            (
                "Empty Element (0x00)",
                "Pushes an empty 0-byte vector (false / integer 0) onto the execution stack.",
            )
        };
        return StackItemNote::with_bytes(idx, label, "0 B", explain, raw);
    }

    if is_tapscript {
        if let Some(sh) = decode_schnorr_sighash(raw) {
            return StackItemNote::with_bytes(
                idx,
                format!("Schnorr Signature ({sh})"),
                format!("{} B", raw.len()),
                "BIP-340 Schnorr signature evaluated by the Tapscript leaf.",
                raw,
            );
        }
    } else if let Some(sh) = decode_ecdsa_sighash(raw) {
        if is_half_generator_r_sig(raw) {
            return StackItemNote::with_bytes(
                idx,
                format!("ECDSA Signature ({sh} · G/2 short-R)"),
                format!("{} B", raw.len()),
                "Short-R DER ECDSA signature using the fixed half-generator point (G/2) for script-enforced signature grinding.",
                raw,
            );
        }
        return StackItemNote::with_bytes(
            idx,
            format!("ECDSA Signature ({sh})"),
            format!("{} B", raw.len()),
            "DER-encoded ECDSA signature + 1-byte sighash flag verified by the script.",
            raw,
        );
    }

    if raw.len() == 33 && (raw[0] == 0x02 || raw[0] == 0x03) {
        return StackItemNote::with_bytes(
            idx,
            "Compressed Public Key (33 B)",
            "33 B",
            "33-byte compressed secp256k1 public key pushed onto the stack for script verification.",
            raw,
        );
    }
    if raw.len() == 65 && raw[0] == 0x04 {
        return StackItemNote::with_bytes(
            idx,
            "Uncompressed Public Key (65 B)",
            "65 B",
            "65-byte uncompressed legacy secp256k1 public key pushed onto the stack.",
            raw,
        );
    }
    if raw.len() == 32 {
        let explain = if is_pq {
            "32-byte hash preimage or state commitment opened for hash-based script verification."
        } else {
            "32-byte value (typically a SHA-256 preimage, hash digest, or x-only public key)."
        };
        return StackItemNote::with_bytes(
            idx,
            if is_pq {
                "Hash Preimage / Digest (32 B)"
            } else {
                "32-Byte Data / Preimage"
            },
            "32 B",
            explain,
            raw,
        );
    }
    if raw.len() == 20 {
        return StackItemNote::with_bytes(
            idx,
            if is_pq {
                "Hash Preimage / Digest (20 B)"
            } else {
                "20-Byte Hash / Digest"
            },
            "20 B",
            "20-byte constant (typically a HASH160 / RIPEMD-160 preimage or commitment).",
            raw,
        );
    }
    if let Some(val) = decode_cscript_num(raw) {
        let explain = if is_pq {
            format!(
                "Small script integer {val} (0x{}), typically a branch selector, nibble, or stack index for the verifier.",
                encode_hex(raw)
            )
        } else {
            format!(
                "{}-byte Bitcoin Script integer {val} (0x{}) pushed onto the stack.",
                raw.len(),
                encode_hex(raw)
            )
        };
        return StackItemNote::with_bytes(
            idx,
            format!("Stack Integer ({val})"),
            format!("{} B", raw.len()),
            explain,
            raw,
        );
    }
    StackItemNote::with_bytes(
        idx,
        format!("Witness Argument #{idx}"),
        format!("{} B", fmt_u64(raw.len() as u64)),
        "Raw unlocking stack argument consumed during script execution.",
        raw,
    )
}

fn decode_ecdsa_sighash(sig: &[u8]) -> Option<String> {
    // Strict DER ECDSA signature + 1-byte sighash flag:
    //   0x30 <body_len> 0x02 <r_len> <r...> 0x02 <s_len> <s...> <sighash>
    // Validating exact TLV lengths prevents arbitrary 32-byte hash preimages
    // that happen to start with 0x30 from being misclassified as signatures.
    if sig.len() < 9 || sig.len() > 73 || sig[0] != 0x30 {
        return None;
    }
    let body_len = sig[1] as usize;
    if body_len + 3 != sig.len() || sig[2] != 0x02 {
        return None;
    }
    let r_len = sig[3] as usize;
    if r_len == 0 || 4 + r_len + 2 >= sig.len() {
        return None;
    }
    let s_tag_idx = 4 + r_len;
    if sig[s_tag_idx] != 0x02 {
        return None;
    }
    let s_len = sig[s_tag_idx + 1] as usize;
    if s_len == 0 || s_tag_idx + 2 + s_len + 1 != sig.len() {
        return None;
    }
    let sh = *sig.last()?;
    Some(format_sighash_byte(sh))
}

fn decode_schnorr_sighash(sig: &[u8]) -> Option<String> {
    if sig.len() == 64 {
        Some("SIGHASH_DEFAULT (64 B implicit ALL)".to_string())
    } else if sig.len() == 65 {
        let sh = sig[64];
        if sh == 0x00 {
            None // 0x00 explicit byte is invalid per BIP-341
        } else {
            Some(format_sighash_byte(sh))
        }
    } else {
        None
    }
}

fn format_sighash_byte(sh: u8) -> String {
    let base = match sh & 0x1f {
        0x01 => "SIGHASH_ALL",
        0x02 => "SIGHASH_NONE",
        0x03 => "SIGHASH_SINGLE",
        _ => return format!("SIGHASH(0x{sh:02x})"),
    };
    if (sh & 0x80) != 0 {
        format!("{base} | ANYONECANPAY")
    } else {
        base.to_string()
    }
}

fn parse_push_only_items(script: &[u8]) -> Option<Vec<Vec<u8>>> {
    let mut items = Vec::new();
    let mut i = 0usize;
    while i < script.len() {
        let op = script[i];
        i += 1;
        match op {
            0x00 => items.push(Vec::new()),
            0x01..=0x4b => {
                let n = op as usize;
                let data = script.get(i..i + n)?;
                items.push(data.to_vec());
                i += n;
            }
            0x4c => {
                let n = *script.get(i)? as usize;
                i += 1;
                let data = script.get(i..i + n)?;
                items.push(data.to_vec());
                i += n;
            }
            0x4d => {
                let b: [u8; 2] = script.get(i..i + 2)?.try_into().ok()?;
                let n = u16::from_le_bytes(b) as usize;
                i += 2;
                let data = script.get(i..i + n)?;
                items.push(data.to_vec());
                i += n;
            }
            0x4e => {
                let b: [u8; 4] = script.get(i..i + 4)?.try_into().ok()?;
                let n = u32::from_le_bytes(b) as usize;
                i += 4;
                let data = script.get(i..i + n)?;
                items.push(data.to_vec());
                i += n;
            }
            0x4f => items.push(vec![0x81]), // OP_1NEGATE
            0x51..=0x60 => items.push(vec![op - 0x50]), // OP_1..OP_16
            _ => return None,
        }
    }
    Some(items)
}

fn scriptsig_contains_uncompressed_pubkey(ss: &[u8]) -> bool {
    let Some(items) = parse_push_only_items(ss) else {
        return false;
    };
    items.iter().any(|it| it.len() == 65 && it[0] == 0x04)
}

/// Detect standard M-of-N `OP_CHECKMULTISIG` script (`OP_M <N pubkeys> OP_N OP_CHECKMULTISIG`).
fn detect_bare_or_redeem_multisig(script: &[u8]) -> Option<(u8, u8)> {
    if script.len() < 4 || *script.last()? != 0xae {
        return None;
    }
    let m_op = script[0];
    if !(0x51..=0x60).contains(&m_op) {
        return None;
    }
    let m = m_op - 0x50;
    let n_op = script[script.len() - 2];
    if !(0x51..=0x60).contains(&n_op) {
        return None;
    }
    let n = n_op - 0x50;
    if m == 0 || m > n {
        return None;
    }
    let mut pos = 1usize;
    let mut keys = 0u8;
    while pos < script.len() - 2 {
        let len = script[pos] as usize;
        if len != 33 && len != 65 {
            return None;
        }
        pos += 1 + len;
        keys = keys.saturating_add(1);
    }
    if pos == script.len() - 2 && keys == n {
        Some((m, n))
    } else {
        None
    }
}

/// Detect BIP-342 Tapscript `OP_CHECKSIGADD` M-of-N pattern.
fn detect_tapscript_multisig(script: &[u8]) -> Option<(u8, u8)> {
    // Pattern: <32B> OP_CHECKSIG <32B> OP_CHECKSIGADD ... <M> OP_NUMEQUAL (or OP_GREATERTHANOREQUAL)
    let mut pos = 0usize;
    let mut keys = 0u8;
    let mut saw_checksig = false;
    let mut saw_csa = false;
    while pos < script.len() {
        let op = script[pos];
        pos += 1;
        if op == 0x20 && pos + 32 <= script.len() {
            pos += 32;
            if let Some(&next) = script.get(pos) {
                if next == 0xac {
                    saw_checksig = true;
                    keys = keys.saturating_add(1);
                    pos += 1;
                    continue;
                } else if next == 0xba {
                    saw_csa = true;
                    keys = keys.saturating_add(1);
                    pos += 1;
                    continue;
                }
            }
            return None;
        } else if (0x51..=0x60).contains(&op) && saw_checksig && saw_csa {
            let m = op - 0x50;
            if let Some(&fin) = script.get(pos) {
                if (fin == 0x9c || fin == 0x87 || fin == 0xa2)
                    && pos + 1 == script.len()
                    && m <= keys
                {
                    return Some((m, keys));
                }
            }
            return None;
        } else {
            return None;
        }
    }
    None
}

/// High-confidence structural Bitcoin Script contract patterns detected in
/// P2WSH witnessScripts, P2SH redeemScripts, and Tapscript leaves.
#[derive(Debug, Clone, PartialEq, Eq)]
enum ContractPattern {
    /// BOLT #3 Lightning `to_local`:
    /// `OP_IF <revocation_pk> OP_ELSE <to_self_delay> OP_CSV OP_DROP <delayed_pk> OP_ENDIF OP_CHECKSIG`
    LightningToLocal { delay_blocks: Option<u32> },
    /// BOLT #3 Lightning Offered or Received HTLC script.
    LightningHtlc { is_received: bool },
    /// Generic Hash Time-Locked Contract (atomic swap / submarine swap).
    Htlc {
        hash_op: &'static str,
        timelock_op: &'static str,
    },
    /// Timelocked vault / delayed recovery script using CLTV or CSV.
    Timelocked {
        is_csv: bool,
        lock_value: Option<u64>,
    },
}

impl ContractPattern {
    fn badge_suffix(&self) -> &'static str {
        match self {
            Self::LightningToLocal { .. } => "Lightning to_local",
            Self::LightningHtlc { .. } => "Lightning HTLC",
            Self::Htlc { .. } => "HTLC",
            Self::Timelocked { is_csv: true, .. } => "Timelocked (CSV)",
            Self::Timelocked { is_csv: false, .. } => "Timelocked (CLTV)",
        }
    }

    fn short_label(&self) -> String {
        match self {
            Self::LightningToLocal {
                delay_blocks: Some(d),
            } => {
                format!("Lightning to_local ({} blk delay)", fmt_u64(*d as u64))
            }
            Self::LightningToLocal { delay_blocks: None } => {
                "Lightning to_local".to_string()
            }
            Self::LightningHtlc { is_received: true } => {
                "Lightning Received HTLC".to_string()
            }
            Self::LightningHtlc { is_received: false } => {
                "Lightning Offered HTLC".to_string()
            }
            Self::Htlc {
                hash_op,
                timelock_op,
            } => format!("HTLC ({hash_op} + {timelock_op})"),
            Self::Timelocked { is_csv, lock_value } => match lock_value {
                Some(v) => format!(
                    "{} Timelock ({})",
                    if *is_csv { "CSV" } else { "CLTV" },
                    format_script_timelock(*is_csv, *v)
                ),
                None => {
                    if *is_csv {
                        "CSV Relative Timelock".to_string()
                    } else {
                        "CLTV Absolute Timelock".to_string()
                    }
                }
            },
        }
    }

    fn explain(&self, wrapper: &str) -> String {
        match self {
            Self::LightningToLocal {
                delay_blocks: Some(d),
            } => format!(
                "{wrapper} matches BOLT #3's Lightning to_local revocation/delay script: either the counterparty sweeps immediately with the revocation key (if a revoked state was broadcast), or the broadcaster claims after a {}-block OP_CHECKSEQUENCEVERIFY delay.",
                fmt_u64(*d as u64)
            ),
            Self::LightningToLocal { delay_blocks: None } => format!(
                "{wrapper} matches BOLT #3's Lightning to_local script: immediate revocation path or CSV-delayed local claim path."
            ),
            Self::LightningHtlc { is_received } => format!(
                "{wrapper} matches BOLT #3's Lightning {} HTLC contract: enforces revocation-key penalty, 32-byte payment preimage hash lock, and timeout/multisig resolution paths.",
                if *is_received { "received" } else { "offered" }
            ),
            Self::Htlc {
                hash_op,
                timelock_op,
            } => format!(
                "{wrapper} is a Hash Time-Locked Contract (HTLC) combining an {hash_op} preimage claim branch with a {timelock_op} refund branch, commonly used for Lightning submarine swaps, cross-chain atomic swaps, and conditional escrows."
            ),
            Self::Timelocked {
                is_csv: true,
                lock_value: Some(v),
            } => format!(
                "{wrapper} enforces a BIP-112 relative timelock (OP_CHECKSEQUENCEVERIFY: {}) before this spending path can confirm.",
                format_script_timelock(true, *v)
            ),
            Self::Timelocked {
                is_csv: false,
                lock_value: Some(v),
            } => format!(
                "{wrapper} enforces a BIP-65 absolute timelock (OP_CHECKLOCKTIMEVERIFY: {}) before this spending path can confirm.",
                format_script_timelock(false, *v)
            ),
            Self::Timelocked { is_csv: true, .. } => format!(
                "{wrapper} contains an OP_CHECKSEQUENCEVERIFY (BIP-112) relative timelock condition."
            ),
            Self::Timelocked { is_csv: false, .. } => format!(
                "{wrapper} contains an OP_CHECKLOCKTIMEVERIFY (BIP-65) absolute timelock condition."
            ),
        }
    }
}

struct RawScriptToken<'a> {
    op: u8,
    data: Option<&'a [u8]>,
}

/// Tokenize up to 512 raw script tokens safely without panicking on truncated pushes.
/// Returns `None` if the script contains a truncated data push (malformed script).
fn parse_raw_script_tokens(script: &[u8]) -> Option<Vec<RawScriptToken<'_>>> {
    let mut out = Vec::new();
    let mut pos = 0usize;
    while pos < script.len() && out.len() < 512 {
        let op = script[pos];
        pos += 1;
        let push_len = match op {
            0x01..=0x4b => Some(op as usize),
            0x4c => {
                let &n = script.get(pos)?;
                pos += 1;
                Some(n as usize)
            }
            0x4d => {
                let b = script.get(pos..pos + 2)?;
                pos += 2;
                Some(u16::from_le_bytes([b[0], b[1]]) as usize)
            }
            0x4e => {
                let b = script.get(pos..pos + 4)?;
                pos += 4;
                Some(u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as usize)
            }
            _ => None,
        };
        if let Some(n) = push_len {
            let end = pos.checked_add(n)?;
            let data = script.get(pos..end)?;
            pos = end;
            out.push(RawScriptToken {
                op,
                data: Some(data),
            });
        } else {
            out.push(RawScriptToken { op, data: None });
        }
    }
    Some(out)
}

/// Decode a positive Bitcoin CScriptNum from either small-int opcode (`OP_0..OP_16`)
/// or a 1..=5-byte little-endian data push (rejecting negative numbers).
fn decode_script_num(tok: &RawScriptToken<'_>) -> Option<u64> {
    match (tok.op, tok.data) {
        (0x00, None) => Some(0),
        (0x51..=0x60, None) => Some((tok.op - 0x50) as u64),
        (_, Some(bytes)) if !bytes.is_empty() && bytes.len() <= 5 => {
            if (bytes[bytes.len() - 1] & 0x80) != 0 {
                return None; // negative CScriptNum
            }
            let mut val = 0u64;
            for (i, &b) in bytes.iter().enumerate() {
                val |= (b as u64) << (8 * i);
            }
            Some(val)
        }
        _ => None,
    }
}

fn format_script_timelock(is_csv: bool, raw_val: u64) -> String {
    if is_csv {
        let masked = raw_val & 0x0000_ffff;
        if (raw_val & 0x0040_0000) != 0 {
            let secs = masked.saturating_mul(512);
            if secs >= 86_400 {
                format!("~{:.1}d ({}s)", secs as f64 / 86_400.0, fmt_u64(secs))
            } else if secs >= 3600 {
                format!("~{:.1}h ({}s)", secs as f64 / 3600.0, fmt_u64(secs))
            } else {
                format!("{}s", fmt_u64(secs))
            }
        } else {
            format!(
                "{} {}",
                fmt_u64(masked),
                if masked == 1 { "block" } else { "blocks" }
            )
        }
    } else if raw_val < 500_000_000 {
        format!("block #{}", fmt_u64(raw_val))
    } else {
        format_unix_utc_date(raw_val)
            .map(|d| format!("{d} UTC"))
            .unwrap_or_else(|| format!("UNIX {}", fmt_u64(raw_val)))
    }
}

/// Detect high-confidence Bitcoin Script contract patterns (BOLT #3 Lightning
/// `to_local` & HTLCs, generic atomic-swap HTLCs, and CLTV/CSV timelocked vaults),
/// ignoring unexecuted `OP_FALSE OP_IF ... OP_ENDIF` data envelopes.
fn classify_contract_script(script: &[u8]) -> Option<ContractPattern> {
    let tokens = parse_raw_script_tokens(script)?;
    if tokens.is_empty() {
        return None;
    }

    // 1. Exact BOLT #3 Lightning `to_local`:
    //    OP_IF <32|33B pk> OP_ELSE <delay> OP_CSV OP_DROP <32|33B pk> OP_ENDIF OP_CHECKSIG
    if tokens.len() == 9
        && tokens[0].op == 0x63
        && tokens[1]
            .data
            .is_some_and(|d| d.len() == 32 || d.len() == 33)
        && tokens[2].op == 0x67
        && tokens[4].op == 0xb2
        && tokens[5].op == 0x75
        && tokens[6]
            .data
            .is_some_and(|d| d.len() == 32 || d.len() == 33)
        && tokens[7].op == 0x68
        && tokens[8].op == 0xac
    {
        let delay_blocks = decode_script_num(&tokens[3]).and_then(|v| {
            // Only report active block-based CSV delays (bit 31 & bit 22 clear)
            if (v & 0x8040_0000) == 0 && (v & 0xffff) > 0 {
                Some((v & 0xffff) as u32)
            } else {
                None
            }
        });
        return Some(ContractPattern::LightningToLocal { delay_blocks });
    }

    // 2. BOLT #3 Lightning Offered / Received HTLC structural prefix:
    //    OP_DUP OP_HASH160 <20B> OP_EQUAL OP_IF OP_CHECKSIG OP_ELSE <33B> OP_SWAP OP_SIZE <0x20> OP_EQUAL ...
    if tokens.len() >= 18
        && tokens[0].op == 0x76 // OP_DUP
        && tokens[1].op == 0xa9 // OP_HASH160
        && tokens[2].data.is_some_and(|d| d.len() == 20)
        && tokens[3].op == 0x87 // OP_EQUAL
        && tokens[4].op == 0x63 // OP_IF
        && tokens[5].op == 0xac // OP_CHECKSIG
        && tokens[6].op == 0x67 // OP_ELSE
        && tokens[7].data.is_some_and(|d| d.len() == 33)
        && tokens[8].op == 0x7c // OP_SWAP
        && tokens[9].op == 0x82 // OP_SIZE
        && decode_script_num(&tokens[10]) == Some(32)
        && tokens[11].op == 0x87 // OP_EQUAL
        && tokens.iter().any(|t| t.op == 0xae)
    // OP_CHECKMULTISIG
    {
        let is_received = tokens.iter().any(|t| t.op == 0xb1); // OP_CLTV in received HTLC
        return Some(ContractPattern::LightningHtlc { is_received });
    }

    // Walk executable tokens while skipping dead `OP_FALSE OP_IF ... OP_ENDIF` envelopes
    // (e.g. Ordinals inscriptions) so embedded data cannot trigger false positives.
    let mut has_if = false;
    let mut has_else = false;
    let mut has_endif = false;
    let mut has_sig = false;
    let mut preimage_hash_op: Option<&'static str> = None;
    let mut first_timelock: Option<(bool, Option<u64>)> = None;

    let mut i = 0usize;
    let mut dead_if_depth = 0usize;
    while i < tokens.len() {
        let op = tokens[i].op;
        if dead_if_depth > 0 {
            if op == 0x63 || op == 0x64 {
                dead_if_depth += 1;
            } else if op == 0x68 {
                dead_if_depth -= 1;
            }
            i += 1;
            continue;
        }
        // Skip `OP_0 OP_IF ... OP_ENDIF` unexecuted data envelopes
        if op == 0x00 && tokens.get(i + 1).is_some_and(|t| t.op == 0x63) {
            dead_if_depth = 1;
            i += 2;
            continue;
        }

        match op {
            0x63 | 0x64 => has_if = true,
            0x67 => has_else = true,
            0x68 => has_endif = true,
            0xac | 0xad | 0xae | 0xaf | 0xba => has_sig = true,
            // Preimage hash lock: `<hash_op> <20B|32B digest> OP_EQUAL[VERIFY]`
            // Explicitly exclude P2PKH pubkey-hash (`OP_DUP OP_HASH160 <20B> OP_EQUALVERIFY OP_CHECKSIG`)
            // so timelocked P2PKH recovery scripts are never misclassified as HTLCs.
            0xa6 | 0xa8 | 0xa9 | 0xaa => {
                let expected_len = match op {
                    0xa6 | 0xa9 => 20usize,
                    _ => 32usize,
                };
                let is_p2pkh_pattern = op == 0xa9
                    && i > 0
                    && tokens[i - 1].op == 0x76
                    && tokens.get(i + 2).is_some_and(|t| t.op == 0x88)
                    && tokens.get(i + 3).is_some_and(|t| t.op == 0xac);
                let has_digest_eq = tokens
                    .get(i + 1)
                    .and_then(|t| t.data)
                    .is_some_and(|d| d.len() == expected_len)
                    && tokens
                        .get(i + 2)
                        .is_some_and(|t| t.op == 0x87 || t.op == 0x88);
                if !is_p2pkh_pattern
                    && has_digest_eq
                    && preimage_hash_op.is_none()
                {
                    preimage_hash_op = Some(match op {
                        0xa6 => "OP_RIPEMD160",
                        0xa8 => "OP_SHA256",
                        0xa9 => "OP_HASH160",
                        _ => "OP_HASH256",
                    });
                }
            }
            0xb1 | 0xb2 if first_timelock.is_none() => {
                let is_csv = op == 0xb2;
                let lock_val = if i > 0 {
                    decode_script_num(&tokens[i - 1])
                } else {
                    None
                };
                // Ignore disabled CSV values (BIP-68 bit 31 set)
                if is_csv && lock_val.is_some_and(|v| (v & 0x8000_0000) != 0) {
                    i += 1;
                    continue;
                }
                first_timelock = Some((is_csv, lock_val));
            }
            _ => {}
        }
        i += 1;
    }

    if let (Some(hash_op), Some((is_csv, _))) =
        (preimage_hash_op, first_timelock)
    {
        if has_if && has_else && has_endif && has_sig {
            return Some(ContractPattern::Htlc {
                hash_op,
                timelock_op: if is_csv { "CSV" } else { "CLTV" },
            });
        }
    }

    if let Some((is_csv, lock_value)) = first_timelock {
        return Some(ContractPattern::Timelocked { is_csv, lock_value });
    }

    None
}

/// Detect BOLT #3's obscured 48-bit Lightning commitment number encoding.
///
/// Strict structural conditions from BOLT #3 ("Commitment Transaction"):
/// - Non-coinbase, `nVersion == 2`
/// - Exactly 1 input (spending the channel funding output)
/// - `nLockTime` top byte is `0x20` (`0x2000_0000..=0x20ff_ffff`)
/// - Input #0 `nSequence` top byte is `0x80` (`0x8000_0000..=0x80ff_ffff`,
///   which clears BIP-68 enforcement while carrying the upper 24 obscured bits)
///
/// Returns the 48-bit obscured commitment value `(upper24 << 24) | lower24`.
fn detect_bolt3_commitment_tx(
    version: i64,
    locktime: u64,
    input_count: usize,
    first_seq: Option<u32>,
    is_coinbase: bool,
) -> Option<u64> {
    if is_coinbase
        || version != 2
        || input_count != 1
        || (locktime & 0xff00_0000) != 0x2000_0000
    {
        return None;
    }
    let seq = first_seq?;
    if (seq & 0xff00_0000) != 0x8000_0000 {
        return None;
    }
    let upper24 = (seq & 0x00ff_ffff) as u64;
    let lower24 = locktime & 0x00ff_ffff;
    Some((upper24 << 24) | lower24)
}

/// Compute exact whole-script opcode totals across all bytes of `script`
/// (including scripts well beyond `MAX_ASM_TOKENS`), returning `None` when
/// no summary-worthy opcodes are present (e.g. simple P2TR/P2WPKH outputs).
fn summarize_script_ops(
    script: &[u8],
    is_tapscript: bool,
) -> Option<ScriptOpSummary> {
    let mut s = ScriptOpSummary::default();
    let mut pos = 0usize;
    while pos < script.len() {
        let op = script[pos];
        pos += 1;
        let push_len: Option<usize> = match op {
            0x01..=0x4b => Some(op as usize),
            0x4c => script.get(pos).map(|&b| {
                pos += 1;
                b as usize
            }),
            0x4d => script.get(pos..pos + 2).map(|b| {
                pos += 2;
                u16::from_le_bytes([b[0], b[1]]) as usize
            }),
            0x4e => script.get(pos..pos + 4).map(|b| {
                pos += 4;
                u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as usize
            }),
            _ => None,
        };
        if let Some(n) = push_len {
            let take = n.min(script.len().saturating_sub(pos));
            pos += take;
            continue;
        }
        if is_tapscript
            && matches!(
                op,
                80 | 98
                    | 126..=129
                    | 131..=134
                    | 137..=138
                    | 141..=142
                    | 149..=153
                    | 187..=254
            )
        {
            s.special_ops += 1;
            continue;
        }
        match op {
            0x63 | 0x64 => s.branches += 1,
            0xa6..=0xaa => s.hash_ops += 1,
            0xac..=0xaf => s.sig_ops += 1,
            0xba if is_tapscript => s.sig_ops += 1,
            0xb1 => s.cltv = true,
            0xb2 => s.csv = true,
            0x7e..=0x81 | 0x83..=0x86 | 0x8d | 0x8e | 0x95..=0x99 => {
                s.special_ops += 1;
            }
            _ => {}
        }
    }
    let has_any = s.sig_ops > 0
        || s.hash_ops > 0
        || s.branches > 0
        || s.cltv
        || s.csv
        || s.special_ops > 0;
    has_any.then_some(s)
}

/// Disassemble raw Bitcoin Script bytes into the initial window (`0..MAX_ASM_TOKENS`)
/// of educational `AsmToken`s, preserving exact total op count & remaining count.
pub fn disassemble_script(
    script: &[u8],
    is_tapscript: bool,
) -> (Vec<AsmToken>, usize, usize) {
    let page =
        disassemble_script_range(script, is_tapscript, 0, MAX_ASM_TOKENS);
    (page.tokens, page.total_ops, page.remaining)
}

/// Disassemble a bounded slice `[offset .. offset + limit]` of raw Bitcoin Script bytes,
/// returning exact total/remaining counts for on-demand "Show next N opcodes" paging.
pub fn disassemble_script_range(
    script: &[u8],
    is_tapscript: bool,
    offset: usize,
    limit: usize,
) -> ScriptPage {
    let clamped_limit = limit.clamp(1, 512);
    let end = offset.saturating_add(clamped_limit);
    let mut tokens = Vec::new();
    let mut total_ops = 0usize;
    let mut pos = 0usize;

    while pos < script.len() {
        let op = script[pos];
        pos += 1;
        let tok_idx = total_ops;
        total_ops += 1;

        let push_len: Option<usize> = match op {
            0x01..=0x4b => Some(op as usize),
            0x4c => script.get(pos).map(|&b| {
                pos += 1;
                b as usize
            }),
            0x4d => script.get(pos..pos + 2).map(|b| {
                pos += 2;
                u16::from_le_bytes([b[0], b[1]]) as usize
            }),
            0x4e => script.get(pos..pos + 4).map(|b| {
                pos += 4;
                u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as usize
            }),
            _ => None,
        };

        if let Some(n) = push_len {
            let avail = script.len().saturating_sub(pos);
            let take = n.min(avail);
            let data = &script[pos..pos + take];
            pos += take;

            if tok_idx >= offset && tok_idx < end {
                let label = format_push_data(data, n != take);
                let push_hex = if data.len() <= 520 {
                    Some(encode_hex(data))
                } else {
                    Some(format!(
                        "{}... ({} B total)",
                        encode_hex(&data[..64]),
                        fmt_u64(data.len() as u64)
                    ))
                };
                tokens.push(AsmToken {
                    kind: "op-push",
                    text: label,
                    op: None,
                    push_hex,
                    push_bytes: Some(data.len()),
                    push_explain: Some(explain_push_data(data, n != take)),
                });
            }
            continue;
        }

        if tok_idx >= offset && tok_idx < end {
            let (name, kind) = opcode_name_and_kind(op, is_tapscript);
            tokens.push(AsmToken {
                kind,
                text: name.clone(),
                op: Some(name),
                push_hex: None,
                push_bytes: None,
                push_explain: None,
            });
        }
    }

    let returned = tokens.len();
    let remaining = total_ops.saturating_sub(offset.saturating_add(returned));
    ScriptPage {
        tokens,
        offset,
        returned,
        total_ops,
        remaining,
        script_bytes: script.len(),
    }
}

/// Produce a Mononaut-style run-length-folded view of a Bitcoin Script:
/// collapses consecutive identical opcodes (`OP_2DROP × 29`, `OP_SHA256 × 15`),
/// consecutive same-length data pushes (`<20B> × 120`), and repeating
/// multi-token motifs of period 2..=12 (`(<9B> <20B>) × 206`,
/// `(OP_HASH160 <20B> OP_EQUALVERIFY) × 5`), while keeping interactive opcode
/// and pattern explanations clickable.
///
/// Returns `None` for small or non-repetitive scripts (requiring `total_ops >= 24`
/// and at least 25% token reduction) so ordinary scripts stay uncluttered.
pub fn fold_script_tokens(
    script: &[u8],
    is_tapscript: bool,
) -> Option<Vec<AsmToken>> {
    const MAX_FOLDED_TOKENS: usize = 192;
    const MAX_PASS1_RUNS: usize = 8_192;
    const MAX_MOTIF_PERIOD: usize = 12;

    if script.len() < 48 {
        return None;
    }

    #[derive(Clone, PartialEq, Eq)]
    enum BaseKey {
        Op(u8),
        Push1B(u8),
        PushLen(usize),
        Trunc,
    }

    #[derive(Clone, PartialEq, Eq)]
    enum MotifKey {
        Op(u8, usize),
        Push1B(u8, usize),
        PushLen(usize, usize),
        Trunc,
    }

    struct PendingRun {
        key: BaseKey,
        count: usize,
        sample_tok: AsmToken,
    }

    struct RunEntry {
        motif_key: MotifKey,
        tok: AsmToken,
        motif_label: String,
        raw_ops: usize,
    }

    let flush_run = |run: PendingRun, out: &mut Vec<RunEntry>| {
        if out.len() >= MAX_PASS1_RUNS {
            return;
        }
        let count = run.count;
        let (motif_key, tok, motif_label) = match run.key {
            BaseKey::Op(op) => {
                let mut tok = run.sample_tok;
                if count > 1 {
                    tok.text = format!("{} \u{00d7} {}", tok.text, count);
                }
                let motif_label = tok.text.clone();
                (MotifKey::Op(op, count), tok, motif_label)
            }
            BaseKey::Push1B(b) => {
                let label = format!("<0x{b:02x}>");
                if count <= 1 {
                    (MotifKey::Push1B(b, 1), run.sample_tok, label)
                } else {
                    let text = format!("{label} \u{00d7} {count}");
                    let tok = AsmToken {
                        kind: "op-push",
                        text: text.clone(),
                        op: None,
                        push_hex: None,
                        push_bytes: Some(1),
                        push_explain: Some(format!(
                            "{} consecutive 1-byte pushes ({label}) folded together (switch to Raw to inspect individual bytes).",
                            fmt_u64(count as u64),
                        )),
                    };
                    (MotifKey::Push1B(b, count), tok, text)
                }
            }
            BaseKey::PushLen(len) => {
                if count <= 1 {
                    (
                        MotifKey::PushLen(len, 1),
                        run.sample_tok,
                        format!("<{len}B>"),
                    )
                } else {
                    let text = format!("<{len}B> \u{00d7} {count}");
                    let tok = AsmToken {
                        kind: "op-push",
                        text: text.clone(),
                        op: None,
                        push_hex: None,
                        push_bytes: Some(len),
                        push_explain: Some(format!(
                            "{} consecutive {}-byte data pushes folded together (switch to Raw to inspect individual bytes).",
                            fmt_u64(count as u64),
                            fmt_u64(len as u64)
                        )),
                    };
                    (MotifKey::PushLen(len, count), tok, text)
                }
            }
            BaseKey::Trunc => {
                let label = run.sample_tok.text.clone();
                (MotifKey::Trunc, run.sample_tok, label)
            }
        };
        out.push(RunEntry {
            motif_key,
            tok,
            motif_label,
            raw_ops: count,
        });
    };

    let mut runs: Vec<RunEntry> = Vec::new();
    let mut pending: Option<PendingRun> = None;
    let mut total_ops = 0usize;
    let mut pos = 0usize;
    let mut pass1_capped = false;

    while pos < script.len() {
        let op = script[pos];
        pos += 1;
        total_ops += 1;

        let push_len: Option<usize> = match op {
            0x01..=0x4b => Some(op as usize),
            0x4c => script.get(pos).map(|&b| {
                pos += 1;
                b as usize
            }),
            0x4d => script.get(pos..pos + 2).map(|b| {
                pos += 2;
                u16::from_le_bytes([b[0], b[1]]) as usize
            }),
            0x4e => script.get(pos..pos + 4).map(|b| {
                pos += 4;
                u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as usize
            }),
            _ => None,
        };

        let (key, tok) = if let Some(n) = push_len {
            let avail = script.len().saturating_sub(pos);
            let take = n.min(avail);
            let data = &script[pos..pos + take];
            pos += take;
            if pass1_capped {
                continue;
            }
            let trunc = n != take;
            let label = format_push_data(data, trunc);
            let k = if trunc {
                BaseKey::Trunc
            } else if data.len() == 1 {
                BaseKey::Push1B(data[0])
            } else {
                BaseKey::PushLen(data.len())
            };
            (
                k,
                AsmToken {
                    kind: "op-push",
                    text: label,
                    op: None,
                    // Omit raw hex from folded summary to keep JSON compact
                    // (the Raw tab still carries full push hex + inspector).
                    push_hex: None,
                    push_bytes: Some(data.len()),
                    push_explain: Some(explain_push_data(data, trunc)),
                },
            )
        } else {
            if pass1_capped {
                continue;
            }
            let (name, kind) = opcode_name_and_kind(op, is_tapscript);
            (
                BaseKey::Op(op),
                AsmToken {
                    kind,
                    text: name.clone(),
                    op: Some(name),
                    push_hex: None,
                    push_bytes: None,
                    push_explain: None,
                },
            )
        };

        if let Some(ref mut cur) = pending {
            if cur.key == key {
                cur.count += 1;
                continue;
            }
        }
        if let Some(prev) = pending.take() {
            flush_run(prev, &mut runs);
            if runs.len() >= MAX_PASS1_RUNS {
                pass1_capped = true;
                continue;
            }
        }
        pending = Some(PendingRun {
            key,
            count: 1,
            sample_tok: tok,
        });
    }

    if let Some(prev) = pending.take() {
        flush_run(prev, &mut runs);
    }

    // Pass 2: collapse repeating multi-token motifs (periods 2..=6) such as
    // `(<9B> <20B>) × 250` or `(OP_HASH160 <20B> OP_EQUALVERIFY) × 5`.
    let mut out: Vec<AsmToken> =
        Vec::with_capacity(runs.len().min(MAX_FOLDED_TOKENS + 1));
    let mut i = 0usize;
    let mut capped = pass1_capped;

    while i < runs.len() {
        if out.len() >= MAX_FOLDED_TOKENS {
            capped = true;
            break;
        }

        let mut best_period = 0usize;
        let mut best_reps = 0usize;
        let mut best_span = 0usize;

        for p in 2..=MAX_MOTIF_PERIOD {
            if i + p * 2 > runs.len() {
                break;
            }
            if runs[i..i + p]
                .iter()
                .any(|r| matches!(r.motif_key, MotifKey::Trunc))
            {
                continue;
            }
            let mut reps = 1usize;
            while i + (reps + 1) * p <= runs.len()
                && (0..p).all(|j| {
                    runs[i + reps * p + j].motif_key == runs[i + j].motif_key
                })
            {
                reps += 1;
            }
            let span = p * reps;
            if reps >= 2 && span >= 6 && span > best_span {
                best_period = p;
                best_reps = reps;
                best_span = span;
            }
        }

        if best_period > 0 {
            let motif_slice = &runs[i..i + best_period];
            let inner = motif_slice
                .iter()
                .map(|r| r.motif_label.as_str())
                .collect::<Vec<_>>()
                .join(" ");
            let total_motif_ops: usize =
                runs[i..i + best_span].iter().map(|r| r.raw_ops).sum();
            let kind = if motif_slice.iter().any(|r| r.tok.kind == "op-sig") {
                "op-sig"
            } else if motif_slice.iter().any(|r| r.tok.kind == "op-hash") {
                "op-hash"
            } else if motif_slice.iter().all(|r| r.tok.kind == "op-push") {
                "op-push"
            } else {
                "op"
            };
            out.push(AsmToken {
                kind,
                text: format!("({inner}) \u{00d7} {best_reps}"),
                op: None,
                push_hex: None,
                push_bytes: None,
                push_explain: Some(format!(
                    "Repeating {best_period}-step pattern ({inner}) folded {} times ({} ops total; switch to Raw to inspect individual bytes and opcodes).",
                    fmt_u64(best_reps as u64),
                    fmt_u64(total_motif_ops as u64),
                )),
            });
            i += best_span;
        } else {
            out.push(runs[i].tok.clone());
            i += 1;
        }
    }

    let real_folded_len = out.len();
    if capped {
        out.push(AsmToken::note(
            "op-trunc",
            format!("... (capped at {MAX_FOLDED_TOKENS} folded groups)"),
        ));
    }

    if total_ops >= 24 && real_folded_len * 100 <= total_ops * 75 {
        Some(out)
    } else {
        None
    }
}

/// Plain-English explanation for a raw Bitcoin Script data push.
fn explain_push_data(data: &[u8], truncated_raw: bool) -> String {
    if truncated_raw {
        return format!(
            "Truncated pushdata operand ({} B present; commonly inside non-executed OP_RETURN payloads).",
            data.len()
        );
    }
    if data.is_empty() {
        return "Pushes an empty 0-byte vector (false / integer 0) onto the execution stack."
            .to_string();
    }
    if data.len() <= 4 {
        // Decode Bitcoin CScriptNum (little-endian sign-magnitude)
        let last = data[data.len() - 1];
        let negative = (last & 0x80) != 0;
        let mut mag: i64 = 0;
        for (i, &b) in data.iter().enumerate() {
            let byte = if i == data.len() - 1 { b & 0x7f } else { b };
            mag |= (byte as i64) << (8 * i);
        }
        let val = if negative { -mag } else { mag };
        if data.len() >= 3 && data.iter().all(|&b| (0x20..=0x7e).contains(&b)) {
            if let Ok(s) = std::str::from_utf8(data) {
                return format!(
                    "Pushes {}-byte constant 0x{} (ASCII \"{s}\", script integer {val}) onto the stack.",
                    data.len(),
                    encode_hex(data)
                );
            }
        }
        return format!(
            "Pushes {}-byte constant 0x{} (script integer {val}) onto the execution stack.",
            data.len(),
            encode_hex(data)
        );
    }
    if data.len() == 20 {
        return "Pushes a 20-byte constant onto the stack (typically a HASH160 / RIPEMD-160 digest of a public key or hash commitment)."
            .to_string();
    }
    if data.len() == 32 {
        return "Pushes a 32-byte constant onto the stack (typically a SHA-256 hash digest or BIP-340 x-only Taproot public key)."
            .to_string();
    }
    if data.len() == 33 && (data[0] == 0x02 || data[0] == 0x03) {
        return "Pushes a 33-byte compressed secp256k1 public key onto the stack."
            .to_string();
    }
    if data.len() == 65 && data[0] == 0x04 {
        return "Pushes a 65-byte uncompressed legacy secp256k1 public key onto the stack."
            .to_string();
    }
    if data.len() <= 80 && data.iter().all(|&b| (0x20..=0x7e).contains(&b)) {
        return format!(
            "Pushes {} bytes of ASCII text data onto the execution stack.",
            data.len()
        );
    }
    format!(
        "Pushes {} raw bytes onto the execution stack as a constant operand.",
        fmt_u64(data.len() as u64)
    )
}

fn format_push_data(data: &[u8], truncated_raw: bool) -> String {
    if data.is_empty() {
        return "<0B>".to_string();
    }
    if data.len() <= 8 {
        if data.iter().all(|&b| (0x20..=0x7e).contains(&b)) && data.len() >= 3 {
            if let Ok(s) = std::str::from_utf8(data) {
                return format!("\"{s}\"");
            }
        }
        return format!("<{}>", encode_hex(data));
    }
    // Check for short readable UTF-8 text (e.g. OP_RETURN or MIME tag)
    if data.len() <= 48 && data.iter().all(|&b| (0x20..=0x7e).contains(&b)) {
        if let Ok(s) = std::str::from_utf8(data) {
            return format!("\"{s}\" ({} B)", data.len());
        }
    }
    let suffix = if truncated_raw { " truncated" } else { "" };
    format!(
        "<{} B: {}...{}{suffix}>",
        data.len(),
        encode_hex(&data[..4]),
        encode_hex(&data[data.len() - 3..])
    )
}

fn opcode_name_and_kind(op: u8, is_tapscript: bool) -> (String, &'static str) {
    // BIP-342 Tapscript OP_SUCCESSx
    if is_tapscript
        && matches!(
            op,
            80 | 98 | 126..=129 | 131..=134 | 137..=138 | 141..=142 | 149..=153 | 187..=254
        )
    {
        return (format!("OP_SUCCESS{op}"), "op-trunc");
    }
    let (name, kind) = match op {
        0x00 => ("OP_0", "op"),
        0x4c => ("OP_PUSHDATA1", "op"),
        0x4d => ("OP_PUSHDATA2", "op"),
        0x4e => ("OP_PUSHDATA4", "op"),
        0x4f => ("OP_1NEGATE", "op"),
        0x50 => ("OP_RESERVED", "op"),
        0x51 => ("OP_1", "op"),
        0x52 => ("OP_2", "op"),
        0x53 => ("OP_3", "op"),
        0x54 => ("OP_4", "op"),
        0x55 => ("OP_5", "op"),
        0x56 => ("OP_6", "op"),
        0x57 => ("OP_7", "op"),
        0x58 => ("OP_8", "op"),
        0x59 => ("OP_9", "op"),
        0x5a => ("OP_10", "op"),
        0x5b => ("OP_11", "op"),
        0x5c => ("OP_12", "op"),
        0x5d => ("OP_13", "op"),
        0x5e => ("OP_14", "op"),
        0x5f => ("OP_15", "op"),
        0x60 => ("OP_16", "op"),
        0x61 => ("OP_NOP", "op"),
        0x62 => ("OP_VER", "op"),
        0x63 => ("OP_IF", "op"),
        0x64 => ("OP_NOTIF", "op"),
        0x65 => ("OP_VERIF", "op"),
        0x66 => ("OP_VERNOTIF", "op"),
        0x67 => ("OP_ELSE", "op"),
        0x68 => ("OP_ENDIF", "op"),
        0x69 => ("OP_VERIFY", "op"),
        0x6a => ("OP_RETURN", "op"),
        0x6b => ("OP_TOALTSTACK", "op"),
        0x6c => ("OP_FROMALTSTACK", "op"),
        0x6d => ("OP_2DROP", "op"),
        0x6e => ("OP_2DUP", "op"),
        0x6f => ("OP_3DUP", "op"),
        0x70 => ("OP_2OVER", "op"),
        0x71 => ("OP_2ROT", "op"),
        0x72 => ("OP_2SWAP", "op"),
        0x73 => ("OP_IFDUP", "op"),
        0x74 => ("OP_DEPTH", "op"),
        0x75 => ("OP_DROP", "op"),
        0x76 => ("OP_DUP", "op"),
        0x77 => ("OP_NIP", "op"),
        0x78 => ("OP_OVER", "op"),
        0x79 => ("OP_PICK", "op"),
        0x7a => ("OP_ROLL", "op"),
        0x7b => ("OP_ROT", "op"),
        0x7c => ("OP_SWAP", "op"),
        0x7d => ("OP_TUCK", "op"),
        // Disabled legacy string/bitwise/arithmetic opcodes (invalid even in unexecuted
        // legacy/SegWit v0 branches; Tapscript turns these into OP_SUCCESSx above).
        0x7e => ("OP_CAT", "op-trunc"),
        0x7f => ("OP_SUBSTR", "op-trunc"),
        0x80 => ("OP_LEFT", "op-trunc"),
        0x81 => ("OP_RIGHT", "op-trunc"),
        0x82 => ("OP_SIZE", "op"),
        0x83 => ("OP_INVERT", "op-trunc"),
        0x84 => ("OP_AND", "op-trunc"),
        0x85 => ("OP_OR", "op-trunc"),
        0x86 => ("OP_XOR", "op-trunc"),
        0x87 => ("OP_EQUAL", "op"),
        0x88 => ("OP_EQUALVERIFY", "op"),
        0x89 => ("OP_RESERVED1", "op"),
        0x8a => ("OP_RESERVED2", "op"),
        0x8b => ("OP_1ADD", "op"),
        0x8c => ("OP_1SUB", "op"),
        0x8d => ("OP_2MUL", "op-trunc"),
        0x8e => ("OP_2DIV", "op-trunc"),
        0x8f => ("OP_NEGATE", "op"),
        0x90 => ("OP_ABS", "op"),
        0x91 => ("OP_NOT", "op"),
        0x92 => ("OP_0NOTEQUAL", "op"),
        0x93 => ("OP_ADD", "op"),
        0x94 => ("OP_SUB", "op"),
        0x95 => ("OP_MUL", "op-trunc"),
        0x96 => ("OP_DIV", "op-trunc"),
        0x97 => ("OP_MOD", "op-trunc"),
        0x98 => ("OP_LSHIFT", "op-trunc"),
        0x99 => ("OP_RSHIFT", "op-trunc"),
        0x9a => ("OP_BOOLAND", "op"),
        0x9b => ("OP_BOOLOR", "op"),
        0x9c => ("OP_NUMEQUAL", "op"),
        0x9d => ("OP_NUMEQUALVERIFY", "op"),
        0x9e => ("OP_NUMNOTEQUAL", "op"),
        0x9f => ("OP_LESSTHAN", "op"),
        0xa0 => ("OP_GREATERTHAN", "op"),
        0xa1 => ("OP_LESSTHANOREQUAL", "op"),
        0xa2 => ("OP_GREATERTHANOREQUAL", "op"),
        0xa3 => ("OP_MIN", "op"),
        0xa4 => ("OP_MAX", "op"),
        0xa5 => ("OP_WITHIN", "op"),
        0xa6 => ("OP_RIPEMD160", "op-hash"),
        0xa7 => ("OP_SHA1", "op-hash"),
        0xa8 => ("OP_SHA256", "op-hash"),
        0xa9 => ("OP_HASH160", "op-hash"),
        0xaa => ("OP_HASH256", "op-hash"),
        0xab => ("OP_CODESEPARATOR", "op"),
        0xac => ("OP_CHECKSIG", "op-sig"),
        0xad => ("OP_CHECKSIGVERIFY", "op-sig"),
        0xae => ("OP_CHECKMULTISIG", "op-sig"),
        0xaf => ("OP_CHECKMULTISIGVERIFY", "op-sig"),
        0xb0 => ("OP_NOP1", "op"),
        0xb1 => ("OP_CHECKLOCKTIMEVERIFY", "op"),
        0xb2 => ("OP_CHECKSEQUENCEVERIFY", "op"),
        0xb3 => ("OP_NOP4", "op"),
        0xb4 => ("OP_NOP5", "op"),
        0xb5 => ("OP_NOP6", "op"),
        0xb6 => ("OP_NOP7", "op"),
        0xb7 => ("OP_NOP8", "op"),
        0xb8 => ("OP_NOP9", "op"),
        0xb9 => ("OP_NOP10", "op"),
        0xba if is_tapscript => ("OP_CHECKSIGADD", "op-sig"),
        _ => return (format!("OP_0x{op:02x}"), "op"),
    };
    (name.to_string(), kind)
}

#[allow(clippy::too_many_arguments)]
fn dissect_input(
    index: usize,
    inp: &Value,
    prev: Option<&PrevoutRef>,
    version: i64,
    block_height: Option<u64>,
    output_spk_hexes: &HashSet<String>,
    any_uncompressed_pubkey: &mut bool,
    detected_pq_family: &mut Option<PqScriptFamily>,
    detected_pq_details: &mut Option<(usize, usize)>,
    detected_inscription: &mut Option<(Option<String>, usize)>,
    detected_multisig: &mut Option<(u8, u8)>,
) -> DissectedInput {
    let seq = inp["sequence"].as_u64().unwrap_or(0xffff_ffff) as u32;
    let is_cb = !inp["coinbase"].is_null();
    let seq_hex = format!("0x{seq:08x}");
    let seq_label = short_sequence_label(seq, version, is_cb);

    if is_cb {
        let cb_hex = inp["coinbase"].as_str().unwrap_or("");
        let cb_bytes = decode_hex(cb_hex).unwrap_or_default();
        let mut stack = vec![StackItemNote::with_bytes(
            0,
            "Coinbase scriptSig",
            format!("{} B", cb_bytes.len()),
            extract_coinbase_explain(&cb_bytes, block_height),
            &cb_bytes,
        )];
        if let Some(wit_arr) = inp["txinwitness"].as_array() {
            if let Some(first_w) = wit_arr.first().and_then(Value::as_str) {
                let w_bytes = decode_hex(first_w).unwrap_or_default();
                stack.push(StackItemNote::with_bytes(
                    1,
                    "Witness Reserved Value",
                    format!("{} B", w_bytes.len()),
                    "32-byte nonce committed inside the block's BIP-141 witness Merkle root.",
                    &w_bytes,
                ));
            }
        }
        let stack_total = stack.len();
        return DissectedInput {
            index,
            badge: "Coinbase".to_string(),
            address: Some("Block Reward (Newly Minted)".to_string()),
            value_sats: None,
            prevout_txid: None,
            prevout_vout: None,
            sequence_hex: seq_hex,
            sequence_label: seq_label,
            sighash_label: "None (Consensus Mint)".to_string(),
            pq_status: "neutral",
            pq_note: "Mints block subsidy + transaction fees; spends no previous UTXO.".to_string(),
            stack,
            stack_total,
            script_label: Some("Coinbase Payload".to_string()),
            script_explain: Some(
                "Coinbase inputs create new bitcoin rather than spending an existing UTXO. This payload is not executed against a locking script; miners use it for the mandatory BIP-34 block height, extra nonce, and mining pool tag."
                    .to_string(),
            ),
            asm: vec![AsmToken::note(
                "op-push",
                format!("<{} B coinbase payload>", cb_bytes.len()),
            )],
            folded_asm: None,
            total_ops: 0,
            script_bytes: cb_bytes.len(),
            truncated_ops: 0,
            script_summary: None,
        };
    }

    let prevout_txid = inp["txid"].as_str().map(str::to_string);
    let prevout_vout = inp["vout"].as_u64().and_then(|v| u32::try_from(v).ok());
    let ss_bytes = inp["scriptSig"]["hex"]
        .as_str()
        .and_then(decode_hex)
        .unwrap_or_default();
    let wit_items: Vec<Vec<u8>> = inp["txinwitness"]
        .as_array()
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str().and_then(decode_hex))
                .collect()
        })
        .unwrap_or_default();

    let prev_type = prev.map(|p| p.script_type.as_str()).unwrap_or("");
    let prev_reused_in_out =
        prev.and_then(|p| p.script_hex.as_deref()).is_some_and(|h| {
            !h.is_empty() && output_spk_hexes.contains(&h.to_ascii_lowercase())
        });

    // Infer spend type cleanly from prevout scriptPubKey (authoritative) or
    // witness/scriptSig structure (when unconfirmed >25 inputs skipped prevout RPC).
    let is_p2tr = prev_type == "P2TR"
        || (prev_type.is_empty()
            && ss_bytes.is_empty()
            && ((wit_items.len() == 1
                && (wit_items[0].len() == 64 || wit_items[0].len() == 65))
                || (wit_items.len() >= 2 && {
                    let slices: Vec<&[u8]> =
                        wit_items.iter().map(Vec::as_slice).collect();
                    super::script_parse::extract_tapscript(&slices).is_some()
                })));
    let is_p2wpkh = prev_type == "P2WPKH"
        || (prev_type.is_empty()
            && ss_bytes.is_empty()
            && wit_items.len() == 2
            && wit_items[1].len() == 33
            && (wit_items[1][0] == 0x02 || wit_items[1][0] == 0x03)
            && decode_ecdsa_sighash(&wit_items[0]).is_some());
    let is_p2wsh = prev_type == "P2WSH"
        || (prev_type.is_empty()
            && ss_bytes.is_empty()
            && !is_p2tr
            && !is_p2wpkh
            && !wit_items.is_empty());
    let is_nested_p2wpkh = (prev_type == "P2SH" || prev_type.is_empty())
        && is_p2sh_p2wpkh_scriptsig(&ss_bytes)
        && !wit_items.is_empty();
    let is_nested_p2wsh = (prev_type == "P2SH" || prev_type.is_empty())
        && is_p2sh_p2wsh_scriptsig(&ss_bytes)
        && !wit_items.is_empty();

    let mut stack = Vec::new();
    let mut stack_total = 0usize;
    let mut script_label: Option<String> = None;
    let mut script_explain: Option<String> = None;
    let mut asm = Vec::new();
    let mut folded_asm: Option<Vec<AsmToken>> = None;
    let mut script_summary: Option<ScriptOpSummary> = None;
    let mut total_ops = 0usize;
    let mut script_bytes = 0usize;
    let mut truncated_ops = 0usize;
    let mut sighash_label = "N/A".to_string();
    let badge: String;
    let pq_status: &'static str;
    let pq_note: String;

    if is_p2tr {
        stack_total = wit_items.len();
        let has_annex = wit_items.len() >= 2
            && wit_items.last().is_some_and(|w| w.first() == Some(&0x50));
        let eff_len = if has_annex {
            wit_items.len() - 1
        } else {
            wit_items.len()
        };
        if eff_len == 1 {
            // Taproot Key-Path spend
            let sig = &wit_items[0];
            badge = "P2TR · Key-Path".to_string();
            sighash_label = decode_schnorr_sighash(sig)
                .unwrap_or_else(|| format!("{} B witness item", sig.len()));
            stack.push(StackItemNote::with_bytes(
                0,
                "Schnorr Signature (BIP-340)",
                format!("{} B", sig.len()),
                "Key-path spend: signs directly with the tweaked Taproot output key. Any hidden script branches stay completely private.",
                sig,
            ));
            asm.push(AsmToken::note("op-sig", "KEY-PATH SPEND"));
            asm.push(AsmToken::note(
                "op-push",
                " (no Tapscript executed; verified directly against prevout OP_1 <32B_key>)",
            ));
            pq_status = "warn";
            pq_note = "P2TR output published a raw 32-byte x-only pubkey on chain before spend."
                .to_string();
        } else if eff_len >= 2
            && is_valid_taproot_control_block(&wit_items[eff_len - 1])
        {
            // Taproot Script-Path spend
            let cb = &wit_items[eff_len - 1];
            let leaf = &wit_items[eff_len - 2];
            let leaf_ver = cb[0] & 0xfe;
            let parity = if (cb[0] & 1) == 0 { "even" } else { "odd" };
            let merkle_depth = (cb.len() - 33) / 32;
            let is_nums = cb.len() >= 33 && cb[1..33] == BIP341_NUMS_KEY;

            let pq_m = classify_pq_script(leaf, true);
            let ins_list = parse_inscriptions_in_tapscript(leaf);
            let ts_msig = detect_tapscript_multisig(leaf);
            let contract_pat =
                if pq_m.is_none() && ins_list.is_empty() && ts_msig.is_none() {
                    classify_contract_script(leaf)
                } else {
                    None
                };

            if let Some(m) = pq_m {
                if detected_pq_family.is_none() {
                    *detected_pq_family = Some(m.family);
                    *detected_pq_details =
                        Some((m.script_bytes, m.opcodes as usize));
                }
                badge = "P2TR · BitVM / Tapscript".to_string();
            } else if !ins_list.is_empty() {
                if detected_inscription.is_none() {
                    let total_payload: usize =
                        ins_list.iter().map(|e| e.payload_bytes).sum();
                    let mime =
                        ins_list.iter().find_map(|e| e.content_type.clone());
                    *detected_inscription = Some((mime, total_payload));
                }
                badge = "P2TR · Ordinals Reveal".to_string();
            } else if let Some((m, n)) = ts_msig {
                if detected_multisig.is_none() {
                    *detected_multisig = Some((m, n));
                }
                badge = format!("P2TR · {m}-of-{n} Tapscript");
            } else if let Some(ref pat) = contract_pat {
                badge = format!("P2TR · {}", pat.badge_suffix());
            } else {
                badge = "P2TR · Script-Path".to_string();
            }

            let arg_count = eff_len - 2;
            let mut sig_count = 0usize;
            let mut last_sh: Option<String> = None;
            for arg in &wit_items[..arg_count] {
                if let Some(sh) = decode_schnorr_sighash(arg) {
                    sig_count += 1;
                    last_sh = Some(sh);
                }
            }
            if arg_count <= 6 {
                for (si, arg) in wit_items[..arg_count].iter().enumerate() {
                    stack.push(describe_witness_arg_item(
                        si,
                        arg,
                        true,
                        ts_msig.is_some(),
                        pq_m.is_some(),
                    ));
                }
            } else {
                let arg_bytes: usize =
                    wit_items[..arg_count].iter().map(Vec::len).sum();
                stack.push(StackItemNote::group(
                    0,
                    arg_count - 1,
                    format!("Tapscript Argument Stack ({arg_count} items)"),
                    format!("{} B", fmt_u64(arg_bytes as u64)),
                    if pq_m.is_some() {
                        "Hash preimages and state nibbles evaluated by the Tapscript verifier leaf."
                    } else {
                        "Witness stack inputs passed into the Tapscript leaf before execution."
                    },
                    arg_count,
                ));
            }

            let (leaf_asm, leaf_ops, leaf_trunc) =
                disassemble_script(leaf, true);
            asm = leaf_asm;
            folded_asm = fold_script_tokens(leaf, true);
            script_summary = summarize_script_ops(leaf, true);
            total_ops = leaf_ops;
            script_bytes = leaf.len();
            truncated_ops = leaf_trunc;
            script_label = Some("Tapscript Leaf".to_string());
            script_explain = Some(if pq_m.is_some() {
                "To spend this Taproot script-path output, Bitcoin nodes verify the control block's Merkle proof against the output key, then execute these BIP-342 opcodes over the witness stack above to check the hash-ladder computation.".to_string()
            } else if !ins_list.is_empty() {
                "The control block proves this Tapscript leaf belongs to the Taproot output. Inside, an OP_FALSE OP_IF ... OP_ENDIF envelope stores the Ordinals inscription payload (skipped during execution), followed by the spending signature check.".to_string()
            } else if let Some((m, n)) = ts_msig {
                format!("The control block proves this Tapscript leaf belongs to the Taproot output. Nodes then execute these BIP-342 opcodes to verify {m}-of-{n} Schnorr signatures via OP_CHECKSIGADD.")
            } else if let Some(ref pat) = contract_pat {
                pat.explain("This Tapscript leaf")
            } else {
                "To spend a Taproot script-path output, nodes first check the control block's Merkle proof against the funding output key, then execute this Tapscript leaf with the witness stack arguments above.".to_string()
            });

            let leaf_label = if pq_m.is_some() {
                "Tapscript Leaf (Hash-Ladder Verifier)".to_string()
            } else if !ins_list.is_empty() {
                "Tapscript Leaf (Ordinals Envelope)".to_string()
            } else if let Some(ref pat) = contract_pat {
                format!("Tapscript Leaf ({})", pat.short_label())
            } else {
                "Tapscript Leaf (BIP-342)".to_string()
            };
            stack.push(StackItemNote::with_bytes(
                eff_len - 2,
                leaf_label,
                format!(
                    "{} B · {} ops",
                    fmt_u64(leaf.len() as u64),
                    fmt_u64(leaf_ops as u64)
                ),
                "Executable Tapscript branch committed in the Taproot Merkle tree.",
                leaf,
            ));

            let cb_note = if is_nums {
                format!(
                    "Leaf version 0x{leaf_ver:02x} ({parity} Y-parity), Merkle depth {merkle_depth}. Uses BIP-341 provably-unspendable NUMS internal key."
                )
            } else {
                format!(
                    "Leaf version 0x{leaf_ver:02x} ({parity} Y-parity), Merkle depth {merkle_depth}. Proves this leaf belongs to the Taproot output key."
                )
            };
            stack.push(StackItemNote::with_bytes(
                eff_len - 1,
                format!(
                    "Control Block (v0x{leaf_ver:02x} · Depth {merkle_depth})"
                ),
                format!("{} B", cb.len()),
                cb_note,
                cb,
            ));
            if has_annex {
                let annex = wit_items.last().unwrap();
                stack.push(StackItemNote::with_bytes(
                    wit_items.len() - 1,
                    "Taproot Annex (0x50 · Non-Standard)",
                    format!("{} B", annex.len()),
                    "Optional BIP-341 annex item; non-standard under Bitcoin Core default relay policy.",
                    annex,
                ));
            }

            sighash_label = if sig_count > 1 {
                format!(
                    "{sig_count}x Schnorr ({})",
                    last_sh.unwrap_or_default()
                )
            } else if let Some(sh) = last_sh {
                sh
            } else {
                "Tapscript verifier (no top-level sig)".to_string()
            };
            pq_status = "warn";
            pq_note = if pq_m.is_some() {
                "Not PQ custody: P2TR still exposes a secp256k1 internal key-path on chain."
                    .to_string()
            } else {
                "P2TR output published a raw 32-byte x-only pubkey on chain."
                    .to_string()
            };
        } else if eff_len >= 2
            && wit_items[eff_len - 1].len() >= 33
            && (wit_items[eff_len - 1].len() - 33).is_multiple_of(32)
            && wit_items[eff_len - 1].len() <= 33 + 128 * 32
        {
            // BIP-341 unknown Taproot leaf version (non-0xc0 soft-fork hook)
            let cb = &wit_items[eff_len - 1];
            let leaf = &wit_items[eff_len - 2];
            let leaf_ver = cb[0] & 0xfe;
            let parity = if (cb[0] & 1) == 0 { "even" } else { "odd" };
            let merkle_depth = (cb.len() - 33) / 32;
            badge = format!("P2TR · Unknown Leaf (0x{leaf_ver:02x})");
            sighash_label = "Unknown Taproot leaf version".to_string();
            stack.push(StackItemNote::with_bytes(
                eff_len - 2,
                format!("Unknown Tapleaf Payload (v0x{leaf_ver:02x})"),
                format!("{} B", fmt_u64(leaf.len() as u64)),
                "BIP-341 treats unknown leaf versions (not 0xc0) as anyone-can-spend soft-fork hooks (non-standard relay).",
                leaf,
            ));
            stack.push(StackItemNote::with_bytes(
                eff_len - 1,
                format!("Control Block (v0x{leaf_ver:02x} · Depth {merkle_depth})"),
                format!("{} B", cb.len()),
                format!("Leaf version 0x{leaf_ver:02x} ({parity} Y-parity), Merkle depth {merkle_depth}."),
                cb,
            ));
            script_bytes = leaf.len();
            pq_status = "warn";
            pq_note =
                "P2TR output published a raw 32-byte x-only pubkey on chain."
                    .to_string();
        } else {
            badge = "P2TR · Non-Standard Witness".to_string();
            pq_status = "warn";
            pq_note =
                "P2TR output published a raw 32-byte x-only pubkey on chain."
                    .to_string();
        }
    } else if is_p2wpkh || is_nested_p2wpkh {
        stack_total = wit_items.len();
        badge = if is_nested_p2wpkh {
            "P2SH-P2WPKH · Nested SegWit".to_string()
        } else {
            "P2WPKH".to_string()
        };
        if let Some(sig) = wit_items.first() {
            let sh = decode_ecdsa_sighash(sig)
                .unwrap_or_else(|| "ECDSA DER".to_string());
            sighash_label = sh.clone();
            stack.push(StackItemNote::with_bytes(
                0,
                format!("ECDSA Signature ({sh})"),
                format!("{} B", sig.len()),
                "DER-encoded ECDSA signature + 1-byte sighash flag (pays 1 WU/B witness discount).",
                sig,
            ));
        }
        if let Some(pk) = wit_items.get(1) {
            let is_uncomp = pk.len() == 65 && pk[0] == 0x04;
            if is_uncomp {
                *any_uncompressed_pubkey = true;
            }
            stack.push(StackItemNote::with_bytes(
                1,
                if is_uncomp {
                    "Uncompressed Public Key (65 B)"
                } else {
                    "Compressed Public Key (33 B)"
                },
                format!("{} B", pk.len()),
                "HASH160 of this key matches the 20-byte witness program from the funding output.",
                pk,
            ));
        }
        asm.push(AsmToken::note(
            "op-sig",
            if is_nested_p2wpkh {
                "NESTED P2SH-P2WPKH"
            } else {
                "IMPLICIT P2WPKH"
            },
        ));
        asm.push(AsmToken::note(
            "op-push",
            if is_nested_p2wpkh {
                " (scriptSig pushes OP_0 <20B_key_hash>; verified as P2WPKH in witness)"
            } else {
                " (OP_DUP OP_HASH160 <20B_key_hash> OP_EQUALVERIFY OP_CHECKSIG executed from witness)"
            },
        ));
        pq_status = if prev_reused_in_out { "danger" } else { "ok" };
        pq_note = if prev_reused_in_out {
            "Address reused in an output: pubkey revealed here is now permanently exposed."
                .to_string()
        } else {
            "Key was hashed (HASH160) while unspent; revealed only on spend."
                .to_string()
        };
    } else if is_p2wsh || is_nested_p2wsh {
        stack_total = wit_items.len();
        let prefix = if is_nested_p2wsh {
            "P2SH-P2WSH"
        } else {
            "P2WSH"
        };
        if let Some(ws) = wit_items.last() {
            let pq_m = classify_pq_script(ws, false);
            let msig = detect_bare_or_redeem_multisig(ws);
            let contract_pat = if pq_m.is_none() && msig.is_none() {
                classify_contract_script(ws)
            } else {
                None
            };
            if let Some(m) = pq_m {
                if detected_pq_family.is_none() {
                    *detected_pq_family = Some(m.family);
                    *detected_pq_details =
                        Some((m.script_bytes, m.opcodes as usize));
                }
                let clean_lbl = m
                    .family
                    .label()
                    .strip_suffix(&format!(" {prefix}"))
                    .unwrap_or_else(|| m.family.label());
                badge = format!("{prefix} · {clean_lbl}");
            } else if let Some((m, n)) = msig {
                if detected_multisig.is_none() {
                    *detected_multisig = Some((m, n));
                }
                badge = format!("{prefix} · {m}-of-{n} Multisig");
            } else if let Some(ref pat) = contract_pat {
                badge = format!("{prefix} · {}", pat.badge_suffix());
            } else {
                badge = format!("{prefix} · Script-Path");
            }

            let arg_items = &wit_items[..wit_items.len() - 1];
            let mut sig_count = 0usize;
            let mut last_sh: Option<String> = None;
            for arg in arg_items {
                if let Some(sh) = decode_ecdsa_sighash(arg) {
                    sig_count += 1;
                    last_sh = Some(sh);
                }
            }
            if arg_items.len() <= 6 {
                for (si, arg) in arg_items.iter().enumerate() {
                    stack.push(describe_witness_arg_item(
                        si,
                        arg,
                        false,
                        msig.is_some(),
                        pq_m.is_some(),
                    ));
                }
            } else {
                let arg_bytes: usize = arg_items.iter().map(Vec::len).sum();
                let arg_explain = if pq_m.is_some() {
                    "Unlocking arguments (hash preimages, short-R ECDSA signatures, pubkeys, and state nibbles) pushed onto the stack before executing the witnessScript."
                } else {
                    "Unlocking witness stack items pushed onto the stack before executing the witnessScript."
                };
                stack.push(StackItemNote::group(
                    0,
                    arg_items.len() - 1,
                    if pq_m.is_some() {
                        format!(
                            "Unlocking Stack & Preimages ({} items)",
                            arg_items.len()
                        )
                    } else {
                        format!(
                            "Witness Stack Arguments ({} items)",
                            arg_items.len()
                        )
                    },
                    format!("{} B", fmt_u64(arg_bytes as u64)),
                    arg_explain,
                    arg_items.len(),
                ));
            }

            let (ws_asm, ws_ops, ws_trunc) = disassemble_script(ws, false);
            asm = ws_asm;
            folded_asm = fold_script_tokens(ws, false);
            script_summary = summarize_script_ops(ws, false);
            total_ops = ws_ops;
            script_bytes = ws.len();
            truncated_ops = ws_trunc;
            script_label = Some("WitnessScript".to_string());
            script_explain = Some(if let Some(m) = pq_m {
                format!(
                    "To spend this {prefix} output, Bitcoin nodes verify SHA-256(witnessScript) matches the 32-byte funding hash, then execute these {} opcodes against the {} witness items above to verify {} commitments before releasing the funds.",
                    fmt_u64(ws_ops as u64),
                    arg_items.len(),
                    m.family.label()
                )
            } else if let Some((m, n)) = msig {
                format!(
                    "To spend this {prefix} output, Bitcoin nodes verify SHA-256(witnessScript) matches the 32-byte funding hash, then run OP_CHECKMULTISIG using the {m} of {n} signatures provided in the witness stack above."
                )
            } else if let Some(ref pat) = contract_pat {
                pat.explain(&format!("This {prefix} witnessScript"))
            } else {
                format!(
                    "To spend this {prefix} output, Bitcoin nodes verify SHA-256(witnessScript) matches the 32-byte funding hash, then execute these opcodes against the witness stack above. The spend succeeds if execution finishes with a single truthy value."
                )
            });

            stack.push(StackItemNote::with_bytes(
                wit_items.len() - 1,
                if let Some((m, n)) = msig {
                    format!("WitnessScript ({m}-of-{n} Multisig)")
                } else if let Some(m) = pq_m {
                    format!("WitnessScript ({})", m.family.label())
                } else if let Some(ref pat) = contract_pat {
                    format!("WitnessScript ({})", pat.short_label())
                } else {
                    "WitnessScript (P2WSH)".to_string()
                },
                format!(
                    "{} B · {} ops",
                    fmt_u64(ws.len() as u64),
                    fmt_u64(ws_ops as u64)
                ),
                "SHA-256 of this script equals the 32-byte P2WSH locking hash from the funding output.",
                ws,
            ));

            sighash_label = if pq_m.is_some() && sig_count > 0 {
                format!(
                    "Hash-based + {sig_count}x {}",
                    last_sh.unwrap_or_else(|| "ECDSA".to_string())
                )
            } else if sig_count > 1 {
                format!(
                    "{sig_count}x {}",
                    last_sh.unwrap_or_else(|| "ECDSA".to_string())
                )
            } else if let Some(sh) = last_sh {
                sh
            } else if pq_m.is_some() {
                "Hash-based script verification".to_string()
            } else {
                "Script-path verification".to_string()
            };
        } else {
            badge = format!("{prefix} · Script");
        }
        pq_status = if prev_reused_in_out { "danger" } else { "ok" };
        pq_note = if prev_reused_in_out {
            "Address reused in an output: witnessScript & keys revealed here are now exposed."
                .to_string()
        } else {
            "Script was hashed (SHA-256) while unspent; no pubkey exposed at rest.".to_string()
        };
    } else if prev_type == "P2PK"
        || (prev_type.is_empty()
            && super::script_parse::is_p2pk_scriptsig(&ss_bytes))
    {
        badge = "Legacy P2PK".to_string();
        if let Some(items) = parse_push_only_items(&ss_bytes) {
            stack_total = items.len();
            if let Some(sig) = items.first() {
                let sh = decode_ecdsa_sighash(sig)
                    .unwrap_or_else(|| "ECDSA DER".to_string());
                sighash_label = sh.clone();
                stack.push(StackItemNote::with_bytes(
                    0,
                    format!("ECDSA Signature ({sh})"),
                    format!("{} B", sig.len()),
                    "Legacy P2PK signature in scriptSig (pays full 4 WU/B weight).",
                    sig,
                ));
            }
        }
        let (ss_asm, ss_ops, ss_trunc) = disassemble_script(&ss_bytes, false);
        asm = ss_asm;
        total_ops = ss_ops;
        script_bytes = ss_bytes.len();
        truncated_ops = ss_trunc;
        script_label = Some("scriptSig".to_string());
        script_explain = Some(
            "Early Bitcoin P2PK spends push a single ECDSA signature via scriptSig, which nodes then verify directly against the raw public key stored in the funding output's scriptPubKey."
                .to_string(),
        );
        pq_status = "danger";
        pq_note = "Legacy P2PK exposed its raw public key directly in the funding output at rest."
            .to_string();
    } else if prev_type == "P2SH" {
        let items = parse_push_only_items(&ss_bytes).unwrap_or_default();
        stack_total = items.len();
        if let Some(rs) = items.last() {
            let msig = detect_bare_or_redeem_multisig(rs);
            let pq_m = classify_pq_script(rs, false);
            let contract_pat = if pq_m.is_none() && msig.is_none() {
                classify_contract_script(rs)
            } else {
                None
            };
            if let Some(m) = pq_m {
                if detected_pq_family.is_none() {
                    *detected_pq_family = Some(m.family);
                    *detected_pq_details =
                        Some((m.script_bytes, m.opcodes as usize));
                }
                badge = format!("P2SH · {}", m.family.label());
            } else if let Some((m, n)) = msig {
                if detected_multisig.is_none() {
                    *detected_multisig = Some((m, n));
                }
                badge = format!("P2SH · {m}-of-{n} Multisig");
            } else if let Some(ref pat) = contract_pat {
                badge = format!("P2SH · {}", pat.badge_suffix());
            } else {
                badge = "P2SH · Script".to_string();
            }
            let arg_items = &items[..items.len() - 1];
            let mut sig_count = 0usize;
            let mut last_sh: Option<String> = None;
            for arg in arg_items {
                if let Some(sh) = decode_ecdsa_sighash(arg) {
                    sig_count += 1;
                    last_sh = Some(sh);
                }
            }
            if arg_items.len() <= 6 {
                for (si, arg) in arg_items.iter().enumerate() {
                    stack.push(describe_witness_arg_item(
                        si,
                        arg,
                        false,
                        msig.is_some(),
                        pq_m.is_some(),
                    ));
                }
            } else {
                let arg_bytes: usize = arg_items.iter().map(Vec::len).sum();
                stack.push(StackItemNote::group(
                    0,
                    arg_items.len() - 1,
                    format!("Unlocking Arguments ({} items)", arg_items.len()),
                    format!("{} B", fmt_u64(arg_bytes as u64)),
                    "Unlocking arguments pushed in scriptSig before executing the redeemScript.",
                    arg_items.len(),
                ));
            }
            let (rs_asm, rs_ops, rs_trunc) = disassemble_script(rs, false);
            asm = rs_asm;
            folded_asm = fold_script_tokens(rs, false);
            script_summary = summarize_script_ops(rs, false);
            total_ops = rs_ops;
            script_bytes = rs.len();
            truncated_ops = rs_trunc;
            script_label = Some("RedeemScript".to_string());
            script_explain = Some(if let Some((m, n)) = msig {
                format!(
                    "To spend this P2SH output, nodes verify HASH160(redeemScript) matches the 20-byte address hash, then run OP_CHECKMULTISIG using the {m} of {n} signatures pushed in scriptSig above."
                )
            } else if let Some(ref pat) = contract_pat {
                pat.explain("This P2SH redeemScript")
            } else {
                "To spend this legacy P2SH output, nodes verify HASH160(redeemScript) matches the 20-byte address hash, then execute these opcodes against the unlocking arguments above."
                    .to_string()
            });
            stack.push(StackItemNote::with_bytes(
                items.len() - 1,
                "RedeemScript (P2SH)",
                format!("{} B · {} ops", rs.len(), rs_ops),
                "HASH160 of this redeemScript matches the 20-byte P2SH address hash.",
                rs,
            ));
            sighash_label = if sig_count > 1 {
                format!(
                    "{sig_count}x {}",
                    last_sh.unwrap_or_else(|| "ECDSA".to_string())
                )
            } else {
                last_sh.unwrap_or_else(|| "Legacy P2SH".to_string())
            };
        } else {
            badge = "P2SH".to_string();
        }
        pq_status = if prev_reused_in_out { "danger" } else { "ok" };
        pq_note = if prev_reused_in_out {
            "Address reused in an output: redeemScript & keys revealed here are now exposed."
                .to_string()
        } else {
            "RedeemScript was hashed (HASH160) while unspent.".to_string()
        };
    } else if prev_type == "P2A (Anchor)" {
        badge = "P2A · Anchor".to_string();
        sighash_label = "None (Keyless Anchor)".to_string();
        asm.push(AsmToken::note(
            "op-push",
            "KEYLESS ANCHOR SPEND (empty scriptSig and empty witness; BIP-431 CPFP fee bump)",
        ));
        pq_status = "neutral";
        pq_note = "Keyless BIP-431 Pay-to-Anchor input (anyone-can-spend CPFP fee bump; no key)."
            .to_string();
    } else if prev_type == "Bare Multisig" {
        badge = "Bare Multisig".to_string();
        if let Some(items) = parse_push_only_items(&ss_bytes) {
            stack_total = items.len();
            let mut sig_count = 0usize;
            let mut last_sh: Option<String> = None;
            for arg in &items {
                if let Some(sh) = decode_ecdsa_sighash(arg) {
                    sig_count += 1;
                    last_sh = Some(sh);
                }
            }
            if items.len() <= 6 {
                for (si, arg) in items.iter().enumerate() {
                    stack.push(describe_witness_arg_item(
                        si, arg, false, true, false,
                    ));
                }
            } else {
                let arg_bytes: usize = items.iter().map(Vec::len).sum();
                stack.push(StackItemNote::group(
                    0,
                    items.len() - 1,
                    format!("Multisig Signatures ({} items)", items.len()),
                    format!("{} B", fmt_u64(arg_bytes as u64)),
                    "Unlocking signatures pushed in scriptSig for bare OP_CHECKMULTISIG.",
                    items.len(),
                ));
            }
            sighash_label = if sig_count > 1 {
                format!(
                    "{sig_count}x {}",
                    last_sh.unwrap_or_else(|| "ECDSA".to_string())
                )
            } else {
                last_sh.unwrap_or_else(|| "Bare Multisig".to_string())
            };
        }
        let (ss_asm, ss_ops, ss_trunc) = disassemble_script(&ss_bytes, false);
        asm = ss_asm;
        total_ops = ss_ops;
        script_bytes = ss_bytes.len();
        truncated_ops = ss_trunc;
        script_label = Some("scriptSig".to_string());
        script_explain = Some(
            "Bare multisig pushes an empty dummy byte plus the required ECDSA signatures in scriptSig, which nodes then verify against the raw public keys in the funding output's scriptPubKey."
                .to_string(),
        );
        pq_status = "danger";
        pq_note = "Bare multisig exposed raw public keys directly in the funding output at rest."
            .to_string();
    } else if is_unknown_witness_kind(prev_type) {
        let parsed_wu = prev
            .and_then(|p| p.script_hex.as_deref())
            .and_then(decode_hex)
            .and_then(|b| parse_witness_unknown(&b));
        badge = match parsed_wu {
            Some((ver, _)) => format!("Witness v{ver} · Anyone-Can-Spend"),
            None => "Witness Unknown · Anyone-Can-Spend".to_string(),
        };
        stack_total = wit_items.len();
        for (wi, item) in wit_items.iter().take(6).enumerate() {
            stack.push(StackItemNote::with_bytes(
                wi,
                format!("Witness Item #{wi}"),
                format!("{} B", item.len()),
                "Witness item attached to an undefined SegWit witness version (ignored under current consensus rules).",
                item,
            ));
        }
        sighash_label =
            "No signature check (undefined witness version)".to_string();
        script_explain = Some(match parsed_wu {
            Some((ver, len)) => format!(
                "Spends an undefined SegWit v{ver} witness program ({len} B). Under current Bitcoin consensus rules, unknown witness versions v2-v16 (and non-32B/non-P2A v1) succeed immediately without checking signatures (reserved for future soft forks; non-standard under default node relay policy)."
            ),
            None => "Spends an undefined SegWit witness program, which succeeds immediately without signature verification under current consensus rules (non-standard under default node relay policy).".to_string(),
        });
        pq_status = "danger";
        pq_note = "Anyone-can-spend under current consensus rules (undefined SegWit witness version).".to_string();
    } else {
        // Legacy P2PKH or generic scriptSig
        badge = if prev_type == "P2PKH" {
            "Legacy P2PKH".to_string()
        } else if !prev_type.is_empty() {
            prev_type.to_string()
        } else {
            "Legacy Input".to_string()
        };
        let mut this_input_uncompressed = false;
        if let Some(items) = parse_push_only_items(&ss_bytes) {
            stack_total = items.len();
            if let Some(sig) = items.first() {
                if let Some(sh) = decode_ecdsa_sighash(sig) {
                    sighash_label = sh.clone();
                    stack.push(StackItemNote::with_bytes(
                        0,
                        format!("ECDSA Signature ({sh})"),
                        format!("{} B", sig.len()),
                        "Legacy input pays full 4 WU/B weight on signature bytes (no SegWit 75% discount).",
                        sig,
                    ));
                }
            }
            if let Some(pk) = items.get(1) {
                let is_uncomp = pk.len() == 65 && pk[0] == 0x04;
                if is_uncomp {
                    this_input_uncompressed = true;
                    *any_uncompressed_pubkey = true;
                }
                if pk.len() == 33 || is_uncomp {
                    stack.push(StackItemNote::with_bytes(
                        1,
                        if is_uncomp {
                            "Uncompressed Public Key (0x04...)"
                        } else {
                            "Compressed Public Key (33 B)"
                        },
                        format!("{} B", pk.len()),
                        if is_uncomp {
                            "32 bytes larger than modern compressed keys, wasting 128 WU per input."
                        } else {
                            "HASH160 matches the 20-byte P2PKH address hash."
                        },
                        pk,
                    ));
                }
            }
        }
        let (ss_asm, ss_ops, ss_trunc) = disassemble_script(&ss_bytes, false);
        asm = ss_asm;
        total_ops = ss_ops;
        script_bytes = ss_bytes.len();
        truncated_ops = ss_trunc;
        script_label = Some("scriptSig".to_string());
        let is_hashed_p2pkh =
            prev_type == "P2PKH" || (prev_type.is_empty() && stack.len() >= 2);
        script_explain = Some(if is_hashed_p2pkh {
            "Legacy P2PKH spends push the signature and public key in scriptSig. Nodes then run the funding output's scriptPubKey (OP_DUP OP_HASH160 <hash> OP_EQUALVERIFY OP_CHECKSIG) to verify ownership."
                .to_string()
        } else {
            "Unlocking scriptSig executed immediately before the funding output's locking scriptPubKey on the same stack."
                .to_string()
        });
        pq_status = if prev_reused_in_out {
            "danger"
        } else if this_input_uncompressed {
            "warn"
        } else if is_hashed_p2pkh {
            "ok"
        } else {
            "neutral"
        };
        pq_note = if prev_reused_in_out {
            "Address reused in an output: pubkey revealed in scriptSig is now permanently exposed."
                .to_string()
        } else if this_input_uncompressed {
            "Key was hashed (HASH160) while unspent, but revealed a 65-byte uncompressed pubkey (+128 WU)."
                .to_string()
        } else if is_hashed_p2pkh {
            "Key was hashed (HASH160) while unspent; revealed on spend."
                .to_string()
        } else {
            "Custom or non-standard input script.".to_string()
        };
    }

    if stack_total == 0 {
        stack_total = stack.len();
    }

    DissectedInput {
        index,
        badge,
        address: prev.and_then(|p| p.address.clone()),
        value_sats: prev.and_then(|p| p.value_sats),
        prevout_txid,
        prevout_vout,
        sequence_hex: seq_hex,
        sequence_label: seq_label,
        sighash_label,
        pq_status,
        pq_note,
        stack,
        stack_total,
        script_label,
        script_explain,
        asm,
        folded_asm,
        script_summary,
        total_ops,
        script_bytes,
        truncated_ops,
    }
}

fn extract_coinbase_explain(cb: &[u8], block_height: Option<u64>) -> String {
    let mut parts = Vec::new();
    // BIP-34 block height push (first byte 1..=4 followed by LE signed integer; enforced from block 227,836)
    if let Some(&len) = cb.first() {
        if (1..=4).contains(&len) && cb.len() > len as usize {
            let mut h = 0u64;
            for (k, &b) in cb[1..1 + len as usize].iter().enumerate() {
                h |= (b as u64) << (8 * k);
            }
            let valid_bip34 = match block_height {
                Some(bh) => bh >= 227_836 && h == bh,
                None => (227_836..10_000_000).contains(&h),
            };
            if valid_bip34 {
                parts.push(format!("BIP-34 height #{}", fmt_u64(h)));
            }
        }
    }
    let ascii: String = cb
        .iter()
        .map(|&b| {
            if (0x20..=0x7e).contains(&b) {
                b as char
            } else {
                ' '
            }
        })
        .collect();
    let cleaned: String =
        ascii.split_whitespace().collect::<Vec<_>>().join(" ");
    if cleaned.len() >= 3 {
        let snippet: String = cleaned.chars().take(48).collect();
        parts.push(format!("tag \"{snippet}\""));
    }
    if parts.is_empty() {
        "Miner coinbase payload (block height, extra nonce, pool tag)."
            .to_string()
    } else {
        format!("Miner coinbase payload ({}).", parts.join(", "))
    }
}

fn dissect_output(
    index: usize,
    out: &Value,
    is_reused: bool,
) -> DissectedOutput {
    let spk = &out["scriptPubKey"];
    let core_type = spk["type"].as_str().unwrap_or("nonstandard");
    let spk_hex = spk["hex"].as_str().unwrap_or("");
    let spk_bytes = decode_hex(spk_hex).unwrap_or_default();
    let value_sats = out["value"]
        .as_f64()
        .filter(|v| v.is_finite() && *v >= 0.0)
        .map(|v| (v * 100_000_000.0).round() as u64)
        .unwrap_or(0);

    let mut kind = pretty_output_type(core_type, spk_hex);
    let bare_pq = if kind == "Non-Standard" {
        classify_pq_script(&spk_bytes, false)
    } else {
        None
    };
    if let Some(ref m) = bare_pq {
        kind = format!("Bare · {}", m.family.label());
    }
    let badge = if is_reused {
        format!("{kind} · Reused")
    } else {
        kind.clone()
    };

    let address = spk["address"].as_str().map(str::to_string).or_else(|| {
        if kind == "OP_RETURN · Runes" {
            let payload_len = spk_bytes.len().saturating_sub(2);
            Some(format!("Runestone ({payload_len} B)"))
        } else if kind.starts_with("OP_RETURN") {
            extract_op_return_pushes(&spk_bytes)
                .and_then(|pushes| {
                    let joined: Vec<u8> =
                        pushes.into_iter().flatten().collect();
                    if !joined.is_empty()
                        && joined.iter().all(|&b| (0x20..=0x7e).contains(&b))
                    {
                        std::str::from_utf8(&joined).ok().map(|s| {
                            format!(
                                "\"{}\"",
                                s.chars().take(42).collect::<String>()
                            )
                        })
                    } else if !joined.is_empty() {
                        Some(format!("{} B data", joined.len()))
                    } else {
                        None
                    }
                })
                .or_else(|| {
                    let raw_len = spk_bytes.len().saturating_sub(1);
                    (raw_len > 0).then(|| format!("{raw_len} B data"))
                })
        } else {
            None
        }
    });

    let (pq_status, pq_note) = if is_reused {
        (
            "danger",
            "Reused address: public key was just revealed by an input in this transaction."
                .to_string(),
        )
    } else {
        match kind.as_str() {
            "P2TR" => (
                "warn",
                "Raw 32-byte x-only pubkey published directly on chain (BIP-341).".to_string(),
            ),
            "P2WPKH" => ("ok", "Key hashed until spent (HASH160).".to_string()),
            "P2WSH" => ("ok", "Script hashed until spent (SHA-256).".to_string()),
            "P2PKH" => ("ok", "Key hashed until spent (HASH160).".to_string()),
            "P2SH" => ("ok", "RedeemScript hashed until spent (HASH160).".to_string()),
            "P2PK" => (
                "danger",
                "Raw public key exposed directly in scriptPubKey at rest.".to_string(),
            ),
            "Bare Multisig" => (
                "danger",
                "Raw public keys exposed directly in scriptPubKey at rest.".to_string(),
            ),
            "OP_RETURN" | "OP_RETURN · Runes" => (
                "neutral",
                "Provably unspendable data carrier (pruned from the UTXO set).".to_string(),
            ),
            "P2A (Anchor)" => (
                "neutral",
                "Keyless BIP-431 Pay-to-Anchor output for CPFP fee bumping.".to_string(),
            ),
            k if is_unknown_witness_kind(k) => {
                match parse_witness_unknown(&spk_bytes) {
                    Some((ver, len)) => (
                        "danger",
                        format!(
                            "Anyone-can-spend: undefined SegWit v{ver} ({len} B)"
                        ),
                    ),
                    None => (
                        "danger",
                        "Anyone-can-spend: undefined SegWit witness program"
                            .to_string(),
                    ),
                }
            }
            _ if bare_pq.is_some() => (
                "ok",
                "Post-quantum hash-based locking script published directly in scriptPubKey (no elliptic-curve pubkey exposed).".to_string(),
            ),
            _ => ("neutral", "Custom locking script.".to_string()),
        }
    };

    let script_explain = if let Some(ref m) = bare_pq {
        Some(format!(
            "Bare {} locking script ({} B, {} ops) embedded directly in scriptPubKey rather than hashed behind P2WSH/P2SH.",
            m.family.label(),
            fmt_u64(m.script_bytes as u64),
            fmt_u64(m.opcodes as u64)
        ))
    } else {
        match kind.as_str() {
            "P2TR" => Some("Locks these funds to a 32-byte Taproot output key (OP_1 <32B>). Spending requires either a single Schnorr signature for this key (key-path) or revealing a script committed inside its Merkle tree (script-path).".to_string()),
            "P2WPKH" => Some("Locks these funds to the 20-byte HASH160 of a public key (OP_0 <20B>). Spending requires supplying the matching public key and an ECDSA signature inside the SegWit witness.".to_string()),
            "P2WSH" => Some("Locks these funds to the 32-byte SHA-256 hash of a hidden witnessScript (OP_0 <32B>). The spending rules stay completely private until the output is spent.".to_string()),
            "P2SH" => Some("Locks these funds to the 20-byte HASH160 of a redeemScript. Spending requires revealing the redeemScript and satisfying its conditions in scriptSig.".to_string()),
            "P2PKH" => Some("Legacy Pay-to-Public-Key-Hash script: duplicates the spender's public key, hashes it with HASH160, checks it matches this 20-byte hash, then verifies the ECDSA signature.".to_string()),
            "P2PK" => Some("Early Bitcoin Pay-to-Public-Key script: embeds the raw public key directly in the output and checks a single ECDSA signature against it.".to_string()),
            "Bare Multisig" => Some("Embeds raw public keys directly in the locking script and requires M valid ECDSA signatures via OP_CHECKMULTISIG.".to_string()),
            "OP_RETURN · Runes" => Some("Provably unspendable Runes protocol Runestone (OP_RETURN OP_13 <payload>). OP_RETURN aborts script execution immediately so nodes prune it from the UTXO set.".to_string()),
            "OP_RETURN" => Some("Provably unspendable data carrier (OP_RETURN immediately aborts script execution), so nodes prune this output from the UTXO set.".to_string()),
            "P2A (Anchor)" => Some("BIP-431 keyless Pay-to-Anchor output (OP_1 0x4e73): anyone can spend it with an empty witness to attach a CPFP child transaction and bump the parent's fee.".to_string()),
            k if is_unknown_witness_kind(k) => Some(match parse_witness_unknown(&spk_bytes) {
                Some((1, len)) => format!(
                    "Undefined SegWit v1 witness program ({len} bytes; valid Taproot P2TR requires 32 bytes, P2A requires 2 bytes 0x4e73). Under current consensus rules anyone can spend this output with an empty witness, though default Bitcoin Core relay policy refuses to relay spends of unknown witness versions unless mined directly."
                ),
                Some((ver, len)) => format!(
                    "Undefined SegWit v{ver} witness program ({len} bytes), reserved for future soft forks. Under current consensus rules anyone can spend this output with an empty witness, though default Bitcoin Core relay policy refuses to relay spends unless mined directly."
                ),
                None => "Undefined SegWit witness program: under current consensus rules anyone can spend this output with an empty witness, though default Bitcoin Core relay policy refuses to relay spends unless mined directly.".to_string(),
            }),
            _ => Some("Custom locking script (scriptPubKey) defining the spending conditions for this output.".to_string()),
        }
    };

    let (asm, total_ops, truncated_ops) = disassemble_script(&spk_bytes, false);
    let folded_asm = fold_script_tokens(&spk_bytes, false);
    let script_summary = summarize_script_ops(&spk_bytes, false);

    DissectedOutput {
        index,
        badge,
        address,
        value_sats,
        pq_status,
        pq_note,
        is_reused,
        spent: None,
        script_explain,
        asm,
        folded_asm,
        script_summary,
        total_ops,
        script_bytes: spk_bytes.len(),
        truncated_ops,
    }
}

fn summarize_spend_path(
    is_coinbase: bool,
    inputs: &[DissectedInput],
    counts: &HashMap<String, usize>,
    pq_family: Option<PqScriptFamily>,
    inscription: Option<&(Option<String>, usize)>,
    multisig: Option<(u8, u8)>,
) -> (String, String) {
    if is_coinbase {
        return ("Coinbase".to_string(), "Block reward mint".to_string());
    }
    if let Some(fam) = pq_family {
        return match fam {
            PqScriptFamily::TapscriptHashLadder => (
                "Taproot Script".to_string(),
                "BitVM / Hash-Ladder".to_string(),
            ),
            _ => {
                let is_p2sh =
                    inputs.iter().any(|i| i.badge.starts_with("P2SH · "));
                let wrapper = if is_p2sh {
                    "P2SH Script"
                } else {
                    "P2WSH Script"
                };
                (wrapper.to_string(), fam.label().to_string())
            }
        };
    }
    if let Some((mime, bytes)) = inscription {
        let sub = mime
            .as_deref()
            .map(|m| format!("{m} ({} B)", fmt_u64(*bytes as u64)))
            .unwrap_or_else(|| format!("{} B payload", fmt_u64(*bytes as u64)));
        return ("Taproot Script".to_string(), format!("Ordinals · {sub}"));
    }
    if let Some((m, n)) = multisig {
        let top_badge = inputs
            .first()
            .map(|i| i.badge.as_str())
            .unwrap_or("Multisig");
        let kind = if top_badge.starts_with("P2TR") {
            "Tapscript"
        } else if top_badge.starts_with("P2WSH") {
            "P2WSH"
        } else {
            "P2SH"
        };
        return (
            format!("{m}-of-{n} {kind}"),
            "Threshold multisig".to_string(),
        );
    }
    if counts.len() == 1 {
        if let Some(first) = inputs.first() {
            let sub = if first.badge == "P2TR · Key-Path" {
                if first.sighash_label.starts_with("SIGHASH_DEFAULT") {
                    "64 B Schnorr sig".to_string()
                } else {
                    format!("65 B Schnorr ({})", first.sighash_label)
                }
            } else if first.badge == "P2WPKH" {
                "Native SegWit v0".to_string()
            } else if first.badge == "Legacy P2PKH" {
                "Legacy scriptSig".to_string()
            } else {
                first.sighash_label.clone()
            };
            return (first.badge.clone(), sub);
        }
    }
    let dominant = counts
        .iter()
        .max_by_key(|(_, c)| *c)
        .map(|(k, _)| k.clone())
        .unwrap_or_else(|| "Mixed Inputs".to_string());
    if counts.len() > 1 {
        ("Mixed Inputs".to_string(), format!("Mostly {dominant}"))
    } else {
        (dominant, "Standard spend".to_string())
    }
}

/// Bitcoin Genesis block timestamp (2009-01-03 18:15:05 UTC).
const BITCOIN_GENESIS_TS: u64 = 1_231_006_505;

fn summarize_locktime(
    locktime: u64,
    block_height: Option<u64>,
    is_coinbase: bool,
    all_final: bool,
    bolt3_obscured: Option<u64>,
) -> (String, String) {
    if is_coinbase {
        return if locktime == 0 {
            ("0 (None)".to_string(), "Coinbase transaction".to_string())
        } else if locktime < 500_000_000 {
            let sub = if block_height
                .is_some_and(|h| locktime == h.saturating_sub(1))
            {
                "BIP-54 coinbase locktime (tip - 1)"
            } else {
                "Coinbase block locktime"
            };
            (format!("#{}", fmt_u64(locktime)), sub.to_string())
        } else {
            (
                format!("0x{locktime:08x}"),
                "Coinbase timestamp / extra nonce".to_string(),
            )
        };
    }
    if locktime == 0 {
        return ("0 (None)".to_string(), "No anti-fee-sniping".to_string());
    }
    if let Some(obscured) = bolt3_obscured {
        return (
            format!("0x{locktime:08x}"),
            format!("BOLT #3 commitment pattern (0x{obscured:012x})"),
        );
    }
    if all_final {
        let lbl = if locktime < 500_000_000 {
            format!("#{}", fmt_u64(locktime))
        } else {
            format!("{locktime} (UNIX)")
        };
        return (lbl, "Ignored (all inputs final)".to_string());
    }
    if locktime < 500_000_000 {
        let lbl = format!("#{}", fmt_u64(locktime));
        let sub = match block_height {
            Some(h) if locktime == h.saturating_sub(1) => {
                "Anti-fee-sniping (tip - 1)".to_string()
            }
            Some(h) if locktime < h && h - locktime <= 100 => {
                "Anti-fee-sniping block height".to_string()
            }
            Some(h) if locktime >= h => "Future block height lock".to_string(),
            _ => "Block height locktime".to_string(),
        };
        (lbl, sub)
    } else if locktime < BITCOIN_GENESIS_TS {
        let date_str =
            format_unix_utc_date(locktime).unwrap_or_else(|| fmt_u64(locktime));
        (
            format!("0x{locktime:08x}"),
            format!("Pre-Genesis timestamp / nonce ({date_str})"),
        )
    } else {
        let date_str = format_unix_utc_date(locktime);
        (
            date_str.unwrap_or_else(|| format!("{} (UNIX)", fmt_u64(locktime))),
            format!("Timestamp lock (UNIX {})", fmt_u64(locktime)),
        )
    }
}

/// Convert a UNIX timestamp (seconds) into a concise UTC date like `Aug 25, 2000`.
fn format_unix_utc_date(ts: u64) -> Option<String> {
    let days = i64::try_from(ts / 86_400).ok()?;
    // Howard Hinnant's civil_from_days algorithm (exact Gregorian calendar)
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct",
        "Nov", "Dec",
    ];
    let mon = *MONTHS.get((m - 1) as usize)?;
    Some(format!("{mon} {d}, {year}"))
}

#[allow(clippy::too_many_arguments)]
fn build_summary_sentence(
    is_coinbase: bool,
    total_inputs: usize,
    total_outputs: usize,
    inputs: &[DissectedInput],
    outputs: &[DissectedOutput],
    spend_path_counts: &HashMap<String, usize>,
    wb: &WeightBreakdown,
    pq_family: Option<PqScriptFamily>,
    pq_details: Option<(usize, usize)>,
    inscription: Option<&(Option<String>, usize)>,
    multisig: Option<(u8, u8)>,
    has_runes: bool,
    has_op_return: bool,
    has_reuse: bool,
) -> String {
    let out_noun = if total_outputs == 1 {
        "output"
    } else {
        "outputs"
    };
    let in_noun = if total_inputs == 1 { "input" } else { "inputs" };
    let in_fmt = fmt_u64(total_inputs as u64);
    let out_fmt = fmt_u64(total_outputs as u64);

    if is_coinbase {
        return format!(
            "Coinbase transaction minting newly issued bitcoin and block fees across {out_fmt} {out_noun}."
        );
    }

    if let Some(fam) = pq_family {
        let (sb, ops) = pq_details.unwrap_or((0, 0));
        return match fam {
            PqScriptFamily::TapscriptHashLadder => format!(
                "Taproot script-path spend executing a {} B Tapscript hash-ladder verifier leaf ({} ops) paying {total_outputs} {out_noun}. Uses hash-based state verification inside Tapscript (the Taproot key-path remains secp256k1).",
                fmt_u64(sb as u64),
                fmt_u64(ops as u64),
            ),
            _ => {
                let (wrapper, script_noun) = if inputs.iter().any(|i| i.badge.starts_with("P2SH · ")) {
                    ("P2SH", "redeemScript")
                } else if inputs.iter().any(|i| i.badge.starts_with("P2SH-P2WSH")) {
                    ("P2SH-P2WSH", "witnessScript")
                } else {
                    ("P2WSH", "witnessScript")
                };
                let fam_name = fam
                    .label()
                    .strip_suffix(&format!(" {wrapper}"))
                    .unwrap_or_else(|| fam.label());
                format!(
                    "{wrapper} script-path spend executing a {} B {fam_name} post-quantum {script_noun} ({} ops) paying {total_outputs} {out_noun}. No elliptic-curve public key was exposed while funds sat in the vault.",
                    fmt_u64(sb as u64),
                    fmt_u64(ops as u64),
                )
            }
        };
    }

    if let Some((mime, bytes)) = inscription {
        let mime_str = mime.as_deref().unwrap_or("binary data");
        return format!(
            "Taproot script-path Ordinals reveal inscribing {} B of {mime_str} inside the witness stack, saving {}% virtual size via the SegWit witness discount.",
            fmt_u64(*bytes as u64),
            wb.saved_pct
        );
    }

    if let Some((m, n)) = multisig {
        let top_badge = inputs.first().map(|i| i.badge.as_str()).unwrap_or("");
        let wrapper = if top_badge.starts_with("P2TR") {
            "Tapscript"
        } else if top_badge.starts_with("P2SH-P2WSH") {
            "P2SH-P2WSH"
        } else if top_badge.starts_with("P2WSH") {
            "P2WSH"
        } else if top_badge.starts_with("P2SH") {
            "P2SH"
        } else {
            "Bare"
        };
        let segwit_clause = if wb.saved_vb > 0 {
            format!(
                ", saving {} vB ({}%) via SegWit",
                fmt_u64(wb.saved_vb),
                wb.saved_pct
            )
        } else {
            String::new()
        };
        return if total_inputs <= 2 && total_outputs >= 20 {
            format!(
                "Batched {wrapper} {m}-of-{n} multisig payout spending {total_inputs} {in_noun} across {total_outputs} {out_noun}{segwit_clause}."
            )
        } else {
            format!(
                "{wrapper} {m}-of-{n} multisig spend ({total_inputs} {in_noun}, {total_outputs} {out_noun}){segwit_clause}."
            )
        };
    }

    let mixed_inputs = spend_path_counts.len() > 1;
    let first_in = if mixed_inputs {
        "mixed-script"
    } else {
        inputs
            .first()
            .map(|i| i.badge.as_str())
            .unwrap_or("Standard")
    };
    let out_summary = summarize_output_types(outputs, total_outputs);
    let mut extras = Vec::new();
    if has_runes && !out_summary.contains("Runes") {
        extras.push("includes a Runes OP_RETURN payload");
    } else if has_op_return && !out_summary.contains("OP_RETURN") {
        extras.push("includes an OP_RETURN data output");
    }
    if has_reuse {
        extras.push("reuses an input address in an output");
    }

    let shape = if total_inputs >= 20 && total_outputs <= 3 {
        if mixed_inputs {
            format!("UTXO consolidation combining {in_fmt} mixed-script {in_noun} into {out_fmt} {out_noun}")
        } else {
            format!("UTXO consolidation combining {in_fmt} {in_noun} ({first_in}) into {out_fmt} {out_noun}")
        }
    } else if total_inputs <= 2 && total_outputs >= 20 {
        if mixed_inputs {
            format!("Batched fan-out payment spending {in_fmt} mixed-script {in_noun} to {out_fmt} {out_noun}")
        } else {
            format!("Batched fan-out payment spending {in_fmt} {in_noun} ({first_in}) to {out_fmt} {out_noun}")
        }
    } else if total_inputs == 1 && first_in == "P2TR · Key-Path" {
        let sig_desc = if inputs
            .first()
            .is_some_and(|i| i.sighash_label.starts_with("SIGHASH_DEFAULT"))
        {
            "64 B Schnorr witness"
        } else {
            "65 B Schnorr witness"
        };
        format!("Single-input Taproot key-path spend ({sig_desc}) paying {out_fmt} {out_noun}{out_summary}")
    } else {
        format!("{in_fmt}-input {first_in} spend paying {out_fmt} {out_noun}{out_summary}")
    };

    if extras.is_empty() {
        format!("{shape}.")
    } else {
        let joined = match extras.as_slice() {
            [a] => (*a).to_string(),
            [a, b] => format!("{a} and {b}"),
            [rest @ .., last] => format!("{}, and {last}", rest.join(", ")),
            [] => String::new(),
        };
        format!("{shape}; {joined}.")
    }
}

fn summarize_output_types(
    outputs: &[DissectedOutput],
    total_outputs: usize,
) -> String {
    if outputs.is_empty() || total_outputs > 4 {
        return String::new();
    }
    let mut counts: Vec<(String, usize)> = Vec::new();
    for o in outputs {
        let base = if o.badge.starts_with("OP_RETURN · Runes") {
            "Runes OP_RETURN".to_string()
        } else {
            o.badge.split(" · ").next().unwrap_or(&o.badge).to_string()
        };
        if let Some((_, c)) = counts.iter_mut().find(|(k, _)| k == &base) {
            *c += 1;
        } else {
            counts.push((base, 1));
        }
    }
    let parts: Vec<String> = counts
        .into_iter()
        .map(|(k, c)| format!("{c} {k}"))
        .collect();
    format!(" ({})", parts.join(", "))
}

#[allow(clippy::too_many_arguments)]
fn build_audit_checks(
    is_coinbase: bool,
    version: i64,
    locktime: u64,
    block_height: Option<u64>,
    all_final: bool,
    bolt3_obscured: Option<u64>,
    any_rbf: bool,
    explicit_seq_rbf: bool,
    all_prevouts_present: bool,
    wb: &WeightBreakdown,
    reused_output_indices: &[usize],
    any_uncompressed_pubkey: bool,
    input_script_types: &[String],
    non_opret_output_types: &[(usize, String)],
    pq_family: Option<PqScriptFamily>,
    has_p2tr_output: bool,
    has_p2pk_output: bool,
    has_bare_multisig_output: bool,
    total_inputs: usize,
    coinjoin_info: Option<(usize, u64)>,
    custom_sighashes: &[String],
    csv_block_locks: &[(usize, u32)],
    csv_time_locks: &[(usize, u64)],
) -> Vec<AuditCheck> {
    let mut checks = Vec::new();

    if is_coinbase {
        checks.push(AuditCheck {
            level: "info",
            tag: "Coinbase".to_string(),
            text: "First transaction in a block; outputs require 100 confirmations to mature before spending.".to_string(),
        });
        if wb.is_segwit {
            checks.push(AuditCheck {
                level: "pass",
                tag: "Witness Commitment".to_string(),
                text: "Carries the 32-byte BIP-141 witness reserved value committing to all SegWit data in this block.".to_string(),
            });
        }
        return checks;
    }

    // 1. Address reuse (provable from resolved prevout scriptPubKeys)
    if !reused_output_indices.is_empty() {
        let idx_list: Vec<String> = reused_output_indices
            .iter()
            .take(3)
            .map(|i| format!("#{i}"))
            .collect();
        checks.push(AuditCheck {
            level: "warn",
            tag: "Address Reuse".to_string(),
            text: format!(
                "Output {} returns funds to an address spent in this same transaction, linking balances and permanently exposing its public key.",
                idx_list.join(", ")
            ),
        });
    } else if all_prevouts_present && !input_script_types.is_empty() {
        checks.push(AuditCheck {
            level: "pass",
            tag: "Zero Self-Reuse".to_string(),
            text: "No output sends change back to any input address spent in this transaction.".to_string(),
        });
    }

    // 2. RBF (BIP-125 opt-in signal or BIP-431 v3/TRUC; note Full RBF since Core 28.0)
    if any_rbf {
        let text = if explicit_seq_rbf {
            "At least one input signals BIP-125 Replace-By-Fee (nSequence < 0xfffffffe), explicitly advertising replaceability while unconfirmed."
        } else {
            "BIP-431 v3 (TRUC) transactions are always replaceable by relay policy, even with final nSequence."
        };
        checks.push(AuditCheck {
            level: "pass",
            tag: "BIP-125 RBF".to_string(),
            text: text.to_string(),
        });
    } else {
        checks.push(AuditCheck {
            level: "info",
            tag: "No BIP-125 Signal".to_string(),
            text: "Inputs do not signal BIP-125 opt-in RBF (nSequence >= 0xfffffffe). Most nodes and miners still allow fee replacement via Full RBF (default since Bitcoin Core 28.0)."
                .to_string(),
        });
    }

    // 3. LockTime / Anti-Fee-Sniping / BOLT #3 Lightning / Pre-Genesis Nonce
    if let Some(obscured) = bolt3_obscured {
        checks.push(AuditCheck {
            level: "info",
            tag: "Lightning Commitment".to_string(),
            text: format!(
                "Matches BOLT #3's obscured 48-bit Lightning commitment encoding (v2, 1 input, nLockTime 0x{locktime:08x} + nSequence 0x80xxxxxx = 0x{obscured:012x})."
            ),
        });
    } else if locktime > 0 && all_final {
        checks.push(AuditCheck {
            level: "info",
            tag: "LockTime Ignored".to_string(),
            text: "nLockTime is non-zero, but every input has nSequence 0xffffffff so consensus ignores it.".to_string(),
        });
    } else if locktime > 0 && locktime < 500_000_000 {
        let is_afs =
            block_height.is_some_and(|h| locktime < h && h - locktime <= 100);
        if is_afs {
            checks.push(AuditCheck {
                level: "pass",
                tag: "Anti-Fee-Sniping".to_string(),
                text: format!(
                    "nLockTime is set to block #{}, discouraging miners from re-mining this transaction into an earlier block.",
                    fmt_u64(locktime)
                ),
            });
        } else {
            checks.push(AuditCheck {
                level: "info",
                tag: "Block LockTime".to_string(),
                text: format!(
                    "Transaction cannot be mined until after block #{} (height #{} or later).",
                    fmt_u64(locktime),
                    fmt_u64(locktime.saturating_add(1))
                ),
            });
        }
    } else if (500_000_000..BITCOIN_GENESIS_TS).contains(&locktime) {
        let date_str =
            format_unix_utc_date(locktime).unwrap_or_else(|| fmt_u64(locktime));
        checks.push(AuditCheck {
            level: "info",
            tag: "Pre-Genesis LockTime".to_string(),
            text: format!(
                "nLockTime is UNIX {} ({date_str} UTC), predating Bitcoin's Genesis block so it enforces no delay (often used as an extra nonce or custom metadata).",
                fmt_u64(locktime)
            ),
        });
    } else if locktime >= BITCOIN_GENESIS_TS {
        let time_text = if let Some(date_str) = format_unix_utc_date(locktime) {
            format!(
                "Transaction is time-locked until {date_str} UTC (UNIX {}).",
                fmt_u64(locktime)
            )
        } else {
            format!(
                "Transaction is time-locked until UNIX timestamp {}.",
                fmt_u64(locktime)
            )
        };
        checks.push(AuditCheck {
            level: "info",
            tag: "Time LockTime".to_string(),
            text: time_text,
        });
    } else {
        checks.push(AuditCheck {
            level: "info",
            tag: "No LockTime".to_string(),
            text: "nLockTime is 0 (no anti-fee-sniping block height set)."
                .to_string(),
        });
    }

    // 4. SegWit weight savings vs legacy weight tax
    if wb.is_segwit && wb.saved_vb > 0 {
        checks.push(AuditCheck {
            level: "pass",
            tag: "SegWit Savings".to_string(),
            text: format!(
                "SegWit witness discount saved {} vB ({}%) compared to paying full 4 WU/B on all {} raw bytes.",
                fmt_u64(wb.saved_vb),
                wb.saved_pct,
                fmt_u64(wb.total_bytes as u64)
            ),
        });
    } else if !wb.is_segwit {
        checks.push(AuditCheck {
            level: "warn",
            tag: "Legacy Weight".to_string(),
            text: "Non-SegWit serialization pays full 4 WU/B on all signature and pubkey bytes (0% witness discount).".to_string(),
        });
    }

    // 5. Uncompressed pubkey warning
    if any_uncompressed_pubkey {
        checks.push(AuditCheck {
            level: "warn",
            tag: "Uncompressed Key".to_string(),
            text: "Reveals a 65-byte uncompressed legacy public key instead of a 33-byte compressed key (+128 WU per input).".to_string(),
        });
    }

    // 6. Script-type change fingerprint (2-output spend where one matches input type and the other differs)
    if all_prevouts_present
        && !input_script_types.is_empty()
        && non_opret_output_types.len() == 2
    {
        let first_in_type = &input_script_types[0];
        let uniform_in = input_script_types.iter().all(|t| t == first_in_type);
        if uniform_in {
            let (i0, t0) = &non_opret_output_types[0];
            let (i1, t1) = &non_opret_output_types[1];
            if t0 != t1 && (t0 == first_in_type || t1 == first_in_type) {
                let change_idx = if t0 == first_in_type { i0 } else { i1 };
                checks.push(AuditCheck {
                    level: "warn",
                    tag: "Script Fingerprint".to_string(),
                    text: format!(
                        "Output #{change_idx} matches the {first_in_type} input script type while the other output differs, which can reveal likely change."
                    ),
                });
            }
        }
    }

    // 7. PQ / BitVM & output key exposure notes
    if let Some(fam) = pq_family {
        match fam {
            PqScriptFamily::TapscriptHashLadder => checks.push(AuditCheck {
                level: "info",
                tag: "BitVM / Tapscript".to_string(),
                text: "Executes a Tapscript hash-ladder verifier leaf; Taproot outputs still commit to a secp256k1 internal key-path.".to_string(),
            }),
            _ => checks.push(AuditCheck {
                level: "pass",
                tag: "PQ Script".to_string(),
                text: format!(
                    "Executes a {} hash-based witnessScript locked behind a P2WSH/P2SH hash with no pubkey exposed at rest.",
                    fam.label()
                ),
            }),
        }
    }
    if has_p2pk_output || has_bare_multisig_output {
        checks.push(AuditCheck {
            level: "warn",
            tag: "Raw Pubkey Output".to_string(),
            text: "Creates a P2PK or bare multisig output exposing raw elliptic-curve public key(s) directly in scriptPubKey.".to_string(),
        });
    } else if has_p2tr_output {
        checks.push(AuditCheck {
            level: "info",
            tag: "P2TR Output".to_string(),
            text: "Creates a Taproot output, which publishes a raw 32-byte x-only public key directly in the UTXO set.".to_string(),
        });
    }

    // 7b. Anyone-can-spend undefined SegWit witness program warning
    let witness_unknown_outputs = non_opret_output_types
        .iter()
        .filter(|(_, t)| is_unknown_witness_kind(t))
        .count();
    if witness_unknown_outputs > 0 {
        checks.push(AuditCheck {
            level: "warn",
            tag: "Anyone-Can-Spend".to_string(),
            text: format!(
                "Pays {} output{} to an undefined SegWit witness version (Witness Unknown). Anyone can spend {} under current consensus rules without a signature, though default node relay policy blocks spends unless mined directly.",
                fmt_u64(witness_unknown_outputs as u64),
                if witness_unknown_outputs == 1 { "" } else { "s" },
                if witness_unknown_outputs == 1 { "it" } else { "them" },
            ),
        });
    }

    // 8. v3 / TRUC & Oversized weight
    if version == 3 {
        checks.push(AuditCheck {
            level: "info",
            tag: "v3 / TRUC".to_string(),
            text: "BIP-431 Topologically Restricted Until Confirmation (max 10,000 vB, 1 parent + 1 child package policy).".to_string(),
        });
    }
    if wb.weight > 400_000 {
        checks.push(AuditCheck {
            level: "info",
            tag: "Oversized (>400k WU)".to_string(),
            text: format!(
                "Weight {} WU exceeds Bitcoin Core's 400,000 WU default relay limit (mined out-of-band or via custom relay).",
                fmt_u64(wb.weight)
            ),
        });
    }

    // 9. Collaborative CoinJoin heuristic (aligned with Sweep 16 & Heartbeat X-Ray)
    if let Some((equal_count, denom_sats)) = coinjoin_info {
        let denom_str = if denom_sats >= 100_000 {
            format!("{:.8} BTC", denom_sats as f64 / 1e8)
        } else {
            format!("{} sats", fmt_u64(denom_sats))
        };
        checks.push(AuditCheck {
            level: "info",
            tag: "CoinJoin Pattern".to_string(),
            text: format!(
                "Matches our collaborative CoinJoin heuristic: {} equal outputs of {denom_str} across {} inputs with zero address reuse.",
                fmt_u64(equal_count as u64),
                fmt_u64(total_inputs as u64),
            ),
        });
    }

    // 10. Non-standard / custom sighash flags (anything other than SIGHASH_ALL / SIGHASH_DEFAULT)
    if !custom_sighashes.is_empty() {
        let has_uncommitted_out = custom_sighashes.iter().any(|s| {
            s.contains("SIGHASH_NONE")
                || s.contains("SIGHASH_SINGLE")
                || s.contains("SIGHASH(0x")
        });
        let joined = custom_sighashes.join(", ");
        let detail = if has_uncommitted_out {
            "Leaves some or all outputs uncommitted by the signature (used in atomic swaps, coinjoins, or partially signed transactions)."
        } else {
            "ANYONECANPAY commits only to its own input, allowing additional inputs to be attached before broadcast."
        };
        checks.push(AuditCheck {
            level: if has_uncommitted_out { "warn" } else { "info" },
            tag: "Custom Sighash".to_string(),
            text: format!("Uses {joined}. {detail}"),
        });
    }

    // 11. Active BIP-68 CSV relative timelocks (v2+, bit 31 clear, non-zero delay)
    if !csv_block_locks.is_empty() || !csv_time_locks.is_empty() {
        let mut parts = Vec::new();
        if let Some(&(_, max_blks)) =
            csv_block_locks.iter().max_by_key(|&&(_, b)| b)
        {
            parts.push(format!(
                "{} input{} locked for up to {} {}",
                fmt_u64(csv_block_locks.len() as u64),
                if csv_block_locks.len() == 1 { "" } else { "s" },
                fmt_u64(max_blks as u64),
                if max_blks == 1 { "block" } else { "blocks" },
            ));
        }
        if let Some(&(_, max_secs)) =
            csv_time_locks.iter().max_by_key(|&&(_, s)| s)
        {
            let dur = if max_secs >= 86_400 {
                format!(
                    "~{:.1}d ({}s)",
                    max_secs as f64 / 86_400.0,
                    fmt_u64(max_secs)
                )
            } else if max_secs >= 3600 {
                format!(
                    "~{:.1}h ({}s)",
                    max_secs as f64 / 3600.0,
                    fmt_u64(max_secs)
                )
            } else {
                format!("{}s", fmt_u64(max_secs))
            };
            parts.push(format!(
                "{} input{} time-locked for up to {dur}",
                fmt_u64(csv_time_locks.len() as u64),
                if csv_time_locks.len() == 1 { "" } else { "s" },
            ));
        }
        checks.push(AuditCheck {
            level: "info",
            tag: "BIP-68 Relative Lock".to_string(),
            text: format!(
                "Enforces consensus BIP-68 relative confirmation delay ({}).",
                parts.join("; ")
            ),
        });
    }

    checks
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// Build a minimal valid BIP-144 P2TR key-path spend wire hex:
    /// v2, marker+flag, 1 input (empty scriptSig, seq 0xfffffffd),
    /// 2 outputs (1 P2WPKH + 1 P2WSH), 1 witness (64B Schnorr), locktime 979434.
    fn sample_p2tr_keypath_hex() -> String {
        let mut b = Vec::new();
        b.extend_from_slice(&2i32.to_le_bytes()); // version 2
        b.extend_from_slice(&[0x00, 0x01]); // SegWit marker + flag
        b.push(0x01); // 1 input
        b.extend_from_slice(&[0xaa; 32]); // prevout txid
        b.extend_from_slice(&0u32.to_le_bytes()); // prevout vout 0
        b.push(0x00); // empty scriptSig
        b.extend_from_slice(&0xffff_fffdu32.to_le_bytes()); // RBF sequence
        b.push(0x02); // 2 outputs
                      // Output 0: P2WPKH (1,030,218 sats)
        b.extend_from_slice(&1_030_218u64.to_le_bytes());
        b.push(22);
        b.extend_from_slice(&[0x00, 0x14]);
        b.extend_from_slice(&[0x11; 20]);
        // Output 1: P2WSH (32,450 sats)
        b.extend_from_slice(&32_450u64.to_le_bytes());
        b.push(34);
        b.extend_from_slice(&[0x00, 0x20]);
        b.extend_from_slice(&[0x22; 32]);
        // Witness for input 0: 1 item of 64 bytes (Schnorr SIGHASH_DEFAULT)
        b.push(0x01);
        b.push(64);
        b.extend_from_slice(&[0x55; 64]);
        // LockTime: 979434
        b.extend_from_slice(&979_434u32.to_le_bytes());
        encode_hex(&b)
    }

    #[test]
    fn p2tr_keypath_wire_hex_and_bip141_weight_match_consensus_exact() {
        let hex = sample_p2tr_keypath_hex();
        let raw = decode_hex(&hex).unwrap();
        let total = raw.len();
        // Base bytes = total - 2 (marker/flag) - 66 (witness: 1 count + 1 len + 64 sig) = total - 68
        let expected_base = total - 68;
        let expected_weight = (expected_base * 4 + 68) as u64;
        let expected_vsize = expected_weight.div_ceil(4);

        let tx = json!({
            "version": 2,
            "locktime": 979434,
            "size": total,
            "weight": expected_weight,
            "vsize": expected_vsize,
            "hex": hex,
            "vin": [{
                "txid": "aa".repeat(32),
                "vout": 0,
                "sequence": 0xffff_fffd_u64,
                "scriptSig": { "hex": "" },
                "txinwitness": ["55".repeat(64)],
                "prevout": {
                    "value": 0.01062882,
                    "scriptPubKey": {
                        "type": "witness_v1_taproot",
                        "address": "bc1ptest",
                        "hex": format!("5120{}", "33".repeat(32))
                    }
                }
            }],
            "vout": [
                {
                    "value": 0.01030218,
                    "scriptPubKey": {
                        "type": "witness_v0_keyhash",
                        "address": "bc1qchange",
                        "hex": format!("0014{}", "11".repeat(20))
                    }
                },
                {
                    "value": 0.00032450,
                    "scriptPubKey": {
                        "type": "witness_v0_scripthash",
                        "address": "bc1qvault",
                        "hex": format!("0020{}", "22".repeat(32))
                    }
                }
            ]
        });

        let a = build_tx_anatomy(
            &tx,
            &HashMap::new(),
            Some(214),
            Some(979435),
            true,
        );
        assert!(a.weight_breakdown.is_segwit);
        assert_eq!(a.weight_breakdown.base_bytes, expected_base);
        assert_eq!(a.weight_breakdown.witness_bytes, 68);
        assert_eq!(a.weight_breakdown.weight, expected_weight);
        assert_eq!(a.weight_breakdown.vsize, expected_vsize);
        assert_eq!(a.weight_breakdown.saved_vb, total as u64 - expected_vsize);

        // Verify Raw Hex byte map is 100% contiguous across 0..total
        let wh = a.wire_hex.expect("wire_hex parsed");
        assert_eq!(wh.total_bytes, total);
        let mut cursor = 0usize;
        let mut sum_base = 0usize;
        let mut sum_wit = 0usize;
        for sl in &wh.slices {
            assert_eq!(sl.byte_start, cursor, "gap or overlap at {}", sl.title);
            cursor += sl.byte_len;
            if sl.is_witness {
                sum_wit += sl.byte_len;
            } else {
                sum_base += sl.byte_len;
            }
        }
        assert_eq!(cursor, total);
        assert_eq!(sum_base, expected_base);
        assert_eq!(sum_wit, 68);
        assert_eq!((sum_base * 4 + sum_wit) as u64, expected_weight);

        // Verify input/output dissection & audit
        assert_eq!(a.inputs[0].badge, "P2TR · Key-Path");
        assert!(a.inputs[0].sighash_label.contains("SIGHASH_DEFAULT"));
        assert_eq!(a.locktime_sub, "Anti-fee-sniping (tip - 1)");
        assert!(a
            .audit
            .iter()
            .any(|c| c.tag == "Zero Self-Reuse" && c.level == "pass"));
        assert!(a
            .audit
            .iter()
            .any(|c| c.tag == "BIP-125 RBF" && c.level == "pass"));
        assert!(a
            .audit
            .iter()
            .any(|c| c.tag == "Anti-Fee-Sniping" && c.level == "pass"));
    }

    #[test]
    fn legacy_p2pkh_with_reuse_uncompressed_key_and_no_rbf_flags_all_warnings()
    {
        // Build valid legacy P2PKH tx with 65-byte uncompressed pubkey & self-change reuse
        let mut sig = vec![0x30, 0x44];
        sig.extend_from_slice(&[0x02; 68]);
        sig.push(0x01); // SIGHASH_ALL
        let mut pubkey = vec![0x04];
        pubkey.extend_from_slice(&[0x77; 64]);
        let mut ss = Vec::new();
        ss.push(sig.len() as u8);
        ss.extend_from_slice(&sig);
        ss.push(pubkey.len() as u8);
        ss.extend_from_slice(&pubkey);

        let spk = {
            let mut s = vec![0x76, 0xa9, 0x14];
            s.extend_from_slice(&[0x99; 20]);
            s.extend_from_slice(&[0x88, 0xac]);
            s
        };
        let spk_hex = encode_hex(&spk);

        let mut raw = Vec::new();
        raw.extend_from_slice(&1i32.to_le_bytes());
        raw.push(0x01);
        raw.extend_from_slice(&[0xbb; 32]);
        raw.extend_from_slice(&0u32.to_le_bytes());
        raw.push(ss.len() as u8);
        raw.extend_from_slice(&ss);
        raw.extend_from_slice(&0xffff_ffffu32.to_le_bytes()); // final, no RBF
        raw.push(0x01);
        raw.extend_from_slice(&99_000u64.to_le_bytes());
        raw.push(spk.len() as u8);
        raw.extend_from_slice(&spk);
        raw.extend_from_slice(&0u32.to_le_bytes());

        let tx = json!({
            "version": 1,
            "locktime": 0,
            "size": raw.len(),
            "weight": raw.len() * 4,
            "vsize": raw.len(),
            "hex": encode_hex(&raw),
            "vin": [{
                "txid": "bb".repeat(32),
                "vout": 0,
                "sequence": 0xffff_ffff_u64,
                "scriptSig": { "hex": encode_hex(&ss) },
                "prevout": {
                    "value": 0.00100000,
                    "scriptPubKey": { "type": "pubkeyhash", "address": "1LegacyTest", "hex": spk_hex }
                }
            }],
            "vout": [{
                "value": 0.00099000,
                "scriptPubKey": { "type": "pubkeyhash", "address": "1LegacyTest", "hex": spk_hex }
            }]
        });

        let a = build_tx_anatomy(
            &tx,
            &HashMap::new(),
            Some(1000),
            Some(800_000),
            true,
        );
        assert!(!a.weight_breakdown.is_segwit);
        assert_eq!(a.weight_breakdown.saved_vb, 0);
        assert!(a.outputs[0].is_reused);
        assert_eq!(a.outputs[0].pq_status, "danger");
        assert!(a
            .audit
            .iter()
            .any(|c| c.tag == "Address Reuse" && c.level == "warn"));
        assert!(a
            .audit
            .iter()
            .any(|c| c.tag == "No BIP-125 Signal" && c.level == "info"));
        assert!(a
            .audit
            .iter()
            .any(|c| c.tag == "Uncompressed Key" && c.level == "warn"));
        assert!(a
            .audit
            .iter()
            .any(|c| c.tag == "Legacy Weight" && c.level == "warn"));
    }

    #[test]
    fn p2wsh_2_of_3_multisig_dissects_dummy_sigs_and_witness_script() {
        let mut ws = vec![0x52]; // OP_2
        for k in 0..3u8 {
            ws.push(33);
            ws.push(0x02);
            ws.extend_from_slice(&[k + 1; 32]);
        }
        ws.push(0x53); // OP_3
        ws.push(0xae); // OP_CHECKMULTISIG

        let mut sig = vec![0x30, 0x44];
        sig.extend_from_slice(&[0x01; 68]);
        sig.push(0x01);

        let tx = json!({
            "version": 2,
            "locktime": 900000,
            "size": 400,
            "weight": 900,
            "vsize": 225,
            "vin": [{
                "txid": "cc".repeat(32),
                "vout": 0,
                "sequence": 0xffff_fffd_u64,
                "scriptSig": { "hex": "" },
                "txinwitness": ["", encode_hex(&sig), encode_hex(&sig), encode_hex(&ws)],
                "prevout": {
                    "value": 1.0,
                    "scriptPubKey": { "type": "witness_v0_scripthash", "address": "bc1qvault", "hex": format!("0020{}", "44".repeat(32)) }
                }
            }],
            "vout": [{
                "value": 0.9999,
                "scriptPubKey": { "type": "witness_v0_keyhash", "address": "bc1qout", "hex": format!("0014{}", "55".repeat(20)) }
            }]
        });

        let a = build_tx_anatomy(
            &tx,
            &HashMap::new(),
            Some(10000),
            Some(900001),
            true,
        );
        assert_eq!(a.inputs[0].badge, "P2WSH · 2-of-3 Multisig");
        assert_eq!(a.primary_spend_path, "2-of-3 P2WSH");
        assert_eq!(a.inputs[0].stack[0].label, "Empty Dummy Element (0x00)");
        assert!(a.inputs[0].asm.iter().any(|t| t.text == "OP_CHECKMULTISIG"));
    }

    #[test]
    fn disassemble_caps_huge_scripts_without_losing_exact_counts() {
        // 2,000 OP_NOP bytes
        let huge = vec![0x61u8; 2_000];
        let (toks, total, trunc) = disassemble_script(&huge, true);
        assert_eq!(total, 2_000);
        assert_eq!(trunc, 2_000 - MAX_ASM_TOKENS);
        assert_eq!(toks.len(), MAX_ASM_TOKENS);
        assert_eq!(toks.last().unwrap().kind, "op");

        // Paging through the remainder returns exact tokens with remaining -> 0
        let page = disassemble_script_range(&huge, true, MAX_ASM_TOKENS, 512);
        assert_eq!(page.offset, MAX_ASM_TOKENS);
        assert_eq!(page.returned, 512);
        assert_eq!(page.total_ops, 2_000);
        assert_eq!(page.remaining, 2_000 - MAX_ASM_TOKENS - 512);
    }

    #[test]
    fn explain_push_data_and_script_io_paging_are_accurate() {
        // Push data explanations
        assert!(explain_push_data(&[0x4f], false).contains("script integer 79"));
        assert!(explain_push_data(&[0x11; 20], false).contains("20-byte"));
        assert!(explain_push_data(&[0x22; 32], false).contains("32-byte"));
        let mut comp_pk = vec![0x02];
        comp_pk.extend_from_slice(&[0x33; 32]);
        assert!(explain_push_data(&comp_pk, false).contains("compressed"));
        let mut uncomp_pk = vec![0x04];
        uncomp_pk.extend_from_slice(&[0x44; 64]);
        assert!(explain_push_data(&uncomp_pk, false).contains("uncompressed"));

        // Strict DER check: 32-byte hash preimage starting with 0x30 must NOT
        // be misclassified as an ECDSA signature.
        let mut fake_preimage = vec![0x30u8; 32];
        fake_preimage[31] = 0x01;
        assert!(decode_ecdsa_sighash(&fake_preimage).is_none());
        let note =
            describe_witness_arg_item(4, &fake_preimage, false, false, true);
        assert_eq!(note.label, "Hash Preimage / Digest (32 B)");

        // P2WSH script paging: 200 OP_NOP witnessScript
        let ws = vec![0x61u8; 200];
        let mut vin = Vec::new();
        for i in 0..32u32 {
            vin.push(json!({
                "txid": format!("{i:064x}"),
                "vout": 0,
                "sequence": 0xffff_fffd_u64,
                "scriptSig": { "hex": "" },
                "txinwitness": [encode_hex(&ws)],
                "prevout": {
                    "value": 0.001,
                    "scriptPubKey": {
                        "type": "witness_v0_scripthash",
                        "address": "bc1qvault",
                        "hex": format!("0020{}", "44".repeat(32))
                    }
                }
            }));
        }
        let mut vout = Vec::new();
        for i in 0..30u32 {
            vout.push(json!({
                "value": 0.001,
                "scriptPubKey": {
                    "type": "witness_v0_keyhash",
                    "address": format!("bc1qout{i}"),
                    "hex": format!("0014{:040x}", i + 1)
                }
            }));
        }
        let tx = json!({
            "version": 2,
            "locktime": 0,
            "size": 1000,
            "weight": 4000,
            "vsize": 1000,
            "vin": vin,
            "vout": vout,
        });

        let sp = dissect_script_page(&tx, &HashMap::new(), "in", 0, 128, 256)
            .expect("script page");
        assert_eq!(sp.total_ops, 200);
        assert_eq!(sp.returned, 72);
        assert_eq!(sp.remaining, 0);

        let ip =
            dissect_io_page(&tx, &HashMap::new(), Some(900_000), "in", 25, 25)
                .expect("in page");
        assert_eq!(ip.total, 32);
        assert_eq!(ip.inputs.len(), 7);
        assert_eq!(ip.inputs[0].index, 25);
        assert_eq!(ip.inputs[6].index, 31);
        assert_eq!(ip.remaining, 0);

        let op =
            dissect_io_page(&tx, &HashMap::new(), Some(900_000), "out", 25, 25)
                .expect("out page");
        assert_eq!(op.total, 30);
        assert_eq!(op.outputs.len(), 5);
        assert_eq!(op.outputs[0].index, 25);
        assert_eq!(op.remaining, 0);
    }

    #[test]
    fn bip68_relative_locktime_decoded_accurately() {
        assert!(explain_sequence(144, 2, false).contains("144 blocks"));
        assert!(explain_sequence(0x0040_000a, 2, false).contains("5,120 s"));
        // Version 1 does NOT activate BIP-68
        assert!(!explain_sequence(144, 1, false).contains("BIP-68"));
    }

    #[test]
    fn per_input_uncompressed_flag_does_not_leak_across_inputs() {
        let mut sig = vec![0x30, 0x44];
        sig.extend_from_slice(&[0x02; 68]);
        sig.push(0x01);

        let mut uncomp_pk = vec![0x04];
        uncomp_pk.extend_from_slice(&[0x77; 64]);
        let mut ss0 = vec![sig.len() as u8];
        ss0.extend_from_slice(&sig);
        ss0.push(uncomp_pk.len() as u8);
        ss0.extend_from_slice(&uncomp_pk);

        let mut comp_pk = vec![0x02];
        comp_pk.extend_from_slice(&[0x88; 32]);
        let mut ss1 = vec![sig.len() as u8];
        ss1.extend_from_slice(&sig);
        ss1.push(comp_pk.len() as u8);
        ss1.extend_from_slice(&comp_pk);

        let tx = json!({
            "version": 2,
            "locktime": 0,
            "size": 350,
            "weight": 1400,
            "vsize": 350,
            "vin": [
                {
                    "txid": "aa".repeat(32),
                    "vout": 0,
                    "sequence": 0xffff_fffd_u64,
                    "scriptSig": { "hex": encode_hex(&ss0) },
                    "prevout": {
                        "value": 0.01,
                        "scriptPubKey": { "type": "pubkeyhash", "address": "1Uncomp", "hex": format!("76a914{}88ac", "11".repeat(20)) }
                    }
                },
                {
                    "txid": "bb".repeat(32),
                    "vout": 0,
                    "sequence": 0xffff_fffd_u64,
                    "scriptSig": { "hex": encode_hex(&ss1) },
                    "prevout": {
                        "value": 0.01,
                        "scriptPubKey": { "type": "pubkeyhash", "address": "1Comp", "hex": format!("76a914{}88ac", "22".repeat(20)) }
                    }
                }
            ],
            "vout": [{
                "value": 0.0199,
                "scriptPubKey": { "type": "witness_v0_keyhash", "address": "bc1qdest", "hex": format!("0014{}", "33".repeat(20)) }
            }]
        });

        let a = build_tx_anatomy(
            &tx,
            &HashMap::new(),
            Some(10000),
            Some(900_000),
            true,
        );
        assert_eq!(a.inputs[0].pq_status, "warn");
        assert!(a.inputs[0].pq_note.contains("uncompressed"));
        assert_eq!(a.inputs[1].pq_status, "ok", "compressed input #1 must not inherit input #0 uncompressed warning");
        assert!(a.audit.iter().any(|c| c.tag == "Uncompressed Key"));
    }

    #[test]
    fn p2tr_explicit_sighash_65b_and_p2a_anchor_and_runes_dissect_accurately() {
        let mut sig65 = vec![0x55; 64];
        sig65.push(0x81); // SIGHASH_ALL | ANYONECANPAY
        let tx = json!({
            "version": 3,
            "locktime": 850_000,
            "size": 210,
            "weight": 620,
            "vsize": 155,
            "vin": [
                {
                    "txid": "11".repeat(32),
                    "vout": 0,
                    "sequence": 0xffff_fffd_u64,
                    "scriptSig": { "hex": "" },
                    "txinwitness": [encode_hex(&sig65)],
                    "prevout": {
                        "value": 0.005,
                        "scriptPubKey": { "type": "witness_v1_taproot", "address": "bc1p1", "hex": format!("5120{}", "aa".repeat(32)) }
                    }
                },
                {
                    "txid": "22".repeat(32),
                    "vout": 1,
                    "sequence": 0xffff_fffd_u64,
                    "scriptSig": { "hex": "" },
                    "txinwitness": [],
                    "prevout": {
                        "value": 0.0,
                        "scriptPubKey": { "type": "anchor", "hex": "51024e73" }
                    }
                }
            ],
            "vout": [
                {
                    "value": 0.0049,
                    "scriptPubKey": { "type": "witness_v0_keyhash", "address": "bc1qdest", "hex": format!("0014{}", "bb".repeat(20)) }
                },
                {
                    "value": 0.0,
                    "scriptPubKey": { "type": "nulldata", "hex": "6a5d04deadbeef" }
                }
            ]
        });

        let a = build_tx_anatomy(
            &tx,
            &HashMap::new(),
            Some(10000),
            Some(850_005),
            true,
        );
        assert_eq!(a.inputs[0].sighash_label, "SIGHASH_ALL | ANYONECANPAY");
        assert_eq!(a.inputs[1].badge, "P2A · Anchor");
        assert_eq!(a.inputs[1].pq_status, "neutral");
        assert!(a.inputs[1].pq_note.contains("Pay-to-Anchor"));
        assert_eq!(a.outputs[1].badge, "OP_RETURN · Runes");
        assert!(a.audit.iter().any(|c| c.tag == "v3 / TRUC"));
    }

    #[test]
    fn coinbase_bip34_guard_and_final_locktime_wire_slice_stay_accurate() {
        // Pre-BIP-34 coinbase whose leading bytes happen to look like push(2) + 0x0102
        let pre_bip34 = extract_coinbase_explain(
            &[0x02, 0x02, 0x01, 0x2f, 0x54, 0x65, 0x73, 0x74],
            Some(170),
        );
        assert!(
            !pre_bip34.contains("BIP-34"),
            "pre-BIP-34 block must not claim BIP-34 height"
        );

        // Post-BIP-34 coinbase at height 900,000 (0x0dbba0 -> LE [0xa0, 0xbb, 0x0d])
        let post_bip34 = extract_coinbase_explain(
            &[
                0x03, 0xa0, 0xbb, 0x0d, b'F', b'o', b'u', b'n', b'd', b'r',
                b'y',
            ],
            Some(900_000),
        );
        assert!(post_bip34.contains("BIP-34 height #900,000"));

        // Wire hex with nLockTime = 500000 and nSequence = 0xffffffff (all final) must mark locktime ignored
        let mut raw = Vec::new();
        raw.extend_from_slice(&1i32.to_le_bytes());
        raw.push(0x01);
        raw.extend_from_slice(&[0x11; 32]);
        raw.extend_from_slice(&0u32.to_le_bytes());
        raw.push(0x00);
        raw.extend_from_slice(&0xffff_ffffu32.to_le_bytes());
        raw.push(0x01);
        raw.extend_from_slice(&10_000u64.to_le_bytes());
        raw.push(22);
        raw.extend_from_slice(&[0x00, 0x14]);
        raw.extend_from_slice(&[0x22; 20]);
        raw.extend_from_slice(&500_000u32.to_le_bytes());

        let parsed =
            parse_wire_hex(&raw, 1, 500_000, Some(900_000), false, None)
                .unwrap();
        let lock_slice = parsed.map.slices.last().unwrap();
        assert_eq!(lock_slice.kind, "lock");
        assert!(lock_slice.desc.contains("Ignored (all inputs final)"));

        // Coinbase locktime >= 500_000_000 must NOT get a '#' block-height prefix
        let (cb_lbl, cb_sub) =
            summarize_locktime(1_076_559_540, Some(979_472), true, false, None);
        assert!(!cb_lbl.starts_with('#'));
        assert!(cb_sub.contains("Coinbase"));
        let (bip54_lbl, bip54_sub) =
            summarize_locktime(979_471, Some(979_472), true, false, None);
        assert_eq!(bip54_lbl, "#979,471");
        assert!(bip54_sub.contains("BIP-54"));
    }

    #[test]
    fn v3_truc_with_final_sequence_signals_rbf_per_bip431() {
        let tx = json!({
            "version": 3,
            "locktime": 0,
            "size": 150,
            "weight": 396,
            "vsize": 99,
            "vin": [{
                "txid": "aa".repeat(32),
                "vout": 0,
                "sequence": 0xffff_ffff_u64,
                "scriptSig": { "hex": "" },
                "txinwitness": ["55".repeat(64)],
                "prevout": {
                    "value": 0.001,
                    "scriptPubKey": { "type": "witness_v1_taproot", "address": "bc1ptruc", "hex": format!("5120{}", "11".repeat(32)) }
                }
            }],
            "vout": [{
                "value": 0.0009,
                "scriptPubKey": { "type": "witness_v0_keyhash", "address": "bc1qout", "hex": format!("0014{}", "22".repeat(20)) }
            }]
        });
        let a = build_tx_anatomy(
            &tx,
            &HashMap::new(),
            Some(10_000),
            Some(979_472),
            true,
        );
        assert!(a.inputs[0].sequence_label.contains("v3/TRUC"));
        assert!(
            !a.summary.contains("RBF disabled"),
            "v3/TRUC is always replaceable by policy"
        );
        assert!(a
            .audit
            .iter()
            .any(|c| c.tag == "BIP-125 RBF" && c.level == "pass"));
        assert!(!a.audit.iter().any(|c| c.tag == "No BIP-125 Signal"));
    }

    /// Live-node mainnet accuracy audit against the archival Bitcoin Core node.
    /// Run manually with:
    ///   set -a; source .env; set +a
    ///   cargo test --features ssr --lib live_mainnet_tx_anatomy_accuracy_audit -- --ignored --nocapture
    #[tokio::test]
    #[ignore]
    async fn live_mainnet_tx_anatomy_accuracy_audit() {
        let url = std::env::var("BITCOIN_STATS_RPC_URL")
            .expect("BITCOIN_STATS_RPC_URL");
        let user = std::env::var("BITCOIN_STATS_RPC_USER")
            .expect("BITCOIN_STATS_RPC_USER");
        let pass = std::env::var("BITCOIN_STATS_RPC_PASSWORD")
            .expect("BITCOIN_STATS_RPC_PASSWORD");
        let rpc = super::super::rpc::BitcoinRpc::with_timeout(
            url,
            user,
            pass,
            std::time::Duration::from_secs(60),
        );

        let tip = rpc
            .get_blockchain_info_fresh()
            .await
            .expect("getblockchaininfo")
            .blocks;

        // 1. Curated landmark & extreme edge-case mainnet txids across all eras
        let mut targets: Vec<(String, String, Option<u64>)> = vec![
            ("Hal Finney P2PK".into(), "f4184fc596403b9d638783cf57adfe4c75c605f6356fbc91338530e9831e9e16".into(), Some(170)),
            ("Bitcoin Pizza (131 in)".into(), "a1075db55d416d3ca199f55b6084e2115b9345e16c5cf302fc80e9d5fbf5d48d".into(), Some(57043)),
            ("First SegWit Spend".into(), "f91d0a8a78462bc59398f2c5d7a84fcff491c26ba54c4833478b202796c8aafd".into(), Some(481824)),
            ("Taproot Activation Tx".into(), "33e794d097969002ee05d336686fc03c9e15a597c1b9827669460fac98799036".into(), Some(709632)),
            ("Ordinals #0 Reveal".into(), "6fb976ab49dcec017f1e201e84395983204ae1a7c2abf7ced0a85d692e442799".into(), Some(767430)),
            ("Grind-PQ P2WSH".into(), "a8ca9ff2bc196bf2061bd8c774ea6afec2e4410d0a37a41c6f056c248e41512e".into(), Some(979473)),
            ("BitVM2 Tapscript".into(), "66e44304a2b74cf7115ea12c87fd137e3cfd4560505c87d3b35a5fc0acf0bd35".into(), Some(977831)),
            ("NS: bare_multisig_gt3".into(), "c4aaf7fbec7a9a079e670e50f6a672315451c7618814494ab1f89cf3fd97b3bb".into(), Some(284029)),
            ("NS: invalid_version".into(), "c659729a7fea5071361c2c1a68551ca2bf77679b27086cc415adeeb03852e369".into(), Some(256818)),
            ("NS: nonstandard_script".into(), "03acfae47d1e0b7674f1193237099d1553d3d8a93ecc85c18c4bec37544fe386".into(), Some(150951)),
            ("NS: op_success".into(), "73be398c4bdc43709db7398106609eea2a7841aaf3a4fa2000dc18184faa2a7e".into(), Some(761249)),
            ("NS: oversized_weight".into(), "42f4500dec4c6f8cd41337767bdf7e2caa48c153ae2114334a645ac927d03766".into(), Some(55812)),
            ("NS: p2wsh_policy".into(), "2c56b60137769f6529a662d2fd215d6329997543d9aa434c52e90d2a76087961".into(), Some(941191)),
            ("NS: scriptsig_policy".into(), "6d36bc17e947ce00bb6f12f8e7a56a1585c5a36188ffa2b05e10b4743273a74b".into(), Some(163685)),
            ("NS: taproot_annex".into(), "cac2cbc4a7a3fb6b3b96fcbd4e1a443dfada76e1af0c7b4d952f9aab1becee75".into(), Some(979101)),
            ("NS: undersized_tx".into(), "51782ff9a74fd889ad8be8a692fa92c21cb858621407dd1c6b4b98df39f5c239".into(), Some(349585)),
            ("NS: zero_fee_solo".into(), "48ddb8e9224757855e7a0ca82800b303842c19b402bd4fdb33b6a93b2e71a604".into(), Some(400032)),
            ("Satoshi Coinbase Wake".into(), "c5dd3c690094be81262649865184a20b873ddacc69350ccc3aa33362011553b5".into(), Some(979350)),
            ("397KB Mega-Inscription".into(), "d115a6e689086fd587e5032f24ba2a8c01f2f87cba758c9d5eb8cf7f6e9a816a".into(), Some(799366)),
            ("1952-in Consolidation".into(), "39a36a00d97b7766526a89093b2e0bface5fcd4b6a4d1f1bd1c26b04eef3267e".into(), Some(975591)),
            ("3061-out Fan-Out".into(), "b649ba681bd8ff63f50a166cf619874d2146e3c7c33fa13701270443dca24383".into(), Some(626742)),
            ("OP_RETURN Msg".into(), "7abfa487ff5501e3d65ec3093eba8e7dfa0b990672d4891a8659d67a923dd1ba".into(), Some(979472)),
        ];

        // 2. Include every Archive Landmark transaction in HALL_OF_FAME
        for entry in super::super::hall_of_fame_data::HALL_OF_FAME {
            if let Some(tid) = entry.txid {
                if tid.len() == 64 {
                    targets.push((
                        format!("HoF: {}", entry.title),
                        tid.to_string(),
                        entry.block,
                    ));
                }
            }
        }

        // 3. Multi-era block sweep from 2009 (#1) through 2026 (tip-2): 28 eras (~400+ txs)
        let era_blocks: Vec<u64> = vec![
            1,
            170,
            1000,
            50_000,
            100_000,
            150_000,
            170_060,
            200_000,
            227_931,
            250_000,
            280_000,
            320_000,
            388_381,
            419_328,
            450_000,
            481_824,
            500_000,
            550_000,
            600_000,
            650_000,
            709_632,
            750_000,
            780_000,
            800_000,
            840_000,
            870_000,
            920_000,
            tip.saturating_sub(2),
        ];
        for h in era_blocks {
            if h > tip {
                continue;
            }
            if let Ok(hash) = rpc.get_block_hash(h).await {
                if let Ok(bt) = rpc.get_block_txids(&hash).await {
                    let txids = bt.txids;
                    if let Some(cb) = txids.first() {
                        targets.push((
                            format!("Era #{h} Coinbase"),
                            cb.clone(),
                            Some(h),
                        ));
                    }
                    let non_cb = txids.len().saturating_sub(1);
                    if non_cb > 0 {
                        let stride = (non_cb / 16).max(1);
                        for tid in txids.iter().skip(1).step_by(stride).take(16)
                        {
                            targets.push((
                                format!("Era #{h}"),
                                tid.clone(),
                                Some(h),
                            ));
                        }
                    }
                }
            }
        }

        // 4. Add 20 live unconfirmed mempool transactions
        if let Ok(mp) = rpc.get_raw_mempool().await {
            for tid in mp.into_iter().take(20) {
                targets.push(("Live Mempool".into(), tid, None));
            }
        }

        let mut dedup_seen: HashSet<String> = HashSet::new();
        targets
            .retain(|(_, tid, _)| dedup_seen.insert(tid.to_ascii_lowercase()));

        // Fetch in bounded parallel chunks of 8 to respect rpcthreads=16
        use futures::StreamExt;
        let fetched: Vec<_> = futures::stream::iter(targets)
            .map(|(label, txid, height_hint)| {
                let rpc_ref = &rpc;
                async move {
                    let res = rpc_ref.get_raw_transaction(&txid).await;
                    (label, txid, height_hint, res)
                }
            })
            .buffered(8)
            .collect()
            .await;

        let mut checked = 0usize;
        let mut skipped = 0usize;
        let mut max_json_bytes = 0usize;
        let mut max_json_tx = String::new();
        let mut max_parse_us = 0u128;
        let mut max_parse_tx = String::new();
        let mut badge_histogram: HashMap<String, usize> = HashMap::new();
        let mut out_badge_histogram: HashMap<String, usize> = HashMap::new();
        let mut seen_opcodes: HashSet<String> = HashSet::new();
        let mut warnings_log: Vec<String> = Vec::new();

        for (label, txid, height_hint, tx_res) in fetched {
            let tx = match tx_res {
                Ok(v) => v,
                Err(e) => {
                    skipped += 1;
                    if !label.starts_with("Era #")
                        && !label.starts_with("Live Mempool")
                    {
                        eprintln!("[SKIP] {label} ({txid}): {e}");
                    }
                    continue;
                }
            };

            let bh = height_hint.or_else(|| {
                tx["confirmations"].as_u64().and_then(|c| {
                    if c > 0 {
                        Some(tip.saturating_add(1).saturating_sub(c))
                    } else {
                        None
                    }
                })
            });

            let vin = tx["vin"].as_array().map(|v| v.as_slice()).unwrap_or(&[]);
            let vout =
                tx["vout"].as_array().map(|v| v.as_slice()).unwrap_or(&[]);
            let is_cb = vin.iter().any(|i| !i["coinbase"].is_null());
            let mut in_sum = 0u64;
            let mut all_prev = !is_cb;
            for i in vin {
                if let Some(val) = i["prevout"]["value"].as_f64() {
                    in_sum += (val * 100_000_000.0).round() as u64;
                } else {
                    all_prev = false;
                }
            }
            let out_sum: u64 = vout
                .iter()
                .filter_map(|o| o["value"].as_f64())
                .map(|v| (v * 100_000_000.0).round() as u64)
                .sum();
            let fee_opt = if all_prev && in_sum >= out_sum {
                Some(in_sum - out_sum)
            } else {
                None
            };

            let t0 = std::time::Instant::now();
            let a =
                build_tx_anatomy(&tx, &HashMap::new(), fee_opt, bh, all_prev);
            let elapsed_us = t0.elapsed().as_micros();
            if elapsed_us > max_parse_us {
                max_parse_us = elapsed_us;
                max_parse_tx = format!("{label} ({txid})");
            }

            let json_len = serde_json::to_vec(&a).unwrap().len();
            if json_len > max_json_bytes {
                max_json_bytes = json_len;
                max_json_tx = format!("{label} ({txid})");
            }

            // 1. Exact consensus BIP-141 byte/weight/vsize parity against Bitcoin Core
            let core_size = tx["size"].as_u64().unwrap() as usize;
            let core_weight = tx["weight"].as_u64().unwrap();
            let core_vsize = tx["vsize"].as_u64().unwrap();
            let core_ver = tx["version"].as_i64().unwrap_or(1);

            assert_eq!(
                a.weight_breakdown.total_bytes, core_size,
                "size mismatch on {label} {txid}"
            );
            assert_eq!(
                a.weight_breakdown.weight, core_weight,
                "weight mismatch on {label} {txid}"
            );
            assert_eq!(
                a.weight_breakdown.vsize, core_vsize,
                "vsize mismatch on {label} {txid}"
            );
            assert_eq!(
                a.weight_breakdown.base_bytes
                    + a.weight_breakdown.witness_bytes,
                core_size,
                "base+witness != size on {label} {txid}"
            );
            assert_eq!(
                (a.weight_breakdown.base_bytes * 4
                    + a.weight_breakdown.witness_bytes) as u64,
                core_weight,
                "4*base+witness != weight on {label} {txid}"
            );
            if !a.weight_breakdown.is_segwit {
                assert_eq!(
                    a.weight_breakdown.witness_bytes, 0,
                    "non-segwit has witness_bytes on {txid}"
                );
                assert_eq!(
                    a.weight_breakdown.saved_vb, 0,
                    "non-segwit has saved_vb on {txid}"
                );
            }

            // 2. Wire Hex map 100% contiguous and matches base/witness weight exactly
            let wh = a.wire_hex.as_ref().unwrap_or_else(|| {
                panic!("wire_hex failed to parse on {label} ({txid})")
            });
            assert_eq!(
                wh.total_bytes, core_size,
                "wire_hex total_bytes mismatch on {label} {txid}"
            );
            let mut cursor = 0usize;
            let mut sum_base = 0usize;
            let mut sum_wit = 0usize;
            for sl in &wh.slices {
                assert_eq!(
                    sl.byte_start, cursor,
                    "wire_hex gap/overlap at {} on {label} {txid}",
                    sl.title
                );
                cursor += sl.byte_len;
                if sl.is_witness {
                    sum_wit += sl.byte_len;
                } else {
                    sum_base += sl.byte_len;
                }
                assert!(
                    !sl.title.contains('—') && !sl.desc.contains('—'),
                    "emdash in wire_hex on {txid}"
                );
            }
            assert_eq!(
                cursor, core_size,
                "wire_hex cursor != core_size on {label} {txid}"
            );
            assert_eq!(
                sum_base, a.weight_breakdown.base_bytes,
                "wire_hex base mismatch on {label} {txid}"
            );
            assert_eq!(
                sum_wit, a.weight_breakdown.witness_bytes,
                "wire_hex wit mismatch on {label} {txid}"
            );
            assert_eq!(
                (sum_base * 4 + sum_wit) as u64,
                core_weight,
                "wire_hex weight mismatch on {label} {txid}"
            );

            // 3. Semantic invariants & copy checks
            assert_eq!(a.total_inputs, vin.len());
            assert_eq!(a.total_outputs, vout.len());
            if is_cb {
                assert_eq!(a.inputs[0].badge, "Coinbase");
                assert!(a.inputs[0].prevout_txid.is_none());
            } else if core_ver == 3 {
                assert!(
                    a.audit.iter().any(|c| c.tag == "BIP-125 RBF"),
                    "v3/TRUC must signal BIP-125 RBF on {txid}"
                );
                assert!(
                    !a.audit.iter().any(|c| c.tag == "No BIP-125 Signal"),
                    "v3/TRUC must never report No BIP-125 Signal on {txid}"
                );
            }
            if a.outputs.iter().any(|o| o.is_reused) {
                assert!(
                    a.audit.iter().any(|c| c.tag == "Address Reuse"),
                    "reused output missing Address Reuse on {txid}"
                );
                assert!(
                    !a.audit.iter().any(|c| c.tag == "Zero Self-Reuse"),
                    "reused output falsely claimed Zero Self-Reuse on {txid}"
                );
            }
            for (oi, out_a) in a.outputs.iter().enumerate() {
                let core_sats = (vout[oi]["value"].as_f64().unwrap()
                    * 100_000_000.0)
                    .round() as u64;
                assert_eq!(
                    out_a.value_sats, core_sats,
                    "output #{oi} sats mismatch on {txid}"
                );
                assert!(!out_a.badge.is_empty());
                assert!(!out_a.pq_note.contains('—'));
                *out_badge_histogram.entry(out_a.badge.clone()).or_insert(0) +=
                    1;
                for tok in &out_a.asm {
                    if let Some(op) = &tok.op {
                        seen_opcodes.insert(op.clone());
                    }
                }
            }
            for (ii, in_a) in a.inputs.iter().enumerate() {
                let core_seq = vin[ii]["sequence"].as_u64().unwrap() as u32;
                assert_eq!(
                    in_a.sequence_hex,
                    format!("0x{core_seq:08x}"),
                    "input #{ii} seq mismatch on {txid}"
                );
                assert!(!in_a.badge.is_empty());
                assert!(!in_a.pq_note.contains('—'));
                *badge_histogram.entry(in_a.badge.clone()).or_insert(0) += 1;
                for tok in &in_a.asm {
                    if let Some(op) = &tok.op {
                        seen_opcodes.insert(op.clone());
                    }
                }
            }
            assert!(!a.summary.is_empty() && !a.summary.contains('—'));
            for c in &a.audit {
                assert!(!c.tag.contains('—') && !c.text.contains('—'));
            }

            if a.inputs.iter().any(|i| {
                i.badge.contains("Non-Standard")
                    || i.badge.contains("Unknown")
                    || i.badge == "Legacy Input"
            }) {
                warnings_log.push(format!(
                    "  [INSPECT-IN] {label} ({}) -> in[0]={} | summary={}",
                    &txid[..12],
                    a.inputs[0].badge,
                    a.summary
                ));
            }
            if let Some(bad_o) = a.outputs.iter().find(|o| {
                o.badge == "Non-Standard" || o.badge.starts_with("Witness")
            }) {
                warnings_log.push(format!(
                    "  [INSPECT-OUT] {label} ({}) -> out[{}]={} ({} B) | pq={}",
                    &txid[..12],
                    bad_o.index,
                    bad_o.badge,
                    bad_o.script_bytes,
                    bad_o.pq_note
                ));
            }

            if !label.starts_with("Era #")
                && !label.starts_with("Live Mempool")
                && !label.starts_with("HoF:")
            {
                println!(
                    "\n=== {label} | {}...{} (h={:?}, {} B json, {} us) ===\n  Summary : {}\n  Spend   : {} ({})\n  LockTime: {} ({})\n  Weight  : {} B raw = {} B base + {} B wit -> {} WU / {} vB (saved {} vB / {}%)\n  In[0]   : {} | seq={} ({}) | sh={} | pq=[{}] {}\n  Out[0]  : {} | {} sats | pq=[{}] {}\n  Audit   : {}",
                    &txid[..10],
                    &txid[58..],
                    bh,
                    json_len,
                    elapsed_us,
                    a.summary,
                    a.primary_spend_path,
                    a.primary_spend_sub,
                    a.locktime_label,
                    a.locktime_sub,
                    a.weight_breakdown.total_bytes,
                    a.weight_breakdown.base_bytes,
                    a.weight_breakdown.witness_bytes,
                    a.weight_breakdown.weight,
                    a.weight_breakdown.vsize,
                    a.weight_breakdown.saved_vb,
                    a.weight_breakdown.saved_pct,
                    a.inputs.first().map(|i| i.badge.as_str()).unwrap_or("-"),
                    a.inputs.first().map(|i| i.sequence_hex.as_str()).unwrap_or("-"),
                    a.inputs.first().map(|i| i.sequence_label.as_str()).unwrap_or("-"),
                    a.inputs.first().map(|i| i.sighash_label.as_str()).unwrap_or("-"),
                    a.inputs.first().map(|i| i.pq_status).unwrap_or("-"),
                    a.inputs.first().map(|i| i.pq_note.as_str()).unwrap_or("-"),
                    a.outputs.first().map(|o| o.badge.as_str()).unwrap_or("-"),
                    a.outputs.first().map(|o| o.value_sats).unwrap_or(0),
                    a.outputs.first().map(|o| o.pq_status).unwrap_or("-"),
                    a.outputs.first().map(|o| o.pq_note.as_str()).unwrap_or("-"),
                    a.audit.iter().map(|c| format!("[{}:{}]", c.level, c.tag)).collect::<Vec<_>>().join(" "),
                );
            }
            checked += 1;
        }

        let mut in_hist: Vec<_> = badge_histogram.into_iter().collect();
        in_hist.sort_by_key(|b| std::cmp::Reverse(b.1));
        let mut out_hist: Vec<_> = out_badge_histogram.into_iter().collect();
        out_hist.sort_by_key(|b| std::cmp::Reverse(b.1));
        let mut ops_sorted: Vec<_> = seen_opcodes.into_iter().collect();
        ops_sorted.sort();

        println!("\n==================== 500-TX MULTI-ERA STRESS SUMMARY ====================");
        println!("Audited : {checked} real mainnet transactions (skipped: {skipped})");
        println!(
            "Max JSON: {} B ({})",
            fmt_u64(max_json_bytes as u64),
            max_json_tx
        );
        println!(
            "Max CPU : {} us ({})",
            fmt_u64(max_parse_us as u64),
            max_parse_tx
        );
        println!("Input badges ({} distinct): {:?}", in_hist.len(), in_hist);
        println!(
            "Output badges ({} distinct): {:?}",
            out_hist.len(),
            out_hist
        );
        println!("Opcodes seen ({}): {:?}", ops_sorted.len(), ops_sorted);
        if !warnings_log.is_empty() {
            println!("Edge-case inspection samples ({}):", warnings_log.len());
            for w in warnings_log.iter().take(25) {
                println!("{w}");
            }
        }
        assert!(checked >= 300, "expected at least 300 live mainnet transactions audited, got {checked}");
        assert!(
            max_json_bytes < 120_000,
            "serialized anatomy JSON exceeded 120 KB cap: {max_json_bytes}"
        );
    }

    #[test]
    fn fold_script_tokens_compresses_repetitive_pq_scripts_and_skips_short_ones(
    ) {
        // Standard P2WPKH (22 bytes) must return None (uncluttered).
        let p2wpkh = [
            0x00, 0x14, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16,
            17, 18, 19, 20,
        ];
        assert!(fold_script_tokens(&p2wpkh, false).is_none());

        // Synthetic PQ script: 40 x <20B> pushes + OP_CODESEPARATOR + 20 x OP_2DROP + OP_1.
        let mut s = Vec::new();
        for i in 0u8..40 {
            s.push(0x14);
            s.extend_from_slice(&[i; 20]);
        }
        s.push(0xab); // OP_CODESEPARATOR
        s.extend(std::iter::repeat_n(0x6d, 20)); // OP_2DROP x 20
        s.push(0x51); // OP_1

        let folded =
            fold_script_tokens(&s, false).expect("repetitive script folds");
        assert_eq!(folded.len(), 4);
        assert_eq!(folded[0].text, "<20B> \u{00d7} 40");
        assert_eq!(folded[0].kind, "op-push");
        assert_eq!(folded[1].text, "OP_CODESEPARATOR");
        assert_eq!(folded[2].text, "OP_2DROP \u{00d7} 20");
        assert_eq!(folded[2].op.as_deref(), Some("OP_2DROP"));
        assert_eq!(folded[3].text, "OP_1");
    }

    #[test]
    fn fold_script_tokens_collapses_alternating_and_multi_step_motifs() {
        // Real PQB / Grind-PQ pattern: alternating <9B> <20B> pairs + repeating
        // (OP_HASH160 <20B> OP_EQUALVERIFY) verification rungs.
        let mut s = Vec::new();
        s.push(0x74); // OP_DEPTH
        for i in 0u8..40 {
            s.push(0x09);
            s.extend_from_slice(&[0x30; 9]);
            s.push(0x14);
            s.extend_from_slice(&[i; 20]);
        }
        for i in 0u8..5 {
            s.push(0xa9); // OP_HASH160
            s.push(0x14);
            s.extend_from_slice(&[i.wrapping_add(0x80); 20]);
            s.push(0x88); // OP_EQUALVERIFY
        }
        s.push(0x51); // OP_1

        let folded =
            fold_script_tokens(&s, false).expect("motif script should fold");
        assert_eq!(folded.len(), 4);
        assert_eq!(folded[0].text, "OP_DEPTH");
        assert_eq!(folded[1].text, "(<9B> <20B>) \u{00d7} 40");
        assert_eq!(folded[1].kind, "op-push");
        assert_eq!(folded[1].push_bytes, None);
        assert!(folded[1]
            .push_explain
            .as_deref()
            .unwrap_or("")
            .contains("80 ops total"));
        assert_eq!(
            folded[2].text,
            "(OP_HASH160 <20B> OP_EQUALVERIFY) \u{00d7} 5"
        );
        assert_eq!(folded[2].kind, "op-hash");
        assert_eq!(folded[3].text, "OP_1");
    }

    #[test]
    fn witness_unknown_outputs_flag_anyone_can_spend_pill_and_audit() {
        // OP_1 <20B> (51 14 ...) and OP_2 <20B> (52 14 ...) are undefined
        // SegWit v1/v2 programs (anyone-can-spend under current consensus).
        let mut spk_v1 = vec![0x51, 0x14];
        spk_v1.extend_from_slice(&[0xab; 20]);
        assert_eq!(parse_witness_unknown(&spk_v1), Some((1, 20)));
        let mut spk_v2 = vec![0x52, 0x14];
        spk_v2.extend_from_slice(&[0xbc; 20]);
        assert_eq!(parse_witness_unknown(&spk_v2), Some((2, 20)));
        // SegWit v0 with wrong length is provably unspendable, NOT anyone-can-spend.
        let mut spk_v0_bad = vec![0x00, 0x18];
        spk_v0_bad.extend_from_slice(&[0xde; 24]);
        assert_eq!(parse_witness_unknown(&spk_v0_bad), None);
        // Valid Taproot OP_1 <32B> and P2A OP_1 0x4e73 must NOT match.
        let mut p2tr = vec![0x51, 0x20];
        p2tr.extend_from_slice(&[0xcd; 32]);
        assert_eq!(parse_witness_unknown(&p2tr), None);
        assert_eq!(parse_witness_unknown(&[0x51, 0x02, 0x4e, 0x73]), None);

        let spk_v1_hex: String =
            spk_v1.iter().map(|b| format!("{b:02x}")).collect();
        let spk_v2_hex: String =
            spk_v2.iter().map(|b| format!("{b:02x}")).collect();
        let raw_tx = serde_json::json!({
            "txid": "1d5a541c870218acf841b8d396036005d8822ae969786a82719f4197e94aa55e",
            "version": 2,
            "size": 200,
            "vsize": 200,
            "weight": 800,
            "locktime": 0,
            "vin": [{
                "txid": "0000000000000000000000000000000000000000000000000000000000000001",
                "vout": 0,
                "sequence": 0xffff_fffd_u64,
                "scriptSig": { "hex": "" }
            }],
            "vout": [
                {
                    "value": 9.0,
                    "n": 0,
                    "scriptPubKey": {
                        "type": "witness_unknown",
                        "hex": spk_v1_hex,
                        "address": "bc1ptz62v0ass4f475ku7m"
                    }
                },
                {
                    "value": 1.0,
                    "n": 1,
                    "scriptPubKey": {
                        "type": "witness_unknown",
                        "hex": spk_v2_hex
                    }
                }
            ]
        });
        let anatomy =
            build_tx_anatomy(&raw_tx, &HashMap::new(), None, None, false);
        assert_eq!(anatomy.outputs[0].badge, "Witness Unknown");
        assert_eq!(anatomy.outputs[0].pq_status, "danger");
        assert!(anatomy.outputs[0].pq_note.contains("Anyone-can-spend"));
        assert!(anatomy.outputs[0].pq_note.contains("SegWit v1 (20 B)"));
        assert!(anatomy.outputs[0]
            .script_explain
            .as_deref()
            .unwrap_or("")
            .contains("empty witness"));
        assert_eq!(anatomy.outputs[1].badge, "Witness v2");
        assert_eq!(anatomy.outputs[1].pq_status, "danger");
        assert!(anatomy.outputs[1].pq_note.contains("SegWit v2 (20 B)"));
        let acs = anatomy
            .audit
            .iter()
            .find(|c| c.level == "warn" && c.tag == "Anyone-Can-Spend")
            .expect("audit checks must include Anyone-Can-Spend warning");
        assert!(
            acs.text.contains("2 outputs"),
            "unexpected text: {}",
            acs.text
        );
    }

    #[test]
    fn bolt3_commitment_and_pre_genesis_locktime_strict_guards() {
        // Positive: v2, 1 input, locktime 0x20123456, seq 0x80abcdef -> BOLT #3 commitment
        let obscured = detect_bolt3_commitment_tx(
            2,
            0x2012_3456,
            1,
            Some(0x80ab_cdef),
            false,
        );
        assert_eq!(obscured, Some(0x0000_abcd_ef12_3456));
        let (lbl, sub) = summarize_locktime(
            0x2012_3456,
            Some(979_676),
            false,
            false,
            obscured,
        );
        assert_eq!(lbl, "0x20123456");
        assert!(sub.contains("BOLT #3 commitment pattern"));
        assert!(sub.contains("0xabcdef123456"));

        // Negative: 2 inputs must NOT match BOLT #3 commitment
        assert_eq!(
            detect_bolt3_commitment_tx(
                2,
                0x2012_3456,
                2,
                Some(0x80ab_cdef),
                false
            ),
            None
        );
        // Negative: version 1 must NOT match BOLT #3
        assert_eq!(
            detect_bolt3_commitment_tx(
                1,
                0x2012_3456,
                1,
                Some(0x80ab_cdef),
                false
            ),
            None
        );
        // Negative: nSequence without 0x80 top byte must NOT match BOLT #3
        assert_eq!(
            detect_bolt3_commitment_tx(
                2,
                0x2012_3456,
                1,
                Some(0xffff_fffe),
                false
            ),
            None
        );

        // Pre-Genesis UNIX timestamp (non-BOLT3) flagged honestly as Pre-Genesis
        let (pg_lbl, pg_sub) =
            summarize_locktime(900_000_000, Some(979_676), false, false, None);
        assert_eq!(pg_lbl, "0x35a4e900");
        assert!(pg_sub.contains("Pre-Genesis"));

        // Post-Genesis UNIX timestamp stays normal Timestamp lock
        let (ts_lbl, ts_sub) = summarize_locktime(
            1_700_000_000,
            Some(979_676),
            false,
            false,
            None,
        );
        assert!(ts_lbl.contains("2023"));
        assert!(ts_sub.starts_with("Timestamp lock"));
    }

    #[test]
    fn contract_script_detectors_distinguish_bolt3_htlc_vault_and_guards() {
        let pk_a = [0x02u8; 33];
        let pk_b = [0x03u8; 33];

        // 1. Exact BOLT #3 `to_local` with 144-block CSV delay (0x90 0x00 in CScriptNum)
        let mut to_local = Vec::new();
        to_local.push(0x63); // OP_IF
        to_local.push(33);
        to_local.extend_from_slice(&pk_a);
        to_local.push(0x67); // OP_ELSE
        to_local.push(2);
        to_local.extend_from_slice(&[0x90, 0x00]); // 144
        to_local.push(0xb2); // OP_CSV
        to_local.push(0x75); // OP_DROP
        to_local.push(33);
        to_local.extend_from_slice(&pk_b);
        to_local.push(0x68); // OP_ENDIF
        to_local.push(0xac); // OP_CHECKSIG
        assert_eq!(
            classify_contract_script(&to_local),
            Some(ContractPattern::LightningToLocal {
                delay_blocks: Some(144)
            })
        );

        // 2. Generic atomic-swap HTLC (OP_SHA256 + CLTV)
        let mut swap_htlc = Vec::new();
        swap_htlc.push(0x63); // OP_IF
        swap_htlc.push(0xa8); // OP_SHA256
        swap_htlc.push(32);
        swap_htlc.extend_from_slice(&[0xaa; 32]);
        swap_htlc.push(0x88); // OP_EQUALVERIFY
        swap_htlc.push(33);
        swap_htlc.extend_from_slice(&pk_a);
        swap_htlc.push(0xac); // OP_CHECKSIG
        swap_htlc.push(0x67); // OP_ELSE
        swap_htlc.push(3);
        swap_htlc.extend_from_slice(&[0x00, 0x35, 0x0c]); // 800,000
        swap_htlc.push(0xb1); // OP_CLTV
        swap_htlc.push(0x75); // OP_DROP
        swap_htlc.push(33);
        swap_htlc.extend_from_slice(&pk_b);
        swap_htlc.push(0xac); // OP_CHECKSIG
        swap_htlc.push(0x68); // OP_ENDIF
        assert_eq!(
            classify_contract_script(&swap_htlc),
            Some(ContractPattern::Htlc {
                hash_op: "OP_SHA256",
                timelock_op: "CLTV",
            })
        );

        // 3. CRITICAL GUARD: Timelocked P2PKH recovery script MUST NOT false-positive as HTLC!
        let mut p2pkh_vault = Vec::new();
        p2pkh_vault.push(0x63); // OP_IF
        p2pkh_vault.push(33);
        p2pkh_vault.extend_from_slice(&pk_a);
        p2pkh_vault.push(0xac); // OP_CHECKSIG
        p2pkh_vault.push(0x67); // OP_ELSE
        p2pkh_vault.push(2);
        p2pkh_vault.extend_from_slice(&[0x90, 0x00]); // 144
        p2pkh_vault.push(0xb2); // OP_CSV
        p2pkh_vault.push(0x75); // OP_DROP
        p2pkh_vault.push(0x76); // OP_DUP
        p2pkh_vault.push(0xa9); // OP_HASH160
        p2pkh_vault.push(20);
        p2pkh_vault.extend_from_slice(&[0x11; 20]);
        p2pkh_vault.push(0x88); // OP_EQUALVERIFY
        p2pkh_vault.push(0xac); // OP_CHECKSIG
        p2pkh_vault.push(0x68); // OP_ENDIF
        assert_eq!(
            classify_contract_script(&p2pkh_vault),
            Some(ContractPattern::Timelocked {
                is_csv: true,
                lock_value: Some(144),
            })
        );

        // 4. CRITICAL GUARD: Dead OP_FALSE OP_IF ... OP_CSV ... OP_ENDIF envelope is skipped!
        let mut dead_env = vec![
            0x00, // OP_FALSE
            0x63, // OP_IF
            0x55, // OP_5
            0xb2, // OP_CSV inside dead branch
            0x68, // OP_ENDIF
            32,
        ];
        dead_env.extend_from_slice(&[0x22; 32]);
        dead_env.push(0xac); // OP_CHECKSIG
        assert_eq!(classify_contract_script(&dead_env), None);
    }

    #[test]
    fn disabled_legacy_opcodes_named_properly_vs_tapscript_op_success() {
        for &(byte, legacy_name, tap_name) in &[
            (0x7e, "OP_CAT", "OP_SUCCESS126"),
            (0x84, "OP_AND", "OP_SUCCESS132"),
            (0x8d, "OP_2MUL", "OP_SUCCESS141"),
            (0x95, "OP_MUL", "OP_SUCCESS149"),
            (0x98, "OP_LSHIFT", "OP_SUCCESS152"),
        ] {
            let (l_name, l_kind) = opcode_name_and_kind(byte, false);
            assert_eq!(l_name, legacy_name);
            assert_eq!(l_kind, "op-trunc");
            let (t_name, t_kind) = opcode_name_and_kind(byte, true);
            assert_eq!(t_name, tap_name);
            assert_eq!(t_kind, "op-trunc");
        }
    }

    #[test]
    fn audit_chips_coinjoin_custom_sighash_and_bip68_csv_strict_conditions() {
        // 1. Collaborative CoinJoin (5 inputs, 5 equal non-dust outputs to 5 distinct scripts)
        let mut cj_vin = Vec::new();
        let mut cj_vout = Vec::new();
        for i in 0..5u8 {
            cj_vin.push(json!({
                "txid": format!("{:064x}", i + 1),
                "vout": 0,
                "sequence": 0xffff_fffd_u64,
                "scriptSig": { "hex": "" },
                "txinwitness": [encode_hex(&[0x11; 64])]
            }));
            let mut spk = vec![0x00, 0x14];
            spk.extend_from_slice(&[i + 1; 20]);
            cj_vout.push(json!({
                "value": 0.005,
                "n": i,
                "scriptPubKey": {
                    "type": "witness_v0_keyhash",
                    "hex": encode_hex(&spk)
                }
            }));
        }
        let cj_tx = json!({
            "version": 2,
            "locktime": 0,
            "size": 500,
            "vsize": 300,
            "weight": 1200,
            "vin": cj_vin,
            "vout": cj_vout
        });
        let cj_anat =
            build_tx_anatomy(&cj_tx, &HashMap::new(), None, None, false);
        assert!(
            cj_anat.audit.iter().any(|c| c.tag == "CoinJoin Pattern"),
            "5-input 5-equal-distinct-output tx must emit CoinJoin Pattern chip"
        );
        // Plain SIGHASH_DEFAULT must NOT emit Custom Sighash
        assert!(!cj_anat.audit.iter().any(|c| c.tag == "Custom Sighash"));
        // Sequence 0xfffffffd (bit 31 set) must NOT emit BIP-68 Relative Lock
        assert!(!cj_anat
            .audit
            .iter()
            .any(|c| c.tag == "BIP-68 Relative Lock"));

        // 2. Same-script UTXO splitter (5 equal outputs to IDENTICAL script) must NOT emit CoinJoin!
        let mut split_vout = Vec::new();
        let mut same_spk = vec![0x00, 0x14];
        same_spk.extend_from_slice(&[0xaa; 20]);
        let same_spk_hex = encode_hex(&same_spk);
        for i in 0..5u8 {
            split_vout.push(json!({
                "value": 0.005,
                "n": i,
                "scriptPubKey": {
                    "type": "witness_v0_keyhash",
                    "hex": same_spk_hex
                }
            }));
        }
        let split_tx = json!({
            "version": 2,
            "locktime": 0,
            "size": 500,
            "vsize": 300,
            "weight": 1200,
            "vin": cj_tx["vin"],
            "vout": split_vout
        });
        let split_anat =
            build_tx_anatomy(&split_tx, &HashMap::new(), None, None, false);
        assert!(
            !split_anat.audit.iter().any(|c| c.tag == "CoinJoin Pattern"),
            "same-script splitter must NEVER emit CoinJoin Pattern chip"
        );

        // 3. Custom Sighash (SIGHASH_NONE | ANYONECANPAY) + Active BIP-68 CSV (v2, 144 blocks)
        let mut sig65 = vec![0x22; 64];
        sig65.push(0x82); // SIGHASH_NONE | ANYONECANPAY
        let csv_tx = json!({
            "version": 2,
            "locktime": 0,
            "size": 180,
            "vsize": 120,
            "weight": 480,
            "vin": [{
                "txid": "01".repeat(32),
                "vout": 0,
                "sequence": 144,
                "scriptSig": { "hex": "" },
                "txinwitness": [encode_hex(&sig65)]
            }],
            "vout": [{
                "value": 0.01,
                "n": 0,
                "scriptPubKey": { "type": "witness_v1_taproot", "hex": format!("5120{}", "33".repeat(32)) }
            }]
        });
        let mut prevs = HashMap::new();
        prevs.insert(
            ("01".repeat(32), 0),
            PrevoutRef {
                script_type: "P2TR".to_string(),
                address: None,
                script_hex: Some(format!("5120{}", "44".repeat(32))),
                value_sats: Some(1_001_000),
            },
        );
        let csv_anat = build_tx_anatomy(&csv_tx, &prevs, None, None, false);
        let sh_chip = csv_anat
            .audit
            .iter()
            .find(|c| c.tag == "Custom Sighash")
            .expect("must emit Custom Sighash chip");
        assert_eq!(sh_chip.level, "warn");
        assert!(sh_chip.text.contains("SIGHASH_NONE | ANYONECANPAY"));
        let csv_chip = csv_anat
            .audit
            .iter()
            .find(|c| c.tag == "BIP-68 Relative Lock")
            .expect("must emit BIP-68 Relative Lock chip");
        assert!(csv_chip.text.contains("144 blocks"));

        // 4. CRITICAL GUARD: sequence == 0 on v2 (0-block delay) and sequence == 144 on v1 MUST NOT emit BIP-68 chip!
        let zero_seq_tx = json!({
            "version": 2,
            "locktime": 0,
            "size": 180,
            "vsize": 120,
            "weight": 480,
            "vin": [{ "txid": "01".repeat(32), "vout": 0, "sequence": 0, "scriptSig": { "hex": "" } }],
            "vout": [{ "value": 0.01, "n": 0, "scriptPubKey": { "type": "witness_v1_taproot", "hex": format!("5120{}", "33".repeat(32)) } }]
        });
        let zero_anat =
            build_tx_anatomy(&zero_seq_tx, &HashMap::new(), None, None, false);
        assert!(!zero_anat
            .audit
            .iter()
            .any(|c| c.tag == "BIP-68 Relative Lock"));

        let v1_seq_tx = json!({
            "version": 1,
            "locktime": 0,
            "size": 180,
            "vsize": 120,
            "weight": 480,
            "vin": [{ "txid": "01".repeat(32), "vout": 0, "sequence": 144, "scriptSig": { "hex": "" } }],
            "vout": [{ "value": 0.01, "n": 0, "scriptPubKey": { "type": "witness_v1_taproot", "hex": format!("5120{}", "33".repeat(32)) } }]
        });
        let v1_anat =
            build_tx_anatomy(&v1_seq_tx, &HashMap::new(), None, None, false);
        assert!(!v1_anat
            .audit
            .iter()
            .any(|c| c.tag == "BIP-68 Relative Lock"));
    }

    #[test]
    fn spending_unknown_witness_input_is_flagged_anyone_can_spend() {
        let mut spk_v2 = vec![0x52, 0x14];
        spk_v2.extend_from_slice(&[0x77; 20]);
        let tx = json!({
            "version": 2,
            "locktime": 0,
            "size": 120,
            "vsize": 120,
            "weight": 480,
            "vin": [{
                "txid": "09".repeat(32),
                "vout": 0,
                "sequence": 0xffff_ffff_u64,
                "scriptSig": { "hex": "" },
                "txinwitness": []
            }],
            "vout": [{
                "value": 0.01,
                "n": 0,
                "scriptPubKey": { "type": "witness_v0_keyhash", "hex": format!("0014{}", "55".repeat(20)) }
            }]
        });
        let mut prevs = HashMap::new();
        prevs.insert(
            ("09".repeat(32), 0),
            PrevoutRef {
                script_type: "Witness v2".to_string(),
                address: None,
                script_hex: Some(encode_hex(&spk_v2)),
                value_sats: Some(1_001_000),
            },
        );
        let anat = build_tx_anatomy(&tx, &prevs, None, None, false);
        assert_eq!(anat.inputs[0].badge, "Witness v2 · Anyone-Can-Spend");
        assert_eq!(anat.inputs[0].pq_status, "danger");
        assert!(anat.inputs[0].sighash_label.contains("No signature check"));
    }

    #[test]
    fn summarize_script_ops_counts_full_script_beyond_128_op_preview() {
        // 150 x <20B> pushes followed by 11 OP_HASH160 and 20 OP_CHECKSIGVERIFY:
        // preview asm stops at 128 ops, so summary must still see all 11 hashes & 20 sigs!
        let mut s = Vec::new();
        for i in 0u8..150 {
            s.push(0x14);
            s.extend_from_slice(&[i; 20]);
        }
        s.extend(std::iter::repeat_n(0xa9, 11)); // OP_HASH160
        s.extend(std::iter::repeat_n(0xad, 20)); // OP_CHECKSIGVERIFY
        let sum = summarize_script_ops(&s, false).expect("non-empty summary");
        assert_eq!(sum.hash_ops, 11);
        assert_eq!(sum.sig_ops, 20);
        assert_eq!(sum.branches, 0);
        assert!(!sum.cltv && !sum.csv);
        assert_eq!(sum.special_ops, 0);
    }

    #[test]
    fn nonstandard_script_ending_in_checkmultisig_is_not_bare_multisig() {
        // Real PQB v1 bare PQ scripts contain hash/CLTV branches and end with OP_CHECKMULTISIG.
        // classify_spk_bytes must require the exact M-of-N Bare Multisig structure, not just trailing 0xae.
        let mut fake_pq = vec![0x63, 0xa8, 0x88, 0x67, 0xb1, 0x75, 0x68, 0xae];
        assert_eq!(classify_spk_bytes(&fake_pq), "Non-Standard");
        // Whereas an actual 1-of-2 bare multisig still matches:
        fake_pq.clear();
        fake_pq.push(0x51); // OP_1
        fake_pq.push(33);
        fake_pq.extend_from_slice(&[0x02; 33]);
        fake_pq.push(33);
        fake_pq.extend_from_slice(&[0x03; 33]);
        fake_pq.push(0x52); // OP_2
        fake_pq.push(0xae); // OP_CHECKMULTISIG
        assert_eq!(classify_spk_bytes(&fake_pq), "Bare Multisig");
    }
}
