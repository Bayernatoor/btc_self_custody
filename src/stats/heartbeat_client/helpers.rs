//! Pure view helpers, search/URL parsers, and canvas payload serializers.

use serde::Serialize;

use super::types::{
    InitialSearchParam, PinnedTxStatus, PinnedTxView, RawTxDetailResponse,
    SearchQuery, TxDeepDetails,
};
use crate::stats::block_projection::NextBlockProjection;
use crate::stats::heartbeat_sync::{
    ApplyEffect, CanonicalBlock, CompactTx, ConfirmedBlock, Coverage,
    HeartbeatMirror, PendingBlock, QueuePosition, RbfTimelineInfo, TxFlags,
};

// ---------------------------------------------------------------------------
// Pure helpers (SSR + hydrate)
// ---------------------------------------------------------------------------

/// Fixed fee-rate band label and hex colour matching the canvas brick palette.
pub fn fee_band_for_rate(
    fee_rate: Option<f64>,
) -> (&'static str, &'static str) {
    match fee_rate {
        None => ("Fee pending", "#64748b"),
        Some(r) if !r.is_finite() => ("Fee pending", "#64748b"),
        Some(r) if r < 1.0 => ("< 1 sat/vB", "#2864a8"),
        Some(r) if r < 2.0 => ("1-2 sat/vB", "#3b96c8"),
        Some(r) if r < 5.0 => ("2-5 sat/vB", "#34b37a"),
        Some(r) if r < 15.0 => ("5-15 sat/vB", "#e5b83b"),
        Some(r) if r < 50.0 => ("15-50 sat/vB", "#f7931a"),
        Some(r) if r < 100.0 => ("50-100 sat/vB", "#e8643a"),
        Some(r) if r < 300.0 => ("100-300 sat/vB", "#d94f6b"),
        Some(_) => ("300+ sat/vB", "#9b6de0"),
    }
}

/// Relative fee overpayment multiple against the live next-block clearing fee,
/// matching JS `overpayMultiple` 1:1.
///
/// Requires a known positive `next_block_fee`, floors the comparison baseline
/// at `2.0 sat/vB` and requires `>= 15.0 sat/vB` so normal wallet defaults on
/// calm weekends never trigger noise while `>= 4x` overpayments stand out at
/// any congestion level.
pub fn overpay_multiple(
    fee_rate: Option<f64>,
    next_block_fee: f64,
) -> Option<f64> {
    let r = fee_rate?;
    if !r.is_finite() || !next_block_fee.is_finite() || next_block_fee <= 0.0 {
        return None;
    }
    let threshold = (next_block_fee.max(2.0) * 4.0).max(15.0);
    if r < threshold {
        return None;
    }
    Some(r / next_block_fee)
}

/// Compact `Nx` badge label for an overpay multiple (e.g. `4.5x`, `16x`).
pub fn format_overpay_badge(mult: f64) -> String {
    if mult >= 10.0 {
        format!("{:.0}\u{00d7}", mult.round())
    } else {
        format!("{mult:.1}\u{00d7}")
    }
}

/// Format an optional sat/vB fee rate with `"0.0 sat/vB"` for verified zero,
/// 2 decimals for `0 < r < 1`, and 1 decimal at or above 1.
pub fn format_fee_rate(fee_rate: Option<f64>) -> String {
    match fee_rate {
        None => "Pending".to_string(),
        Some(r) if !r.is_finite() => "Pending".to_string(),
        Some(0.0) => "0.0 sat/vB".to_string(),
        Some(r) if r > 0.0 && r < 1.0 => format!("{r:.2} sat/vB"),
        Some(r) => format!("{r:.1} sat/vB"),
    }
}

/// Highest-priority notable classification label and hex colour for a `TxFlags` bitmask.
///
/// Priority order: Quantum-Safe, BitVM / Tapscript, Dormant Coin, Non-Standard,
/// Whale, Large Inscription, Consolidation, Fan-out, Fee Outlier, OP_RETURN Msg.
pub fn primary_notable_label(
    flags: u32,
) -> Option<(&'static str, &'static str)> {
    if TxFlags::contains(flags, TxFlags::QUANTUM_SAFE) {
        Some(("PQ Script", "#3b96c8"))
    } else if TxFlags::contains(flags, TxFlags::TAPSCRIPT_VM) {
        Some(("BitVM / Tapscript", "#9b6de0"))
    } else if TxFlags::contains(flags, TxFlags::DORMANT_COIN) {
        Some(("Dormant Coin", "#e5b83b"))
    } else if TxFlags::contains(flags, TxFlags::NON_STANDARD) {
        Some(("Non-Standard", "#d96363"))
    } else if TxFlags::contains(flags, TxFlags::WHALE) {
        Some(("Whale", "#f7931a"))
    } else if TxFlags::contains(flags, TxFlags::LARGE_INSCRIPTION) {
        Some(("Large Inscription", "#d16b9c"))
    } else if TxFlags::contains(flags, TxFlags::CONSOLIDATION) {
        Some(("Consolidation", "#788fd4"))
    } else if TxFlags::contains(flags, TxFlags::FAN_OUT) {
        Some(("Fan-out", "#5ba0cf"))
    } else if TxFlags::contains(flags, TxFlags::FEE_OUTLIER) {
        Some(("Fee Outlier", "#d96363"))
    } else if TxFlags::contains(flags, TxFlags::OP_RETURN_MSG) {
        Some(("OP_RETURN Msg", "#e8643a"))
    } else {
        None
    }
}

/// Construct a pinned transaction view from an unconfirmed `CompactTx`.
pub fn pinned_from_compact(tx: &CompactTx, on_canvas: bool) -> PinnedTxView {
    PinnedTxView {
        txid: tx.txid.clone(),
        status: PinnedTxStatus::Unconfirmed,
        fee: tx.fee,
        vsize: tx.vsize,
        value: tx.value,
        first_seen: tx.first_seen,
        flags: tx.flags,
        op_return_text: tx.op_return_text.clone(),
        on_canvas,
        deep: None,
        deep_loading: false,
        deep_error: None,
    }
}

/// Construct a pinned transaction view from a confirmed lookup match.
pub fn pinned_from_confirmed(
    txid: String,
    block_hash: String,
    block_height: u64,
) -> PinnedTxView {
    PinnedTxView {
        txid,
        status: PinnedTxStatus::Confirmed {
            block_hash,
            block_height,
        },
        fee: None,
        vsize: None,
        value: None,
        first_seen: 0,
        flags: TxFlags::NONE,
        op_return_text: None,
        on_canvas: false,
        deep: None,
        deep_loading: false,
        deep_error: None,
    }
}

/// Build a [`PinnedTxView`] for an RBF-replaced transaction using the observed
/// replacement chain metadata from `/api/stats/heartbeat/tx/{txid}`.
pub fn pinned_from_replaced(
    txid: String,
    rbf: RbfTimelineInfo,
) -> PinnedTxView {
    let self_hop = rbf.timeline.iter().find(|h| h.txid == txid).cloned();
    let fee = self_hop.as_ref().and_then(|h| h.fee);
    let vsize = self_hop.as_ref().and_then(|h| h.vsize);
    let first_seen = self_hop.as_ref().map(|h| h.first_seen).unwrap_or(0);
    let replaced_by = rbf
        .replaced_by
        .clone()
        .unwrap_or_else(|| rbf.final_txid.clone());
    let status = PinnedTxStatus::Replaced {
        replaced_by,
        final_txid: rbf.final_txid.clone(),
        final_status: rbf.final_status.clone(),
        final_block_height: rbf.final_block_height,
        replaced_at: rbf.replaced_at,
    };
    PinnedTxView {
        txid,
        status,
        fee,
        vsize,
        value: None,
        first_seen,
        flags: TxFlags::NONE,
        op_return_text: None,
        on_canvas: false,
        deep: Some(TxDeepDetails {
            inputs: None,
            outputs: None,
            size: None,
            weight: None,
            confirmations: Some(0),
            block_time: None,
            input_items: Vec::new(),
            output_items: Vec::new(),
            features: Vec::new(),
            lineage: None,
            rbf: Some(rbf),
            script_template: None,
        }),
        deep_loading: false,
        deep_error: None,
    }
}

/// Apply a `BlockDisconnected` event directly to a pinned view before mirror sync.
///
/// If the pinned transaction was confirmed in the disconnected block hash, retract
/// its confirmation cleanly. Subsequent `update_pinned_from_mirror` (or a follow-up
/// `MembershipAdd`) will promote it back to `Unconfirmed` if the node re-admits it.
pub fn apply_block_disconnected_to_pinned(
    pinned: &mut PinnedTxView,
    disconnected_hash: &str,
) {
    if matches!(
        &pinned.status,
        PinnedTxStatus::Confirmed { block_hash, .. } if block_hash == disconnected_hash
    ) {
        pinned.status = PinnedTxStatus::Removed;
        pinned.on_canvas = false;
    }
}

/// Compute the live solo-fee-rate queue position for a pinned transaction
/// from its known `(fee, vsize)` against the mirrored mempool.
///
/// Works uniformly whether fee/vsize came from the mirror, a `TxDetails` delta,
/// or `/api/stats/tx/{txid}` deep details, and returns `None` once confirmed,
/// removed, or while fee/vsize remain unknown.
pub fn compute_pinned_queue_position(
    pinned: &PinnedTxView,
    mirror: &HeartbeatMirror,
) -> Option<QueuePosition> {
    if !matches!(pinned.status, PinnedTxStatus::Unconfirmed) {
        return None;
    }
    let (Some(fee), Some(vsize)) = (pinned.fee, pinned.vsize) else {
        return None;
    };
    mirror.queue_position_for_rate(fee, vsize, Some(&pinned.txid))
}

/// Reconcile an open pinned transaction view in place against the latest mirror state.
///
/// Preserves asynchronously fetched `deep` details and previously known fee/vsize/value
/// when transitioning across states (for example Unconfirmed -> Confirmed or reorg re-add).
pub fn update_pinned_from_mirror(
    pinned: &mut PinnedTxView,
    mirror: &HeartbeatMirror,
) {
    if let Some(tx) = mirror.get_tx(&pinned.txid) {
        pinned.status = PinnedTxStatus::Unconfirmed;
        if tx.fee.is_some() {
            pinned.fee = tx.fee;
        }
        if tx.vsize.is_some() {
            pinned.vsize = tx.vsize;
        }
        if tx.value.is_some() {
            pinned.value = tx.value;
        }
        if tx.first_seen > 0 {
            pinned.first_seen = tx.first_seen;
        }
        if tx.has_details() {
            pinned.flags = tx.flags;
            pinned.op_return_text = tx.op_return_text.clone();
        } else {
            pinned.flags |= tx.flags;
            if tx.op_return_text.is_some() {
                pinned.op_return_text = tx.op_return_text.clone();
            }
        }
        return;
    }

    if let Some((block_hash, block_height)) = mirror.confirmed_in(&pinned.txid)
    {
        pinned.status = PinnedTxStatus::Confirmed {
            block_hash: block_hash.to_string(),
            block_height,
        };
        pinned.on_canvas = false;
        return;
    }

    if matches!(pinned.status, PinnedTxStatus::Unconfirmed) {
        pinned.status = PinnedTxStatus::Removed;
        pinned.on_canvas = false;
        return;
    }

    // While viewing a replaced tx whose winning replacement is still active,
    // upgrade its final status live the moment the replacement confirms.
    if let PinnedTxStatus::Replaced {
        ref final_txid,
        ref mut final_status,
        ref mut final_block_height,
        ..
    } = pinned.status
    {
        if *final_status != "confirmed" && !final_txid.is_empty() {
            if let Some((_, block_height)) = mirror.confirmed_in(final_txid) {
                *final_status = "confirmed".to_string();
                if block_height > 0 {
                    *final_block_height = Some(block_height);
                }
                if let Some(rbf) =
                    pinned.deep.as_mut().and_then(|d| d.rbf.as_mut())
                {
                    rbf.final_status = "confirmed".to_string();
                    if block_height > 0 {
                        rbf.final_block_height = Some(block_height);
                    }
                }
            }
        }
    }
}

/// Merge deep node details from `/api/stats/tx/{txid}` into an existing pinned view.
pub fn apply_deep_details(
    pinned: &mut PinnedTxView,
    raw: &RawTxDetailResponse,
) {
    pinned.deep_loading = false;
    pinned.deep_error = None;
    let is_confirmed =
        raw.confirmed.unwrap_or(false) || raw.confirmations.unwrap_or(0) > 0;
    let is_replaced = !is_confirmed && raw.replaced.unwrap_or(false);
    let already_confirmed =
        matches!(pinned.status, PinnedTxStatus::Confirmed { .. });

    // Upgrade `Unconfirmed`/`Removed` -> `Confirmed` when the server reports
    // confirmation (e.g. a tx evicted from partial coverage that actually mined).
    if is_confirmed
        && matches!(
            pinned.status,
            PinnedTxStatus::Unconfirmed | PinnedTxStatus::Removed
        )
    {
        pinned.status = PinnedTxStatus::Confirmed {
            block_hash: raw.block_hash.clone().unwrap_or_default(),
            block_height: raw.block_height.unwrap_or(0),
        };
        pinned.on_canvas = false;
    }

    // Ignore stale unconfirmed/RBF responses racing behind a live confirmation:
    // keep immutable size/IO fields if missing, but never overwrite Confirmed
    // status or inject stale mempool lineage / `confirmations: Some(0)`.
    if already_confirmed && !is_confirmed {
        if let Some(existing) = pinned.deep.as_mut() {
            if existing.inputs.is_none() {
                existing.inputs = raw.inputs;
            }
            if existing.outputs.is_none() {
                existing.outputs = raw.outputs;
            }
            if existing.size.is_none() {
                existing.size = raw.size;
            }
            if existing.weight.is_none() {
                existing.weight = raw.weight;
            }
            if existing.input_items.is_empty() && !raw.input_items.is_empty() {
                existing.input_items = raw.input_items.clone();
            }
            if existing.output_items.is_empty() && !raw.output_items.is_empty()
            {
                existing.output_items = raw.output_items.clone();
            }
            if existing.features.is_empty() && !raw.features.is_empty() {
                existing.features = raw.features.clone();
            }
            existing.lineage = None;
        } else {
            pinned.deep = Some(TxDeepDetails {
                inputs: raw.inputs,
                outputs: raw.outputs,
                size: raw.size,
                weight: raw.weight,
                confirmations: None,
                block_time: raw.block_time,
                input_items: raw.input_items.clone(),
                output_items: raw.output_items.clone(),
                features: raw.features.clone(),
                lineage: None,
                rbf: raw.rbf.clone(),
                script_template: raw.script_template.clone(),
            });
        }
    } else if is_replaced {
        // When a pinned unconfirmed tx transitions live to Replaced, the server's
        // minimal replaced fallback omits script/IO fields that Core already dropped.
        // Preserve previously fetched immutable details while clearing mempool lineage.
        if let Some(existing) = pinned.deep.as_mut() {
            if raw.inputs.is_some() {
                existing.inputs = raw.inputs;
            }
            if raw.outputs.is_some() {
                existing.outputs = raw.outputs;
            }
            if raw.size.is_some() {
                existing.size = raw.size;
            }
            if raw.weight.is_some() {
                existing.weight = raw.weight;
            }
            existing.confirmations = Some(0);
            if !raw.input_items.is_empty() {
                existing.input_items = raw.input_items.clone();
            }
            if !raw.output_items.is_empty() {
                existing.output_items = raw.output_items.clone();
            }
            if !raw.features.is_empty() {
                existing.features = raw.features.clone();
            }
            existing.lineage = None;
            existing.rbf = raw.rbf.clone();
            if raw.script_template.is_some() {
                existing.script_template = raw.script_template.clone();
            }
        } else {
            pinned.deep = Some(TxDeepDetails {
                inputs: raw.inputs,
                outputs: raw.outputs,
                size: raw.size,
                weight: raw.weight,
                confirmations: Some(0),
                block_time: raw.block_time,
                input_items: raw.input_items.clone(),
                output_items: raw.output_items.clone(),
                features: raw.features.clone(),
                lineage: None,
                rbf: raw.rbf.clone(),
                script_template: raw.script_template.clone(),
            });
        }
        if matches!(
            pinned.status,
            PinnedTxStatus::Unconfirmed | PinnedTxStatus::Removed
        ) {
            if let Some(rbf) = raw.rbf.as_ref() {
                pinned.status = PinnedTxStatus::Replaced {
                    replaced_by: rbf
                        .replaced_by
                        .clone()
                        .unwrap_or_else(|| rbf.final_txid.clone()),
                    final_txid: rbf.final_txid.clone(),
                    final_status: rbf.final_status.clone(),
                    final_block_height: rbf.final_block_height,
                    replaced_at: rbf.replaced_at,
                };
            }
        }
    } else {
        pinned.deep = Some(TxDeepDetails {
            inputs: raw.inputs,
            outputs: raw.outputs,
            size: raw.size,
            weight: raw.weight,
            confirmations: raw.confirmations,
            block_time: raw.block_time,
            input_items: raw.input_items.clone(),
            output_items: raw.output_items.clone(),
            features: raw.features.clone(),
            lineage: if is_confirmed {
                None
            } else {
                raw.lineage.clone()
            },
            rbf: raw.rbf.clone(),
            script_template: raw.script_template.clone(),
        });
    }
    if pinned.fee.is_none()
        && raw.fee_known != Some(false)
        && raw.is_coinbase != Some(true)
    {
        pinned.fee = raw.fee;
    }
    if pinned.vsize.is_none() {
        if let Some(vsize) = raw
            .vsize
            .and_then(|v| u32::try_from(v).ok())
            .filter(|&v| v > 0)
        {
            pinned.vsize = Some(vsize);
        }
    }
    if pinned.value.is_none() {
        if let Some(val) = raw.total_output {
            pinned.value = Some(val);
        }
    }
    if let PinnedTxStatus::Confirmed {
        block_hash,
        block_height,
    } = &mut pinned.status
    {
        if block_hash.is_empty() {
            if let Some(h) = raw.block_hash.as_deref().filter(|s| !s.is_empty())
            {
                *block_hash = h.to_string();
            }
        }
        if *block_height == 0 {
            if let Some(h) = raw.block_height.filter(|&h| h > 0) {
                *block_height = h;
            }
        }
    }
}

/// Validate a decimal block height string (either plain ASCII digits or standard
/// thousands-grouped digits like `840,000`) and return its 1..=10 raw digits.
/// Rejects malformed comma placement such as `8,4,0000`, `,840`, or `0,000`.
fn parse_decimal_height_digits(raw: &str) -> Option<String> {
    if raw.is_empty() {
        return None;
    }
    let digits = if raw.contains(',') {
        let mut parts = raw.split(',');
        let first = parts.next()?;
        if !(1..=3).contains(&first.len())
            || !first.bytes().all(|b| b.is_ascii_digit())
            || first.starts_with('0')
        {
            return None;
        }
        let mut out = String::with_capacity(raw.len());
        out.push_str(first);
        for group in parts {
            if group.len() != 3 || !group.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            out.push_str(group);
        }
        out
    } else {
        if !raw.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        raw.to_string()
    };
    if !(1..=10).contains(&digits.len()) {
        return None;
    }
    Some(digits)
}

/// Build the user-facing not-found feedback for an `AmbiguousHex64` query whose
/// TX lookup missed and whose block-hash fallback returned 404, preserving any
/// partial-coverage or node-unavailable context.
#[cfg_attr(not(any(feature = "hydrate", test)), allow(dead_code))]
pub(super) fn ambiguous_hex_not_found_message(
    coverage: Option<&Coverage>,
    tx_lookup_unavailable: bool,
) -> &'static str {
    if coverage.is_some_and(|c| !c.is_complete()) {
        "Not found (mempool coverage is currently partial)"
    } else if tx_lookup_unavailable || coverage.is_none() {
        "Not found (node currently unavailable)"
    } else {
        "Not found"
    }
}

/// Classify a unified Heartbeat search query into a transaction, block height,
/// block hash, or ambiguous 64-character hex string.
///
/// UTF-8 safe: never slices raw byte offsets without `.get(..)` or `strip_prefix`.
pub fn parse_search_query(raw: &str) -> Option<SearchQuery> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }

    // Explicit `tx:` prefix (case-insensitive) -> validate 1..=64 ASCII hex.
    if trimmed
        .get(..3)
        .is_some_and(|p| p.eq_ignore_ascii_case("tx:"))
    {
        let rest = trimmed.get(3..).unwrap_or("").trim();
        if (1..=64).contains(&rest.len())
            && rest.bytes().all(|b| b.is_ascii_hexdigit())
        {
            return Some(SearchQuery::Tx(rest.to_ascii_lowercase()));
        }
        return None;
    }

    // Explicit `block:` prefix (case-insensitive) or leading `#`.
    let explicit_block = if trimmed
        .get(..6)
        .is_some_and(|p| p.eq_ignore_ascii_case("block:"))
    {
        Some(trimmed.get(6..).unwrap_or("").trim())
    } else {
        trimmed.strip_prefix('#').map(str::trim)
    };

    if let Some(rest) = explicit_block {
        if rest.is_empty() {
            return None;
        }
        if let Some(digits) = parse_decimal_height_digits(rest) {
            if let Ok(h) = digits.parse::<u64>() {
                return Some(SearchQuery::BlockHeight(h));
            }
            return None;
        }
        if rest.len() == 64 && rest.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Some(SearchQuery::BlockHash(rest.to_ascii_lowercase()));
        }
        return None;
    }

    // Bare query (no prefix):
    // 1. Block height: valid 1..=10 digit decimal (with optional standard commas)
    //    that has 1..=7 digits, or parses as u64 <= 10_000_000 without a leading
    //    zero (so 8-char hex txid prefixes like "00001234" stay Tx).
    if let Some(digits) = parse_decimal_height_digits(trimmed) {
        if digits.len() <= 7
            || (!digits.starts_with('0')
                && digits.parse::<u64>().is_ok_and(|h| h <= 10_000_000))
        {
            if let Ok(h) = digits.parse::<u64>() {
                return Some(SearchQuery::BlockHeight(h));
            }
        }
    }

    // 2. 64-char hex without prefix -> ambiguous (could be txid or block hash).
    if trimmed.len() == 64 && trimmed.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Some(SearchQuery::AmbiguousHex64(trimmed.to_ascii_lowercase()));
    }

    // 3. 8..=63-char hex without prefix -> txid prefix.
    if (8..=63).contains(&trimmed.len())
        && trimmed.bytes().all(|b| b.is_ascii_hexdigit())
    {
        return Some(SearchQuery::Tx(trimmed.to_ascii_lowercase()));
    }

    None
}

/// UTF-8 safe percent-decoder for URL query parameter values.
fn percent_decode_param(raw: &str) -> Option<String> {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'%' if i + 2 < bytes.len() => {
                let hi = hex_nibble(bytes[i + 1]);
                let lo = hex_nibble(bytes[i + 2]);
                if let (Some(h), Some(l)) = (hi, lo) {
                    out.push((h << 4) | l);
                    i += 3;
                } else {
                    out.push(bytes[i]);
                    i += 1;
                }
            }
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8(out).ok()
}

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// Parse `?tx=...` or `?block=...` from a URL query string.
///
/// Decodes percent-encoded characters such as `%23` (`#`) and `%3A` (`:`) cleanly
/// and validates the result without raw byte-index slicing.
pub fn parse_initial_search_param(search: &str) -> Option<InitialSearchParam> {
    let query = search.strip_prefix('?').unwrap_or(search);
    for pair in query.split('&') {
        let Some((key, raw_val)) = pair.split_once('=') else {
            continue;
        };
        if key == "tx" {
            let Some(decoded) = percent_decode_param(raw_val) else {
                continue;
            };
            if let Some(norm) = normalize_tx_query(&decoded) {
                if norm.len() >= 8 {
                    return Some(InitialSearchParam::Tx(norm));
                }
            }
        } else if key == "block" {
            let Some(decoded) = percent_decode_param(raw_val) else {
                continue;
            };
            let trimmed = decoded.trim();
            let candidate = if trimmed
                .get(..6)
                .is_some_and(|p| p.eq_ignore_ascii_case("block:"))
                || trimmed.starts_with('#')
            {
                trimmed.to_string()
            } else {
                format!("block:{trimmed}")
            };
            match parse_search_query(&candidate) {
                Some(SearchQuery::BlockHeight(h)) => {
                    return Some(InitialSearchParam::Block(h.to_string()));
                }
                Some(SearchQuery::BlockHash(hash)) => {
                    return Some(InitialSearchParam::Block(hash));
                }
                _ => {}
            }
        }
    }
    None
}

/// Normalize a user-supplied txid query (trim, strip optional `tx:` prefix, lowercase,
/// validate 1..=64 ASCII hex characters).
pub fn normalize_tx_query(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    let without_prefix = if trimmed
        .get(..3)
        .is_some_and(|p| p.eq_ignore_ascii_case("tx:"))
    {
        trimmed.get(3..).unwrap_or("").trim()
    } else {
        trimmed
    };
    if without_prefix.is_empty() || without_prefix.len() > 64 {
        return None;
    }
    if !without_prefix.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    Some(without_prefix.to_ascii_lowercase())
}

/// Parse `?tx=<hex>` (or `&tx=<hex>`) from a URL query string and validate >= 8 hex chars.
pub fn parse_tx_param_from_search(search: &str) -> Option<String> {
    let query = search.strip_prefix('?').unwrap_or(search);
    for pair in query.split('&') {
        let Some((key, raw_val)) = pair.split_once('=') else {
            continue;
        };
        if key != "tx" {
            continue;
        }
        // Handle percent-encoded `tx:` prefix (`tx%3A` / `tx%3a`) if shared via URL.
        let unescaped = if raw_val
            .get(..5)
            .is_some_and(|p| p.eq_ignore_ascii_case("tx%3a"))
        {
            raw_val.get(5..).unwrap_or("")
        } else {
            raw_val
        };
        if let Some(norm) = normalize_tx_query(unescaped) {
            if norm.len() >= 8 {
                return Some(norm);
            }
        }
    }
    None
}

/// Validate a `/observatory/tx/:txid` route segment (8..=64 ASCII hex chars,
/// optional `tx:` prefix stripped, lowercased).
pub fn normalize_tx_route_param(raw: &str) -> Option<String> {
    let norm = normalize_tx_query(raw)?;
    (norm.len() >= 8).then_some(norm)
}

/// Return true when a URL query string asks to auto-open Transaction Anatomy
/// (`?tx=<id>&anatomy=1` or `&anatomy=true`).
pub fn wants_anatomy_from_search(search: &str) -> bool {
    search
        .trim_start_matches('?')
        .split('&')
        .any(|pair| pair == "anatomy=1" || pair == "anatomy=true")
}

#[derive(Serialize)]
struct CanvasSnapshotPayload<'a> {
    transactions: Vec<&'a CompactTx>,
    recent_blocks: &'a [CanonicalBlock],
    pending_blocks: &'a [PendingBlock],
    recent_confirmations: Vec<ConfirmedBlock>,
    #[serde(skip_serializing_if = "Option::is_none")]
    next_block: Option<&'a NextBlockProjection>,
    coverage: &'a Coverage,
}

/// Serialize the mirror's current state into the JSON payload expected by
/// `window.hbV2InstallSnapshot(payloadJson, isResync)`.
pub fn build_canvas_snapshot_json(mirror: &HeartbeatMirror) -> String {
    let payload = CanvasSnapshotPayload {
        transactions: mirror.ordered_members(),
        recent_blocks: mirror.recent_blocks(),
        pending_blocks: mirror.pending_blocks(),
        recent_confirmations: mirror.recent_confirmations(),
        next_block: mirror.next_block_projection(),
        coverage: mirror.coverage(),
    };
    serde_json::to_string(&payload).unwrap_or_else(|_| "{}".to_string())
}

/// Serialize an `ApplyEffect` into the JSON payload expected by `window.hbV2ApplyEffect`.
pub fn build_canvas_effect_json(effect: &ApplyEffect) -> String {
    serde_json::to_string(effect).unwrap_or_else(|_| "{}".to_string())
}

/// Map transport and coverage state into the connection badge state string.
pub fn connection_state_for_mirror(
    connected: bool,
    reconnecting: bool,
    syncing: bool,
    coverage: &Coverage,
) -> &'static str {
    if reconnecting {
        "disconnected"
    } else if syncing {
        "syncing"
    } else if !connected {
        "disconnected"
    } else if !coverage.is_complete() {
        "partial"
    } else {
        "live"
    }
}

/// Exponential backoff delay in milliseconds: `2000 * 1.5^min(retries, 8)` capped at 15,000 ms.
pub fn retry_delay_ms(retries: u32) -> i32 {
    let exp = retries.min(8) as i32;
    let raw = 2000.0 * 1.5_f64.powi(exp);
    (raw.round() as i32).min(15_000)
}

/// Fast watchdog timeout while waiting for HTTP headers or EventSource
/// handshake so a dead/restarting server still fails over quickly.
#[cfg(any(feature = "hydrate", test))]
pub(super) const SYNC_HEADERS_WATCHDOG_MS: i32 = 20_000;

/// Generous watchdog timeout once `/api/stats/heartbeat/snapshot` delivers
/// `200 OK` headers so multi-MB mempool snapshots finish downloading cleanly
/// over slow links (~50-150 kB/s) instead of abort-looping every 20 seconds.
#[cfg(any(feature = "hydrate", test))]
pub(super) const SNAPSHOT_BODY_WATCHDOG_MS: i32 = 120_000;

/// Maximum age (ms) for reusing an in-flight `window.__hbEarlySnapshot`
/// prefetch. Kept well inside the server's 10,000-event delta replay ring so
/// slow JS/WASM boots do not discard an already-streaming snapshot.
#[cfg(any(feature = "hydrate", test))]
pub(super) const EARLY_SNAPSHOT_MAX_AGE_MS: f64 = 90_000.0;

/// Return the extended body-transfer watchdog timeout once snapshot response
/// headers arrive with HTTP `200 OK`, or `None` for non-200 responses.
#[cfg(any(feature = "hydrate", test))]
pub(super) fn snapshot_body_watchdog_ms(status: u16) -> Option<i32> {
    (status == 200).then_some(SNAPSHOT_BODY_WATCHDOG_MS)
}

/// True when an in-flight early snapshot prefetch is fresh enough to reuse
/// instead of aborting and restarting from byte 0. Allows small negative clock
/// steps (up to 5 s) from NTP adjustments while rejecting NaN or stale entries.
#[cfg(any(feature = "hydrate", test))]
pub(super) fn early_snapshot_is_reusable(age_ms: f64) -> bool {
    (-5_000.0..EARLY_SNAPSHOT_MAX_AGE_MS).contains(&age_ms)
}

/// True when a watchdog or backoff retry should pass `is_resync = true` to the
/// canvas. Cold-load retries before any snapshot has been installed must stay
/// `false` so initial auto-fit zoom and first-load intro still run.
#[cfg(any(feature = "hydrate", test))]
pub(super) fn should_mark_retry_as_resync(
    has_installed_snapshot: bool,
) -> bool {
    has_installed_snapshot
}

/// Format an integer with comma thousands separators.
pub fn format_u64_commas(n: u64) -> String {
    let s = n.to_string();
    let bytes = s.as_bytes();
    bytes
        .rchunks(3)
        .rev()
        .map(|c| std::str::from_utf8(c).expect("ASCII digits are valid UTF-8"))
        .collect::<Vec<_>>()
        .join(",")
}
