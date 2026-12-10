//! Pure, reusable Bitcoin Script and Taproot witness parsers.
//!
//! Shared between The Lookout (`notable.rs` / `notable_ingest.rs`) and the
//! Observatory block-level ingestion pipeline (`rpc.rs` / `classifier.rs`) so
//! charts and notable-transaction detection never disagree on:
//!
//! - BIP-341 Taproot script-path Ordinals inscription envelopes
//! - `OP_RETURN` pushdata extraction (including non-minimal `OP_PUSHDATA*`)
//! - Structural script fingerprinting (normalized opcode-skeleton SHA-256)
//!
//! Zero I/O, zero RPC, zero database dependencies.

use sha2::{Digest, Sha256};

/// Parsed Ordinals inscription envelope inside a Taproot script-path witness item.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InscriptionEnvelope {
    /// Exact sum of pushed body data bytes (after the `OP_0` body separator
    /// until `OP_ENDIF`). Excludes the 34-byte Taproot reveal prefix, envelope
    /// header (`OP_FALSE OP_IF "ord"`), metadata tags, pushdata opcodes, and
    /// `OP_ENDIF`.
    pub payload_bytes: usize,
    /// Exact byte span of this single envelope inside the tapscript, from
    /// `OP_FALSE` (`0x00`) through `OP_ENDIF` (`0x68`) inclusive. Excludes the
    /// 34-byte Taproot reveal prefix and any sibling envelopes.
    pub envelope_bytes: usize,
    /// Full length of the enclosing tapscript witness item (`tapscript.len()`).
    ///
    /// NOTE: This is the whole witness item length, NOT a per-envelope metric.
    /// Callers summing block-level witness item bytes MUST count `item_bytes`
    /// once per witness item, not once per envelope when an item holds
    /// multiple envelopes.
    pub item_bytes: usize,
    /// UTF-8 content-type (MIME) extracted from tag `0x01`, trimmed and capped
    /// at 64 characters.
    pub content_type: Option<String>,
    /// True if the concatenated body payload is a JSON object `{...}`
    /// containing `"p":"brc-20"` (ignoring ASCII whitespace so pretty-printed
    /// or reordered keys match cleanly).
    pub is_brc20: bool,
}

const OP_0: u8 = 0x00;
const OP_PUSHDATA1: u8 = 0x4c;
const OP_PUSHDATA2: u8 = 0x4d;
const OP_PUSHDATA4: u8 = 0x4e;
const OP_1: u8 = 0x51;
const OP_16: u8 = 0x60;
const OP_IF: u8 = 0x63;
const OP_NOTIF: u8 = 0x64;
const OP_ENDIF: u8 = 0x68;
const OP_RETURN: u8 = 0x6a;

/// Maximum MIME string length stored from an inscription's tag `0x01`.
const MAX_MIME_CHARS: usize = 64;

/// Max body bytes buffered in memory for BRC-20 JSON sniffing.
/// Real BRC-20 JSON payloads are ~40-300 bytes; 4 KB avoids allocating buffers
/// for 300 KB image/video inscriptions.
const MAX_BRC20_SNIFF_BYTES: usize = 4096;

/// Decode a lowercase/uppercase hex string into raw bytes.
/// Returns `None` if length is odd or any character is not valid hex.
pub fn decode_hex(hex: &str) -> Option<Vec<u8>> {
    let bytes = hex.as_bytes();
    if !bytes.len().is_multiple_of(2) {
        return None;
    }
    let mut out = Vec::with_capacity(bytes.len() / 2);
    let mut i = 0;
    while i < bytes.len() {
        let hi = hex_nibble(bytes[i])?;
        let lo = hex_nibble(bytes[i + 1])?;
        out.push((hi << 4) | lo);
        i += 2;
    }
    Some(out)
}

#[inline]
fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// Validate a BIP-341 Taproot control block.
///
/// A valid control block is `33 + 32*m` bytes (`m` in `0..=128`) whose first
/// byte has leaf version `0xc0` (Tapscript, ignoring the parity bit `0x01`).
#[inline]
pub fn is_valid_taproot_control_block(cb: &[u8]) -> bool {
    cb.len() >= 33
        && (cb.len() - 33).is_multiple_of(32)
        && (cb.len() - 33) / 32 <= 128
        && (cb[0] & 0xfe) == 0xc0
}

/// Extract the BIP-341 Taproot script-path tapscript leaf from a single
/// input's witness stack.
///
/// Strips an optional trailing annex (`first_byte == 0x50` when stack has
/// `>= 2` items), validates the control block (last remaining item), and
/// returns the tapscript leaf (second-to-last remaining item).
pub fn extract_tapscript<'a>(witness: &'a [&'a [u8]]) -> Option<&'a [u8]> {
    if witness.len() < 2 {
        return None;
    }
    let stack = if witness.last().is_some_and(|w| w.first() == Some(&0x50)) {
        &witness[..witness.len() - 1]
    } else {
        witness
    };
    if stack.len() < 2 {
        return None;
    }
    let control_block = stack[stack.len() - 1];
    if !is_valid_taproot_control_block(control_block) {
        return None;
    }
    Some(stack[stack.len() - 2])
}

/// Step one Bitcoin Script instruction starting at `pos`.
///
/// Returns `Some((opcode, push_slice_if_any, next_pos))` on a valid opcode or
/// pushdata instruction, or `None` if a pushdata length extends past `script`.
#[inline]
fn next_script_op(
    script: &[u8],
    pos: usize,
) -> Option<(u8, Option<&[u8]>, usize)> {
    let op = *script.get(pos)?;
    let p = pos + 1;
    match op {
        OP_0 => Some((op, Some(&[]), p)),
        0x01..=0x4b => {
            let n = op as usize;
            let end = p.checked_add(n)?;
            if end > script.len() {
                return None;
            }
            Some((op, Some(&script[p..end]), end))
        }
        OP_PUSHDATA1 => {
            let n = *script.get(p)? as usize;
            let data_start = p + 1;
            let end = data_start.checked_add(n)?;
            if end > script.len() {
                return None;
            }
            Some((op, Some(&script[data_start..end]), end))
        }
        OP_PUSHDATA2 => {
            if p + 2 > script.len() {
                return None;
            }
            let n = u16::from_le_bytes([script[p], script[p + 1]]) as usize;
            let data_start = p + 2;
            let end = data_start.checked_add(n)?;
            if end > script.len() {
                return None;
            }
            Some((op, Some(&script[data_start..end]), end))
        }
        OP_PUSHDATA4 => {
            if p + 4 > script.len() {
                return None;
            }
            let n = u32::from_le_bytes([
                script[p],
                script[p + 1],
                script[p + 2],
                script[p + 3],
            ]) as usize;
            let data_start = p + 4;
            let end = data_start.checked_add(n)?;
            if end > script.len() {
                return None;
            }
            Some((op, Some(&script[data_start..end]), end))
        }
        _ => Some((op, None, p)),
    }
}

/// Walk a BIP-341 tapscript leaf opcode-by-opcode and return every valid
/// Ordinals inscription envelope (`OP_FALSE OP_IF "ord" ... OP_ENDIF`) found.
///
/// Because opcodes and pushdata boundaries are respected, arbitrary payload
/// bytes containing `00 63 03 6f 72 64` never produce false positives, and
/// batch tapscripts containing multiple envelopes return one entry per
/// envelope.
pub fn parse_inscriptions_in_tapscript(
    tapscript: &[u8],
) -> Vec<InscriptionEnvelope> {
    let mut envelopes = Vec::new();
    let item_bytes = tapscript.len();
    let mut pos = 0usize;

    while pos < tapscript.len() {
        let Some((op, _, next_pos)) = next_script_op(tapscript, pos) else {
            break;
        };

        // Look for OP_FALSE (0x00) followed by OP_IF (0x63) followed by push "ord".
        if op == OP_0 {
            if let Some((op2, _, p2)) = next_script_op(tapscript, next_pos) {
                if op2 == OP_IF {
                    if let Some((_, Some(marker), p3)) =
                        next_script_op(tapscript, p2)
                    {
                        if marker == b"ord" {
                            if let Some((env, after_endif)) =
                                parse_single_envelope(
                                    tapscript, pos, p3, item_bytes,
                                )
                            {
                                envelopes.push(env);
                                pos = after_endif;
                                continue;
                            }
                        }
                    }
                }
            }
        }

        pos = next_pos;
    }

    envelopes
}

/// Parse the interior of a single Ordinals envelope starting immediately after
/// `OP_FALSE OP_IF "ord"`.
fn parse_single_envelope(
    script: &[u8],
    env_start: usize,
    mut pos: usize,
    item_bytes: usize,
) -> Option<(InscriptionEnvelope, usize)> {
    let mut in_body = false;
    let mut pending_tag: Option<u8> = None;
    let mut content_type: Option<String> = None;
    let mut payload_bytes: usize = 0;
    let mut body_sniff: Vec<u8> = Vec::new();
    let mut sniff_overflow = false;
    let mut if_depth: u32 = 1;

    while pos < script.len() {
        let (op, push, next_pos) = next_script_op(script, pos)?;
        pos = next_pos;

        if op == OP_IF || op == OP_NOTIF {
            if_depth += 1;
            continue;
        }
        if op == OP_ENDIF {
            if_depth -= 1;
            if if_depth == 0 {
                let is_brc20 = !sniff_overflow && looks_like_brc20(&body_sniff);
                return Some((
                    InscriptionEnvelope {
                        payload_bytes,
                        envelope_bytes: pos - env_start,
                        item_bytes,
                        content_type,
                        is_brc20,
                    },
                    pos,
                ));
            }
            continue;
        }
        if if_depth > 1 {
            continue;
        }

        if !in_body {
            if let Some(tag) = pending_tag.take() {
                if let Some(val) = push {
                    if tag == 0x01 && content_type.is_none() {
                        if let Ok(s) = std::str::from_utf8(val) {
                            let trimmed = s.trim();
                            if !trimmed.is_empty() {
                                let capped: String = trimmed
                                    .chars()
                                    .take(MAX_MIME_CHARS)
                                    .collect();
                                content_type = Some(capped);
                            }
                        }
                    }
                }
                continue;
            }

            if op == OP_0 {
                in_body = true;
                continue;
            }

            // Ordinals metadata tag: either OP_1..=OP_16 (0x51..=0x60) or a
            // 1-byte pushdata (e.g. 0x01 0x01 for content-type).
            if (OP_1..=OP_16).contains(&op) {
                pending_tag = Some(op - OP_1 + 1);
            } else if let Some(tag_bytes) = push {
                if tag_bytes.len() == 1 {
                    pending_tag = Some(tag_bytes[0]);
                } else {
                    // Multi-byte tag: still expects a following value push.
                    pending_tag = Some(0xff);
                }
            }
        } else if let Some(chunk) = push {
            payload_bytes += chunk.len();
            if !sniff_overflow {
                if body_sniff.len() + chunk.len() <= MAX_BRC20_SNIFF_BYTES {
                    body_sniff.extend_from_slice(chunk);
                } else {
                    sniff_overflow = true;
                    body_sniff.clear();
                }
            }
        }
    }

    // Unterminated envelope (no matching OP_ENDIF).
    None
}

/// Detect a BRC-20 JSON payload (`{...}` containing `"p":"brc-20"`) while
/// skipping ASCII whitespace so pretty-printed or reordered JSON is matched
/// with zero serde allocation overhead.
fn looks_like_brc20(body: &[u8]) -> bool {
    if body.len() < 14 {
        return false;
    }
    // Strip ASCII whitespace into a compact stack/small buffer.
    let mut compact = Vec::with_capacity(body.len());
    for &b in body {
        if !b.is_ascii_whitespace() {
            compact.push(b);
        }
    }
    if compact.first() != Some(&b'{') || compact.last() != Some(&b'}') {
        return false;
    }
    const NEEDLE: &[u8] = b"\"p\":\"brc-20\"";
    compact.windows(NEEDLE.len()).any(|w| w == NEEDLE)
}

/// Convenience wrapper: validate BIP-341 Taproot witness stack and parse all
/// Ordinals inscription envelopes inside its tapscript leaf.
pub fn parse_inscriptions_from_witness(
    witness: &[&[u8]],
) -> Vec<InscriptionEnvelope> {
    match extract_tapscript(witness) {
        Some(tapscript) => parse_inscriptions_in_tapscript(tapscript),
        None => Vec::new(),
    }
}

/// Convenience wrapper for JSON RPC (`getblock` verbosity 2/3) where
/// `txinwitness` arrives as hex strings.
///
/// Only hex-decodes the control block and tapscript leaf (skipping signatures
/// and stack arguments), avoiding wasted allocations on non-Taproot inputs.
pub fn parse_inscriptions_from_witness_hex(
    witness_hex: &[&str],
) -> Vec<InscriptionEnvelope> {
    if witness_hex.len() < 2 {
        return Vec::new();
    }
    // Strip optional trailing annex (hex starts with "50").
    let stack = if witness_hex
        .last()
        .is_some_and(|h| h.len() >= 2 && &h.as_bytes()[..2] == b"50")
    {
        &witness_hex[..witness_hex.len() - 1]
    } else {
        witness_hex
    };
    if stack.len() < 2 {
        return Vec::new();
    }
    let Some(cb) = decode_hex(stack[stack.len() - 1]) else {
        return Vec::new();
    };
    if !is_valid_taproot_control_block(&cb) {
        return Vec::new();
    }
    let Some(tapscript) = decode_hex(stack[stack.len() - 2]) else {
        return Vec::new();
    };
    parse_inscriptions_in_tapscript(&tapscript)
}

/// Extract pushed byte slices from an `OP_RETURN` (`0x6a`) scriptPubKey.
///
/// - Verifies `script_pubkey.first() == Some(&0x6a)`.
/// - Parses `OP_0` (empty push), `0x01..=0x4b`, and `OP_PUSHDATA1`/`2`/`4`
///   (`0x4c`/`0x4d`/`0x4e`), **accepting non-minimal encodings** (early Omni
///   and Counterparty transactions frequently used `OP_PUSHDATA1` on `< 76`
///   byte payloads).
/// - Returns `None` if `script_pubkey` does not start with `OP_RETURN`, if any
///   push is truncated, or if a non-push opcode is encountered (such as
///   `OP_13` `0x5d` in Runestones).
pub fn extract_op_return_pushes(script_pubkey: &[u8]) -> Option<Vec<Vec<u8>>> {
    if script_pubkey.first() != Some(&OP_RETURN) {
        return None;
    }
    let mut pushes = Vec::new();
    let mut pos = 1usize;

    while pos < script_pubkey.len() {
        let (op, push_opt, next_pos) = next_script_op(script_pubkey, pos)?;
        match op {
            OP_0 | 0x01..=0x4b | OP_PUSHDATA1 | OP_PUSHDATA2 | OP_PUSHDATA4 => {
                pushes.push(push_opt?.to_vec());
            }
            _ => return None,
        }
        pos = next_pos;
    }

    Some(pushes)
}

// ---------------------------------------------------------------------------
// Lookout v3 script & witness detectors (Quantum-Safe, Non-Standard, P2PK)
// ---------------------------------------------------------------------------

const OP_1NEGATE: u8 = 0x4f;
const OP_RESERVED: u8 = 0x50;
const OP_SIZE: u8 = 0x82;
const OP_EQUAL: u8 = 0x87;
const OP_EQUALVERIFY: u8 = 0x88;
const OP_SHA256: u8 = 0xa8;
const OP_HASH160: u8 = 0xa9;
const OP_HASH256: u8 = 0xaa;
const OP_CODESEPARATOR: u8 = 0xab;
const OP_CHECKSIG: u8 = 0xac;
const OP_PICK: u8 = 0x79;
const OP_ROLL: u8 = 0x7a;
const OP_RIPEMD160: u8 = 0xa6;
const OP_SHA1: u8 = 0xa7;
const OP_CHECKSIGVERIFY: u8 = 0xad;
const OP_CHECKMULTISIG: u8 = 0xae;
const OP_CHECKSIGADD: u8 = 0xba;

/// Detected script-level post-quantum construction family.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PqScriptFamily {
    /// Short-signature grinding P2WSH lock (e.g. mononaut's tx `aa73b481...`
    /// in block 978,456): table of 20B/32B hash commitments + `OP_CODESEPARATOR`
    /// + `OP_SIZE` + repeated `OP_CHECKSIG[VERIFY]` + hash equality checks.
    GrindPqP2wsh,
    /// Post-Quantum Bitcoin v1 (`PQB v1`, e.g. `d7984f9a...` in block 978,800):
    /// large bare or witness hash-table lock using `OP_ROLL`/`OP_PICK` indexing
    /// over dozens of 20B/32B hash commitments with `OP_HASH160`/`OP_RIPEMD160`/
    /// `OP_SHA256`/`OP_SHA1` + `OP_EQUAL[VERIFY]`.
    PqbV1,
    /// Hash-based signature scheme in non-Taproot Bitcoin Script (QSB,
    /// Winternitz OTS, Lamport): large script with dense hash opcodes paired
    /// with `OP_SIZE` preimage checks or `OP_IF`/`OP_NOTIF` hash-ladder
    /// branches.
    HashSigPq,
    /// Tapscript (`P2TR` script-path leaf) hash-ladder / Winternitz / BitVM2
    /// or ZK verifier script. Uses hash-based OTS commitments for state
    /// passing rather than quantum-safe custody (the parent `P2TR` output
    /// exposes a secp256k1 key-path and BitVM2 relies on pre-signed Schnorr).
    TapscriptHashLadder,
}

impl PqScriptFamily {
    pub const fn slug(self) -> &'static str {
        match self {
            Self::GrindPqP2wsh => "grind_pq_p2wsh",
            Self::PqbV1 => "pqb_v1",
            Self::HashSigPq => "hash_sig_pq",
            Self::TapscriptHashLadder => "tapscript_hash_ladder",
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::GrindPqP2wsh => "Grind-PQ P2WSH",
            Self::PqbV1 => "PQB v1",
            Self::HashSigPq => "Hash-Sig / Winternitz",
            Self::TapscriptHashLadder => "BitVM / Tapscript",
        }
    }

    /// True for genuine non-Taproot post-quantum custody constructions
    /// (P2WSH or bare legacy script — no exposed secp256k1 key-path).
    pub const fn is_quantum_safe(self) -> bool {
        !matches!(self, Self::TapscriptHashLadder)
    }

    /// True for Tapscript (`P2TR`) hash-ladder / BitVM2 / ZK verifier leaves.
    pub const fn is_tapscript_vm(self) -> bool {
        matches!(self, Self::TapscriptHashLadder)
    }
}

/// Summary of a detected script-level post-quantum or Tapscript hash-ladder
/// construction.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PqScriptMatch {
    pub family: PqScriptFamily,
    pub script_bytes: usize,
    pub opcodes: u32,
    pub commitments: u32,
    pub checksig_ops: u32,
    pub hash_ops: u32,
}

/// Merge a candidate script match into `slot`. Genuine non-Taproot PQ custody
/// matches always take precedence over Tapscript hash-ladder matches; within
/// the same bucket, keep the larger script.
pub fn update_pq_match(
    slot: &mut Option<PqScriptMatch>,
    candidate: PqScriptMatch,
) {
    let replace = match slot {
        None => true,
        Some(existing) => match (
            candidate.family.is_quantum_safe(),
            existing.family.is_quantum_safe(),
        ) {
            (true, false) => true,
            (false, true) => false,
            _ => candidate.script_bytes > existing.script_bytes,
        },
    };
    if replace {
        *slot = Some(candidate);
    }
}

/// Single-pass opcode walk classifying script-level post-quantum constructions
/// (Grind-PQ P2WSH and PQB / QSB / Winternitz / Lamport hash-based schemes)
/// and Tapscript (`P2TR`) BitVM2 / Winternitz hash-ladder verifiers.
///
/// Pass `is_tapscript = true` when inspecting a Taproot (`0xc0`) leaf script:
/// Tapscript spends live behind a `P2TR` key-path and are classified as
/// [`PqScriptFamily::TapscriptHashLadder`] rather than quantum-safe custody.
///
/// Explicitly skips unexecuted Ordinals inscription envelopes (`OP_FALSE OP_IF
/// "ord" ... OP_ENDIF`) so arbitrary data pushes never trigger false positives.
pub fn classify_pq_script(
    script: &[u8],
    is_tapscript: bool,
) -> Option<PqScriptMatch> {
    if script.len() < 300 {
        return None;
    }

    let mut pos = 0usize;
    let mut opcodes = 0u32;
    let mut commitments = 0u32;
    let mut has_codeseparator = false;
    let mut size_ops = 0u32;
    let mut checksig_ops = 0u32;
    let mut hash_ops = 0u32;
    let mut has_hash_equalverify = false;
    let mut if_ops = 0u32;
    let mut roll_pick_ops = 0u32;
    // Allow either `OP_HASH* OP_EQUAL[VERIFY]` (table-indexed layout) or
    // `OP_HASH* <20B|32B digest> OP_EQUAL[VERIFY]` (inline commitment layout).
    let mut hash_eq_window: u8 = 0;

    while pos < script.len() {
        let Some((op, push, next_pos)) = next_script_op(script, pos) else {
            break;
        };

        // Skip unexecuted Ordinals inscription envelopes (`OP_FALSE OP_IF "ord" ... OP_ENDIF`).
        if op == OP_0 {
            if let Some((op2, _, p2)) = next_script_op(script, next_pos) {
                if op2 == OP_IF {
                    if let Some((_, Some(marker), p3)) =
                        next_script_op(script, p2)
                    {
                        if marker == b"ord" {
                            if let Some((_, after_endif)) =
                                parse_single_envelope(
                                    script,
                                    pos,
                                    p3,
                                    script.len(),
                                )
                            {
                                pos = after_endif;
                                hash_eq_window = 0;
                                continue;
                            }
                        }
                    }
                }
            }
        }

        opcodes += 1;
        if let Some(data) = push {
            if data.len() == 20 || data.len() == 32 {
                commitments += 1;
                hash_eq_window = if hash_eq_window == 2 { 1 } else { 0 };
            } else {
                hash_eq_window = 0;
            }
        } else {
            match op {
                OP_CODESEPARATOR => {
                    has_codeseparator = true;
                    hash_eq_window = 0;
                }
                OP_SIZE => {
                    size_ops += 1;
                    hash_eq_window = 0;
                }
                OP_CHECKSIG | OP_CHECKSIGVERIFY | OP_CHECKSIGADD => {
                    checksig_ops += 1;
                    hash_eq_window = 0;
                }
                OP_RIPEMD160 | OP_SHA1 | OP_HASH160 | OP_SHA256
                | OP_HASH256 => {
                    hash_ops += 1;
                    hash_eq_window = 2;
                }
                OP_PICK | OP_ROLL => {
                    roll_pick_ops += 1;
                    hash_eq_window = 0;
                }
                OP_EQUAL | OP_EQUALVERIFY => {
                    if hash_eq_window > 0 {
                        has_hash_equalverify = true;
                    }
                    hash_eq_window = 0;
                }
                OP_IF | OP_NOTIF => {
                    if_ops += 1;
                    hash_eq_window = 0;
                }
                _ => {
                    hash_eq_window = 0;
                }
            }
        }

        pos = next_pos;
    }

    // 1. Grind-PQ P2WSH (mononaut's aa73b481... construction and generalizations)
    if commitments >= 10
        && has_codeseparator
        && size_ops >= 1
        && checksig_ops >= 4
        && has_hash_equalverify
    {
        return Some(PqScriptMatch {
            family: if is_tapscript {
                PqScriptFamily::TapscriptHashLadder
            } else {
                PqScriptFamily::GrindPqP2wsh
            },
            script_bytes: script.len(),
            opcodes,
            commitments,
            checksig_ops,
            hash_ops,
        });
    }

    // 2. PQB v1 / table-indexed hash-commitment PQ locks (e.g. `d7984f9a...`
    // in block 978,800: 4.7 KB bare scriptPubKey with 150+ 20B commitments,
    // OP_ROLL/OP_PICK table lookups, and OP_HASH160/OP_RIPEMD160/OP_SHA1/OP_SHA256).
    if script.len() >= 500
        && commitments >= 24
        && hash_ops >= 12
        && roll_pick_ops >= 16
        && has_hash_equalverify
    {
        return Some(PqScriptMatch {
            family: if is_tapscript {
                PqScriptFamily::TapscriptHashLadder
            } else {
                PqScriptFamily::PqbV1
            },
            script_bytes: script.len(),
            opcodes,
            commitments,
            checksig_ops,
            hash_ops,
        });
    }

    // 3. Hash-based PQ signatures (QSB, Winternitz OTS, Lamport) and
    // Tapscript BitVM2 / Winternitz ZK verifier leaves.
    // Guard against ordinary large `pkh()` Miniscript trees (`OP_IF ... OP_HASH160 <20> OP_EQUALVERIFY OP_CHECKSIG ...`)
    // where `hash_ops` tracks `checksig_ops` 1:1.
    if script.len() >= 500
        && hash_ops >= 16
        && (size_ops >= 8 || if_ops >= 8)
        && (checksig_ops <= 2 || hash_ops >= checksig_ops.saturating_mul(4))
    {
        return Some(PqScriptMatch {
            family: if is_tapscript {
                PqScriptFamily::TapscriptHashLadder
            } else {
                PqScriptFamily::HashSigPq
            },
            script_bytes: script.len(),
            opcodes,
            commitments,
            checksig_ops,
            hash_ops,
        });
    }

    None
}

/// Structural script fingerprinting version. Bump only if canonical
/// normalization changes so old template hashes never collide silently.
pub const SCRIPT_FINGERPRINT_VERSION: u32 = 1;

/// Hard cap on distinct fingerprinted script templates collected per transaction.
/// Real transactions carry 0 or 1; capping at 8 bounds memory and SQLite writes
/// even on adversarial multi-input transactions.
pub const MAX_FINGERPRINTS_PER_TX: usize = 8;

/// Maximum length (in bytes) of the folded opcode skeleton preview stored on
/// `script_templates.skeleton_summary`.
pub const MAX_SKELETON_SUMMARY_CHARS: usize = 512;

/// Execution context of a fingerprinted Bitcoin script.
///
/// Domain-separated in the template hash so identical bytecode executed under
/// P2WSH (ECDSA, quantum-safe custody) vs Tapscript (`0xc0`, Schnorr, exposed
/// P2TR key-path) vs bare `scriptPubKey` never collides.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ScriptContext {
    P2wsh,
    Tapscript,
    Bare,
    P2sh,
}

impl ScriptContext {
    pub const fn domain_byte(self) -> u8 {
        match self {
            Self::P2wsh => 0x01,
            Self::Tapscript => 0x02,
            Self::Bare => 0x03,
            Self::P2sh => 0x04,
        }
    }

    pub const fn slug(self) -> &'static str {
        match self {
            Self::P2wsh => "p2wsh",
            Self::Tapscript => "tapscript",
            Self::Bare => "bare",
            Self::P2sh => "p2sh",
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::P2wsh => "P2WSH",
            Self::Tapscript => "Tapscript",
            Self::Bare => "Bare",
            Self::P2sh => "P2SH",
        }
    }

    pub fn from_slug(s: &str) -> Self {
        match s {
            "tapscript" => Self::Tapscript,
            "bare" => Self::Bare,
            "p2sh" => Self::P2sh,
            _ => Self::P2wsh,
        }
    }
}

/// Complete structural fingerprint of a matched PQ / Tapscript-VM script.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScriptFingerprint {
    /// 32-char lowercase hex (128-bit prefix of domain-separated SHA-256).
    pub template_hash: String,
    pub context: ScriptContext,
    pub pq_match: PqScriptMatch,
    /// Compact run-length-folded human-readable opcode skeleton preview
    /// (capped at [`MAX_SKELETON_SUMMARY_CHARS`] bytes).
    pub skeleton_summary: String,
}

/// Deduplicated push into a per-transaction fingerprint vector, capped at
/// [`MAX_FINGERPRINTS_PER_TX`]. If the same `template_hash` already appears on
/// an earlier input of the same transaction, keeps the larger `script_bytes`.
pub fn push_unique_fingerprint(
    slot: &mut Vec<ScriptFingerprint>,
    fp: ScriptFingerprint,
) {
    if let Some(existing) = slot
        .iter_mut()
        .find(|e| e.template_hash == fp.template_hash)
    {
        if fp.pq_match.script_bytes > existing.pq_match.script_bytes {
            *existing = fp;
        }
        return;
    }
    if slot.len() < MAX_FINGERPRINTS_PER_TX {
        slot.push(fp);
    }
}

/// Compute `(template_hash, skeleton_summary)` for any raw Bitcoin Script in a
/// single pass using [`next_script_op`].
///
/// Canonicalization (`v1`):
/// - Domain prefix: `b"wehodlbtc:script-tpl:v1\0"` + `context.domain_byte()`.
/// - Unexecuted Ordinals envelopes (`OP_FALSE OP_IF "ord" ... OP_ENDIF`) collapse
///   to a single sentinel (`0xF0`) so varying inscription payloads never split a
///   script template.
/// - All opcodes (`OP_0`, `OP_1NEGATE`, `OP_1..=OP_16`, and `>= 0x61`) are hashed
///   verbatim (`0x01 <op>`).
/// - Data pushes (`0x01..=0x4b`, `OP_PUSHDATA1/2/4`) normalize encoding:
///   - `1`-byte pushes (e.g. `OP_SIZE <58>` security targets or `OP_PICK <24>`
///     indices) keep their literal byte (`0x03 <val>`) so parameter changes
///     produce a distinct template.
///   - `>= 2`-byte pushes (keys, hashes, timelocks) keep only byte length
///     (`0x02 <len: u32 LE>`) so per-spend commitments collapse cleanly.
/// - Malformed/truncated trailing push emits `0xFF <remaining_len: u32 LE>`.
pub fn fingerprint_script_bytes(
    script: &[u8],
    context: ScriptContext,
) -> (String, String) {
    const DOMAIN_PREFIX: &[u8] = b"wehodlbtc:script-tpl:v1\0";
    const TAG_OPCODE: u8 = 0x01;
    const TAG_PUSH_LEN: u8 = 0x02;
    const TAG_PUSH_1B: u8 = 0x03;
    const TAG_ORD_ENVELOPE: u8 = 0xF0;
    const TAG_TRUNCATED: u8 = 0xFF;

    let is_tapscript = context == ScriptContext::Tapscript;
    let mut hasher = Sha256::new();
    hasher.update(DOMAIN_PREFIX);
    hasher.update([context.domain_byte()]);

    let mut summary = SkeletonSummaryBuilder::new(MAX_SKELETON_SUMMARY_CHARS);
    let mut pos = 0usize;

    while pos < script.len() {
        let Some((op, push, next_pos)) = next_script_op(script, pos) else {
            let rem = (script.len() - pos) as u32;
            hasher.update([TAG_TRUNCATED]);
            hasher.update(rem.to_le_bytes());
            summary.push_token("<TRUNC>");
            break;
        };

        // Collapse unexecuted Ordinals envelopes (`OP_FALSE OP_IF "ord" ... OP_ENDIF`).
        if op == OP_0 {
            if let Some((op2, _, p2)) = next_script_op(script, next_pos) {
                if op2 == OP_IF {
                    if let Some((_, Some(marker), p3)) =
                        next_script_op(script, p2)
                    {
                        if marker == b"ord" {
                            if let Some((_, after_endif)) =
                                parse_single_envelope(
                                    script,
                                    pos,
                                    p3,
                                    script.len(),
                                )
                            {
                                hasher.update([TAG_ORD_ENVELOPE]);
                                summary.push_token("<ORD>");
                                pos = after_endif;
                                continue;
                            }
                        }
                    }
                }
            }
        }

        if op == OP_0 {
            hasher.update([TAG_OPCODE, OP_0]);
            summary.push_token("0");
        } else if let Some(data) = push {
            if data.len() == 1 {
                hasher.update([TAG_PUSH_1B, data[0]]);
                let mut buf = [0u8; 8];
                let tok = fmt_1b_push_token(data[0], &mut buf);
                summary.push_token(tok);
            } else {
                let len_u32 = data.len() as u32;
                hasher.update([TAG_PUSH_LEN]);
                hasher.update(len_u32.to_le_bytes());
                let mut buf = [0u8; 16];
                let tok = fmt_len_push_token(data.len(), &mut buf);
                summary.push_token(tok);
            }
        } else {
            hasher.update([TAG_OPCODE, op]);
            let mut buf = [0u8; 8];
            let tok = short_opcode_token(op, is_tapscript, &mut buf);
            summary.push_token(tok);
        }

        pos = next_pos;
    }

    let digest = hasher.finalize();
    // 128-bit prefix (16 bytes -> 32 lowercase hex chars): collision-safe and compact.
    let mut hash_hex = String::with_capacity(32);
    const HEX: &[u8; 16] = b"0123456789abcdef";
    for &b in &digest[..16] {
        hash_hex.push(HEX[(b >> 4) as usize] as char);
        hash_hex.push(HEX[(b & 0x0f) as usize] as char);
    }

    (hash_hex, summary.finish())
}

/// Classify a script with [`classify_pq_script`] and, when matched, compute its
/// canonical [`ScriptFingerprint`] in the same execution context.
///
/// Costs zero hashing work on scripts that do not match [`classify_pq_script`].
pub fn classify_and_fingerprint_pq_script(
    script: &[u8],
    context: ScriptContext,
) -> Option<ScriptFingerprint> {
    let pq_match =
        classify_pq_script(script, context == ScriptContext::Tapscript)?;
    let (template_hash, skeleton_summary) =
        fingerprint_script_bytes(script, context);
    Some(ScriptFingerprint {
        template_hash,
        context,
        pq_match,
        skeleton_summary,
    })
}

/// Compact run-length and multi-token motif folding builder for
/// `script_templates.skeleton_summary`.
struct SkeletonSummaryBuilder {
    cap: usize,
    pass1_truncated: bool,
    pieces: Vec<String>,
    cur_tok: String,
    cur_run: u32,
}

impl SkeletonSummaryBuilder {
    const MAX_PASS1_PIECES: usize = 2_048;
    const MAX_MOTIF_PERIOD: usize = 12;

    fn new(cap: usize) -> Self {
        Self {
            cap,
            pass1_truncated: false,
            pieces: Vec::with_capacity(64),
            cur_tok: String::new(),
            cur_run: 0,
        }
    }

    fn push_token(&mut self, tok: &str) {
        if self.pass1_truncated {
            return;
        }
        if self.cur_run > 0 && self.cur_tok == tok {
            self.cur_run = self.cur_run.saturating_add(1);
            return;
        }
        self.flush_run();
        if !self.pass1_truncated {
            self.cur_tok.clear();
            self.cur_tok.push_str(tok);
            self.cur_run = 1;
        }
    }

    fn flush_run(&mut self) {
        if self.cur_run == 0 || self.pass1_truncated {
            return;
        }
        if self.pieces.len() >= Self::MAX_PASS1_PIECES {
            self.pass1_truncated = true;
            self.cur_run = 0;
            return;
        }
        let piece = if self.cur_run > 1 {
            format!("{}\u{00d7}{}", self.cur_tok, self.cur_run)
        } else {
            self.cur_tok.clone()
        };
        self.pieces.push(piece);
        self.cur_run = 0;
    }

    fn finish(mut self) -> String {
        self.flush_run();
        let mut out = String::with_capacity(self.cap.min(512));
        let mut truncated = self.pass1_truncated;
        let mut i = 0usize;

        while i < self.pieces.len() {
            let mut best_period = 0usize;
            let mut best_reps = 0usize;
            let mut best_span = 0usize;

            for p in 2..=Self::MAX_MOTIF_PERIOD {
                if i + p * 2 > self.pieces.len() {
                    break;
                }
                let mut reps = 1usize;
                while i + (reps + 1) * p <= self.pieces.len()
                    && (0..p).all(|j| {
                        self.pieces[i + reps * p + j] == self.pieces[i + j]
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

            let emitted = if best_period > 0 {
                let inner = self.pieces[i..i + best_period].join(" ");
                i += best_span;
                format!("({inner})\u{00d7}{best_reps}")
            } else {
                let piece = self.pieces[i].clone();
                i += 1;
                piece
            };

            let sep = if out.is_empty() { 0 } else { 1 };
            // Reserve 4 bytes for " ..." if we need to truncate cleanly.
            if out.len() + sep + emitted.len() + 4 > self.cap {
                truncated = true;
                break;
            }
            if sep == 1 {
                out.push(' ');
            }
            out.push_str(&emitted);
        }

        if truncated {
            if !out.is_empty() {
                out.push(' ');
            }
            out.push_str("...");
        }
        out
    }
}

fn fmt_1b_push_token(b: u8, buf: &mut [u8; 8]) -> &str {
    use std::io::Write;
    let mut cur = std::io::Cursor::new(&mut buf[..]);
    let _ = write!(cur, "<0x{b:02x}>");
    let n = cur.position() as usize;
    std::str::from_utf8(&buf[..n]).unwrap_or("<1B>")
}

fn fmt_len_push_token(len: usize, buf: &mut [u8; 16]) -> &str {
    use std::io::Write;
    let mut cur = std::io::Cursor::new(&mut buf[..]);
    let _ = write!(cur, "<{len}B>");
    let n = cur.position() as usize;
    std::str::from_utf8(&buf[..n]).unwrap_or("<NB>")
}

fn short_opcode_token(op: u8, is_tapscript: bool, buf: &mut [u8; 8]) -> &str {
    match op {
        0x00 => "0",
        0x4f => "-1",
        0x50 => "RESERVED",
        0x51 => "1",
        0x52 => "2",
        0x53 => "3",
        0x54 => "4",
        0x55 => "5",
        0x56 => "6",
        0x57 => "7",
        0x58 => "8",
        0x59 => "9",
        0x5a => "10",
        0x5b => "11",
        0x5c => "12",
        0x5d => "13",
        0x5e => "14",
        0x5f => "15",
        0x60 => "16",
        0x61 => "NOP",
        0x63 => "IF",
        0x64 => "NOTIF",
        0x67 => "ELSE",
        0x68 => "ENDIF",
        0x69 => "VERIFY",
        0x6a => "RETURN",
        0x6b => "TOALT",
        0x6c => "FROMALT",
        0x6d => "2DROP",
        0x6e => "2DUP",
        0x6f => "3DUP",
        0x70 => "2OVER",
        0x71 => "2ROT",
        0x72 => "2SWAP",
        0x73 => "IFDUP",
        0x74 => "DEPTH",
        0x75 => "DROP",
        0x76 => "DUP",
        0x77 => "NIP",
        0x78 => "OVER",
        0x79 => "PICK",
        0x7a => "ROLL",
        0x7b => "ROT",
        0x7c => "SWAP",
        0x7d => "TUCK",
        0x82 => "SIZE",
        0x87 => "EQUAL",
        0x88 => "EQUALVERIFY",
        0x8b => "1ADD",
        0x8c => "1SUB",
        0x8f => "NEGATE",
        0x90 => "ABS",
        0x91 => "NOT",
        0x92 => "0NOTEQUAL",
        0x93 => "ADD",
        0x94 => "SUB",
        0x9a => "BOOLAND",
        0x9b => "BOOLOR",
        0x9c => "NUMEQUAL",
        0x9d => "NUMEQUALVERIFY",
        0x9e => "NUMNOTEQUAL",
        0x9f => "LESSTHAN",
        0xa0 => "GREATERTHAN",
        0xa1 => "LESSTHANOREQUAL",
        0xa2 => "GREATERTHANOREQUAL",
        0xa3 => "MIN",
        0xa4 => "MAX",
        0xa5 => "WITHIN",
        0xa6 => "RIPEMD160",
        0xa7 => "SHA1",
        0xa8 => "SHA256",
        0xa9 => "HASH160",
        0xaa => "HASH256",
        0xab => "CODESEP",
        0xac => "CHECKSIG",
        0xad => "CHECKSIGVERIFY",
        0xae => "CHECKMULTISIG",
        0xaf => "CHECKMULTISIGVERIFY",
        0xb1 => "CLTV",
        0xb2 => "CSV",
        0xba if is_tapscript => "CHECKSIGADD",
        _ => {
            use std::io::Write;
            let mut cur = std::io::Cursor::new(&mut buf[..]);
            let _ = write!(cur, "OP_{op:02x}");
            let n = cur.position() as usize;
            std::str::from_utf8(&buf[..n]).unwrap_or("OP")
        }
    }
}

/// True iff `script_sig` consists solely of a single DER-encoded ECDSA
/// signature push (`65..=73` bytes beginning with `0x30`), the exact signature
/// of a legacy P2PK input spend (used as a low-volume local filter for live
/// ZMQ `gettxout` dormant-coin lookups).
pub fn is_p2pk_scriptsig(script_sig: &[u8]) -> bool {
    let Some((_, Some(data), next_pos)) = next_script_op(script_sig, 0) else {
        return false;
    };
    next_pos == script_sig.len()
        && (65..=73).contains(&data.len())
        && data[0] == 0x30
}

/// True iff a Taproot input's witness stack carries a BIP-341 annex (at least
/// 2 stack items and the final item begins with `0x50`).
#[inline]
pub fn has_taproot_annex(witness: &[&[u8]]) -> bool {
    witness.len() >= 2
        && witness.last().is_some_and(|w| w.first() == Some(&0x50))
}

/// Extract `(leaf_version, tapscript)` from a Taproot script-path witness stack,
/// regardless of leaf version (returning `None` for key-path spends or invalid
/// control block lengths). Strips an optional trailing annex (`0x50`).
pub fn taproot_script_path_leaf<'a>(
    witness: &'a [&'a [u8]],
) -> Option<(u8, &'a [u8])> {
    if witness.len() < 2 {
        return None;
    }
    let stack = if has_taproot_annex(witness) {
        &witness[..witness.len() - 1]
    } else {
        witness
    };
    if stack.len() < 2 {
        return None;
    }
    let cb = stack[stack.len() - 1];
    if cb.len() < 33
        || !(cb.len() - 33).is_multiple_of(32)
        || (cb.len() - 33) / 32 > 128
    {
        return None;
    }
    Some((cb[0] & 0xfe, stack[stack.len() - 2]))
}

/// True iff a BIP-342 tapscript leaf contains any `OP_SUCCESSx` opcode.
pub fn tapscript_has_op_success(tapscript: &[u8]) -> bool {
    let mut pos = 0usize;
    while pos < tapscript.len() {
        let Some((op, push, next_pos)) = next_script_op(tapscript, pos) else {
            return false;
        };
        if push.is_none()
            && matches!(
                op,
                0x50 | 0x62
                    | 0x7e..=0x81
                    | 0x83..=0x86
                    | 0x89..=0x8a
                    | 0x8d..=0x8e
                    | 0x95..=0x99
                    | 0xbb..=0xfe
            )
        {
            return true;
        }
        pos = next_pos;
    }
    false
}

/// Exact Bitcoin Core `CScript::IsPushOnly()` check (every instruction is a
/// valid pushdata opcode `<= OP_16`, including `OP_RESERVED = 0x50`).
pub fn is_push_only_script(script: &[u8]) -> bool {
    let mut pos = 0usize;
    while pos < script.len() {
        let Some((op, _, next_pos)) = next_script_op(script, pos) else {
            return false;
        };
        if op > OP_16 {
            return false;
        }
        pos = next_pos;
    }
    true
}

/// True iff `key` passes Bitcoin Core `CPubKey::ValidSize` (33B compressed
/// with `0x02`/`0x03` prefix, or 65B uncompressed/hybrid with `0x04`/`0x06`/`0x07`).
#[inline]
fn is_valid_pubkey_bytes(key: &[u8]) -> bool {
    (key.len() == 33 && (key[0] == 0x02 || key[0] == 0x03))
        || (key.len() == 65
            && (key[0] == 0x04 || key[0] == 0x06 || key[0] == 0x07))
}

/// Decode a multisig small-integer `m` or `n` (`1..=20`) matching Bitcoin Core's
/// `Solver()` (`OP_1..=OP_16` or 1-byte push `[0x01, 17..=20]`).
#[inline]
fn decode_multisig_num(script: &[u8], pos: usize) -> Option<(u8, usize)> {
    let (op, push, next_pos) = next_script_op(script, pos)?;
    if (OP_1..=OP_16).contains(&op) {
        return Some((op - 0x50, next_pos));
    }
    if let Some(bytes) = push {
        if bytes.len() == 1 && (17..=20).contains(&bytes[0]) {
            return Some((bytes[0], next_pos));
        }
    }
    None
}

/// Return `Some(version)` when `spk` is a valid BIP-141/341 unknown witness
/// program (`TxoutType::WITNESS_UNKNOWN` in Bitcoin Core): `OP_2..=OP_16 <2..=40B>`,
/// or `OP_1 <2..=40B>` that is neither 32-byte P2TR nor 2-byte P2A (`0x4e73`).
///
/// Creating outputs of this form is standard in Core `IsStandard()` (since
/// v0.19 PR #15846 for forward-compatible softfork sends), while **spending**
/// one is rejected as non-standard by `AreInputsStandard()`.
pub fn unknown_witness_version(spk: &[u8]) -> Option<u8> {
    if spk.len() < 4 || spk.len() > 42 {
        return None;
    }
    let ver_op = spk[0];
    if !(OP_1..=OP_16).contains(&ver_op) {
        return None;
    }
    let prog_len = spk[1] as usize;
    if !(2..=40).contains(&prog_len) || prog_len != spk.len() - 2 {
        return None;
    }
    if ver_op == OP_1
        && (prog_len == 32
            || (prog_len == 2 && spk[2] == 0x4e && spk[3] == 0x73))
    {
        return None;
    }
    Some(ver_op - 0x50)
}

/// True iff an input is spending an unknown SegWit witness program (either
/// directly via `prev_spk` or wrapped inside a P2SH `redeemScript` at the end
/// of `script_sig`), matching Bitcoin Core `AreInputsStandard()`.
pub fn is_spending_unknown_witness(prev_spk: &[u8], script_sig: &[u8]) -> bool {
    if unknown_witness_version(prev_spk).is_some() {
        return true;
    }
    // Check P2SH-wrapped unknown witness program: last push in scriptSig is the redeemScript.
    let is_p2sh = prev_spk.len() == 23
        && prev_spk[0] == OP_HASH160
        && prev_spk[1] == 0x14
        && prev_spk[22] == OP_EQUAL;
    if is_p2sh && !script_sig.is_empty() {
        let mut pos = 0usize;
        let mut last_push: Option<&[u8]> = None;
        while pos < script_sig.len() {
            let Some((_, push, next_pos)) = next_script_op(script_sig, pos)
            else {
                return false;
            };
            last_push = push;
            pos = next_pos;
        }
        if let Some(redeem) = last_push {
            if unknown_witness_version(redeem).is_some() {
                return true;
            }
        }
    }
    false
}

/// Bitcoin Core `IsStandard()` output `scriptPubKey` classification.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutputStandardness {
    Standard,
    /// Bare multisig with `n > 3` public keys (`> 3`-of-`n`).
    BareMultisigOver3(u8),
    /// Any other non-standard output script (`TxoutType::NONSTANDARD`).
    NonStandardScript,
}

/// Classify a `scriptPubKey` against Bitcoin Core's default `IsStandard()`
/// output templates (`src/policy/policy.cpp`). Pure dust and `>83 B`
/// `OP_RETURN` policies are excluded by design (Core v30 lifted
/// `datacarriersize`).
///
/// Per Core `IsStandard()`:
/// - Bare P2PK (`TxoutType::PUBKEY`) is standard.
/// - Unknown SegWit witness versions (`TxoutType::WITNESS_UNKNOWN`) are
///   standard to create (and flagged as `unknown_witness_v` when *spent*).
pub fn classify_output_standardness(spk: &[u8]) -> OutputStandardness {
    // P2PKH: OP_DUP OP_HASH160 <20> OP_EQUALVERIFY OP_CHECKSIG
    if spk.len() == 25
        && spk[0] == 0x76
        && spk[1] == OP_HASH160
        && spk[2] == 0x14
        && spk[23] == OP_EQUALVERIFY
        && spk[24] == OP_CHECKSIG
    {
        return OutputStandardness::Standard;
    }
    // P2SH: OP_HASH160 <20> OP_EQUAL
    if spk.len() == 23
        && spk[0] == OP_HASH160
        && spk[1] == 0x14
        && spk[22] == OP_EQUAL
    {
        return OutputStandardness::Standard;
    }
    // P2WPKH: OP_0 <20>
    if spk.len() == 22 && spk[0] == OP_0 && spk[1] == 0x14 {
        return OutputStandardness::Standard;
    }
    // P2WSH: OP_0 <32>
    if spk.len() == 34 && spk[0] == OP_0 && spk[1] == 0x20 {
        return OutputStandardness::Standard;
    }
    // P2TR: OP_1 <32>
    if spk.len() == 34 && spk[0] == OP_1 && spk[1] == 0x20 {
        return OutputStandardness::Standard;
    }
    // P2A (Pay-to-Anchor, Core 28+): OP_1 PUSH2 0x4e73
    if spk == [OP_1, 0x02, 0x4e, 0x73] {
        return OutputStandardness::Standard;
    }
    // Future/unknown SegWit witness programs (`TxoutType::WITNESS_UNKNOWN`):
    // standard to create per Core v0.19+ `IsStandard()`.
    if unknown_witness_version(spk).is_some() {
        return OutputStandardness::Standard;
    }
    // OP_RETURN data carrier (push-only after OP_RETURN; Core 30 standard)
    if spk.first() == Some(&OP_RETURN) && is_push_only_script(&spk[1..]) {
        return OutputStandardness::Standard;
    }
    // Bare P2PK (`TxoutType::PUBKEY`): standard in Core `IsStandard()`.
    if (spk.len() == 35
        && spk[0] == 0x21
        && (spk[1] == 0x02 || spk[1] == 0x03)
        && spk[34] == OP_CHECKSIG)
        || (spk.len() == 67
            && spk[0] == 0x41
            && (spk[1] == 0x04 || spk[1] == 0x06 || spk[1] == 0x07)
            && spk[66] == OP_CHECKSIG)
    {
        return OutputStandardness::Standard;
    }
    // Bare multisig: <m> <pk1> .. <pkn> <n> OP_CHECKMULTISIG (m,n in 1..=20)
    if spk.len() >= 37 && *spk.last().unwrap() == OP_CHECKMULTISIG {
        if let Some((m, mut pos)) = decode_multisig_num(spk, 0) {
            let mut key_count = 0u8;
            let mut valid_keys = true;
            // Walk 33B/65B valid pubkey pushes until the trailing `<n> OP_CHECKMULTISIG`.
            while pos + 2 < spk.len() {
                // If the remaining slice is `<n> OP_CHECKMULTISIG`, stop collecting keys.
                if let Some((n, after_n)) = decode_multisig_num(spk, pos) {
                    if after_n + 1 == spk.len() {
                        if valid_keys
                            && key_count >= 1
                            && n == key_count
                            && m >= 1
                            && m <= n
                        {
                            return if n <= 3 {
                                OutputStandardness::Standard
                            } else {
                                OutputStandardness::BareMultisigOver3(n)
                            };
                        }
                        valid_keys = false;
                        break;
                    }
                }
                let Some((_, Some(key), next_pos)) = next_script_op(spk, pos)
                else {
                    valid_keys = false;
                    break;
                };
                if !is_valid_pubkey_bytes(key) {
                    valid_keys = false;
                    break;
                }
                key_count = key_count.saturating_add(1);
                if key_count > 20 {
                    valid_keys = false;
                    break;
                }
                pos = next_pos;
            }
            if valid_keys && key_count >= 1 {
                if let Some((n, after_n)) = decode_multisig_num(spk, pos) {
                    if after_n + 1 == spk.len()
                        && n == key_count
                        && m >= 1
                        && m <= n
                    {
                        return if n <= 3 {
                            OutputStandardness::Standard
                        } else {
                            OutputStandardness::BareMultisigOver3(n)
                        };
                    }
                }
            }
        }
    }
    // Keep unused-const warnings silent for documentation constants.
    let _ = (OP_1NEGATE, OP_RESERVED);
    OutputStandardness::NonStandardScript
}

#[cfg(test)]
mod tests {
    use super::*;

    fn push_bytes(buf: &mut Vec<u8>, data: &[u8]) {
        if data.len() <= 75 {
            buf.push(data.len() as u8);
        } else if data.len() <= 255 {
            buf.push(OP_PUSHDATA1);
            buf.push(data.len() as u8);
        } else {
            buf.push(OP_PUSHDATA2);
            buf.extend_from_slice(&(data.len() as u16).to_le_bytes());
        }
        buf.extend_from_slice(data);
    }

    fn build_envelope(mime: Option<&str>, body_chunks: &[&[u8]]) -> Vec<u8> {
        let mut s = Vec::new();
        s.push(OP_0);
        s.push(OP_IF);
        push_bytes(&mut s, b"ord");
        if let Some(m) = mime {
            s.push(0x01);
            s.push(0x01); // OP_PUSH1 0x01 (content-type tag)
            push_bytes(&mut s, m.as_bytes());
        }
        s.push(OP_0); // body separator
        for chunk in body_chunks {
            push_bytes(&mut s, chunk);
        }
        s.push(OP_ENDIF);
        s
    }

    fn dummy_control_block() -> Vec<u8> {
        let mut cb = vec![0xc0]; // leaf version 0xc0, parity 0
        cb.extend_from_slice(&[0xab; 32]); // internal key
        cb
    }

    // --- OP_RETURN pushdata extractor ---

    #[test]
    fn op_return_direct_push_40_bytes_no_length_corruption() {
        let msg = b"Hello, Bitcoin world! Clean pushdata ok!";
        assert_eq!(msg.len(), 40); // 0x28 == '(' in ASCII
        let mut spk = vec![OP_RETURN, msg.len() as u8];
        spk.extend_from_slice(msg);
        let pushes = extract_op_return_pushes(&spk).unwrap();
        assert_eq!(pushes, vec![msg.to_vec()]);
    }

    #[test]
    fn op_return_accepts_non_minimal_pushdata1_and_pushdata2() {
        // Early Omni/Counterparty frequently used OP_PUSHDATA1 on < 76 bytes.
        let payload = b"omni000000000000001f";
        let mut spk = vec![OP_RETURN, OP_PUSHDATA1, payload.len() as u8];
        spk.extend_from_slice(payload);
        assert_eq!(
            extract_op_return_pushes(&spk),
            Some(vec![payload.to_vec()])
        );

        // Non-minimal OP_PUSHDATA2 on short payload.
        let mut spk2 = vec![OP_RETURN, OP_PUSHDATA2];
        spk2.extend_from_slice(&(payload.len() as u16).to_le_bytes());
        spk2.extend_from_slice(payload);
        assert_eq!(
            extract_op_return_pushes(&spk2),
            Some(vec![payload.to_vec()])
        );
    }

    #[test]
    fn op_return_pushdata1_79_bytes_no_lo_prefix() {
        let msg = b"https://tinyurl.com/mrywt5te - Important legal notice concerning bitcoin assets";
        assert_eq!(msg.len(), 79); // 0x4f == 'O', preceded by 0x4c == 'L'
        let mut spk = vec![OP_RETURN, OP_PUSHDATA1, msg.len() as u8];
        spk.extend_from_slice(msg);
        let pushes = extract_op_return_pushes(&spk).unwrap();
        assert_eq!(pushes, vec![msg.to_vec()]);
    }

    #[test]
    fn op_return_multiple_pushes() {
        let mut spk = vec![OP_RETURN];
        push_bytes(&mut spk, b"hello");
        push_bytes(&mut spk, b"world");
        let pushes = extract_op_return_pushes(&spk).unwrap();
        assert_eq!(pushes, vec![b"hello".to_vec(), b"world".to_vec()]);
    }

    #[test]
    fn op_return_rejects_runestone_op13_and_non_op_return_and_truncated() {
        // Runestone: 6a 5d 04 01 02 03 04
        assert_eq!(
            extract_op_return_pushes(&[0x6a, 0x5d, 0x04, 1, 2, 3, 4]),
            None
        );
        // Not OP_RETURN
        assert_eq!(extract_op_return_pushes(&[0x76, 0xa9]), None);
        // Truncated push
        assert_eq!(extract_op_return_pushes(&[0x6a, 0x10, 0x41, 0x42]), None);
    }

    // --- Taproot inscription envelope walker ---

    #[test]
    fn taproot_single_inscription_with_34b_prefix_and_mime() {
        // Standard 34-byte reveal prefix: OP_PUSH32 <x-only pubkey> OP_CHECKSIG
        let mut tapscript = vec![0x20];
        tapscript.extend_from_slice(&[0x11; 32]);
        tapscript.push(0xac);
        let body = vec![0x42; 520];
        let env_bytes = build_envelope(Some("image/webp"), &[&body, &body]);
        let expected_env_len = env_bytes.len();
        tapscript.extend_from_slice(&env_bytes);

        let sig = [0x01; 64];
        let cb = dummy_control_block();
        let witness: [&[u8]; 3] = [&sig, &tapscript, &cb];

        let envs = parse_inscriptions_from_witness(&witness);
        assert_eq!(envs.len(), 1);
        assert_eq!(envs[0].payload_bytes, 1040);
        assert_eq!(envs[0].envelope_bytes, expected_env_len);
        assert_eq!(envs[0].item_bytes, tapscript.len());
        assert_eq!(envs[0].content_type.as_deref(), Some("image/webp"));
        assert!(!envs[0].is_brc20);
    }

    #[test]
    fn taproot_multiple_envelopes_in_one_tapscript_and_annex() {
        let mut tapscript = vec![0x20];
        tapscript.extend_from_slice(&[0x22; 32]);
        tapscript.push(0xac);
        let e1 = build_envelope(
            Some("text/plain;charset=utf-8"),
            &[br#"{"p":"brc-20","op":"mint","tick":"ordi","amt":"1000"}"#],
        );
        let e2 = build_envelope(
            Some("application/json"),
            &[b"{\n  \"op\": \"transfer\",\n  \"p\": \"brc-20\",\n  \"tick\": \"sats\"\n}"],
        );
        let e3 = build_envelope(Some("text/plain"), &[b"just a note"]);
        tapscript.extend_from_slice(&e1);
        tapscript.extend_from_slice(&e2);
        tapscript.extend_from_slice(&e3);

        let sig = [0x02; 64];
        let cb = dummy_control_block();
        let annex = [0x50, 0x01, 0x02];
        let witness: [&[u8]; 4] = [&sig, &tapscript, &cb, &annex];

        let envs = parse_inscriptions_from_witness(&witness);
        assert_eq!(envs.len(), 3);
        assert!(envs[0].is_brc20);
        assert!(
            envs[1].is_brc20,
            "reordered/pretty-printed brc-20 must match"
        );
        assert!(!envs[2].is_brc20);
        assert_eq!(envs[0].item_bytes, tapscript.len());
        assert_eq!(envs[1].envelope_bytes, e2.len());
    }

    #[test]
    fn taproot_rejects_marker_bytes_hidden_inside_pushdata() {
        // A raw push containing the 6 bytes 00 63 03 6f 72 64 is NOT an envelope.
        let mut tapscript = vec![0x20];
        tapscript.extend_from_slice(&[0x33; 32]);
        tapscript.push(0xac);
        let fake_data = [0x00, 0x63, 0x03, 0x6f, 0x72, 0x64, 0x00, 0x68];
        push_bytes(&mut tapscript, &fake_data);
        tapscript.push(0x75); // OP_DROP

        let cb = dummy_control_block();
        let witness: [&[u8]; 2] = [&tapscript, &cb];
        assert!(parse_inscriptions_from_witness(&witness).is_empty());
    }

    #[test]
    fn taproot_rejects_invalid_control_block() {
        let env = build_envelope(Some("text/plain"), &[b"hello"]);
        let bad_cb = vec![0xb0; 33]; // wrong leaf version
        assert!(parse_inscriptions_from_witness(&[&env, &bad_cb]).is_empty());
        let short_cb = vec![0xc0; 32]; // too short
        assert!(parse_inscriptions_from_witness(&[&env, &short_cb]).is_empty());
    }

    #[test]
    fn taproot_op1_tag_for_content_type() {
        // Some wallets encode tag 1 as OP_1 (0x51) instead of OP_PUSH1 0x01.
        let mut tapscript = vec![OP_0, OP_IF];
        push_bytes(&mut tapscript, b"ord");
        tapscript.push(OP_1);
        push_bytes(&mut tapscript, b"text/html");
        tapscript.push(OP_0);
        push_bytes(&mut tapscript, b"<h1>hi</h1>");
        tapscript.push(OP_ENDIF);

        let envs = parse_inscriptions_in_tapscript(&tapscript);
        assert_eq!(envs.len(), 1);
        assert_eq!(envs[0].content_type.as_deref(), Some("text/html"));
        assert_eq!(envs[0].payload_bytes, 11);
    }

    #[test]
    fn witness_hex_helper_matches_raw_bytes() {
        let env =
            build_envelope(Some("image/png"), &[&[0x89, 0x50, 0x4e, 0x47]]);
        let cb = dummy_control_block();
        let to_hex = |b: &[u8]| -> String {
            b.iter().map(|x| format!("{x:02x}")).collect()
        };
        let h_sig = to_hex(&[0xaa; 64]);
        let h_ts = to_hex(&env);
        let h_cb = to_hex(&cb);
        let envs = parse_inscriptions_from_witness_hex(&[&h_sig, &h_ts, &h_cb]);
        assert_eq!(envs.len(), 1);
        assert_eq!(envs[0].payload_bytes, 4);
        assert_eq!(envs[0].content_type.as_deref(), Some("image/png"));
    }

    #[test]
    fn classify_pq_script_detects_mononaut_grind_pq_p2wsh_and_hash_sig() {
        // Reconstruct mononaut's aa73b481... Grind-PQ P2WSH witness script layout:
        // 90 x <20B> (1,890 B, 90 ops) + 10 commitment checks + 40 x 2DROP +
        // 10 grinding rounds (OVER 3 PICK CHECKSIGVERIFY 3 PICK SIZE <58> EQUALVERIFY
        // OVER CHECKSIGVERIFY CODESEPARATOR CHECKSIGVERIFY CHECKSIGVERIFY) + <33B> CHECKSIG.
        let mut s = Vec::new();
        for i in 0u8..90 {
            push_bytes(&mut s, &[i; 20]);
        }
        for r in 0u8..10 {
            push_bytes(&mut s, &[90 + r]);
            s.push(0x7a); // OP_ROLL
            s.push(0x7a); // OP_ROLL
            push_bytes(&mut s, &[91 + r]);
            s.push(0x79); // OP_PICK
            s.push(OP_HASH160);
            s.push(OP_EQUALVERIFY);
        }
        s.extend(std::iter::repeat_n(0x6d, 40)); // OP_2DROP
        for _ in 0..10 {
            s.push(0x78); // OP_OVER
            s.push(0x53); // OP_3
            s.push(0x79); // OP_PICK
            s.push(OP_CHECKSIGVERIFY);
            s.push(0x53); // OP_3
            s.push(0x79); // OP_PICK
            s.push(OP_SIZE);
            push_bytes(&mut s, &[58]);
            s.push(OP_EQUALVERIFY);
            s.push(0x78); // OP_OVER
            s.push(OP_CHECKSIGVERIFY);
            s.push(OP_CODESEPARATOR);
            s.push(OP_CHECKSIGVERIFY);
            s.push(OP_CHECKSIGVERIFY);
        }
        push_bytes(&mut s, &[0x03; 33]);
        s.push(OP_CHECKSIG);

        let m =
            classify_pq_script(&s, false).expect("must detect Grind-PQ P2WSH");
        assert_eq!(m.family, PqScriptFamily::GrindPqP2wsh);
        assert!(m.family.is_quantum_safe());
        assert!(!m.family.is_tapscript_vm());
        assert_eq!(m.commitments, 90);
        assert_eq!(m.checksig_ops, 41);
        assert_eq!(m.hash_ops, 10);

        // Hash-based PQ (Winternitz / Lamport style >= 500B, >= 16 hash ops, >= 8 OP_SIZE)
        let mut wots = Vec::new();
        for i in 0u8..20 {
            wots.push(OP_SIZE);
            push_bytes(&mut wots, &[32]);
            wots.push(OP_EQUALVERIFY);
            wots.push(OP_SHA256);
            push_bytes(&mut wots, &[i; 32]);
            wots.push(OP_EQUALVERIFY);
        }
        let wm =
            classify_pq_script(&wots, false).expect("must detect Hash-Sig PQ");
        assert_eq!(wm.family, PqScriptFamily::HashSigPq);
        assert!(wm.family.is_quantum_safe());
        assert_eq!(wm.hash_ops, 20);

        // Same hash-ladder script inside a Tapscript leaf (`is_tapscript = true`)
        // classifies as BitVM / Tapscript rather than quantum-safe custody.
        let tvm = classify_pq_script(&wots, true)
            .expect("must detect Tapscript hash-ladder");
        assert_eq!(tvm.family, PqScriptFamily::TapscriptHashLadder);
        assert!(!tvm.family.is_quantum_safe());
        assert!(tvm.family.is_tapscript_vm());

        // PQB v1 bare/witness table-indexed PQ lock (mirrors d7984f9a... in #978,800)
        let mut pqb = Vec::new();
        for i in 0u8..36 {
            push_bytes(&mut pqb, &[i; 20]);
        }
        for _ in 0..18 {
            push_bytes(&mut pqb, &[14]);
            pqb.push(OP_ROLL);
        }
        for _ in 0..6 {
            pqb.push(OP_HASH160);
            pqb.push(OP_EQUALVERIFY);
            pqb.push(OP_RIPEMD160);
            pqb.push(OP_EQUALVERIFY);
        }
        pqb.push(OP_SHA1);
        pqb.push(OP_EQUALVERIFY);
        let pm = classify_pq_script(&pqb, false).expect("must detect PQB v1");
        assert_eq!(pm.family, PqScriptFamily::PqbV1);
        assert_eq!(pm.commitments, 36);
        assert_eq!(pm.hash_ops, 13);

        // `update_pq_match` always prefers genuine PQ custody over a larger Tapscript leaf.
        let mut slot = Some(PqScriptMatch {
            script_bytes: 50_000,
            ..tvm
        });
        update_pq_match(&mut slot, m);
        assert_eq!(slot.unwrap().family, PqScriptFamily::GrindPqP2wsh);
    }

    #[test]
    fn classify_pq_script_ignores_ordinals_envelopes_multisig_and_htlcs() {
        // Large Ordinals inscription whose payload happens to contain raw opcode bytes
        let fake_payload = vec![OP_SHA256; 600];
        let mut ins = vec![0x20];
        ins.extend_from_slice(&[0x11; 32]);
        ins.push(OP_CHECKSIG);
        ins.extend_from_slice(&build_envelope(
            Some("application/octet-stream"),
            &[&fake_payload],
        ));
        assert!(classify_pq_script(&ins, true).is_none());

        // Inline-digest Grind-PQ layout (`OP_HASH160 <20B> OP_EQUALVERIFY`) must also match
        let mut inline_grind = Vec::new();
        for i in 0u8..12 {
            inline_grind.push(OP_HASH160);
            push_bytes(&mut inline_grind, &[i; 20]);
            inline_grind.push(OP_EQUALVERIFY);
        }
        for _ in 0..5 {
            inline_grind.push(OP_SIZE);
            push_bytes(&mut inline_grind, &[58]);
            inline_grind.push(OP_EQUALVERIFY);
            inline_grind.push(OP_CODESEPARATOR);
            inline_grind.push(OP_CHECKSIGVERIFY);
        }
        inline_grind.push(OP_1);
        let im = classify_pq_script(&inline_grind, false)
            .expect("must detect inline-digest Grind-PQ");
        assert_eq!(im.family, PqScriptFamily::GrindPqP2wsh);

        // Large 16-branch `pkh()` Miniscript tree (>500B, 16 hash_ops, 16 if_ops, 16 checksigs)
        // must NOT false-positive as Hash-Sig PQ!
        let mut pkh_tree = Vec::new();
        for i in 0u8..16 {
            pkh_tree.push(OP_IF);
            pkh_tree.push(0x76); // OP_DUP
            pkh_tree.push(OP_HASH160);
            push_bytes(&mut pkh_tree, &[i; 20]);
            pkh_tree.push(OP_EQUALVERIFY);
            pkh_tree.push(OP_CHECKSIG);
            pkh_tree.push(OP_ENDIF);
        }
        assert!(pkh_tree.len() >= 400);
        // Pad with a few more branches so len >= 500
        for i in 16u8..22 {
            pkh_tree.push(OP_IF);
            pkh_tree.push(0x76);
            pkh_tree.push(OP_HASH160);
            push_bytes(&mut pkh_tree, &[i; 20]);
            pkh_tree.push(OP_EQUALVERIFY);
            pkh_tree.push(OP_CHECKSIG);
            pkh_tree.push(OP_ENDIF);
        }
        assert!(pkh_tree.len() >= 500);
        assert!(classify_pq_script(&pkh_tree, false).is_none());

        // 15-of-15 P2WSH multisig (>500B, 15 pubkeys, 0 hash ops)
        let mut ms = vec![0x5f]; // OP_15
        for i in 0u8..15 {
            push_bytes(&mut ms, &[i; 33]);
        }
        ms.push(0x5f);
        ms.push(OP_CHECKMULTISIG);
        assert!(classify_pq_script(&ms, false).is_none());
    }

    #[test]
    fn standardness_and_p2pk_scriptsig_helpers() {
        // P2PK DER sig push only
        let mut p2pk_sig = Vec::new();
        let mut der = vec![0x30, 0x44];
        der.extend_from_slice(&[0x01; 69]);
        push_bytes(&mut p2pk_sig, &der);
        assert!(is_p2pk_scriptsig(&p2pk_sig));

        // P2PKH (sig + pubkey) must NOT match P2PK scriptsig
        let mut p2pkh_sig = p2pk_sig.clone();
        push_bytes(&mut p2pkh_sig, &[0x02; 33]);
        assert!(!is_p2pk_scriptsig(&p2pkh_sig));

        // Output standardness cases (matching Bitcoin Core `IsStandard`)
        let p2a = [OP_1, 0x02, 0x4e, 0x73];
        assert_eq!(
            classify_output_standardness(&p2a),
            OutputStandardness::Standard
        );
        // Bare P2PK is STANDARD in Bitcoin Core `IsStandard()`.
        let mut p2pk = vec![0x21];
        p2pk.extend_from_slice(&[0x02; 33]);
        p2pk.push(OP_CHECKSIG);
        assert_eq!(
            classify_output_standardness(&p2pk),
            OutputStandardness::Standard
        );
        // OP_RETURN OP_RESERVED is push-only in Core `CScript::IsPushOnly()`.
        assert_eq!(
            classify_output_standardness(&[OP_RETURN, OP_RESERVED, 0x02, 1, 2]),
            OutputStandardness::Standard
        );
        // Creating a future witness v2 output is STANDARD in Core `IsStandard()`;
        // SPENDING it is flagged via `is_spending_unknown_witness`.
        let wit_v2 = [
            0x52, 0x20, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16,
            17, 18, 19, 20, 21, 22, 23, 24, 25, 26, 27, 28, 29, 30, 31, 32,
        ];
        assert_eq!(
            classify_output_standardness(&wit_v2),
            OutputStandardness::Standard
        );
        assert_eq!(unknown_witness_version(&wit_v2), Some(2));
        assert!(is_spending_unknown_witness(&wit_v2, &[]));
        // Non-32B / non-P2A witness v1 program is also WITNESS_UNKNOWN.
        let wit_v1_20 = [
            OP_1, 0x14, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16,
            17, 18, 19, 20,
        ];
        assert_eq!(unknown_witness_version(&wit_v1_20), Some(1));
        assert_eq!(
            classify_output_standardness(&wit_v1_20),
            OutputStandardness::Standard
        );
        // P2SH-wrapped unknown witness spend
        let mut p2sh_spk = vec![OP_HASH160, 0x14];
        p2sh_spk.extend_from_slice(&[0xaa; 20]);
        p2sh_spk.push(OP_EQUAL);
        let mut p2sh_sig = Vec::new();
        push_bytes(&mut p2sh_sig, &wit_v2);
        assert!(is_spending_unknown_witness(&p2sh_spk, &p2sh_sig));
        assert_eq!(
            classify_output_standardness(&[OP_1]),
            OutputStandardness::NonStandardScript
        );
        // 4-of-4 bare multisig
        let mut ms4 = vec![0x54];
        for i in 0u8..4 {
            push_bytes(&mut ms4, &[if i % 2 == 0 { 0x02 } else { 0x03 }; 33]);
        }
        ms4.push(0x54);
        ms4.push(OP_CHECKMULTISIG);
        assert_eq!(
            classify_output_standardness(&ms4),
            OutputStandardness::BareMultisigOver3(4)
        );
        // 1-of-17 bare multisig (Core 1-byte push `[0x01, 17]`)
        let mut ms17 = vec![OP_1];
        for _ in 0..17 {
            push_bytes(&mut ms17, &[0x02; 33]);
        }
        ms17.extend_from_slice(&[0x01, 17, OP_CHECKMULTISIG]);
        assert_eq!(
            classify_output_standardness(&ms17),
            OutputStandardness::BareMultisigOver3(17)
        );
        // 1-of-2 bare multisig with invalid pubkey prefix (`0x00`) is NonStandardScript
        let mut bad_ms = vec![OP_1];
        push_bytes(&mut bad_ms, &[0x00; 33]);
        push_bytes(&mut bad_ms, &[0x02; 33]);
        bad_ms.extend_from_slice(&[0x52, OP_CHECKMULTISIG]);
        assert_eq!(
            classify_output_standardness(&bad_ms),
            OutputStandardness::NonStandardScript
        );

        // Taproot annex + OP_SUCCESS
        assert!(has_taproot_annex(&[&[0xaa; 64], &[0x50, 0x01]]));
        assert!(!has_taproot_annex(&[&[0x50; 64]])); // 1-item keypath sig is NOT an annex!
        assert!(tapscript_has_op_success(&[0x51, 0xbb, 0x51]));
        assert!(!tapscript_has_op_success(&[0x01, 0xbb, 0x51])); // 0xbb inside pushdata!
    }

    fn build_synthetic_grind_pq(seed: u8, sig_len_target: u8) -> Vec<u8> {
        let mut s = Vec::new();
        for i in 0u8..16 {
            push_bytes(&mut s, &[seed.wrapping_add(i); 20]);
        }
        s.push(OP_CODESEPARATOR);
        for _ in 0..5 {
            s.push(OP_SIZE);
            s.push(0x01);
            s.push(sig_len_target);
            s.push(0x9f); // OP_LESSTHAN
            s.push(0x69); // OP_VERIFY
            push_bytes(&mut s, &[0x02; 33]);
            s.push(OP_CHECKSIGVERIFY);
            s.push(OP_HASH160);
            s.push(OP_EQUALVERIFY);
        }
        s.push(OP_1);
        s
    }

    #[test]
    fn fingerprint_collapses_keys_and_hashes_but_separates_context_and_params()
    {
        let s1 = build_synthetic_grind_pq(0x11, 58);
        let s2 = build_synthetic_grind_pq(0xaa, 58);
        let fp1 = classify_and_fingerprint_pq_script(&s1, ScriptContext::P2wsh)
            .expect("s1 should match GrindPqP2wsh");
        let fp2 = classify_and_fingerprint_pq_script(&s2, ScriptContext::P2wsh)
            .expect("s2 should match GrindPqP2wsh");

        assert_eq!(fp1.template_hash.len(), 32);
        assert_eq!(
            fp1.template_hash, fp2.template_hash,
            "identical structure with different 20B/33B keys must collapse"
        );
        assert_eq!(fp1.skeleton_summary, fp2.skeleton_summary);
        assert!(
            fp1.skeleton_summary.contains("<20B>\u{00d7}16"),
            "folded summary should collapse repeated 20B commitments: {}",
            fp1.skeleton_summary
        );

        // Changing 1-byte security parameter (58 -> 56) produces distinct hash.
        let s3 = build_synthetic_grind_pq(0x11, 56);
        let fp3 = classify_and_fingerprint_pq_script(&s3, ScriptContext::P2wsh)
            .expect("s3 should match");
        assert_ne!(
            fp1.template_hash, fp3.template_hash,
            "1-byte parameter change must yield a distinct template hash"
        );

        // Same bytecode executed as Tapscript vs P2WSH must NOT collide.
        let fp_tap =
            classify_and_fingerprint_pq_script(&s1, ScriptContext::Tapscript)
                .expect("tapscript should match TapscriptHashLadder");
        assert_ne!(fp1.template_hash, fp_tap.template_hash);
        assert_eq!(fp_tap.pq_match.family, PqScriptFamily::TapscriptHashLadder);
    }

    #[test]
    fn fingerprint_normalizes_non_minimal_pushdata_and_ord_envelopes() {
        // Direct 20B push vs non-minimal OP_PUSHDATA1 20B push must match.
        let mut a = vec![0x14];
        a.extend_from_slice(&[0xab; 20]);
        a.push(OP_HASH160);
        let mut b = vec![OP_PUSHDATA1, 0x14];
        b.extend_from_slice(&[0xcd; 20]);
        b.push(OP_HASH160);
        let (ha, sa) = fingerprint_script_bytes(&a, ScriptContext::P2wsh);
        let (hb, sb) = fingerprint_script_bytes(&b, ScriptContext::P2wsh);
        assert_eq!(ha, hb);
        assert_eq!(sa, sb);

        // Two Tapscripts with identical logic and different Ordinals payloads collapse.
        let mut ord1 = vec![OP_0, OP_IF, 0x03, b'o', b'r', b'd', OP_0];
        push_bytes(&mut ord1, b"hello world");
        ord1.extend_from_slice(&[OP_ENDIF, OP_1]);

        let mut ord2 = vec![OP_0, OP_IF, 0x03, b'o', b'r', b'd', OP_0];
        push_bytes(
            &mut ord2,
            b"completely different payload of different len!!",
        );
        ord2.extend_from_slice(&[OP_ENDIF, OP_1]);

        let (h1, sum1) =
            fingerprint_script_bytes(&ord1, ScriptContext::Tapscript);
        let (h2, sum2) =
            fingerprint_script_bytes(&ord2, ScriptContext::Tapscript);
        assert_eq!(h1, h2);
        assert_eq!(sum1, "<ORD> 1");
        assert_eq!(sum2, "<ORD> 1");

        // Malformed/truncated script must never panic.
        let truncated = vec![0x20, 0x01, 0x02];
        let (ht, st) =
            fingerprint_script_bytes(&truncated, ScriptContext::Bare);
        assert_eq!(ht.len(), 32);
        assert_eq!(st, "<TRUNC>");
    }

    #[test]
    fn push_unique_fingerprint_dedups_and_caps() {
        let s1 = build_synthetic_grind_pq(0x01, 58);
        let fp1 = classify_and_fingerprint_pq_script(&s1, ScriptContext::P2wsh)
            .unwrap();
        let mut list = Vec::new();
        push_unique_fingerprint(&mut list, fp1.clone());
        push_unique_fingerprint(&mut list, fp1);
        assert_eq!(
            list.len(),
            1,
            "duplicate template_hash in same tx must dedup"
        );

        for param in 1u8..20 {
            let s = build_synthetic_grind_pq(0x02, param);
            let fp =
                classify_and_fingerprint_pq_script(&s, ScriptContext::P2wsh)
                    .unwrap();
            push_unique_fingerprint(&mut list, fp);
        }
        assert_eq!(list.len(), MAX_FINGERPRINTS_PER_TX);
    }

    #[test]
    fn skeleton_summary_folds_repeating_multi_token_motifs() {
        // Alternating <9B> <20B> pairs (PQB v1 / Grind-PQ) and 3-token
        // <9B> 1 <20B> tuples should collapse cleanly without altering hashes.
        let mut pair_script = Vec::new();
        for i in 0u8..25 {
            push_bytes(&mut pair_script, &[0x30; 9]);
            push_bytes(&mut pair_script, &[i; 20]);
        }
        pair_script.push(OP_1);
        let (_, summary_pair) =
            fingerprint_script_bytes(&pair_script, ScriptContext::Bare);
        assert_eq!(summary_pair, "(<9B> <20B>)\u{00d7}25 1");

        let mut triple_script = Vec::new();
        for i in 0u8..12 {
            push_bytes(&mut triple_script, &[0x30; 9]);
            triple_script.push(OP_1);
            push_bytes(&mut triple_script, &[i; 20]);
        }
        let (_, summary_triple) =
            fingerprint_script_bytes(&triple_script, ScriptContext::Bare);
        assert_eq!(summary_triple, "(<9B> 1 <20B>)\u{00d7}12");
    }
}
