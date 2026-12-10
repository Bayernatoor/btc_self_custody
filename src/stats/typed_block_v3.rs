//! Single-pass typed deserializer and parser for Bitcoin Core `getblock(hash, 3)`.
//!
//! Replaces the 120–200 MB untyped `serde_json::Value` DOM tree + 3-pass walk
//! (`parse_polled_block_json` + `parse_block_and_extended` + `parse_block_v3`)
//! on the live ingestion path. Deserializes only the fields actually consumed,
//! builds `(Block, PolledBlockSeed, Option<BlockExtendedStats>, Vec<TxView>)`
//! in one pass, and drops the raw deserialized payload immediately before
//! returning from `spawn_blocking`.

use serde::Deserialize;

use super::classifier::{self, OpReturnType};
use super::db::BlockExtendedStats;
use super::error::StatsError;
use super::notable::{
    self, extract_readable_op_return, hash_script_pubkey, parse_txid_bytes,
    Outpoint, PrevoutScriptType, TxInputView, TxOutputView, TxView,
    TAPROOT_ACTIVATION_HEIGHT,
};
use super::rpc::{
    apply_utxo_delta, compute_weighted_fee_percentiles, detect_coinjoin,
    extract_coinbase_op_return_tag, has_taproot_annex, inspect_p2pkh_scriptsig,
    is_non_all_sighash_in_witness, is_unspendable_bytes, varint_size, Block,
    BlockTxids, PolledBlockSeed,
};
use super::script_parse;

/// Lean typed subset of Bitcoin Core's `getblock(hash, 3)` JSON response.
/// Ignores large unused verbose fields (`asm`, `desc`, `addresses`, full tx
/// `hex`, `wtxid`, etc.) to cut per-block peak heap RAM by ~5–8× on the 4 GB VPS.
#[derive(Debug, Deserialize)]
pub struct RawBlockV3 {
    #[serde(default)]
    pub hash: Option<String>,
    #[serde(default)]
    pub confirmations: i64,
    #[serde(default)]
    pub height: Option<u64>,
    #[serde(default)]
    pub time: Option<u64>,
    #[serde(rename = "nTx", default)]
    pub n_tx: u64,
    #[serde(default)]
    pub size: u64,
    #[serde(default)]
    pub weight: u64,
    #[serde(default)]
    pub difficulty: f64,
    #[serde(default)]
    pub version: i64,
    #[serde(default)]
    pub tx: Option<Vec<RawTxV3>>,
}

#[derive(Debug, Deserialize)]
pub struct RawTxV3 {
    #[serde(default)]
    pub txid: Option<String>,
    #[serde(default)]
    pub version: Option<i64>,
    #[serde(default)]
    pub locktime: u64,
    #[serde(default)]
    pub size: Option<u64>,
    #[serde(default)]
    pub vsize: Option<u64>,
    #[serde(default)]
    pub weight: Option<u64>,
    #[serde(default)]
    pub fee: Option<f64>,
    #[serde(default)]
    pub vin: Option<Vec<RawVinV3>>,
    #[serde(default)]
    pub vout: Option<Vec<RawVoutV3>>,
}

#[derive(Debug, Deserialize)]
pub struct RawVinV3 {
    #[serde(default)]
    pub coinbase: Option<String>,
    #[serde(default)]
    pub txid: Option<String>,
    #[serde(default)]
    pub vout: Option<u64>,
    #[serde(default)]
    pub sequence: Option<u64>,
    #[serde(rename = "scriptSig", default)]
    pub script_sig: Option<RawScriptSig>,
    #[serde(default)]
    pub txinwitness: Option<Vec<String>>,
    #[serde(default)]
    pub prevout: Option<RawPrevout>,
}

#[derive(Debug, Deserialize)]
pub struct RawScriptSig {
    #[serde(default)]
    pub hex: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct RawPrevout {
    #[serde(default)]
    pub generated: bool,
    #[serde(default)]
    pub height: Option<u64>,
    #[serde(default)]
    pub value: Option<f64>,
    #[serde(rename = "scriptPubKey", default)]
    pub script_pub_key: Option<RawScriptPubKey>,
}

#[derive(Debug, Deserialize)]
pub struct RawVoutV3 {
    #[serde(default)]
    pub value: Option<f64>,
    #[serde(default)]
    pub n: Option<u64>,
    #[serde(rename = "scriptPubKey", default)]
    pub script_pub_key: Option<RawScriptPubKey>,
}

#[derive(Debug, Deserialize)]
pub struct RawScriptPubKey {
    #[serde(default)]
    pub hex: Option<String>,
    #[serde(rename = "type", default)]
    pub script_type: Option<String>,
    #[serde(default)]
    pub address: Option<String>,
}

/// Complete single-pass output from parsing a live `getblock(hash, 3)` payload.
#[derive(Debug)]
pub struct ParsedLiveBlockV3 {
    pub block: Block,
    /// Validated Heartbeat seed (populated when validated against an expected
    /// `(height, hash)` pair from the live poller).
    pub(crate) seed: Option<PolledBlockSeed>,
    /// `Some(ext)` iff every non-coinbase input included `vin.prevout` (guards
    /// against verbosity-2 payloads corrupting cumulative UTXO spend deltas).
    pub extended: Option<BlockExtendedStats>,
    /// Unweighted median fee rate across non-coinbase `TxView` entries (matches
    /// `notable_ingest::parse_block_v3` for Lookout fee-outlier baselines).
    pub block_median_fee_rate: f64,
    /// Per-transaction views for Lookout classification & `PeelTracker` warmup.
    pub tx_views: Vec<TxView>,
}

fn push_unique_reason(reasons: &mut Vec<&'static str>, code: &'static str) {
    if !reasons.contains(&code) {
        reasons.push(code);
    }
}

/// Parse a typed `getblock(hash, 3)` payload in a single pass into [`Block`],
/// optional validated [`PolledBlockSeed`], optional [`BlockExtendedStats`], and
/// Lookout [`TxView`]s.
///
/// When `expected_polled` is `Some((expected_height, expected_hash))`, runs the
/// exact active-chain validation checks of `parse_polled_block_json` and builds
/// `seed: Some(...)`, returning `Err` if validation fails.
pub fn parse_typed_block_v3(
    raw: &RawBlockV3,
    expected_polled: Option<(u64, &str)>,
) -> Result<ParsedLiveBlockV3, StatsError> {
    let hash = raw
        .hash
        .as_deref()
        .filter(|h| !h.is_empty())
        .ok_or_else(|| StatsError::Rpc("getblock missing hash".into()))?
        .to_string();
    let height = raw
        .height
        .ok_or_else(|| StatsError::Rpc("getblock missing height".into()))?;
    let time = raw
        .time
        .ok_or_else(|| StatsError::Rpc("getblock missing time".into()))?;
    let n_tx = raw.n_tx;
    let size = raw.size;
    let weight = raw.weight;
    let difficulty = raw.difficulty;
    let version = u64::try_from(raw.version).unwrap_or(0) as u32;

    let txs_slice: &[RawTxV3] = raw
        .tx
        .as_deref()
        .ok_or_else(|| StatsError::Rpc("getblock missing tx array".into()))?;

    let mut ext = BlockExtendedStats {
        height,
        ..Default::default()
    };

    let mut largest_tx_size = 0u64;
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

    if let Some(coinbase_tx) = txs_slice.first() {
        coinbase_locktime = coinbase_tx.locktime;
        if let Some(first_vin) =
            coinbase_tx.vin.as_deref().and_then(|v| v.first())
        {
            coinbase_sequence = first_vin.sequence.unwrap_or(0xFFFF_FFFF);
        }

        let mut best_payout_sats = 0u64;
        let mut coinbase_payout_addrs: Vec<&str> = Vec::new();
        if let Some(vouts) = coinbase_tx.vout.as_deref() {
            for (vout_idx, vout) in vouts.iter().enumerate() {
                let sats = vout
                    .value
                    .map(|v| (v * 100_000_000.0).round() as u64)
                    .unwrap_or(0);
                coinbase_value += sats;

                let spk = vout.script_pub_key.as_ref();
                if let Some(addr) = spk.and_then(|s| s.address.as_deref()) {
                    coinbase_payout_addrs.push(addr);
                    if sats > best_payout_sats {
                        best_payout_sats = sats;
                        coinbase_payout_address = addr.to_string();
                    }
                }
                coinbase_output_count += 1;
                let spk_hex = spk.and_then(|s| s.hex.as_deref()).unwrap_or("");
                let raw_spk =
                    script_parse::decode_hex(spk_hex).unwrap_or_default();
                if is_unspendable_bytes(&raw_spk) {
                    unspendable_output_count += 1;
                }
                let skip_utxo = height == 0
                    || ((height == 91_842 || height == 91_880)
                        && vout_idx == 0);
                if !skip_utxo {
                    apply_utxo_delta(&mut ext, &raw_spk, sats, 1);
                }
                if raw_spk.len() == 67
                    && raw_spk[0] == 0x41
                    && raw_spk[1] == 0x04
                    && raw_spk[66] == 0xac
                {
                    ext.uncompressed_pubkey_count += 1;
                }
                if raw_spk.first() == Some(&0x6a) {
                    if raw_spk.len() >= 6
                        && raw_spk[1] == 0x24
                        && raw_spk[2..6] == [0xaa, 0x21, 0xa9, 0xed]
                    {
                        coinbase_has_witness_commitment = 1;
                    } else {
                        coinbase_op_return_count += 1;
                        coinbase_op_return_bytes += raw_spk.len() as u64;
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

                match spk.and_then(|s| s.script_type.as_deref()) {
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
        if let Some(sz) = coinbase_tx.size {
            if sz > largest_tx_size {
                largest_tx_size = sz;
            }
        }

        total_fees = coinbase_value.saturating_sub(subsidy);

        if let Some(coinbase_hex) = coinbase_tx
            .vin
            .as_deref()
            .and_then(|v| v.first())
            .and_then(|v| v.coinbase.as_deref())
        {
            miner = classifier::identify_miner_with_addresses(
                coinbase_hex,
                &coinbase_payout_addrs,
            );
            let cb_bytes =
                script_parse::decode_hex(coinbase_hex).unwrap_or_default();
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

        if miner == "Unknown" {
            if let Some(vouts) = coinbase_tx.vout.as_deref() {
                for vout in vouts {
                    if let Some(spk) = vout.script_pub_key.as_ref() {
                        if spk.script_type.as_deref() == Some("nulldata") {
                            if let Some(hex) = spk.hex.as_deref() {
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

    let cap = txs_slice
        .len()
        .saturating_sub(1)
        .max(n_tx.saturating_sub(1) as usize);
    let mut tx_fees: Vec<u64> = Vec::with_capacity(cap);
    let mut tx_fee_rates: Vec<f64> = Vec::with_capacity(cap);
    let mut tx_weighted_fee_rates: Vec<(f64, u64)> = Vec::with_capacity(cap);
    let mut view_fee_rates: Vec<f64> = Vec::with_capacity(cap);
    let mut tx_views: Vec<TxView> =
        Vec::with_capacity(txs_slice.len().saturating_sub(1));

    let mut exact_fee_sum = 0u64;
    let mut exact_fee_count = 0u64;
    let mut seed_exact_fees: Option<u64> = Some(0);
    let mut missing_prevout = false;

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

    for tx in txs_slice.iter().skip(1) {
        let tx_version_u64 =
            tx.version.and_then(|v| u64::try_from(v).ok()).unwrap_or(0);
        match tx_version_u64 {
            1 => tx_v1_count += 1,
            2 => tx_v2_count += 1,
            3 => tx_v3_count += 1,
            _ => {}
        }
        let locktime = tx.locktime;
        if locktime > 0 && locktime < 500_000_000 {
            ext.timelock_height_count += 1;
        } else if locktime >= 500_000_000 {
            ext.timelock_time_count += 1;
        }

        // --- Fees (both Block/Extended and PolledBlockSeed exact_fees) ---
        let mut this_fee_sats = 0u64;
        let view_fee =
            tx.fee.map(|f| (f * 100_000_000.0).round().max(0.0) as u64);
        if let Some(fee_btc) = tx.fee {
            if let Some(acc) = seed_exact_fees {
                if !fee_btc.is_finite()
                    || !(0.0..=21_000_000.0).contains(&fee_btc)
                {
                    seed_exact_fees = None;
                } else {
                    seed_exact_fees = acc
                        .checked_add((fee_btc * 100_000_000.0).round() as u64);
                }
            }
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
            let tx_vsize = tx.vsize.unwrap_or(0);
            let tx_weight = tx.weight.unwrap_or(tx_vsize * 4);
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
        } else {
            seed_exact_fees = None;
        }

        let mut tx_has_inscription = false;
        let mut tx_has_runes = false;
        let mut tx_has_stamps = false;
        let mut tx_has_taproot_input = false;
        let mut inputs_without_witness = 0u64;

        let tx_size = tx.size.unwrap_or(0);
        if let Some(sz) = tx.size {
            if sz > largest_tx_size {
                largest_tx_size = sz;
            }
        }

        let vins_opt = tx.vin.as_deref();
        let first_input_txid = vins_opt
            .and_then(|v| v.first())
            .and_then(|vin| vin.txid.as_deref());
        let first_input_txid_bytes =
            first_input_txid.and_then(script_parse::decode_hex);
        let mut has_witness = false;
        let mut is_rbf = false;
        let mut tx_input_spks: Vec<Vec<u8>> = Vec::new();
        let tx_in_count = vins_opt.map_or(0, <[RawVinV3]>::len);

        // Per-TxView state (built simultaneously in the same vin/vout pass)
        let build_view = tx.txid.is_some();
        let mut view_inputs: Vec<TxInputView> = if build_view {
            Vec::with_capacity(tx_in_count)
        } else {
            Vec::new()
        };
        let mut view_witness_bytes = 0u64;
        let mut view_max_inscription_bytes = 0u64;
        let mut view_inscription_mime: Option<String> = None;
        let mut view_pq_match: Option<script_parse::PqScriptMatch> = None;
        let mut view_script_fingerprints: Vec<script_parse::ScriptFingerprint> =
            Vec::new();
        let mut view_nonstandard_reasons: Vec<&'static str> = Vec::new();

        if let Some(vins) = vins_opt {
            input_count += vins.len() as u64;
            for vin in vins {
                // Prevout inspection (verbosity 3)
                let mut prevout_spk_bytes: Option<Vec<u8>> = None;
                let mut prevout_value: Option<u64> = None;
                let mut prevout_height: Option<u64> = None;
                let mut prevout_coinbase = false;
                let mut prevout_script_type: Option<PrevoutScriptType> = None;

                if let Some(prevout) = vin.prevout.as_ref() {
                    let prev_sats = prevout
                        .value
                        .map(|v| (v * 100_000_000.0).round() as u64)
                        .unwrap_or(0);
                    prevout_value = prevout
                        .value
                        .map(|v| (v * 100_000_000.0).round().max(0.0) as u64);
                    prevout_height = prevout.height.filter(|&h| h > 0);
                    prevout_coinbase = prevout.generated;
                    if let Some(pspk) = prevout.script_pub_key.as_ref() {
                        prevout_script_type = pspk
                            .script_type
                            .as_deref()
                            .map(PrevoutScriptType::from_core_type);
                        if let Some(prev_hex) = pspk.hex.as_deref() {
                            if let Some(prev_spk) =
                                script_parse::decode_hex(prev_hex)
                            {
                                apply_utxo_delta(
                                    &mut ext, &prev_spk, prev_sats, -1,
                                );
                                if prev_spk == [0x51, 0x02, 0x4e, 0x73] {
                                    ext.p2a_spend_count += 1;
                                }
                                prevout_spk_bytes = Some(prev_spk);
                            }
                        }
                    }
                } else {
                    missing_prevout = true;
                }

                // ScriptSig decoding (shared between BlockExtendedStats and TxView)
                let ss_hex = vin
                    .script_sig
                    .as_ref()
                    .and_then(|s| s.hex.as_deref())
                    .unwrap_or("");
                let scriptsig_bytes = if !ss_hex.is_empty() {
                    script_parse::decode_hex(ss_hex).unwrap_or_default()
                } else {
                    Vec::new()
                };
                if !scriptsig_bytes.is_empty() {
                    let (uncomp, non_all) =
                        inspect_p2pkh_scriptsig(&scriptsig_bytes);
                    if uncomp {
                        ext.uncompressed_pubkey_count += 1;
                    }
                    if non_all {
                        ext.sighash_non_all_count += 1;
                    }
                    if build_view
                        && (scriptsig_bytes.len()
                            > notable::MAX_STANDARD_SCRIPTSIG_BYTES
                            || !script_parse::is_push_only_script(
                                &scriptsig_bytes,
                            ))
                    {
                        push_unique_reason(
                            &mut view_nonstandard_reasons,
                            "scriptsig_policy",
                        );
                    }
                }
                if build_view {
                    if let Some(ref prev_spk) = prevout_spk_bytes {
                        if script_parse::is_spending_unknown_witness(
                            prev_spk,
                            &scriptsig_bytes,
                        ) {
                            push_unique_reason(
                                &mut view_nonstandard_reasons,
                                "unknown_witness_v",
                            );
                        }
                    }
                    let prev_outpoint = vin
                        .txid
                        .as_deref()
                        .and_then(parse_txid_bytes)
                        .and_then(|ptxid| {
                            vin.vout.map(|vout| Outpoint {
                                txid: ptxid,
                                vout: vout as u32,
                            })
                        });
                    let prevout_spk_hash =
                        prevout_spk_bytes.as_deref().map(hash_script_pubkey);
                    let view_has_wit =
                        vin.txinwitness.as_ref().is_some_and(|w| !w.is_empty());
                    let is_p2pk_scriptsig = !view_has_wit
                        && script_parse::is_p2pk_scriptsig(&scriptsig_bytes);
                    view_inputs.push(TxInputView {
                        prev_outpoint,
                        prevout_spk_hash,
                        prevout_value,
                        prevout_height,
                        prevout_coinbase,
                        prevout_script_type,
                        is_p2pk_scriptsig,
                    });
                }
                if let Some(prev_spk) = prevout_spk_bytes {
                    tx_input_spks.push(prev_spk);
                }

                // Witness inspection (decoded once for both Block/Extended & TxView)
                if vin.txinwitness.is_none() {
                    inputs_without_witness += 1;
                }
                if let Some(wit) = vin.txinwitness.as_deref() {
                    has_witness = true;
                    let wit_items_len = wit.len() as u64;
                    let mut this_in_wit_bytes = varint_size(wit_items_len);
                    let mut decoded_items: Vec<Vec<u8>> =
                        Vec::with_capacity(wit.len());
                    let mut hex_items: Vec<&str> = if build_view {
                        Vec::with_capacity(wit.len())
                    } else {
                        Vec::new()
                    };
                    for hex in wit {
                        let raw =
                            script_parse::decode_hex(hex).unwrap_or_default();
                        let item_bytes = raw.len() as u64;
                        this_in_wit_bytes +=
                            varint_size(item_bytes) + item_bytes;
                        decoded_items.push(raw);
                        if build_view {
                            view_witness_bytes += (hex.len() as u64) / 2;
                            hex_items.push(hex.as_str());
                        }
                    }
                    witness_bytes += this_in_wit_bytes;

                    let wit_slices: Vec<&[u8]> =
                        decoded_items.iter().map(Vec::as_slice).collect();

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
                                inscription_bytes += env.payload_bytes as u64;
                                if env.is_brc20 {
                                    brc20_count += 1;
                                    brc20_bytes += env.payload_bytes as u64;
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
                        ext.segwit_v0_witness_bytes += this_in_wit_bytes;
                    }

                    // Lookout TxView witness checks (inscriptions, Taproot policy/PQ, P2WSH policy/PQ)
                    if build_view {
                        if height >= TAPROOT_ACTIVATION_HEIGHT
                            && hex_items.len() >= 2
                        {
                            for env in
                                script_parse::parse_inscriptions_from_witness_hex(
                                    &hex_items,
                                )
                            {
                                let pb = env.payload_bytes as u64;
                                if pb > view_max_inscription_bytes {
                                    view_max_inscription_bytes = pb;
                                    view_inscription_mime = env.content_type;
                                }
                            }
                        }

                        if prevout_script_type == Some(PrevoutScriptType::P2tr)
                            && hex_items.len() >= 2
                        {
                            let mut eff_len = hex_items.len();
                            if hex_items.last().is_some_and(|h| {
                                h.len() >= 2
                                    && h.as_bytes()[0..2]
                                        .eq_ignore_ascii_case(b"50")
                            }) {
                                push_unique_reason(
                                    &mut view_nonstandard_reasons,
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
                                                    &mut view_nonstandard_reasons,
                                                    "unknown_tapleaf",
                                                );
                                            } else {
                                                let leaf_script =
                                                    &decoded_items[eff_len - 2];
                                                if script_parse::tapscript_has_op_success(
                                                    leaf_script,
                                                ) {
                                                    push_unique_reason(
                                                        &mut view_nonstandard_reasons,
                                                        "op_success",
                                                    );
                                                }
                                                if leaf_script.len() >= 300 {
                                                    if let Some(fp) =
                                                        script_parse::classify_and_fingerprint_pq_script(
                                                            leaf_script,
                                                            script_parse::ScriptContext::Tapscript,
                                                        )
                                                    {
                                                        script_parse::update_pq_match(
                                                            &mut view_pq_match,
                                                            fp.pq_match,
                                                        );
                                                        script_parse::push_unique_fingerprint(
                                                            &mut view_script_fingerprints,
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

                        let is_p2sh_p2wsh = prevout_script_type
                            == Some(PrevoutScriptType::P2sh)
                            && scriptsig_bytes.len() == 35
                            && scriptsig_bytes[0] == 0x22
                            && scriptsig_bytes[1] == 0x00
                            && scriptsig_bytes[2] == 0x20;
                        if (prevout_script_type
                            == Some(PrevoutScriptType::P2wsh)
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
                                || stack_items
                                    > notable::MAX_STANDARD_P2WSH_STACK_ITEMS
                                || item_too_large
                            {
                                push_unique_reason(
                                    &mut view_nonstandard_reasons,
                                    "p2wsh_policy",
                                );
                            }
                            if ws_len >= 300 {
                                let ws_bytes = &decoded_items[stack_items];
                                if !ws_bytes.is_empty() {
                                    if let Some(fp) =
                                        script_parse::classify_and_fingerprint_pq_script(
                                            ws_bytes,
                                            script_parse::ScriptContext::P2wsh,
                                        )
                                    {
                                        script_parse::update_pq_match(
                                            &mut view_pq_match,
                                            fp.pq_match,
                                        );
                                        script_parse::push_unique_fingerprint(
                                            &mut view_script_fingerprints,
                                            fp,
                                        );
                                    }
                                }
                            }
                        }
                    }
                } else if prevout_script_type == Some(PrevoutScriptType::P2sh)
                    && scriptsig_bytes.len() >= 300
                {
                    if let Some(redeem) =
                        super::script_templates::last_push_slice(
                            &scriptsig_bytes,
                        )
                    {
                        if redeem.len() >= 300 {
                            if let Some(fp) =
                                script_parse::classify_and_fingerprint_pq_script(
                                    redeem,
                                    script_parse::ScriptContext::P2sh,
                                )
                            {
                                script_parse::update_pq_match(
                                    &mut view_pq_match,
                                    fp.pq_match,
                                );
                                script_parse::push_unique_fingerprint(
                                    &mut view_script_fingerprints,
                                    fp,
                                );
                            }
                        }
                    }
                }

                if let Some(seq) = vin.sequence {
                    if seq < 0xFFFF_FFFE {
                        is_rbf = true;
                    }
                    if tx_version_u64 >= 2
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

        // --- Outputs (decoded once for both Block/Extended & TxView) ---
        let vouts_opt = tx.vout.as_deref();
        let vout_len = vouts_opt.map_or(0, <[RawVoutV3]>::len);
        let cj_eligible = !tx_has_inscription
            && tx_in_count >= 5
            && vout_len >= 5
            && tx_in_count < vout_len.saturating_mul(5)
            && vout_len < tx_in_count.saturating_mul(5);
        let mut tx_spendable_outputs: Vec<(u64, [u8; 32])> = if cj_eligible {
            Vec::with_capacity(vout_len)
        } else {
            Vec::new()
        };
        let mut tx_has_op_return = false;
        let mut tx_has_reuse = false;
        let mut tx_reuse_value = 0u64;

        let mut view_outputs: Vec<TxOutputView> = if build_view {
            Vec::with_capacity(vout_len)
        } else {
            Vec::new()
        };
        let mut view_total_value = 0u64;
        let mut view_max_output_value = 0u64;
        let mut view_value_output_count = 0u64;
        let mut view_non_dust_output_count = 0u64;
        let mut view_op_return_text: Option<String> = None;

        if let Some(vouts) = vouts_opt {
            output_count += vouts.len() as u64;
            for (vout_idx, vout) in vouts.iter().enumerate() {
                let spk = vout.script_pub_key.as_ref();
                let spk_hex = spk.and_then(|s| s.hex.as_deref()).unwrap_or("");
                let raw_spk =
                    script_parse::decode_hex(spk_hex).unwrap_or_default();
                let is_op_return = raw_spk.first() == Some(&0x6a);
                if is_op_return {
                    tx_has_op_return = true;
                }
                let unspendable = is_unspendable_bytes(&raw_spk);
                if unspendable {
                    unspendable_output_count += 1;
                }
                let sats = vout
                    .value
                    .map(|v| (v * 100_000_000.0).round() as u64)
                    .unwrap_or(0);
                let view_sats = vout
                    .value
                    .map(|v| (v * 100_000_000.0).round().max(0.0) as u64)
                    .unwrap_or(0);
                total_output_value += sats;

                let mut cached_spk_hash: Option<[u8; 32]> = None;
                if !unspendable {
                    apply_utxo_delta(&mut ext, &raw_spk, sats, 1);
                    if cj_eligible && !tx_has_op_return {
                        let h = hash_script_pubkey(&raw_spk);
                        cached_spk_hash = Some(h);
                        tx_spendable_outputs.push((sats, h));
                    }
                    if sats <= 546 {
                        ext.dust_output_count += 1;
                    }
                    if !tx_input_spks.is_empty()
                        && tx_input_spks.iter().any(|in_spk| in_spk == &raw_spk)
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

                match spk.and_then(|s| s.script_type.as_deref()) {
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
                                OpReturnType::SegwitCommit => {}
                                OpReturnType::Runes => {
                                    runes_count += 1;
                                    runes_bytes += bytes;
                                    tx_has_runes = true;
                                    op_return_count += 1;
                                    op_return_bytes += bytes;
                                }
                                OpReturnType::Omni => {
                                    omni_count += 1;
                                    omni_bytes += bytes;
                                    op_return_count += 1;
                                    op_return_bytes += bytes;
                                }
                                OpReturnType::Counterparty => {
                                    counterparty_count += 1;
                                    counterparty_bytes += bytes;
                                    op_return_count += 1;
                                    op_return_bytes += bytes;
                                }
                                OpReturnType::DataCarrier => {
                                    data_carrier_count += 1;
                                    data_carrier_bytes += bytes;
                                    op_return_count += 1;
                                    op_return_bytes += bytes;
                                }
                            }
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

                // Lookout TxView output tracking
                if build_view {
                    let spk_hash = cached_spk_hash
                        .unwrap_or_else(|| hash_script_pubkey(&raw_spk));
                    view_total_value =
                        view_total_value.saturating_add(view_sats);
                    if view_sats > view_max_output_value {
                        view_max_output_value = view_sats;
                    }
                    if view_sats > 0 {
                        view_value_output_count += 1;
                    }
                    if !is_op_return
                        && view_sats >= notable::FAN_OUT_MIN_AVG_SATS
                    {
                        view_non_dust_output_count += 1;
                    }
                    if is_op_return && view_op_return_text.is_none() {
                        view_op_return_text =
                            extract_readable_op_return(&raw_spk, height);
                    }
                    match script_parse::classify_output_standardness(&raw_spk) {
                        script_parse::OutputStandardness::Standard => {}
                        script_parse::OutputStandardness::BareMultisigOver3(
                            _,
                        ) => {
                            push_unique_reason(
                                &mut view_nonstandard_reasons,
                                "bare_multisig_gt3",
                            );
                        }
                        script_parse::OutputStandardness::NonStandardScript => {
                            push_unique_reason(
                                &mut view_nonstandard_reasons,
                                "nonstandard_script",
                            );
                        }
                    }
                    if !is_op_return && raw_spk.len() >= 300 {
                        if let Some(fp) =
                            script_parse::classify_and_fingerprint_pq_script(
                                &raw_spk,
                                script_parse::ScriptContext::Bare,
                            )
                        {
                            script_parse::update_pq_match(
                                &mut view_pq_match,
                                fp.pq_match,
                            );
                            script_parse::push_unique_fingerprint(
                                &mut view_script_fingerprints,
                                fp,
                            );
                        }
                    }
                    view_outputs.push(TxOutputView {
                        vout: vout.n.unwrap_or(vout_idx as u64) as u32,
                        value: view_sats,
                        spk_hash,
                        is_op_return,
                    });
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

        if tx_has_inscription {
            inscription_fees += this_fee_sats;
        }
        if tx_has_runes {
            runes_fees += this_fee_sats;
        }
        if tx_has_inscription && tx_has_runes {
            protocol_overlap_fees += this_fee_sats;
        }

        if tx_has_taproot_input {
            taproot_tx_count += 1;
        } else if has_witness {
            segwit_tx_count += 1;
        } else {
            legacy_tx_count += 1;
        }

        if let Some(ref txid_str) = tx.txid {
            let tx_weight =
                tx.weight.unwrap_or_else(|| tx_size.saturating_mul(4));
            let stripped_size = if tx_size > 0 && tx_weight >= tx_size {
                (tx_weight - tx_size) / 3
            } else {
                tx_size
            };
            let view_vsize = tx.vsize.or(tx.size).unwrap_or(0) as u32;
            if let Some(f) = view_fee {
                if view_vsize > 0 {
                    view_fee_rates.push(f as f64 / view_vsize as f64);
                }
            }
            tx_views.push(TxView {
                txid: txid_str.clone(),
                txid_bytes: parse_txid_bytes(txid_str),
                inputs: view_inputs,
                outputs: view_outputs,
                value: view_total_value,
                max_output_value: view_max_output_value,
                value_output_count: view_value_output_count,
                non_dust_output_count: view_non_dust_output_count,
                input_count: tx_in_count as u64,
                output_count: vout_len as u64,
                fee: view_fee,
                vsize: view_vsize,
                witness_bytes: view_witness_bytes,
                max_inscription_bytes: view_max_inscription_bytes,
                inscription_mime: view_inscription_mime,
                op_return_text: view_op_return_text,
                protocol_flags: 0,
                version: tx.version.map(|v| v as i32),
                weight: tx_weight,
                stripped_size,
                is_confirmed: true,
                pq_match: view_pq_match,
                script_fingerprints: view_script_fingerprints,
                nonstandard_reasons: view_nonstandard_reasons,
            });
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

    let block_median_fee_rate = if view_fee_rates.is_empty() {
        0.0
    } else {
        view_fee_rates.sort_unstable_by(|a, b| {
            a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal)
        });
        view_fee_rates[(view_fee_rates.len() - 1) / 2]
    };

    let seed = if let Some((expected_height, expected_hash)) = expected_polled {
        let raw_hash = raw
            .hash
            .as_deref()
            .ok_or_else(|| StatsError::Rpc("getblock missing hash".into()))?
            .to_string();
        let txids: Vec<String> = txs_slice
            .iter()
            .map(|tx| {
                tx.txid
                    .clone()
                    .ok_or_else(|| StatsError::Rpc("tx missing txid".into()))
            })
            .collect::<Result<Vec<_>, _>>()?;
        let exact = BlockTxids {
            hash: raw_hash,
            confirmations: raw.confirmations,
            height,
            timestamp: time,
            size,
            weight,
            tx_count: n_tx,
            txids,
        }
        .validate(expected_hash)?;
        if exact.height != expected_height {
            return Err(StatsError::Rpc(
                "unexpected polled block height".into(),
            ));
        }
        let seed_miner =
            (!miner.is_empty() && miner != "Unknown").then(|| miner.clone());
        Some(PolledBlockSeed {
            ids: exact,
            exact_fees: seed_exact_fees,
            miner: seed_miner,
        })
    } else {
        None
    };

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

    Ok(ParsedLiveBlockV3 {
        block,
        seed,
        extended: (!missing_prevout && !txs_slice.is_empty()).then_some(ext),
        block_median_fee_rate,
        tx_views,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stats::notable_ingest::parse_block_v3;
    use crate::stats::rpc::BitcoinRpc;
    use serde_json::json;

    fn assert_blocks_equal(a: &Block, b: &Block) {
        // Compare via serialized JSON for exhaustive field-by-field parity
        // across all 83 Block fields without risking a forgotten struct field.
        let va = serde_json::to_value(a).unwrap();
        let vb = serde_json::to_value(b).unwrap();
        assert_eq!(va, vb, "Block mismatch between typed v3 and legacy Value");
    }

    fn assert_ext_equal(a: &BlockExtendedStats, b: &BlockExtendedStats) {
        assert_eq!(a.height, b.height);
        assert_eq!(a.same_tx_reuse_tx_count, b.same_tx_reuse_tx_count);
        assert_eq!(a.same_tx_reuse_value, b.same_tx_reuse_value);
        assert_eq!(a.p2pkh_value, b.p2pkh_value);
        assert_eq!(a.p2sh_value, b.p2sh_value);
        assert_eq!(a.p2wpkh_value, b.p2wpkh_value);
        assert_eq!(a.p2wsh_value, b.p2wsh_value);
        assert_eq!(a.uncompressed_pubkey_count, b.uncompressed_pubkey_count);
        assert_eq!(a.net_p2pk_count, b.net_p2pk_count);
        assert_eq!(a.net_p2pk_value, b.net_p2pk_value);
        assert_eq!(a.net_p2tr_count, b.net_p2tr_count);
        assert_eq!(a.net_p2tr_value, b.net_p2tr_value);
        assert_eq!(a.net_multisig_count, b.net_multisig_count);
        assert_eq!(a.net_multisig_value, b.net_multisig_value);
        assert_eq!(a.net_p2pkh_count, b.net_p2pkh_count);
        assert_eq!(a.net_p2pkh_value, b.net_p2pkh_value);
        assert_eq!(a.net_p2sh_count, b.net_p2sh_count);
        assert_eq!(a.net_p2sh_value, b.net_p2sh_value);
        assert_eq!(a.net_p2wpkh_count, b.net_p2wpkh_count);
        assert_eq!(a.net_p2wpkh_value, b.net_p2wpkh_value);
        assert_eq!(a.net_p2wsh_count, b.net_p2wsh_count);
        assert_eq!(a.net_p2wsh_value, b.net_p2wsh_value);
        assert_eq!(a.net_p2a_count, b.net_p2a_count);
        assert_eq!(a.net_p2a_value, b.net_p2a_value);
        assert_eq!(a.net_other_count, b.net_other_count);
        assert_eq!(a.net_other_value, b.net_other_value);
        assert_eq!(a.timelock_height_count, b.timelock_height_count);
        assert_eq!(a.timelock_time_count, b.timelock_time_count);
        assert_eq!(a.csv_input_count, b.csv_input_count);
        assert_eq!(a.sighash_non_all_count, b.sighash_non_all_count);
        assert_eq!(a.taproot_annex_count, b.taproot_annex_count);
        assert_eq!(a.p2a_spend_count, b.p2a_spend_count);
        assert_eq!(a.coinjoin_tx_count, b.coinjoin_tx_count);
        assert_eq!(a.coinjoin_value, b.coinjoin_value);
        assert_eq!(a.dust_output_count, b.dust_output_count);
        assert_eq!(a.sub1_satvb_tx_count, b.sub1_satvb_tx_count);
        assert_eq!(a.zero_fee_tx_count, b.zero_fee_tx_count);
        assert_eq!(a.unclaimed_reward_sats, b.unclaimed_reward_sats);
        assert_eq!(a.taproot_witness_bytes, b.taproot_witness_bytes);
        assert_eq!(a.segwit_v0_witness_bytes, b.segwit_v0_witness_bytes);
    }

    fn assert_tx_views_equal(a: &[TxView], b: &[TxView]) {
        assert_eq!(a.len(), b.len(), "TxView count mismatch");
        for (va, vb) in a.iter().zip(b.iter()) {
            assert_eq!(va.txid, vb.txid);
            assert_eq!(va.txid_bytes, vb.txid_bytes);
            assert_eq!(va.value, vb.value);
            assert_eq!(va.max_output_value, vb.max_output_value);
            assert_eq!(va.value_output_count, vb.value_output_count);
            assert_eq!(va.non_dust_output_count, vb.non_dust_output_count);
            assert_eq!(va.input_count, vb.input_count);
            assert_eq!(va.output_count, vb.output_count);
            assert_eq!(va.fee, vb.fee);
            assert_eq!(va.vsize, vb.vsize);
            assert_eq!(va.witness_bytes, vb.witness_bytes);
            assert_eq!(va.max_inscription_bytes, vb.max_inscription_bytes);
            assert_eq!(va.inscription_mime, vb.inscription_mime);
            assert_eq!(va.op_return_text, vb.op_return_text);
            assert_eq!(va.version, vb.version);
            assert_eq!(va.weight, vb.weight);
            assert_eq!(va.stripped_size, vb.stripped_size);
            assert_eq!(va.is_confirmed, vb.is_confirmed);
            assert_eq!(va.nonstandard_reasons, vb.nonstandard_reasons);
            assert_eq!(
                va.pq_match.as_ref().map(|m| (m.family, m.script_bytes)),
                vb.pq_match.as_ref().map(|m| (m.family, m.script_bytes))
            );
            assert_eq!(va.inputs.len(), vb.inputs.len());
            for (ia, ib) in va.inputs.iter().zip(vb.inputs.iter()) {
                assert_eq!(ia.prev_outpoint, ib.prev_outpoint);
                assert_eq!(ia.prevout_spk_hash, ib.prevout_spk_hash);
                assert_eq!(ia.prevout_value, ib.prevout_value);
                assert_eq!(ia.prevout_height, ib.prevout_height);
                assert_eq!(ia.prevout_coinbase, ib.prevout_coinbase);
                assert_eq!(ia.prevout_script_type, ib.prevout_script_type);
                assert_eq!(ia.is_p2pk_scriptsig, ib.is_p2pk_scriptsig);
            }
            assert_eq!(va.outputs.len(), vb.outputs.len());
            for (oa, ob) in va.outputs.iter().zip(vb.outputs.iter()) {
                assert_eq!(oa.vout, ob.vout);
                assert_eq!(oa.value, ob.value);
                assert_eq!(oa.spk_hash, ob.spk_hash);
                assert_eq!(oa.is_op_return, ob.is_op_return);
            }
        }
    }

    #[test]
    fn typed_v3_matches_legacy_value_parsers_across_all_script_and_protocol_types(
    ) {
        let block_hash =
            "0000000000000000000123456789abcdef0123456789abcdef0123456789abcd";
        let cb_txid = "00".repeat(32);
        let tx1_id = "11".repeat(32);
        let tx2_id = "22".repeat(32);
        let tx3_id = "33".repeat(32);
        let prev_txid = "aa".repeat(32);

        // Minimal Ordinals text/plain inscription tapscript:
        // OP_FALSE OP_IF "ord" OP_1 "text/plain" OP_0 "hello!" OP_ENDIF
        let tapscript_hex = format!(
            "0063036f726401010a{}0006{}68",
            "746578742f706c61696e", // text/plain
            "68656c6c6f21"          // hello!
        );
        // Valid 33-byte control block with leaf version 0xc0
        let ctrl_block_hex = format!("c0{}", "ab".repeat(32));
        // Taproot annex starting with 0x50
        let annex_hex = "50010203";

        // P2TR scriptPubKey (OP_1 <32 bytes>)
        let p2tr_spk = format!("5120{}", "42".repeat(32));
        // P2WPKH scriptPubKey (OP_0 <20 bytes>)
        let p2wpkh_spk = format!("0014{}", "55".repeat(20));
        // P2A anchor scriptPubKey
        let p2a_spk = "51024e73";
        // Runes OP_RETURN OP_13 <payload>
        let runes_spk = "6a5d0401020304";
        // Human-readable OP_RETURN "We Hodl BTC test!"
        let msg_spk = "6a11576520486f646c20425443207465737421";
        // SegWit witness commitment on coinbase
        let wit_commit_spk = format!("6a24aa21a9ed{}", "00".repeat(32));
        // Merged mining RSKBLOCK tag on coinbase (0x29 = 41 bytes: "RSKBLOCK:" + 32-byte hash)
        let rsk_spk = format!("6a2952534b424c4f434b3a{}", "11".repeat(32));
        // Coinbase scriptSig hex containing "/Foundry USA Pool/"
        let cb_scriptsig_hex = "0380d10d2f466f756e6472792055534120506f6f6c2f";

        let raw_json = json!({
            "hash": block_hash,
            "confirmations": 1,
            "height": 900_000,
            "time": 1_750_000_000u64,
            "nTx": 4,
            "size": 12_000,
            "weight": 36_000,
            "difficulty": 100_000_000_000.0,
            "version": 0x2000_0000u64,
            "tx": [
                {
                    "txid": cb_txid,
                    "version": 2,
                    "locktime": 899_999,
                    "size": 300,
                    "vsize": 250,
                    "weight": 1000,
                    "vin": [{
                        "coinbase": cb_scriptsig_hex,
                        "sequence": 0xFFFF_FFFEu64,
                        "txinwitness": ["00".repeat(32)]
                    }],
                    "vout": [
                        {
                            "value": 3.1255,
                            "n": 0,
                            "scriptPubKey": {
                                "type": "witness_v0_keyhash",
                                "hex": p2wpkh_spk,
                                "address": "bc1qtestmineraddress"
                            }
                        },
                        {
                            "value": 0.0,
                            "n": 1,
                            "scriptPubKey": {
                                "type": "nulldata",
                                "hex": wit_commit_spk
                            }
                        },
                        {
                            "value": 0.0,
                            "n": 2,
                            "scriptPubKey": {
                                "type": "nulldata",
                                "hex": rsk_spk
                            }
                        }
                    ]
                },
                {
                    // Tx 1: Taproot script-path + inscription + annex + Runes + same-tx reuse
                    "txid": tx1_id,
                    "version": 2,
                    "locktime": 899_900,
                    "size": 450,
                    "vsize": 220,
                    "weight": 880,
                    "fee": 0.00022,
                    "vin": [{
                        "txid": prev_txid,
                        "vout": 0,
                        "sequence": 0x0000_000au64,
                        "scriptSig": { "hex": "" },
                        "txinwitness": [tapscript_hex, ctrl_block_hex, annex_hex],
                        "prevout": {
                            "generated": false,
                            "height": 850_000,
                            "value": 1.0,
                            "scriptPubKey": {
                                "type": "witness_v1_taproot",
                                "hex": p2tr_spk
                            }
                        }
                    }],
                    "vout": [
                        {
                            "value": 0.99978,
                            "n": 0,
                            "scriptPubKey": {
                                "type": "witness_v1_taproot",
                                "hex": p2tr_spk
                            }
                        },
                        {
                            "value": 0.0,
                            "n": 1,
                            "scriptPubKey": {
                                "type": "nulldata",
                                "hex": runes_spk
                            }
                        }
                    ]
                },
                {
                    // Tx 2: v3 TRUC + P2A spend + readable OP_RETURN + dust + sub-1 sat/vB
                    "txid": tx2_id,
                    "version": 3,
                    "locktime": 1_749_999_000u64,
                    "size": 250,
                    "vsize": 200,
                    "weight": 800,
                    "fee": 0.00000100,
                    "vin": [{
                        "txid": prev_txid,
                        "vout": 1,
                        "sequence": 0xFFFF_FFFDu64,
                        "scriptSig": { "hex": "" },
                        "prevout": {
                            "generated": false,
                            "height": 899_999,
                            "value": 0.01,
                            "scriptPubKey": {
                                "type": "anchor",
                                "hex": p2a_spk
                            }
                        }
                    }],
                    "vout": [
                        {
                            "value": 0.00000500,
                            "n": 0,
                            "scriptPubKey": {
                                "type": "witness_v0_keyhash",
                                "hex": p2wpkh_spk
                            }
                        },
                        {
                            "value": 0.0,
                            "n": 1,
                            "scriptPubKey": {
                                "type": "nulldata",
                                "hex": msg_spk
                            }
                        },
                        {
                            "value": 0.0,
                            "n": 2,
                            "scriptPubKey": {
                                "type": "anchor",
                                "hex": p2a_spk
                            }
                        }
                    ]
                },
                {
                    // Tx 3: Taproot keypath + zero fee + dormant coinbase prevout
                    "txid": tx3_id,
                    "version": 1,
                    "locktime": 0,
                    "size": 190,
                    "vsize": 110,
                    "weight": 440,
                    "fee": 0.0,
                    "vin": [{
                        "txid": prev_txid,
                        "vout": 2,
                        "sequence": 0xFFFF_FFFFu64,
                        "scriptSig": { "hex": "" },
                        "txinwitness": ["cc".repeat(64)],
                        "prevout": {
                            "generated": true,
                            "height": 50_000,
                            "value": 50.0,
                            "scriptPubKey": {
                                "type": "witness_v1_taproot",
                                "hex": p2tr_spk
                            }
                        }
                    }],
                    "vout": [{
                        "value": 50.0,
                        "n": 0,
                        "scriptPubKey": {
                            "type": "witness_v0_keyhash",
                            "hex": p2wpkh_spk
                        }
                    }]
                }
            ]
        });

        let raw_typed: RawBlockV3 = serde_json::from_value(raw_json.clone())
            .expect("RawBlockV3 deserialization");
        let parsed =
            parse_typed_block_v3(&raw_typed, Some((900_000, block_hash)))
                .expect("parse_typed_block_v3");

        let (legacy_block, legacy_ext) =
            BitcoinRpc::parse_block_and_extended(&raw_json);
        let (_, _, _, legacy_med, legacy_views) =
            parse_block_v3(&raw_json).expect("legacy parse_block_v3");

        assert_blocks_equal(&parsed.block, &legacy_block);
        assert_ext_equal(
            parsed.extended.as_ref().expect("extended present"),
            &legacy_ext,
        );
        assert_eq!(parsed.block_median_fee_rate, legacy_med);
        assert_tx_views_equal(&parsed.tx_views, &legacy_views);

        let seed = parsed.seed.expect("polled seed present");
        assert_eq!(seed.ids.hash, block_hash);
        assert_eq!(seed.ids.txids.len(), 4);
        assert_eq!(seed.exact_fees, Some(22_000 + 100));
        assert_eq!(seed.miner.as_deref(), Some("Foundry USA"));
        assert_eq!(parsed.block.coinbase_op_return_tags, "RSKBLOCK");
    }

    #[test]
    fn missing_prevout_suppresses_extended_stats_safely() {
        let block_hash =
            "0000000000000000000123456789abcdef0123456789abcdef0123456789abcd";
        let raw_json = json!({
            "hash": block_hash,
            "confirmations": 1,
            "height": 900_001,
            "time": 1_750_000_600u64,
            "nTx": 2,
            "size": 500,
            "weight": 1500,
            "difficulty": 1.0,
            "version": 1,
            "tx": [
                { "txid": "00".repeat(32), "vin": [{ "coinbase": "00" }], "vout": [] },
                {
                    "txid": "11".repeat(32),
                    "fee": 0.0001,
                    "vsize": 100,
                    "vin": [{ "txid": "aa".repeat(32), "vout": 0 }],
                    "vout": []
                }
            ]
        });
        let raw_typed: RawBlockV3 = serde_json::from_value(raw_json).unwrap();
        let parsed =
            parse_typed_block_v3(&raw_typed, Some((900_001, block_hash)))
                .unwrap();
        assert!(
            parsed.extended.is_none(),
            "missing vin.prevout must suppress BlockExtendedStats to protect UTXO deltas"
        );
    }

    #[test]
    fn rejects_missing_required_fields_and_handles_empty_tx_or_negative_version(
    ) {
        // Missing height/hash/time/tx must error even when expected_polled is None.
        let missing_height: RawBlockV3 = serde_json::from_value(json!({
            "hash": "aa".repeat(32),
            "time": 1_750_000_000u64,
            "tx": []
        }))
        .unwrap();
        assert!(parse_typed_block_v3(&missing_height, None).is_err());

        let missing_tx: RawBlockV3 = serde_json::from_value(json!({
            "hash": "aa".repeat(32),
            "height": 100,
            "time": 1_750_000_000u64
        }))
        .unwrap();
        assert!(parse_typed_block_v3(&missing_tx, None).is_err());

        // Empty tx array must never emit an all-zero BlockExtendedStats row,
        // and negative signed int32_t block versions deserialize cleanly.
        let empty_tx_neg_ver: RawBlockV3 = serde_json::from_value(json!({
            "hash": "bb".repeat(32),
            "height": 100,
            "time": 1_750_000_000u64,
            "version": -1,
            "tx": []
        }))
        .unwrap();
        let parsed = parse_typed_block_v3(&empty_tx_neg_ver, None).unwrap();
        assert_eq!(parsed.block.version, 0);
        assert!(parsed.extended.is_none());
    }
}
