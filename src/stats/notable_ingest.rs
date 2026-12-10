//! Canonical confirmed-block notable transaction ingestion & Stage 5
//! descending-chunk historical backfill (`getblock(..., 3)`).
//!
//! Keeps all Lookout v2 block-level parsing and backfill logic isolated from
//! `rpc.rs::parse_block_value` and `blocks` table mutations so Observatory
//! chart sweeps (Sweep 16) and Lookout v2 merge cleanly and can share one
//! `getblock(..., 3)` pass.

use std::collections::HashSet;
use std::sync::{Arc, Mutex};

use futures::stream::{self, StreamExt};
use rusqlite::Connection;
use serde_json::Value;

use super::daily_prices::PriceTable;
use super::db::{self, DbPool, NotableBackfillState, NotableTxInsert};
use super::error::StatsError;
use super::heartbeat_sync::TxFlags;
use super::notable::{
    self, classify_tx, extract_readable_op_return, hash_script_pubkey,
    parse_txid_bytes, primary_type_from_flags, ClassifyContext, Outpoint,
    PeelTracker, PrevoutScriptType, TxInputView, TxOutputView, TxView,
    CLASSIFIER_VERSION, TAPROOT_ACTIVATION_HEIGHT,
};
use super::rpc::BitcoinRpc;
use super::script_parse;

/// Default descending chunk size for Stage 5 historical backfill.
pub const BACKFILL_CHUNK_SIZE: u64 = 10_000;

/// Number of preceding blocks fed read-only into `PeelTracker` before each
/// descending chunk starts, so peel chains crossing chunk boundaries are warm.
pub const BACKFILL_WARMUP_BLOCKS: u64 = 144;

/// Rolling window (blocks) used for `fee_outlier`'s market-rate baseline.
pub const FEE_BASELINE_WINDOW_BLOCKS: u64 = 144;

/// Summary of reconciling one confirmed block into `notable_txs`.
#[derive(Debug, Default, Clone, Copy)]
pub struct BlockReconcileStats {
    pub height: u64,
    pub non_coinbase_txs: u64,
    pub notable_upserted: u64,
    pub tentative_removed: u64,
    pub op_return_dups_suppressed: u64,
}

/// Summary of a backfill or dry-run calibration pass.
#[derive(Debug, Default, Clone)]
pub struct BackfillReport {
    pub blocks_processed: u64,
    pub txs_scanned: u64,
    pub notable_total: u64,
    /// Counts per Lookout category:
    /// `[whale, fee_outlier, consol, fan_out, inscr, op_ret, dormant, non_standard, quantum_safe, tapscript_vm]`.
    pub by_flag: [u64; 10],
    pub op_return_dups_suppressed: u64,
}

const REPORT_FLAG_BITS: [u32; 10] = [
    TxFlags::WHALE,
    TxFlags::FEE_OUTLIER,
    TxFlags::CONSOLIDATION,
    TxFlags::FAN_OUT,
    TxFlags::LARGE_INSCRIPTION,
    TxFlags::OP_RETURN_MSG,
    TxFlags::DORMANT_COIN,
    TxFlags::NON_STANDARD,
    TxFlags::QUANTUM_SAFE,
    TxFlags::TAPSCRIPT_VM,
];

impl BackfillReport {
    pub fn record_flags(&mut self, flags_bits: u32) {
        self.notable_total += 1;
        for (idx, &bit) in REPORT_FLAG_BITS.iter().enumerate() {
            if (flags_bits & bit) != 0 {
                self.by_flag[idx] += 1;
            }
        }
    }
}

/// Compute exact half-open `[chunk_start, chunk_end)` windows descending from
/// `tip` down to `0` (`[floor, tip + 1)`, `[floor - chunk_size, floor)`, ...,
/// `[0, chunk_size)`).
///
/// Guarantees zero gaps, zero overlaps, and exact coverage of `0..=tip`.
pub fn compute_descending_chunks(tip: u64, chunk_size: u64) -> Vec<(u64, u64)> {
    let cs = chunk_size.max(1);
    let mut chunks = Vec::new();
    let mut end = tip.saturating_add(1);
    // Align first chunk_start to a multiple of `cs` (e.g. tip=977_804 -> [970_000, 977_805)).
    let first_start = (tip / cs) * cs;
    chunks.push((first_start, end));
    end = first_start;
    while end > 0 {
        let start = end.saturating_sub(cs);
        chunks.push((start, end));
        end = start;
    }
    chunks
}

/// Compute the read-only `PeelTracker` warmup range `[warmup_start, chunk_start)`
/// immediately preceding a chunk. Safely returns an empty range `(0, 0)` when
/// `chunk_start == 0`.
pub fn warmup_range_for_chunk(chunk_start: u64) -> (u64, u64) {
    (
        chunk_start.saturating_sub(BACKFILL_WARMUP_BLOCKS),
        chunk_start,
    )
}

/// Parse all non-coinbase transactions from a `getblock(hash, 3)` JSON object
/// into unified [`TxView`] structs, plus block metadata `(height, hash, time,
/// block_median_fee_rate)`.
pub fn parse_block_v3(
    block_json: &Value,
) -> Option<(u64, String, u64, f64, Vec<TxView>)> {
    let height = block_json["height"].as_u64()?;
    let hash = block_json["hash"].as_str()?.to_string();
    let timestamp = block_json["time"].as_u64()?;
    let txs_arr = block_json["tx"].as_array()?;

    let non_cb_len = txs_arr.len().saturating_sub(1);
    let mut views = Vec::with_capacity(non_cb_len);
    let mut fee_rates: Vec<f64> = Vec::with_capacity(non_cb_len);

    // Strictly skip index 0 (coinbase): excludes early 50/25 BTC subsidies and
    // BIP-30 duplicate coinbase txids.
    for tx in txs_arr.iter().skip(1) {
        let Some(view) = parse_tx_v3(tx, height) else {
            continue;
        };
        if let Some(fee) = view.fee {
            if view.vsize > 0 {
                fee_rates.push(fee as f64 / view.vsize as f64);
            }
        }
        views.push(view);
    }

    let block_median = if fee_rates.is_empty() {
        0.0
    } else {
        fee_rates.sort_unstable_by(|a, b| {
            a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal)
        });
        fee_rates[(fee_rates.len() - 1) / 2]
    };

    Some((height, hash, timestamp, block_median, views))
}

fn push_unique_reason(reasons: &mut Vec<&'static str>, code: &'static str) {
    if !reasons.contains(&code) {
        reasons.push(code);
    }
}

/// Convert a single transaction JSON entry from `getblock(..., 3)` into a
/// unified [`TxView`].
pub fn parse_tx_v3(tx: &Value, height: u64) -> Option<TxView> {
    let txid = tx["txid"].as_str()?.to_string();
    let txid_bytes = parse_txid_bytes(&txid);
    let version = tx["version"].as_i64().map(|v| v as i32);
    let size = tx["size"].as_u64().unwrap_or(0);
    let weight = tx["weight"]
        .as_u64()
        .unwrap_or_else(|| size.saturating_mul(4));
    // For both SegWit (`weight = 3 * base + total`) and legacy (`weight = 4 * total`),
    // `(weight - total) / 3` recovers the exact non-witness stripped size.
    let stripped_size = if size > 0 && weight >= size {
        (weight - size) / 3
    } else {
        size
    };
    let vsize = tx["vsize"]
        .as_u64()
        .or_else(|| tx["size"].as_u64())
        .unwrap_or(0) as u32;
    let fee = tx["fee"]
        .as_f64()
        .map(|f| (f * 100_000_000.0).round().max(0.0) as u64);

    let vins = tx["vin"].as_array();
    let input_count = vins.map_or(0, |v| v.len() as u64);
    let mut inputs = Vec::with_capacity(input_count as usize);
    let mut witness_bytes = 0u64;
    let mut max_inscription_bytes = 0u64;
    let mut inscription_mime: Option<String> = None;
    let mut pq_match: Option<script_parse::PqScriptMatch> = None;
    let mut script_fingerprints: Vec<script_parse::ScriptFingerprint> =
        Vec::new();
    let mut nonstandard_reasons: Vec<&'static str> = Vec::new();

    if let Some(vins) = vins {
        for vin in vins {
            let prev_outpoint = vin["txid"]
                .as_str()
                .and_then(parse_txid_bytes)
                .and_then(|ptxid| {
                    vin["vout"].as_u64().map(|vout| Outpoint {
                        txid: ptxid,
                        vout: vout as u32,
                    })
                });
            let prevout = &vin["prevout"];
            let prevout_spk_bytes = prevout["scriptPubKey"]["hex"]
                .as_str()
                .and_then(script_parse::decode_hex);
            let prevout_spk_hash =
                prevout_spk_bytes.as_deref().map(hash_script_pubkey);
            let prevout_value = prevout["value"]
                .as_f64()
                .map(|v| (v * 100_000_000.0).round().max(0.0) as u64);
            let prevout_height = prevout["height"].as_u64().filter(|&h| h > 0);
            let prevout_coinbase =
                prevout["generated"].as_bool().unwrap_or(false);
            let prevout_script_type = prevout["scriptPubKey"]["type"]
                .as_str()
                .map(PrevoutScriptType::from_core_type);

            let scriptsig_hex = vin["scriptSig"]["hex"].as_str().unwrap_or("");
            let scriptsig_bytes = if !scriptsig_hex.is_empty() {
                script_parse::decode_hex(scriptsig_hex).unwrap_or_default()
            } else {
                Vec::new()
            };
            if !scriptsig_bytes.is_empty()
                && (scriptsig_bytes.len()
                    > notable::MAX_STANDARD_SCRIPTSIG_BYTES
                    || !script_parse::is_push_only_script(&scriptsig_bytes))
            {
                push_unique_reason(
                    &mut nonstandard_reasons,
                    "scriptsig_policy",
                );
            }
            if let Some(ref prev_spk) = prevout_spk_bytes {
                if script_parse::is_spending_unknown_witness(
                    prev_spk,
                    &scriptsig_bytes,
                ) {
                    push_unique_reason(
                        &mut nonstandard_reasons,
                        "unknown_witness_v",
                    );
                }
            }

            let wit_opt = vin["txinwitness"].as_array();
            let has_witness = wit_opt.is_some_and(|w| !w.is_empty());
            let is_p2pk_scriptsig = !has_witness
                && script_parse::is_p2pk_scriptsig(&scriptsig_bytes);

            inputs.push(TxInputView {
                prev_outpoint,
                prevout_spk_hash,
                prevout_value,
                prevout_height,
                prevout_coinbase,
                prevout_script_type,
                is_p2pk_scriptsig,
            });

            if let Some(wit) = wit_opt {
                let mut hex_items: Vec<&str> = Vec::with_capacity(wit.len());
                for item in wit {
                    if let Some(h) = item.as_str() {
                        witness_bytes += (h.len() as u64) / 2;
                        hex_items.push(h);
                    }
                }

                // Ordinals inscription envelope inspection (Taproot+).
                if height >= TAPROOT_ACTIVATION_HEIGHT && hex_items.len() >= 2 {
                    for env in script_parse::parse_inscriptions_from_witness_hex(
                        &hex_items,
                    ) {
                        let pb = env.payload_bytes as u64;
                        if pb > max_inscription_bytes {
                            max_inscription_bytes = pb;
                            inscription_mime = env.content_type;
                        }
                    }
                }

                // Taproot script-path / annex / OP_SUCCESS / PQ inspection.
                if prevout_script_type == Some(PrevoutScriptType::P2tr)
                    && hex_items.len() >= 2
                {
                    let mut eff_len = hex_items.len();
                    if hex_items.last().is_some_and(|h| {
                        h.len() >= 2
                            && h.as_bytes()[0..2].eq_ignore_ascii_case(b"50")
                    }) {
                        push_unique_reason(
                            &mut nonstandard_reasons,
                            "taproot_annex",
                        );
                        eff_len -= 1;
                    }
                    if eff_len >= 2 {
                        let ctrl_hex = hex_items[eff_len - 1];
                        let ctrl_len = ctrl_hex.len() / 2;
                        if ctrl_hex.is_ascii()
                            && ctrl_hex.len().is_multiple_of(2)
                            && ctrl_len >= 33
                            && (ctrl_len - 33).is_multiple_of(32)
                            && (ctrl_len - 33) / 32 <= 128
                        {
                            if let Some(prefix) = ctrl_hex.get(..2) {
                                if let Ok(first_byte) =
                                    u8::from_str_radix(prefix, 16)
                                {
                                    let leaf_ver = first_byte & 0xfe;
                                    if leaf_ver != 0xc0 {
                                        push_unique_reason(
                                            &mut nonstandard_reasons,
                                            "unknown_tapleaf",
                                        );
                                    } else {
                                        let script_hex = hex_items[eff_len - 2];
                                        if let Some(leaf_script) =
                                            script_parse::decode_hex(script_hex)
                                        {
                                            if script_parse::tapscript_has_op_success(
                                                &leaf_script,
                                            ) {
                                                push_unique_reason(
                                                    &mut nonstandard_reasons,
                                                    "op_success",
                                                );
                                            }
                                            if leaf_script.len() >= 300 {
                                                if let Some(fp) =
                                                    script_parse::classify_and_fingerprint_pq_script(
                                                        &leaf_script,
                                                        script_parse::ScriptContext::Tapscript,
                                                    )
                                                {
                                                    script_parse::update_pq_match(
                                                        &mut pq_match,
                                                        fp.pq_match,
                                                    );
                                                    script_parse::push_unique_fingerprint(
                                                        &mut script_fingerprints,
                                                        fp,
                                                    );
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }

                // Native P2WSH or P2SH-wrapped P2WSH policy & PQ script inspection.
                let is_p2sh_p2wsh = prevout_script_type
                    == Some(PrevoutScriptType::P2sh)
                    && scriptsig_bytes.len() == 35
                    && scriptsig_bytes[0] == 0x22
                    && scriptsig_bytes[1] == 0x00
                    && scriptsig_bytes[2] == 0x20;
                if (prevout_script_type == Some(PrevoutScriptType::P2wsh)
                    || is_p2sh_p2wsh)
                    && !hex_items.is_empty()
                {
                    let stack_items = hex_items.len() - 1;
                    let ws_hex = hex_items[stack_items];
                    let ws_len = ws_hex.len() / 2;
                    let item_too_large =
                        hex_items[..stack_items].iter().any(|h| {
                            h.len() / 2
                                > notable::MAX_STANDARD_P2WSH_STACK_ITEM_SIZE
                        });
                    if ws_len > notable::MAX_STANDARD_P2WSH_SCRIPT_SIZE
                        || stack_items > notable::MAX_STANDARD_P2WSH_STACK_ITEMS
                        || item_too_large
                    {
                        push_unique_reason(
                            &mut nonstandard_reasons,
                            "p2wsh_policy",
                        );
                    }
                    if ws_len >= 300 {
                        if let Some(ws_bytes) = script_parse::decode_hex(ws_hex)
                        {
                            if let Some(fp) =
                                script_parse::classify_and_fingerprint_pq_script(
                                    &ws_bytes,
                                    script_parse::ScriptContext::P2wsh,
                                )
                            {
                                script_parse::update_pq_match(
                                    &mut pq_match,
                                    fp.pq_match,
                                );
                                script_parse::push_unique_fingerprint(
                                    &mut script_fingerprints,
                                    fp,
                                );
                            }
                        }
                    }
                }
            } else if prevout_script_type == Some(PrevoutScriptType::P2sh)
                && scriptsig_bytes.len() >= 300
            {
                if let Some(redeem) =
                    super::script_templates::last_push_slice(&scriptsig_bytes)
                {
                    if redeem.len() >= 300 {
                        if let Some(fp) =
                            script_parse::classify_and_fingerprint_pq_script(
                                redeem,
                                script_parse::ScriptContext::P2sh,
                            )
                        {
                            script_parse::update_pq_match(
                                &mut pq_match,
                                fp.pq_match,
                            );
                            script_parse::push_unique_fingerprint(
                                &mut script_fingerprints,
                                fp,
                            );
                        }
                    }
                }
            }
        }
    }

    let vouts = tx["vout"].as_array();
    let output_count = vouts.map_or(0, |v| v.len() as u64);
    let mut outputs = Vec::with_capacity(output_count as usize);
    let mut total_value = 0u64;
    let mut max_output_value = 0u64;
    let mut value_output_count = 0u64;
    let mut non_dust_output_count = 0u64;
    let mut op_return_text: Option<String> = None;

    if let Some(vouts) = vouts {
        for (idx, vout) in vouts.iter().enumerate() {
            let sats = vout["value"]
                .as_f64()
                .map(|v| (v * 100_000_000.0).round().max(0.0) as u64)
                .unwrap_or(0);
            let spk_bytes = vout["scriptPubKey"]["hex"]
                .as_str()
                .and_then(script_parse::decode_hex)
                .unwrap_or_default();
            let is_op_return = spk_bytes.first() == Some(&0x6a);
            let spk_hash = hash_script_pubkey(&spk_bytes);

            total_value = total_value.saturating_add(sats);
            if sats > max_output_value {
                max_output_value = sats;
            }
            if sats > 0 {
                value_output_count += 1;
            }
            if !is_op_return && sats >= notable::FAN_OUT_MIN_AVG_SATS {
                non_dust_output_count += 1;
            }

            if is_op_return && op_return_text.is_none() {
                op_return_text = extract_readable_op_return(&spk_bytes, height);
            }

            // Output scriptPubKey standardness (dust and >83 B OP_RETURN excluded).
            match script_parse::classify_output_standardness(&spk_bytes) {
                script_parse::OutputStandardness::Standard => {}
                script_parse::OutputStandardness::BareMultisigOver3(_) => {
                    push_unique_reason(
                        &mut nonstandard_reasons,
                        "bare_multisig_gt3",
                    );
                }
                script_parse::OutputStandardness::NonStandardScript => {
                    push_unique_reason(
                        &mut nonstandard_reasons,
                        "nonstandard_script",
                    );
                }
            }

            // Bare output PQ script check (e.g. direct hash-sig output >= 300 B).
            if !is_op_return && spk_bytes.len() >= 300 {
                if let Some(fp) =
                    script_parse::classify_and_fingerprint_pq_script(
                        &spk_bytes,
                        script_parse::ScriptContext::Bare,
                    )
                {
                    script_parse::update_pq_match(&mut pq_match, fp.pq_match);
                    script_parse::push_unique_fingerprint(
                        &mut script_fingerprints,
                        fp,
                    );
                }
            }

            outputs.push(TxOutputView {
                vout: vout["n"].as_u64().unwrap_or(idx as u64) as u32,
                value: sats,
                spk_hash,
                is_op_return,
            });
        }
    }

    Some(TxView {
        txid,
        txid_bytes,
        inputs,
        outputs,
        value: total_value,
        max_output_value,
        value_output_count,
        non_dust_output_count,
        input_count,
        output_count,
        fee,
        vsize,
        witness_bytes,
        max_inscription_bytes,
        inscription_mime,
        op_return_text,
        protocol_flags: 0,
        version,
        weight,
        stripped_size,
        is_confirmed: true,
        pq_match,
        script_fingerprints,
        nonstandard_reasons,
    })
}

/// Compute the effective fee-rate baseline for a confirmed block.
///
/// For blocks with `>= 20` non-coinbase txs, uses `max(rolling_144_median,
/// block_median)` so sudden 1-block demand spikes (like Block 840,000 Runes
/// halving) don't false-flag normal high-fee txs while tiny 1-3 tx blocks stay
/// anchored to the rolling 144-block median.
pub fn effective_fee_baseline(
    rolling_144_median: f64,
    block_median: f64,
    non_coinbase_tx_count: usize,
) -> f64 {
    if non_coinbase_tx_count >= 20 {
        rolling_144_median.max(block_median)
    } else {
        rolling_144_median
    }
}

/// Classify every non-coinbase transaction in a parsed block, applying
/// per-block `op_return_msg` duplicate suppression:
///
/// - The first tx carrying a given `op_return_text` in the block keeps
///   `TxFlags::OP_RETURN_MSG`.
/// - Subsequent txs in the same block with the exact same `op_return_text`
///   have `TxFlags::OP_RETURN_MSG` cleared; if they still carry another flag
///   (e.g. `WHALE`, `FEE_OUTLIER`), they are preserved with their remaining
///   flags and recomputed `primary_type`.
pub fn classify_block_views(
    views: &[TxView],
    height: u64,
    price_usd: f64,
    baseline_sat_vb: f64,
    peel_tracker: &mut PeelTracker,
) -> (Vec<(usize, notable::Classification)>, u64) {
    let ctx = ClassifyContext {
        height,
        price_usd,
        baseline_sat_vb,
    };

    // Track txids whose outputs are spent by another tx in the same block so
    // confirmed CPFP / 1P1C 0-fee parents are never misflagged as `zero_fee_solo`.
    let spent_in_block: HashSet<[u8; 32]> =
        if height >= notable::NONSTANDARD_ZERO_FEE_MIN_HEIGHT {
            let mut set = HashSet::new();
            for v in views {
                for inp in &v.inputs {
                    if let Some(op) = inp.prev_outpoint {
                        set.insert(op.txid);
                    }
                }
            }
            set
        } else {
            HashSet::new()
        };

    let mut seen_op_returns: HashSet<String> = HashSet::new();
    let mut results = Vec::new();
    let mut dups_suppressed = 0u64;

    for (idx, view) in views.iter().enumerate() {
        let is_zero_fee_solo = view.is_confirmed
            && height >= notable::NONSTANDARD_ZERO_FEE_MIN_HEIGHT
            && view.fee == Some(0)
            && !view
                .txid_bytes
                .is_some_and(|id| spent_in_block.contains(&id));

        let mut cls = if is_zero_fee_solo
            && !view.nonstandard_reasons.contains(&"zero_fee_solo")
        {
            let mut patched = view.clone();
            patched.nonstandard_reasons.push("zero_fee_solo");
            classify_tx(&patched, &ctx, Some(peel_tracker))
        } else {
            classify_tx(view, &ctx, Some(peel_tracker))
        };
        if cls.flags.op_return_msg {
            if let Some(ref text) = view.op_return_text {
                if !seen_op_returns.insert(text.clone()) {
                    // Duplicate OP_RETURN text in this block: clear ONLY the
                    // OP_RETURN_MSG bit so multi-flag txs are never dropped.
                    cls.flags.op_return_msg = false;
                    cls.flags_bits &= !TxFlags::OP_RETURN_MSG;
                    cls.primary_type = primary_type_from_flags(cls.flags_bits);
                    dups_suppressed += 1;
                }
            }
        }
        if cls.flags_bits != 0 {
            results.push((idx, cls));
        }
    }

    (results, dups_suppressed)
}

/// Canonical confirmed-block reconciliation into SQLite `notable_txs`.
///
/// Runs inside a single SQLite transaction per block:
/// 1. Upserts every tx flagged by Lookout v2 (`classifier_version = 2`).
/// 2. Deletes any unconfirmed tentative ZMQ row in `notable_txs` whose txid
///    confirmed in this block without qualifying under canonical v2.
pub fn reconcile_confirmed_block_v3(
    conn: &Connection,
    block_json: &Value,
    price_usd: f64,
    rolling_144_median: f64,
    peel_tracker: &mut PeelTracker,
) -> Result<BlockReconcileStats, StatsError> {
    let (height, hash, timestamp, block_median, views) =
        parse_block_v3(block_json).ok_or_else(|| {
            StatsError::Rpc("malformed getblock verbosity-3 payload".into())
        })?;

    let baseline =
        effective_fee_baseline(rolling_144_median, block_median, views.len());
    let (flagged, op_return_dups_suppressed) =
        classify_block_views(&views, height, price_usd, baseline, peel_tracker);

    let flagged_indices: HashSet<usize> =
        flagged.iter().map(|(i, _)| *i).collect();

    let tx = conn.unchecked_transaction()?;
    let mut notable_upserted = 0u64;
    for (idx, cls) in &flagged {
        let v = &views[*idx];
        db::upsert_notable_tx(
            &tx,
            &NotableTxInsert {
                txid: &v.txid,
                notable_type: cls.primary_type.unwrap_or(""),
                flags: cls.flags_bits,
                fee: v.fee.unwrap_or(0),
                vsize: v.vsize,
                value: v.value,
                max_output_value: v.max_output_value,
                value_usd: cls.value_usd,
                effective_value: cls.effective_value,
                effective_value_usd: cls.effective_value_usd,
                matched_output_value: cls.matched_output_value,
                input_count: v.input_count,
                output_count: v.output_count,
                witness_bytes: v.witness_bytes,
                inscription_bytes: v.max_inscription_bytes,
                inscription_mime: v.inscription_mime.as_deref(),
                op_return_text: v.op_return_text.as_deref(),
                first_seen: timestamp,
                confirmed_height: Some(height),
                confirmed_at: Some(timestamp),
                confirmed_hash: Some(&hash),
                classifier_version: CLASSIFIER_VERSION,
                coin_age_blocks: cls.coin_age_blocks,
                nonstandard_reason: cls.nonstandard_reason.as_deref(),
                detail_meta: cls.detail_meta.as_deref(),
            },
        )?;
        notable_upserted += 1;
    }

    // Reconcile non-flagged txs in this canonical confirmed block: removes
    // false-tentative ZMQ rows (even if `block_jobs` already stamped
    // confirmed_height seconds earlier) AND stale legacy v1 rows during
    // historical backfill.
    let mut tentative_removed = 0u64;
    if !views.is_empty() {
        let mut del_stmt =
            tx.prepare_cached("DELETE FROM notable_txs WHERE txid = ?1")?;
        for (idx, v) in views.iter().enumerate() {
            if !flagged_indices.contains(&idx) {
                tentative_removed +=
                    del_stmt.execute(rusqlite::params![&v.txid])? as u64;
            }
        }
    }

    for v in &views {
        for fp in &v.script_fingerprints {
            db::record_script_template_observation(
                &tx,
                fp,
                &v.txid,
                Some(height),
                timestamp,
            )?;
        }
    }

    tx.commit()?;

    Ok(BlockReconcileStats {
        height,
        non_coinbase_txs: views.len() as u64,
        notable_upserted,
        tentative_removed,
        op_return_dups_suppressed,
    })
}

/// Resolve the BTC/USD price for classifying a confirmed block: uses spot
/// `live_price_usd` only for blocks within the last 24h, otherwise looks up
/// the deterministic historical `PriceTable`.
fn resolve_block_price_usd(
    conn: &Connection,
    block_ts: u64,
    live_price_usd: f64,
) -> f64 {
    let now_unix = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let is_recent_block =
        block_ts > 0 && now_unix.saturating_sub(block_ts) <= 86_400;
    if live_price_usd > 0.0 && is_recent_block {
        live_price_usd
    } else {
        PriceTable::load(conn)
            .ok()
            .map(|t| t.price_at(block_ts))
            .unwrap_or(0.0)
    }
}

/// Shared classification step for a pre-parsed [`ParsedLiveBlockV3`]: locks
/// `peel_tracker` ONLY for the in-memory classification pass (never across
/// SQLite locks), then returns `(flagged, non_flagged_txids, dups_suppressed)`.
fn classify_parsed_live_block<'a>(
    parsed: &'a super::typed_block_v3::ParsedLiveBlockV3,
    price_usd: f64,
    rolling_144_median: f64,
    peel_tracker: &Arc<Mutex<PeelTracker>>,
) -> (Vec<(usize, notable::Classification)>, Vec<&'a str>, u64) {
    let baseline = effective_fee_baseline(
        rolling_144_median,
        parsed.block_median_fee_rate,
        parsed.tx_views.len(),
    );
    let (flagged, dups) = {
        let mut tracker = peel_tracker
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        classify_block_views(
            &parsed.tx_views,
            parsed.block.height,
            price_usd,
            baseline,
            &mut tracker,
        )
    };
    let flagged_indices: HashSet<usize> =
        flagged.iter().map(|(i, _)| *i).collect();
    let non_flagged_txids: Vec<&'a str> = parsed
        .tx_views
        .iter()
        .enumerate()
        .filter(|(idx, _)| !flagged_indices.contains(idx))
        .map(|(_, v)| v.txid.as_str())
        .collect();
    (flagged, non_flagged_txids, dups)
}

fn build_notable_inserts<'a>(
    parsed: &'a super::typed_block_v3::ParsedLiveBlockV3,
    flagged: &'a [(usize, notable::Classification)],
) -> Vec<NotableTxInsert<'a>> {
    let height = parsed.block.height;
    let timestamp = parsed.block.time;
    let hash = parsed.block.hash.as_str();
    flagged
        .iter()
        .map(|(idx, cls)| {
            let v = &parsed.tx_views[*idx];
            NotableTxInsert {
                txid: &v.txid,
                notable_type: cls.primary_type.unwrap_or(""),
                flags: cls.flags_bits,
                fee: v.fee.unwrap_or(0),
                vsize: v.vsize,
                value: v.value,
                max_output_value: v.max_output_value,
                value_usd: cls.value_usd,
                effective_value: cls.effective_value,
                effective_value_usd: cls.effective_value_usd,
                matched_output_value: cls.matched_output_value,
                input_count: v.input_count,
                output_count: v.output_count,
                witness_bytes: v.witness_bytes,
                inscription_bytes: v.max_inscription_bytes,
                inscription_mime: v.inscription_mime.as_deref(),
                op_return_text: v.op_return_text.as_deref(),
                first_seen: timestamp,
                confirmed_height: Some(height),
                confirmed_at: Some(timestamp),
                confirmed_hash: Some(hash),
                classifier_version: CLASSIFIER_VERSION,
                coin_age_blocks: cls.coin_age_blocks,
                nonstandard_reason: cls.nonstandard_reason.as_deref(),
                detail_meta: cls.detail_meta.as_deref(),
            }
        })
        .collect()
}

/// Persist all confirmed structural script template observations from a parsed
/// block inside one `BEGIN IMMEDIATE` transaction (never racing with ZMQ or
/// backfill writers), stamp the rarest headline template hash onto
/// `notable_txs.detail_meta`, and sync outcomes into the live in-memory
/// [`TemplateRegistry`] *after* commit (never holding `RwLock` across SQLite).
fn persist_confirmed_script_templates(
    conn: &Connection,
    height: u64,
    timestamp: u64,
    views: &[TxView],
    template_registry: Option<
        &Arc<std::sync::RwLock<super::script_templates::TemplateRegistry>>,
    >,
) {
    let has_any = views.iter().any(|v| !v.script_fingerprints.is_empty());
    if !has_any {
        return;
    }

    let mut recorded: Vec<(
        &super::script_parse::ScriptFingerprint,
        &str,
        db::TemplateObservationOutcome,
    )> = Vec::new();

    let tx_res: rusqlite::Result<()> = (|| {
        let tx = rusqlite::Transaction::new_unchecked(
            conn,
            rusqlite::TransactionBehavior::Immediate,
        )?;
        for v in views {
            if v.script_fingerprints.is_empty() {
                continue;
            }
            let mut best_headline: Option<(
                &super::script_parse::ScriptFingerprint,
                u64,
            )> = None;
            for fp in &v.script_fingerprints {
                let outcome = db::record_script_template_observation(
                    &tx,
                    fp,
                    &v.txid,
                    Some(height),
                    timestamp,
                )?;
                let is_better = match best_headline {
                    None => true,
                    Some((cur_fp, cur_seen)) => {
                        (
                            outcome.seen_count,
                            !fp.pq_match.family.is_quantum_safe(),
                            std::cmp::Reverse(fp.pq_match.script_bytes),
                        ) < (
                            cur_seen,
                            !cur_fp.pq_match.family.is_quantum_safe(),
                            std::cmp::Reverse(cur_fp.pq_match.script_bytes),
                        )
                    }
                };
                if is_better {
                    best_headline = Some((fp, outcome.seen_count));
                }
                recorded.push((fp, v.txid.as_str(), outcome));
            }
            if let Some((headline, _)) = best_headline {
                db::stamp_notable_template_hash(
                    &tx,
                    &v.txid,
                    &headline.template_hash,
                )?;
            }
        }
        tx.commit()
    })();

    if let Err(e) = tx_res {
        tracing::warn!(
            height,
            error = %e,
            "Failed to record confirmed script template observations"
        );
        return;
    }

    if let Some(reg) = template_registry {
        if let Ok(mut guard) = reg.write() {
            for (fp, txid, outcome) in &recorded {
                guard.sync_observation(
                    fp,
                    txid,
                    Some(height),
                    timestamp,
                    outcome,
                );
            }
        }
    }
}

/// Atomically persist a newly polled live block (`blocks` +
/// `block_extended_stats` + `notable_txs` + `daily_blocks` +
/// `daily_extended_stats`) in ONE single `BEGIN IMMEDIATE` transaction.
pub fn commit_parsed_live_block_atomic(
    conn: &Connection,
    parsed: &super::typed_block_v3::ParsedLiveBlockV3,
    live_price_usd: f64,
    peel_tracker: &Arc<Mutex<PeelTracker>>,
    template_registry: Option<
        &Arc<std::sync::RwLock<super::script_templates::TemplateRegistry>>,
    >,
) -> Result<BlockReconcileStats, StatsError> {
    if parsed.extended.is_none() {
        tracing::error!(
            "BlockExtendedStats: getblock(v3) at height {} missing vin.prevout; skipping extended stats upsert",
            parsed.block.height
        );
    }
    let rolling_med = db::query_rolling_median_fee_rate(
        conn,
        parsed.block.height,
        FEE_BASELINE_WINDOW_BLOCKS,
    )
    .unwrap_or(0.0);
    let price_usd =
        resolve_block_price_usd(conn, parsed.block.time, live_price_usd);

    let (flagged, non_flagged_txids, op_return_dups_suppressed) =
        classify_parsed_live_block(
            parsed,
            price_usd,
            rolling_med,
            peel_tracker,
        );
    let inserts = build_notable_inserts(parsed, &flagged);

    let (notable_upserted, tentative_removed) = db::commit_live_block_atomic(
        conn,
        &parsed.block,
        parsed.extended.as_ref(),
        &inserts,
        &non_flagged_txids,
    )?;

    persist_confirmed_script_templates(
        conn,
        parsed.block.height,
        parsed.block.time,
        &parsed.tx_views,
        template_registry,
    );

    Ok(BlockReconcileStats {
        height: parsed.block.height,
        non_coinbase_txs: parsed.tx_views.len() as u64,
        notable_upserted,
        tentative_removed,
        op_return_dups_suppressed,
    })
}

/// Atomically persist `block_extended_stats` + `notable_txs` +
/// `daily_extended_stats` for an already-inserted block (reorgs, healing,
/// cache-hit fallback).
pub fn commit_parsed_reconciled_block_atomic(
    conn: &Connection,
    parsed: &super::typed_block_v3::ParsedLiveBlockV3,
    price_usd: f64,
    peel_tracker: &Arc<Mutex<PeelTracker>>,
    template_registry: Option<
        &Arc<std::sync::RwLock<super::script_templates::TemplateRegistry>>,
    >,
) -> Result<BlockReconcileStats, StatsError> {
    if parsed.extended.is_none() {
        tracing::error!(
            "BlockExtendedStats: getblock(v3) at height {} missing vin.prevout; skipping extended stats upsert",
            parsed.block.height
        );
    }
    let rolling_med = db::query_rolling_median_fee_rate(
        conn,
        parsed.block.height,
        FEE_BASELINE_WINDOW_BLOCKS,
    )
    .unwrap_or(0.0);

    let (flagged, non_flagged_txids, op_return_dups_suppressed) =
        classify_parsed_live_block(
            parsed,
            price_usd,
            rolling_med,
            peel_tracker,
        );
    let inserts = build_notable_inserts(parsed, &flagged);

    let (notable_upserted, tentative_removed) =
        db::commit_reconciled_block_atomic(
            conn,
            parsed.block.time,
            parsed.extended.as_ref(),
            &inserts,
            &non_flagged_txids,
        )?;

    persist_confirmed_script_templates(
        conn,
        parsed.block.height,
        parsed.block.time,
        &parsed.tx_views,
        template_registry,
    );

    Ok(BlockReconcileStats {
        height: parsed.block.height,
        non_coinbase_txs: parsed.tx_views.len() as u64,
        notable_upserted,
        tentative_removed,
        op_return_dups_suppressed,
    })
}

/// Live tip reconciliation entry point called from `ingest::poll_new_blocks`
/// (cache-hit/catch-up fallback), `ingest::verify_recent_blocks`, and
/// `heal_recent_missing_extended_stats`. Fetches `getblock(hash, 3)` once via
/// the lean typed `RawBlockV3` path and atomically commits
/// `block_extended_stats` + `notable_txs` + `daily_extended_stats`.
pub async fn reconcile_live_block(
    rpc: &BitcoinRpc,
    pool: &DbPool,
    height: u64,
    hash: &str,
    live_price_usd: f64,
    peel_tracker: &Arc<Mutex<PeelTracker>>,
    template_registry: Option<
        &Arc<std::sync::RwLock<super::script_templates::TemplateRegistry>>,
    >,
) {
    // Retry transient RPC hiccups so live tip blocks don't leave permanent
    // holes in `block_extended_stats` or `notable_txs`.
    let mut parsed_opt = None;
    for attempt in 1..=3u32 {
        match rpc.fetch_parsed_block_v3_by_hash(hash).await {
            Ok(p) => {
                parsed_opt = Some(p);
                break;
            }
            Err(e) => {
                tracing::warn!(
                    "Lookout v2: getblock(v3) failed at height {height} (attempt {attempt}/3): {e}"
                );
                if attempt < 3 {
                    tokio::time::sleep(std::time::Duration::from_millis(
                        500 * u64::from(attempt),
                    ))
                    .await;
                }
            }
        }
    }
    let Some(parsed) = parsed_opt else {
        return;
    };

    let pool = pool.clone();
    let peel_tracker = Arc::clone(peel_tracker);
    let template_registry = template_registry.cloned();
    let _ = tokio::task::spawn_blocking(move || {
        let conn = match pool.get() {
            Ok(c) => c,
            Err(e) => {
                tracing::warn!(
                    "Lookout v2: DB pool error at height {height}: {e}"
                );
                return;
            }
        };
        let price_usd =
            resolve_block_price_usd(&conn, parsed.block.time, live_price_usd);
        match commit_parsed_reconciled_block_atomic(
            &conn,
            &parsed,
            price_usd,
            &peel_tracker,
            template_registry.as_ref(),
        ) {
            Ok(stats) => {
                if stats.notable_upserted > 0 || stats.tentative_removed > 0 {
                    tracing::info!(
                        "Lookout v2 block #{height}: upserted {} notable txs, removed {} tentative, suppressed {} dup op_returns",
                        stats.notable_upserted,
                        stats.tentative_removed,
                        stats.op_return_dups_suppressed,
                    );
                }
            }
            Err(e) => {
                tracing::warn!(
                    "Lookout v2 reconcile failed at height {height}: {e}"
                );
            }
        }
    })
    .await;
}

/// Warm up the live `PeelTracker` from the last `warmup_blocks` confirmed
/// blocks on startup so active peel chains survive daemon restarts.
/// Uses the lean typed `RawBlockV3` path to avoid 100× untyped JSON trees.
pub async fn warmup_live_peel_tracker(
    rpc: &BitcoinRpc,
    pool: &DbPool,
    peel_tracker: &Arc<Mutex<PeelTracker>>,
    warmup_blocks: u64,
) {
    let tip = {
        let pool = pool.clone();
        tokio::task::spawn_blocking(move || {
            pool.get()
                .ok()
                .and_then(|c| db::max_height(&c).ok().flatten())
        })
        .await
        .ok()
        .flatten()
    };
    let Some(tip) = tip.filter(|&h| h > 0) else {
        return;
    };
    let start = tip.saturating_sub(warmup_blocks.saturating_sub(1));
    let (prices, missing_ext) = {
        let pool = pool.clone();
        tokio::task::spawn_blocking(move || match pool.get() {
            Ok(c) => (
                PriceTable::load(&c).unwrap_or_default(),
                db::query_missing_extended_stats_heights(&c, start, tip)
                    .unwrap_or_default(),
            ),
            Err(_) => (PriceTable::default(), HashSet::new()),
        })
        .await
        .unwrap_or_else(|_| (PriceTable::default(), HashSet::new()))
    };
    let prices = Arc::new(prices);

    let mut stream = stream::iter(start..=tip)
        .map(|h| async move {
            let hash = match rpc.get_block_hash(h).await {
                Ok(bh) => bh,
                Err(e) => return (h, Err(e)),
            };
            (h, rpc.fetch_parsed_block_v3_by_hash(&hash).await)
        })
        .buffered(1);

    let mut warmed = 0u64;
    let mut healed = 0u64;
    while let Some((h, res)) = stream.next().await {
        if let Ok(parsed) = res {
            let needs_heal = missing_ext.contains(&h);
            let pool = pool.clone();
            let peel_tracker = Arc::clone(peel_tracker);
            let prices = Arc::clone(&prices);
            let step = tokio::task::spawn_blocking(move || {
                let price = prices.price_at(parsed.block.time);
                if needs_heal {
                    if let Ok(conn) = pool.get() {
                        let did_heal = match commit_parsed_reconciled_block_atomic(
                            &conn,
                            &parsed,
                            price,
                            &peel_tracker,
                            None,
                        ) {
                            Ok(_) => true,
                            Err(e) => {
                                tracing::warn!(
                                    "Startup heal: Lookout v2 atomic reconcile failed at #{h}: {e}"
                                );
                                false
                            }
                        };
                        return (true, did_heal);
                    }
                }
                let mut tracker = peel_tracker
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                for v in &parsed.tx_views {
                    tracker.observe_warmup_tx(v, price);
                }
                (true, false)
            })
            .await
            .unwrap_or((false, false));
            if step.0 {
                warmed += 1;
            }
            if step.1 {
                healed += 1;
            }
        }
    }
    let tracked_len = peel_tracker
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .len();
    tracing::info!(
        "Lookout v2: warmed PeelTracker over {warmed} blocks ({start}..={tip}, healed {healed} missing extended/notable blocks, {tracked_len} tracked outputs)",
    );
}

/// Periodically heal any recent blocks missing from `block_extended_stats`
/// (e.g. after a transient RPC outage during live reconciliation, D6).
pub async fn heal_recent_missing_extended_stats(
    rpc: &BitcoinRpc,
    pool: &DbPool,
    peel_tracker: &Arc<Mutex<PeelTracker>>,
    template_registry: Option<
        &Arc<std::sync::RwLock<super::script_templates::TemplateRegistry>>,
    >,
    live_price_usd: f64,
    lookback_blocks: u64,
) {
    let missing: Vec<(u64, String)> = {
        let pool = pool.clone();
        tokio::task::spawn_blocking(move || {
            let Ok(conn) = pool.get() else {
                return Vec::new();
            };
            let Some(tip) = db::max_height(&conn).ok().flatten() else {
                return Vec::new();
            };
            if tip == 0 {
                return Vec::new();
            }
            let start = tip.saturating_sub(lookback_blocks);
            let heights =
                db::query_missing_extended_stats_heights(&conn, start, tip)
                    .unwrap_or_default();
            let mut sorted: Vec<u64> = heights.into_iter().collect();
            sorted.sort_unstable();
            sorted.truncate(24); // cap RPC work per 5m tick
            sorted
                .into_iter()
                .filter_map(|h| {
                    db::query_block_hash(&conn, h)
                        .ok()
                        .flatten()
                        .map(|hash| (h, hash))
                })
                .collect()
        })
        .await
        .unwrap_or_default()
    };

    if missing.is_empty() {
        return;
    }

    tracing::info!(
        "Lookout v2: healing {} recent block(s) missing block_extended_stats",
        missing.len()
    );
    for (height, hash) in missing {
        reconcile_live_block(
            rpc,
            pool,
            height,
            &hash,
            live_price_usd,
            peel_tracker,
            template_registry,
        )
        .await;
    }
}

/// Stage 5 descending-chunk chronological backfill engine.
///
/// Processes descending [`BACKFILL_CHUNK_SIZE`]-block windows (`[970k..tip+1)`,
/// `[960k..970k)`, ..., `[0..10k)`), walking **forward** inside each chunk
/// after a [`BACKFILL_WARMUP_BLOCKS`]-block read-only `PeelTracker` warmup
/// immediately before `chunk_start`.
///
/// - When `dry_run == true`, performs no SQLite writes and returns the
///   accumulated [`BackfillReport`].
/// - Checkpoints `notable_backfill_state` after each completed chunk so the
///   sweep can be paused and resumed cleanly with zero duplicate/missed heights.
pub async fn run_chunked_backfill(
    rpc: &BitcoinRpc,
    conn: &Connection,
    prices: &PriceTable,
    tip: u64,
    chunk_size: u64,
    rpc_concurrency: usize,
    dry_run: bool,
) -> Result<BackfillReport, StatsError> {
    let conc = rpc_concurrency.clamp(1, 16);
    let existing = if dry_run {
        None
    } else {
        db::get_notable_backfill_state(conn)?
    };

    let (tip_at_start, resume_end) = match existing {
        Some(s) if s.classifier_version == CLASSIFIER_VERSION => {
            if s.next_chunk_end == 0 {
                tracing::info!(
                    "Lookout v2 backfill already complete for tip {} (v{})",
                    s.tip_at_start,
                    s.classifier_version
                );
                return Ok(BackfillReport::default());
            }
            (s.tip_at_start, s.next_chunk_end)
        }
        _ => (tip, tip.saturating_add(1)),
    };

    let chunks: Vec<(u64, u64)> =
        compute_descending_chunks(tip_at_start, chunk_size)
            .into_iter()
            .filter(|&(_start, end)| end <= resume_end)
            .collect();

    let mut report = BackfillReport::default();

    for (chunk_start, chunk_end) in chunks {
        let (warmup_start, warmup_end) = warmup_range_for_chunk(chunk_start);
        tracing::info!(
            "Lookout v2 chunk [{chunk_start}, {chunk_end}) (warmup [{warmup_start}, {warmup_end}))"
        );

        let mut tracker = PeelTracker::with_default_capacity();

        // 1. Read-only PeelTracker warmup in ascending order.
        if warmup_start < warmup_end {
            let mut warmup_stream = stream::iter(warmup_start..warmup_end)
                .map(|h| async move {
                    let hash = rpc.get_block_hash(h).await?;
                    rpc.get_block_v3(&hash).await
                })
                .buffered(conc);

            while let Some(res) = warmup_stream.next().await {
                let json = res?;
                if let Some((_h, _hash, ts, _med, views)) =
                    parse_block_v3(&json)
                {
                    let price = prices.price_at(ts);
                    for v in &views {
                        tracker.observe_warmup_tx(v, price);
                    }
                }
            }
        }

        // 2. Ascending classification & persistence within [chunk_start, chunk_end).
        let mut chunk_stream = stream::iter(chunk_start..chunk_end)
            .map(|h| async move {
                let hash = rpc.get_block_hash(h).await?;
                let json = rpc.get_block_v3(&hash).await?;
                Ok::<(u64, Value), StatsError>((h, json))
            })
            .buffered(conc);

        while let Some(res) = chunk_stream.next().await {
            let (h, json) = res?;
            let rolling_med = db::query_rolling_median_fee_rate(
                conn,
                h,
                FEE_BASELINE_WINDOW_BLOCKS,
            )
            .unwrap_or(0.0);
            let ts = json["time"].as_u64().unwrap_or(0);
            let price = prices.price_at(ts);

            if dry_run {
                if let Some((bh, _hash, _ts, block_med, views)) =
                    parse_block_v3(&json)
                {
                    let base = effective_fee_baseline(
                        rolling_med,
                        block_med,
                        views.len(),
                    );
                    let (flagged, dups) = classify_block_views(
                        &views,
                        bh,
                        price,
                        base,
                        &mut tracker,
                    );
                    report.blocks_processed += 1;
                    report.txs_scanned += views.len() as u64;
                    report.op_return_dups_suppressed += dups;
                    for (_idx, cls) in flagged {
                        report.record_flags(cls.flags_bits);
                    }
                }
            } else {
                let stats = reconcile_confirmed_block_v3(
                    conn,
                    &json,
                    price,
                    rolling_med,
                    &mut tracker,
                )?;
                report.blocks_processed += 1;
                report.txs_scanned += stats.non_coinbase_txs;
                report.notable_total += stats.notable_upserted;
                report.op_return_dups_suppressed +=
                    stats.op_return_dups_suppressed;
            }
        }

        // 3. Checkpoint completed chunk.
        if !dry_run {
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_secs();
            db::set_notable_backfill_state(
                conn,
                NotableBackfillState {
                    classifier_version: CLASSIFIER_VERSION,
                    tip_at_start,
                    next_chunk_end: chunk_start,
                    updated_at: now,
                },
            )?;
        }
    }

    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn descending_chunks_cover_0_to_tip_with_zero_gaps_or_overlaps() {
        for (tip, cs) in [
            (0, 10_000),
            (1, 10_000),
            (9_999, 10_000),
            (10_000, 10_000),
            (10_001, 10_000),
            (977_804, 10_000),
            (25, 10),
        ] {
            let chunks = compute_descending_chunks(tip, cs);
            assert!(!chunks.is_empty());
            assert_eq!(chunks.first().unwrap().1, tip + 1);
            assert_eq!(chunks.last().unwrap().0, 0);

            // Verify contiguous descending bounds and total count == tip + 1.
            let mut total = 0u64;
            for w in chunks.windows(2) {
                assert_eq!(
                    w[0].0, w[1].1,
                    "gap or overlap between {:?} and {:?}",
                    w[0], w[1]
                );
            }
            for &(s, e) in &chunks {
                assert!(s < e, "empty chunk [{s}, {e})");
                total += e - s;
            }
            assert_eq!(total, tip + 1);
        }
    }

    #[test]
    fn warmup_range_handles_height_zero_without_underflow() {
        assert_eq!(warmup_range_for_chunk(0), (0, 0));
        assert_eq!(warmup_range_for_chunk(50), (0, 50));
        assert_eq!(warmup_range_for_chunk(10_000), (9_856, 10_000));
    }

    #[test]
    fn per_block_op_return_dedup_preserves_multi_flag_tx() {
        // Two txs carry identical OP_RETURN text "OP_NET IS FREEDOM."
        // Tx 1 is OP_RETURN only; Tx 2 is BOTH whale (1,000 BTC) AND the same OP_RETURN.
        let mut tx1 = TxView {
            txid: "11".repeat(32),
            txid_bytes: Some([0x11; 32]),
            outputs: vec![TxOutputView {
                vout: 0,
                value: 10_000,
                spk_hash: [1; 32],
                is_op_return: false,
            }],
            value: 10_000,
            max_output_value: 10_000,
            value_output_count: 1,
            input_count: 1,
            output_count: 2,
            fee: Some(500),
            vsize: 200,
            op_return_text: Some("OP_NET IS FREEDOM.".to_string()),
            ..Default::default()
        };
        let tx2 = TxView {
            txid: "22".repeat(32),
            txid_bytes: Some([0x22; 32]),
            outputs: vec![TxOutputView {
                vout: 0,
                value: 100_000_000_000, // 1,000 BTC whale!
                spk_hash: [2; 32],
                is_op_return: false,
            }],
            value: 100_000_000_000,
            max_output_value: 100_000_000_000,
            value_output_count: 1,
            input_count: 1,
            output_count: 2,
            fee: Some(1_000),
            vsize: 200,
            op_return_text: Some("OP_NET IS FREEDOM.".to_string()),
            ..Default::default()
        };
        // Tx 3 is OP_RETURN only duplicate -> must be dropped completely.
        let tx3 = {
            tx1.txid = "11".repeat(32);
            let mut c = tx1.clone();
            c.txid = "33".repeat(32);
            c.txid_bytes = Some([0x33; 32]);
            c
        };

        let mut tracker = PeelTracker::with_default_capacity();
        let (flagged, dups) = classify_block_views(
            &[tx1, tx2, tx3],
            950_000,
            65_000.0,
            2.0,
            &mut tracker,
        );
        assert_eq!(dups, 2);
        assert_eq!(
            flagged.len(),
            2,
            "tx1 kept, tx2 kept as whale, tx3 dropped"
        );
        assert_eq!(flagged[0].0, 0);
        assert_eq!(flagged[0].1.primary_type, Some("op_return_msg"));

        // Tx 2 had OP_RETURN_MSG cleared, but WHALE remains!
        assert_eq!(flagged[1].0, 1);
        assert!(!flagged[1].1.flags.op_return_msg);
        assert!(flagged[1].1.flags.whale);
    }

    #[test]
    fn reconcile_confirmed_block_v3_upserts_and_prunes_false_tentative() {
        let dir = tempfile::tempdir().unwrap();
        let conn = db::open(&dir.path().join("test.db")).unwrap();
        // Insert a false tentative mempool row that will confirm without being notable.
        db::insert_notable_tx(
            &conn,
            &NotableTxInsert {
                txid: &"bb".repeat(32),
                notable_type: "whale",
                flags: TxFlags::WHALE,
                fee: 1_000,
                vsize: 200,
                value: 20_000_000_000,
                value_usd: 13_000_000.0,
                first_seen: 1_700_000_000,
                classifier_version: 1,
                ..Default::default()
            },
        )
        .unwrap();

        // Build a synthetic getblock(..., 3) JSON:
        // - tx[0]: coinbase paying 50 BTC (must be skipped!)
        // - tx[1] (bb..bb): 200 BTC self-change back to SAME spk + 0.01 BTC payment -> NOT notable!
        // - tx[2] (cc..cc): 200 BTC payment to NEW spk ($13M at $65k) -> notable WHALE!
        let block_json = json!({
            "height": 950_000,
            "hash": "00".repeat(32),
            "time": 1_700_000_600,
            "tx": [
                {
                    "txid": "00".repeat(32),
                    "vsize": 150,
                    "vin": [{"coinbase": "03000000"}],
                    "vout": [{"n": 0, "value": 50.0, "scriptPubKey": {"hex": "5120" .to_string() + &"01".repeat(32)}}]
                },
                {
                    "txid": "bb".repeat(32),
                    "vsize": 200,
                    "fee": 0.00001,
                    "vin": [{
                        "txid": "aa".repeat(32),
                        "vout": 0,
                        "prevout": {
                            "value": 200.01001,
                            "scriptPubKey": {"hex": "0014".to_string() + &"11".repeat(20)}
                        }
                    }],
                    "vout": [
                        {"n": 0, "value": 200.0, "scriptPubKey": {"hex": "0014".to_string() + &"11".repeat(20)}},
                        {"n": 1, "value": 0.01, "scriptPubKey": {"hex": "0014".to_string() + &"22".repeat(20)}}
                    ]
                },
                {
                    "txid": "cc".repeat(32),
                    "vsize": 200,
                    "fee": 0.00001,
                    "vin": [{
                        "txid": "dd".repeat(32),
                        "vout": 0,
                        "prevout": {
                            "value": 200.00001,
                            "scriptPubKey": {"hex": "0014".to_string() + &"33".repeat(20)}
                        }
                    }],
                    "vout": [
                        {"n": 0, "value": 200.0, "scriptPubKey": {"hex": "0014".to_string() + &"44".repeat(20)}}
                    ]
                }
            ]
        });

        let mut tracker = PeelTracker::with_default_capacity();
        let stats = reconcile_confirmed_block_v3(
            &conn,
            &block_json,
            65_000.0,
            2.0,
            &mut tracker,
        )
        .unwrap();
        assert_eq!(stats.non_coinbase_txs, 2);
        assert_eq!(stats.notable_upserted, 1);
        assert_eq!(stats.tentative_removed, 1);

        let rows =
            db::query_notable_txs(&conn, &db::NotableFilter::default(), 10, 0)
                .unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].txid, "cc".repeat(32));
        assert_eq!(rows[0].notable_type, "whale");
        assert_eq!(rows[0].flags, TxFlags::WHALE);
        assert_eq!(rows[0].effective_value, 20_000_000_000);
        assert_eq!(rows[0].confirmed_height, Some(950_000));
        assert_eq!(rows[0].classifier_version, CLASSIFIER_VERSION);
    }

    #[test]
    fn partial_indexes_used_for_bitmask_category_queries_and_migration_is_idempotent(
    ) {
        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("idx_test.db");
        let conn = db::open(&db_path).unwrap();
        // Second open verifies idempotent ALTER TABLE / index creation.
        drop(conn);
        let conn = db::open(&db_path).unwrap();

        let plan: String = conn
            .query_row(
                "EXPLAIN QUERY PLAN
                 SELECT txid FROM notable_txs
                 WHERE (flags & 2) != 0
                 ORDER BY first_seen DESC
                 LIMIT 50",
                [],
                |r| r.get(3),
            )
            .unwrap();
        assert!(
            plan.contains("idx_notable_flag_fee_outlier"),
            "expected SQLite to use partial index idx_notable_flag_fee_outlier, got: {plan}"
        );

        for (bit, idx_name) in [
            (TxFlags::DORMANT_COIN, "idx_notable_flag_dormant"),
            (TxFlags::NON_STANDARD, "idx_notable_flag_non_standard"),
            (TxFlags::QUANTUM_SAFE, "idx_notable_flag_quantum_safe"),
            (TxFlags::TAPSCRIPT_VM, "idx_notable_flag_tapscript_vm"),
        ] {
            let p: String = conn
                .query_row(
                    &format!(
                        "EXPLAIN QUERY PLAN
                         SELECT txid FROM notable_txs
                         WHERE (flags & {bit}) != 0
                         ORDER BY first_seen DESC
                         LIMIT 50"
                    ),
                    [],
                    |r| r.get(3),
                )
                .unwrap();
            assert!(
                p.contains(idx_name),
                "expected SQLite to use partial index {idx_name}, got: {p}"
            );
        }
    }

    #[test]
    fn zero_fee_solo_excludes_in_block_cpfp_parents_and_pre_400k_blocks() {
        let parent_id = [0xaa; 32];
        let solo_id = [0xbb; 32];
        let child_id = [0xcc; 32];

        let parent = TxView {
            txid: "aa".repeat(32),
            txid_bytes: Some(parent_id),
            fee: Some(0),
            vsize: 140,
            is_confirmed: true,
            ..Default::default()
        };
        let child = TxView {
            txid: "cc".repeat(32),
            txid_bytes: Some(child_id),
            inputs: vec![TxInputView {
                prev_outpoint: Some(Outpoint {
                    txid: parent_id,
                    vout: 0,
                }),
                ..Default::default()
            }],
            fee: Some(2_000),
            vsize: 140,
            is_confirmed: true,
            ..Default::default()
        };
        let solo = TxView {
            txid: "bb".repeat(32),
            txid_bytes: Some(solo_id),
            fee: Some(0),
            vsize: 140,
            is_confirmed: true,
            ..Default::default()
        };

        let mut tracker = PeelTracker::with_default_capacity();
        // Post-400k: only `solo` flags `zero_fee_solo`; `parent` is excluded!
        let (flagged, _) = classify_block_views(
            &[parent.clone(), child.clone(), solo.clone()],
            950_000,
            90_000.0,
            2.0,
            &mut tracker,
        );
        assert_eq!(flagged.len(), 1);
        assert_eq!(flagged[0].0, 2);
        assert_eq!(
            flagged[0].1.nonstandard_reason.as_deref(),
            Some("zero_fee_solo")
        );

        // Pre-400k: zero-fee free-priority txs are not flagged.
        let (pre_flagged, _) =
            classify_block_views(&[solo], 350_000, 400.0, 2.0, &mut tracker);
        assert!(pre_flagged.is_empty());
    }

    /// Node-backed live parity test: verifies that `zmq_subscriber::parse_raw_tx`
    /// (raw consensus bytes) and `notable_ingest::parse_tx_v3` (`getblock(..., 3)`
    /// JSON) agree 100% on txid, vsize, value, max_output_value,
    /// value_output_count, non_dust_output_count, input/output counts,
    /// outpoints, spk hashes, inscription payload/MIME, and OP_RETURN text across
    /// real mainnet transactions.
    ///
    /// Run with:
    ///   cargo test --features ssr --lib live_parse_raw_tx_matches_parse_tx_v3 -- --ignored --nocapture
    #[tokio::test]
    #[ignore]
    async fn live_parse_raw_tx_matches_parse_tx_v3_on_mainnet_block() {
        let config = super::super::config::StatsConfig::load()
            .expect("BITCOIN_STATS_RPC_URL must be set");
        let rpc = BitcoinRpc::new(
            config.rpc_url,
            config.rpc_user,
            config.rpc_password,
        );
        // Block 900,000 has Taproot, large inscriptions, OP_RETURN messages,
        // consolidations, and modern SegWit/Taproot spends.
        let height = 900_000u64;
        let hash = rpc.get_block_hash(height).await.unwrap();
        let blk_v3 = rpc.get_block_v3(&hash).await.unwrap();
        let (_, _, _, _, views) = parse_block_v3(&blk_v3).unwrap();

        // Fetch raw block hex (verbosity 0) and deserialize consensus txs via `bitcoin`.
        let raw_blk_hex = rpc.get_block_raw_hex(&hash).await.unwrap();
        let raw_blk_bytes = script_parse::decode_hex(&raw_blk_hex).unwrap();
        let blk: bitcoin::Block =
            bitcoin::consensus::encode::deserialize(&raw_blk_bytes).unwrap();

        assert_eq!(blk.txdata.len() - 1, views.len());
        let mut checked = 0usize;
        for (raw_tx, v3) in blk.txdata.iter().skip(1).zip(views.iter()) {
            let raw_bytes = bitcoin::consensus::encode::serialize(raw_tx);
            let parsed = super::super::zmq_subscriber::parse_raw_tx(&raw_bytes)
                .unwrap_or_else(|| {
                    panic!("parse_raw_tx failed for {}", v3.txid)
                });
            assert_eq!(parsed.txid, v3.txid, "txid mismatch");
            assert_eq!(
                parsed.computed_vsize, v3.vsize,
                "vsize mismatch on {}",
                v3.txid
            );
            assert_eq!(parsed.value, v3.value, "value mismatch on {}", v3.txid);
            assert_eq!(
                parsed.max_output_value, v3.max_output_value,
                "max_out mismatch on {}",
                v3.txid
            );
            assert_eq!(
                parsed.value_output_count, v3.value_output_count,
                "val_out_cnt mismatch on {}",
                v3.txid
            );
            assert_eq!(
                parsed.non_dust_output_count, v3.non_dust_output_count,
                "non_dust mismatch on {}",
                v3.txid
            );
            assert_eq!(
                parsed.input_count, v3.input_count,
                "in_cnt mismatch on {}",
                v3.txid
            );
            assert_eq!(
                parsed.output_count, v3.output_count,
                "out_cnt mismatch on {}",
                v3.txid
            );
            assert_eq!(
                parsed.max_inscription_bytes, v3.max_inscription_bytes,
                "inscr_bytes mismatch on {}",
                v3.txid
            );
            assert_eq!(
                parsed.inscription_mime, v3.inscription_mime,
                "inscr_mime mismatch on {}",
                v3.txid
            );
            assert_eq!(
                parsed.op_return_text, v3.op_return_text,
                "op_ret mismatch on {}",
                v3.txid
            );
            assert_eq!(parsed.inputs.len(), v3.inputs.len());
            for (pi, vi) in parsed.inputs.iter().zip(v3.inputs.iter()) {
                assert_eq!(
                    pi.prev_outpoint, vi.prev_outpoint,
                    "outpoint mismatch on {}",
                    v3.txid
                );
            }
            assert_eq!(parsed.outputs.len(), v3.outputs.len());
            for (po, vo) in parsed.outputs.iter().zip(v3.outputs.iter()) {
                assert_eq!(po.vout, vo.vout);
                assert_eq!(po.value, vo.value);
                assert_eq!(
                    po.spk_hash, vo.spk_hash,
                    "spk_hash mismatch on {}",
                    v3.txid
                );
                assert_eq!(po.is_op_return, vo.is_op_return);
            }
            checked += 1;
        }
        println!("VERIFIED 100% FIELD-BY-FIELD PARITY across all {checked} non-coinbase txs in block {height}!");
    }
}
