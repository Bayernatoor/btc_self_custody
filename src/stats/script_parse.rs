//! Pure, reusable Bitcoin Script and Taproot witness parsers.
//!
//! Shared between The Lookout (`notable.rs` / `notable_ingest.rs`) and the
//! Observatory block-level ingestion pipeline (`rpc.rs` / `classifier.rs`) so
//! charts and notable-transaction detection never disagree on:
//!
//! - BIP-341 Taproot script-path Ordinals inscription envelopes
//! - `OP_RETURN` pushdata extraction (including non-minimal `OP_PUSHDATA*`)
//!
//! Zero I/O, zero RPC, zero database dependencies.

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
}
