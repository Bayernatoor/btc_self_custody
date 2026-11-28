//! Classification of OP_RETURN outputs, Bitcoin Stamps, and mining pool
//! identification.
//!
//! ## OP_RETURN Classification
//!
//! Every OP_RETURN output is classified into one of five types:
//!
//! - **SegwitCommit**: Coinbase SegWit commitment (`6a24aa21a9ed` prefix).
//! - **Runes**: A runestone (`6a5d` = `OP_RETURN OP_13`), counted from block
//!   840,000 where Runes launched.
//! - **Omni**: Omni Layer protocol (`6f6d6e69` = `"omni"` in ASCII after push).
//! - **Counterparty**: Cleartext `"CNTRPRTY"` prefix or RC4-obfuscated payload
//!   decrypted with `vin[0].txid` yielding `"CNTRPRTY"` at offset 0.
//! - **DataCarrier**: Everything else (generic data embedding).
//!
//! ## Bitcoin Stamps Classification
//!
//! Bitcoin Stamps (and SRC-20) embed RC4-obfuscated data inside 1-of-3 bare
//! multisig fake public keys (`pk0[1..32]`), keyed by `vin[0].txid`. After a
//! 2-byte big-endian payload length prefix, bytes `[2..8]` equal `"stamp:"`
//! (case-insensitive).
//!
//! ## Miner Identification
//!
//! Uses a vendored snapshot of `mempool/mining-pools` `pools-v2.json` (MIT
//! license, 172 pools, 207 coinbase tags, 220 payout addresses), plus dynamic
//! `OCEAN / <subminer>` extraction for OCEAN template miners.

use std::collections::HashMap;
use std::sync::OnceLock;

use serde::Deserialize;

use super::script_parse;

/// Vendored `mempool/mining-pools` `pools-v2.json` (MIT licensed).
const POOLS_V2_JSON: &str = include_str!("pools_v2.json");

/// Classification result for a single OP_RETURN output.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpReturnType {
    /// BIP-141 SegWit commitment in coinbase (excluded from OP_RETURN totals).
    SegwitCommit,
    /// Runes protocol marker (only valid at height >= 840,000).
    Runes,
    /// Omni Layer protocol output.
    Omni,
    /// Counterparty protocol output (cleartext or RC4-obfuscated).
    Counterparty,
    /// Generic data carrier (no known protocol prefix matched).
    DataCarrier,
}

/// First Bitcoin Stamps mainnet block (March 2023).
pub const STAMPS_START_HEIGHT: u64 = 779_652;

/// Generate up to `out.len()` bytes of RC4 keystream XORed with `data`.
///
/// Only generates the prefix needed for header checks (8 bytes for Counterparty
/// and Stamps) so we never decrypt multi-kilobyte payloads unnecessarily.
pub fn rc4_xor_prefix(key: &[u8], data: &[u8], out: &mut [u8]) -> usize {
    if key.is_empty() || data.is_empty() || out.is_empty() {
        return 0;
    }
    let mut s = [0u8; 256];
    for (i, slot) in s.iter_mut().enumerate() {
        *slot = i as u8;
    }
    let mut j: u8 = 0;
    for i in 0..256 {
        j = j.wrapping_add(s[i]).wrapping_add(key[i % key.len()]);
        s.swap(i, j as usize);
    }
    let n = data.len().min(out.len());
    let mut i: u8 = 0;
    let mut j: u8 = 0;
    for k in 0..n {
        i = i.wrapping_add(1);
        j = j.wrapping_add(s[i as usize]);
        s.swap(i as usize, j as usize);
        let ks = s[s[i as usize].wrapping_add(s[j as usize]) as usize];
        out[k] = data[k] ^ ks;
    }
    n
}

/// Classify a nulldata (`OP_RETURN`) output by its scriptPubKey hex string.
///
/// Pass `first_input_txid` (display-order hex, 64 chars) to also detect
/// RC4-obfuscated Counterparty payloads (used on mainnet since 2014). Cheap
/// prefix tests run first so only otherwise-`DataCarrier` outputs pay for RC4.
pub fn classify(
    hex: &str,
    height: u64,
    first_input_txid: Option<&str>,
) -> OpReturnType {
    // SegWit commitment: OP_RETURN OP_PUSHBYTES_36 0xaa21a9ed (always 38 bytes)
    if hex.starts_with("6a24aa21a9ed") {
        return OpReturnType::SegwitCommit;
    }

    // Runes protocol: OP_RETURN OP_13 (0x5d) from block 840,000 onward.
    if hex.starts_with("6a5d") && height >= 840_000 {
        return OpReturnType::Runes;
    }

    if hex.len() < 4 {
        return OpReturnType::DataCarrier;
    }
    let payload = &hex[2..]; // skip 6a (OP_RETURN)

    // Omni Layer: cleartext "omni" prefix
    if contains_payload(payload, "6f6d6e69") {
        return OpReturnType::Omni;
    }

    // Counterparty cleartext: "CNTRPRTY" prefix (still used by bare/modern txs)
    if contains_payload(payload, "434e545250525459") {
        return OpReturnType::Counterparty;
    }

    // Counterparty RC4-obfuscated: decrypt the first 8 bytes of the first pushed
    // slice using the raw bytes of vin[0].txid as the RC4 key.
    if let Some(txid_hex) = first_input_txid {
        if let Some(raw_spk) = script_parse::decode_hex(hex) {
            if classify_counterparty_rc4_bytes(&raw_spk, txid_hex) {
                return OpReturnType::Counterparty;
            }
        }
    }

    OpReturnType::DataCarrier
}

/// Same as [`classify`], operating on raw scriptPubKey bytes and raw 32-byte
/// display-order `vin[0].txid` bytes (zero hex allocation for the raw-block
/// backfill hot path).
pub fn classify_bytes(
    spk: &[u8],
    height: u64,
    first_input_txid_display: Option<&[u8; 32]>,
) -> OpReturnType {
    if spk.len() >= 6
        && spk[0] == 0x6a
        && spk[1] == 0x24
        && spk[2..6] == [0xaa, 0x21, 0xa9, 0xed]
    {
        return OpReturnType::SegwitCommit;
    }
    if spk.len() >= 2 && spk[0] == 0x6a && spk[1] == 0x5d && height >= 840_000 {
        return OpReturnType::Runes;
    }
    let Some(pushes) = script_parse::extract_op_return_pushes(spk) else {
        return OpReturnType::DataCarrier;
    };
    let Some(first) = pushes.first() else {
        return OpReturnType::DataCarrier;
    };
    if first.starts_with(b"omni") {
        return OpReturnType::Omni;
    }
    if first.starts_with(b"CNTRPRTY") {
        return OpReturnType::Counterparty;
    }
    if first.len() >= 8 {
        if let Some(key) = first_input_txid_display {
            let mut dec = [0u8; 8];
            if rc4_xor_prefix(key, first, &mut dec) == 8 && &dec == b"CNTRPRTY"
            {
                return OpReturnType::Counterparty;
            }
        }
    }
    OpReturnType::DataCarrier
}

fn classify_counterparty_rc4_bytes(spk: &[u8], txid_hex: &str) -> bool {
    if txid_hex.len() != 64 {
        return false;
    }
    let Some(pushes) = script_parse::extract_op_return_pushes(spk) else {
        return false;
    };
    let Some(first) = pushes.first() else {
        return false;
    };
    if first.len() < 8 {
        return false;
    }
    let Some(key) = script_parse::decode_hex(txid_hex) else {
        return false;
    };
    let mut dec = [0u8; 8];
    rc4_xor_prefix(&key, first, &mut dec) == 8 && &dec == b"CNTRPRTY"
}

/// Detect a Bitcoin Stamps / SRC-20 bare-multisig output.
///
/// Bitcoin Stamps packs RC4-encrypted data into the 31-byte middle slice
/// (`pk[1..32]`) of fake compressed public keys inside 1-of-3 bare multisig
/// outputs, keyed by the display-order bytes of `vin[0].txid`. Decrypted bytes
/// `[0..2]` are a big-endian payload length and bytes `[2..8]` are `"stamp:"`
/// (case-insensitive).
pub fn is_bitcoin_stamp_output(
    spk: &[u8],
    height: u64,
    first_input_txid_display: Option<&[u8]>,
) -> bool {
    if height < STAMPS_START_HEIGHT {
        return false;
    }
    let Some(key) = first_input_txid_display else {
        return false;
    };
    if key.len() != 32 {
        return false;
    }
    // Classic 1-of-3 bare multisig: OP_1 (0x51) <33B pk0> <33B pk1> <33B pk2> OP_3 (0x53) OP_CHECKMULTISIG (0xae)
    // Allow any m-of-n bare multisig whose first key is 33 bytes (starts with 0x02 or 0x03).
    if spk.len() < 37
        || !(0x51..=0x60).contains(&spk[0])
        || spk[spk.len() - 1] != 0xae
        || !(0x51..=0x60).contains(&spk[spk.len() - 2])
    {
        return false;
    }
    if spk[1] != 33 {
        return false;
    }
    let pk0 = &spk[2..35];
    if pk0[0] != 0x02 && pk0[0] != 0x03 {
        return false;
    }
    let data = &pk0[1..32]; // 31 bytes of RC4 ciphertext
    let mut dec = [0u8; 8];
    if rc4_xor_prefix(key, data, &mut dec) < 8 {
        return false;
    }
    dec[2..8].eq_ignore_ascii_case(b"stamp:")
        || dec[0..6].eq_ignore_ascii_case(b"stamp:")
}

/// Check if the payload (after OP_RETURN) starts with the given prefix
/// after skipping the push-length opcode byte(s).
fn contains_payload(payload: &str, prefix: &str) -> bool {
    if payload.len() >= 2 + prefix.len() && payload[2..].starts_with(prefix) {
        return true;
    }
    if payload.starts_with("4c")
        && payload.len() >= 4 + prefix.len()
        && payload[4..].starts_with(prefix)
    {
        return true;
    }
    if payload.starts_with("4d")
        && payload.len() >= 6 + prefix.len()
        && payload[6..].starts_with(prefix)
    {
        return true;
    }
    false
}

// ---------------------------------------------------------------------------
// Vendored mempool.space pools-v2.json matcher
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
struct RawPoolEntry {
    name: String,
    #[serde(default)]
    addresses: Vec<String>,
    #[serde(default)]
    tags: Vec<String>,
}

struct PoolIndex {
    /// `(tag, pool_name)` sorted by descending tag byte length (longest wins).
    tags_cs: Vec<(String, String)>,
    /// Lowercased `(tag, pool_name)` for tags >= 5 bytes, sorted longest-first.
    tags_ci: Vec<(String, String)>,
    /// Payout address -> pool name.
    addresses: HashMap<String, String>,
}

fn pool_index() -> &'static PoolIndex {
    static INDEX: OnceLock<PoolIndex> = OnceLock::new();
    INDEX.get_or_init(|| {
        let entries: Vec<RawPoolEntry> = serde_json::from_str(POOLS_V2_JSON)
            .expect("vendored pools_v2.json must be valid JSON");
        let mut tags_cs: Vec<(String, String)> = Vec::new();
        let mut tags_ci: Vec<(String, String)> = Vec::new();
        let mut addresses: HashMap<String, String> = HashMap::new();

        for entry in entries {
            for addr in entry.addresses {
                addresses.entry(addr).or_insert_with(|| entry.name.clone());
            }
            for tag in entry.tags {
                if tag.is_empty() {
                    continue;
                }
                if tag.len() >= 5 {
                    tags_ci.push((tag.to_lowercase(), entry.name.clone()));
                }
                tags_cs.push((tag, entry.name.clone()));
            }
        }
        tags_cs.sort_by(|a, b| {
            b.0.len().cmp(&a.0.len()).then_with(|| a.0.cmp(&b.0))
        });
        tags_ci.sort_by(|a, b| {
            b.0.len().cmp(&a.0.len()).then_with(|| a.0.cmp(&b.0))
        });
        PoolIndex {
            tags_cs,
            tags_ci,
            addresses,
        }
    })
}

/// Decode coinbase hex to text and identify the mining pool using vendored
/// `mempool/mining-pools` `pools-v2.json` tags plus optional coinbase payout
/// addresses.
///
/// Matching order:
/// 1. OCEAN template miners (`ocean.xyz` -> `"OCEAN / <subminer>"` or `"OCEAN"`).
/// 2. Case-sensitive coinbase tags (longest tag wins).
/// 3. Case-insensitive coinbase tags (`len >= 5`, longest tag wins, catching
///    variants like `"Mined by Secpool"` without short-tag false positives).
/// 4. Known coinbase payout addresses from `pools-v2.json`.
pub fn identify_miner_with_addresses(
    coinbase_hex: &str,
    payout_addresses: &[&str],
) -> String {
    let bytes = script_parse::decode_hex(coinbase_hex).unwrap_or_default();
    identify_miner_from_bytes(&bytes, payout_addresses)
}

/// Same as [`identify_miner_with_addresses`], taking raw coinbase scriptSig
/// bytes directly (avoids hex round-trip in raw-block parsers).
pub fn identify_miner_from_bytes(
    bytes: &[u8],
    payout_addresses: &[&str],
) -> String {
    let text = String::from_utf8_lossy(bytes);
    let lower = text.to_lowercase();

    // 1. OCEAN template miners: require full domain to avoid false matches on
    // early blocks like block 270,035 ("Mined by user oceandull").
    if lower.contains("ocean.xyz") {
        if let Some(sub_miner) = extract_ocean_subminer(bytes) {
            return format!("OCEAN / {sub_miner}");
        }
        return "OCEAN".to_string();
    }

    let idx = pool_index();

    // 2. Exact case-sensitive longest-tag match.
    for (tag, name) in &idx.tags_cs {
        if text.contains(tag.as_str()) {
            return name.clone();
        }
    }

    // 3. Case-insensitive longest-tag match for non-trivial tags (>= 5 bytes).
    for (tag_lc, name) in &idx.tags_ci {
        if lower.contains(tag_lc.as_str()) {
            return name.clone();
        }
    }

    // 4. Payout address fallback (covers untagged blocks from known pool addresses).
    for addr in payout_addresses {
        if let Some(name) = idx.addresses.get(*addr) {
            return name.clone();
        }
    }

    "Unknown".to_string()
}

/// Identify mining pool from coinbase scriptSig hex alone (no payout address
/// fallback). Backwards-compatible wrapper over [`identify_miner_with_addresses`].
pub fn identify_miner(coinbase_hex: &str) -> String {
    identify_miner_with_addresses(coinbase_hex, &[])
}

/// Extract the sub-miner name from an OCEAN coinbase.
/// Looks for printable ASCII (2+ chars) after the `>` closing `< OCEAN.XYZ >`.
fn extract_ocean_subminer(bytes: &[u8]) -> Option<String> {
    let gt_pos = bytes.iter().position(|&b| b == b'>')?;
    let after_gt = gt_pos + 1;

    let name: String = bytes[after_gt..]
        .iter()
        .skip_while(|&&b| !(0x20..=0x7e).contains(&b))
        .take_while(|&&b| (0x20..=0x7e).contains(&b))
        .map(|&b| b as char)
        .collect();

    let trimmed = name.trim();
    if trimmed.len() >= 2 {
        Some(trimmed.to_string())
    } else {
        None
    }
}

/// Calculate block subsidy in satoshis for a given height.
/// Subsidy starts at 50 BTC (5,000,000,000 sats) and halves every 210,000 blocks.
pub fn block_subsidy(height: u64) -> u64 {
    let halvings = height / 210_000;
    if halvings >= 64 {
        return 0;
    }
    5_000_000_000u64 >> halvings
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex_encode(s: &str) -> String {
        s.as_bytes().iter().map(|b| format!("{b:02x}")).collect()
    }

    // -----------------------------------------------------------------------
    // block_subsidy
    // -----------------------------------------------------------------------

    #[test]
    fn subsidy_era_0() {
        assert_eq!(block_subsidy(0), 5_000_000_000);
        assert_eq!(block_subsidy(1), 5_000_000_000);
        assert_eq!(block_subsidy(209_999), 5_000_000_000);
    }

    #[test]
    fn subsidy_era_1() {
        assert_eq!(block_subsidy(210_000), 2_500_000_000);
        assert_eq!(block_subsidy(419_999), 2_500_000_000);
    }

    #[test]
    fn subsidy_era_2() {
        assert_eq!(block_subsidy(420_000), 1_250_000_000);
        assert_eq!(block_subsidy(629_999), 1_250_000_000);
    }

    #[test]
    fn subsidy_era_3() {
        assert_eq!(block_subsidy(630_000), 625_000_000);
        assert_eq!(block_subsidy(839_999), 625_000_000);
    }

    #[test]
    fn subsidy_era_4_current() {
        assert_eq!(block_subsidy(840_000), 312_500_000);
        assert_eq!(block_subsidy(941_000), 312_500_000);
    }

    #[test]
    fn subsidy_zero_after_64_halvings() {
        assert_eq!(block_subsidy(13_440_000), 0);
        assert_eq!(block_subsidy(100_000_000), 0);
    }

    #[test]
    fn subsidy_last_nonzero_era() {
        assert!(block_subsidy(32 * 210_000) > 0);
        assert_eq!(block_subsidy(33 * 210_000), 0);
    }

    // -----------------------------------------------------------------------
    // RC4 + OP_RETURN + Counterparty + Stamps
    // -----------------------------------------------------------------------

    #[test]
    fn rc4_known_vector() {
        // RFC 6229 / Wikipedia test vector: Key="Key", Plaintext="Plaintext"
        // Ciphertext = BB F3 16 E8 D9 40 AF 0A D3
        let mut out = [0u8; 8];
        assert_eq!(rc4_xor_prefix(b"Key", b"Plaintext", &mut out), 8);
        assert_eq!(out, [0xbb, 0xf3, 0x16, 0xe8, 0xd9, 0x40, 0xaf, 0x0a]);
    }

    #[test]
    fn classify_segwit_commit() {
        let hex = "6a24aa21a9ede2f61c3f71d1defd3fa999dfa36953755c690689799962b48bebd836974e8cf9";
        assert_eq!(classify(hex, 900_000, None), OpReturnType::SegwitCommit);
    }

    #[test]
    fn classify_runes_prefix_after_launch() {
        assert_eq!(classify("6a5d0014", 840_000, None), OpReturnType::Runes);
        assert_eq!(classify("6a5d", 840_001, None), OpReturnType::Runes);
    }

    #[test]
    fn classify_runes_prefix_before_launch() {
        assert_eq!(
            classify("6a5d0014", 839_999, None),
            OpReturnType::DataCarrier
        );
    }

    #[test]
    fn a_short_op_return_is_not_a_runestone() {
        for height in [840_000, 850_000, 975_000] {
            assert_eq!(
                classify("6a00", height, None),
                OpReturnType::DataCarrier
            );
            assert_eq!(
                classify("6a023a29", height, None),
                OpReturnType::DataCarrier
            );
            assert_eq!(
                classify("6a046e6f7065", height, None),
                OpReturnType::DataCarrier
            );
        }
        assert_eq!(classify("6a5d", 840_000, None), OpReturnType::Runes);
    }

    #[test]
    fn classify_omni() {
        let hex = "6a146f6d6e6900000000000000010000000005f5e100";
        assert_eq!(classify(hex, 300_000, None), OpReturnType::Omni);
    }

    #[test]
    fn classify_counterparty_cleartext() {
        let hex = "6a28434e5452505254590000000000000000000000000000000000000000000000000000000000000000";
        assert_eq!(classify(hex, 300_000, None), OpReturnType::Counterparty);
        // Bare modern 2026 Counterparty cleartext tag (verified in block 977,764)
        assert_eq!(
            classify("6a08434e545250525459", 977_764, None),
            OpReturnType::Counterparty
        );
    }

    #[test]
    fn classify_counterparty_rc4_real_mainnet_block_460000() {
        // Real mainnet Counterparty RC4 outputs captured from block 460,000.
        let vectors = [
            (
                "96bb81656f868f0c16c985d00f8440ef1914bf432856c8140920fe8b3c89b55c",
                "6a1c5dd6b8f6ce8c9027109962f9ce23ad1249c44fb691ba528cffd38803",
            ),
            (
                "c00efbd214086df9f82172b6115cd034bdefb1bc05977ed3752b3faccdca8320",
                "6a1c6bae1ba95b9b55eb102b4e8f48fea2d29c97531c5e7bc6ce4332892b",
            ),
        ];
        for (vin0_txid, spk_hex) in vectors {
            assert_eq!(
                classify(spk_hex, 460_000, Some(vin0_txid)),
                OpReturnType::Counterparty
            );
            // Without the RC4 key it falls back to DataCarrier.
            assert_eq!(
                classify(spk_hex, 460_000, None),
                OpReturnType::DataCarrier
            );
            // Raw-bytes fast path must agree identically.
            let raw_spk = script_parse::decode_hex(spk_hex).unwrap();
            let raw_key: [u8; 32] = script_parse::decode_hex(vin0_txid)
                .unwrap()
                .try_into()
                .unwrap();
            assert_eq!(
                classify_bytes(&raw_spk, 460_000, Some(&raw_key)),
                OpReturnType::Counterparty
            );
        }
    }

    #[test]
    fn detect_bitcoin_stamps_real_mainnet_block_821338() {
        // Real SRC-20 Bitcoin Stamp captured from block 821,338.
        let vin0 =
            "54f1aaff40ee3274c21b91173aaabbf75bdcb116f653fcd3d076766a9e8b5f0e";
        let spk_hex = "512103654b72df041a2531b772ec4c0f3c94b927118901f4290e54e4d0b6615f21e9062102a2b2c049b67b468c1184afb9010fb530a2fae522260f46dc5561879980ff32f22102020202020202020202020202020202020202020202020202020202020202020253ae";
        let key = script_parse::decode_hex(vin0).unwrap();
        let spk = script_parse::decode_hex(spk_hex).unwrap();
        assert!(is_bitcoin_stamp_output(&spk, 821_338, Some(&key)));
        // Before Stamps launch height -> false
        assert!(!is_bitcoin_stamp_output(&spk, 700_000, Some(&key)));
        // Wrong key -> false
        assert!(!is_bitcoin_stamp_output(&spk, 821_338, Some(&[0u8; 32])));
    }

    #[test]
    fn classify_data_carrier() {
        let hex = "6a0f48656c6c6f2c20776f726c6421";
        assert_eq!(classify(hex, 500_000, None), OpReturnType::DataCarrier);
    }

    #[test]
    fn classify_omni_pushdata1() {
        let hex = "6a4c146f6d6e6900000000000000010000000005f5e100";
        assert_eq!(classify(hex, 300_000, None), OpReturnType::Omni);
    }

    // -----------------------------------------------------------------------
    // identify_miner (vendored mempool.space pools_v2.json)
    // -----------------------------------------------------------------------

    #[test]
    fn miner_foundry() {
        assert_eq!(
            identify_miner(&hex_encode("Foundry USA Pool")),
            "Foundry USA"
        );
    }

    #[test]
    fn miner_antpool() {
        assert_eq!(identify_miner(&hex_encode("/AntPool/")), "AntPool");
    }

    #[test]
    fn miner_f2pool() {
        assert_eq!(identify_miner(&hex_encode("Mined by F2Pool")), "F2Pool");
    }

    #[test]
    fn miner_conflict_cases_match_mempool_space() {
        // 50BTC.com must NOT be stolen by BTC.com / CloverPool
        assert_eq!(identify_miner(&hex_encode("Hi from 50BTC.com")), "50BTC");
        // ckpool/<pool>/ must credit the pool, not CKPool software
        assert_eq!(
            identify_miner(&hex_encode("ckpool/BitClub Network/")),
            "BitClub"
        );
        assert_eq!(identify_miner(&hex_encode("ckpool/Kano")), "KanoPool");
        // Modern 2024-2026 pools previously sitting in Unknown
        assert_eq!(identify_miner(&hex_encode("/NiceHash/")), "NiceHash");
        assert_eq!(identify_miner(&hex_encode("/trustpool/")), "TrustPool");
        assert_eq!(identify_miner(&hex_encode("cloverpool8B")), "CloverPool");
        assert_eq!(identify_miner(&hex_encode("Mined by Secpool")), "SECPOOL");
        // Historical Eligius
        assert_eq!(identify_miner(&hex_encode("Eligius")), "Eligius");
        // Payout address fallback for untagged coinbases
        assert_eq!(
            identify_miner_with_addresses(
                &hex_encode("random untagged coinbase"),
                &["1PzVut5X6Nx7Mv4JHHKPtVM9Jr9LJ4Rbry"]
            ),
            "BlockFills"
        );
    }

    #[test]
    fn a_coincidental_ocean_substring_is_not_the_pool() {
        let hex = hex_encode("Mined by user oceandull");
        assert_eq!(identify_miner(&hex), "Unknown");
    }

    #[test]
    fn miner_ocean_plain() {
        assert_eq!(identify_miner(&hex_encode("< OCEAN.XYZ >")), "OCEAN");
    }

    #[test]
    fn miner_ocean_template_234_alberta() {
        let hex = hex_encode("< OCEAN.XYZ >234 Alberta");
        assert_eq!(identify_miner(&hex), "OCEAN / 234 Alberta");
    }

    #[test]
    fn miner_ocean_template_barefoot() {
        let mut bytes = b"< OCEAN.XYZ >".to_vec();
        bytes.push(0x01);
        bytes.extend_from_slice(b"Barefoot Mining");
        let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(identify_miner(&hex), "OCEAN / Barefoot Mining");
    }

    #[test]
    fn miner_ocean_no_subminer() {
        let mut bytes = b"< OCEAN.XYZ >".to_vec();
        bytes.extend_from_slice(&[0x00, 0x01, 0x02]);
        let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(identify_miner(&hex), "OCEAN");
    }

    #[test]
    fn miner_unknown() {
        assert_eq!(identify_miner(&hex_encode("some random bytes")), "Unknown");
    }

    #[test]
    fn miner_empty() {
        assert_eq!(identify_miner(""), "Unknown");
    }
}
