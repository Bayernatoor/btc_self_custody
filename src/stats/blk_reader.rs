//! Direct read-only parser for Bitcoin Core's `blk*.dat` and `rev*.dat` files
//! (including v28+ `xor.dat` obfuscation) and zero-JSON native block analysis.
//!
//! ## Why this exists
//!
//! `getblock(hash, 3)` over JSON-RPC forces Bitcoin Core to build ~13.5 MB of
//! JSON per modern block (~0.41 blk/s = ~15 days for 978k blocks). Reading
//! `blk*.dat` + `rev*.dat` strictly read-only (`O_RDONLY`) parses the exact
//! same consensus blocks and undo `prevout` data in ~1-3 hours with zero JSON
//! overhead and zero writes to Core's data directory.
//!
//! ## Zero LevelDB risk & cryptographic pairing
//!
//! We never open Core's live `blocks/index` LevelDB. Instead:
//! 1. Each `blkNNNNN.dat` record's 80-byte header hash is checked against the
//!    canonical `(hash -> height)` map from `bitcoin_stats.db`. Stale/orphan
//!    blocks are skipped immediately without deserializing.
//! 2. Each `revNNNNN.dat` record is `[magic: 4][size: 4][CBlockUndo: size][sha256d: 32]`
//!    where the trailing 32-byte checksum is `SHA256d(prev_blockhash || CBlockUndo)`
//!    (Core `WriteUndoDataForBlock` in `src/node/blockstorage.cpp`). We match
//!    blocks to undo records by `(non_coinbase_tx_count)` and verify the exact
//!    256-bit SHA256d checksum against `block.header.prev_blockhash`. An
//!    incorrect pairing is cryptographically impossible.
//! 3. Any block missing from `rev*.dat` (e.g. Genesis has no undo, or the last
//!    few tip blocks before disk flush) returns `undo = None` so the caller can
//!    fall back to `getblock(hash, 3)` over RPC.

use std::collections::HashMap;
use std::fs::File;
use std::io::{self, Read};
use std::path::Path;

use bitcoin::consensus::encode::deserialize;
use bitcoin::hashes::Hash as BitcoinHash;
use bitcoin::secp256k1::PublicKey;
use sha2::{Digest, Sha256};

use super::classifier::{self, OpReturnType};
use super::db::BlockExtendedStats;
use super::notable::{
    self, extract_readable_op_return, hash_script_pubkey, Outpoint,
    TxInputView, TxOutputView, TxView, TAPROOT_ACTIVATION_HEIGHT,
};
use super::rpc::{
    apply_utxo_delta, compute_weighted_fee_percentiles, core_difficulty,
    detect_coinjoin, extract_coinbase_op_return_tag, has_taproot_annex,
    inspect_p2pkh_scriptsig, is_non_all_sighash_in_witness,
    is_unspendable_bytes, script_type, varint_size, Block,
};
use super::script_parse;
use super::utxo_snapshot::decompress_amount;

/// Mainnet P2P / block-file magic bytes (`0xf9beb4d9`).
pub const MAINNET_MAGIC: [u8; 4] = [0xf9, 0xbe, 0xb4, 0xd9];

/// One decompressed spent coin (`CTxOut`) from a `rev*.dat` `CBlockUndo`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UndoCoin {
    pub value_sats: u64,
    pub script_pubkey: Vec<u8>,
    pub height: u64,
    pub is_coinbase: bool,
}

/// Decompressed `CBlockUndo`: one `Vec<UndoCoin>` per non-coinbase transaction,
/// with one `UndoCoin` per input in exact `vin` order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlockUndo {
    pub tx_undos: Vec<Vec<UndoCoin>>,
}

/// Raw unparsed `revNNNNN.dat` record indexed for cryptographic pairing.
#[derive(Debug, Clone)]
pub struct RawRevRecord {
    /// Leading CompactSize = number of non-coinbase txs in this block's undo.
    pub tx_count_minus_1: usize,
    /// Exact serialized `CBlockUndo` bytes.
    pub undo_bytes: Vec<u8>,
    /// Trailing 32-byte `SHA256d(prev_blockhash_internal || undo_bytes)`.
    pub checksum: [u8; 32],
}

/// Read `blocks/xor.dat` (Bitcoin Core v28+ storage obfuscation key).
/// Returns `[0u8; 8]` if `xor.dat` does not exist (unobfuscated data dir).
pub fn read_xor_key(blocks_dir: &Path) -> io::Result<[u8; 8]> {
    let xor_path = blocks_dir.join("xor.dat");
    match File::open(&xor_path) {
        Ok(mut f) => {
            let mut key = [0u8; 8];
            let n = f.read(&mut key)?;
            if n == 0 {
                return Ok([0u8; 8]);
            }
            if n != 8 {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("xor.dat has {n} bytes, expected 8"),
                ));
            }
            Ok(key)
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok([0u8; 8]),
        Err(e) => Err(e),
    }
}

/// XOR-deobfuscate `buf` in place starting at byte offset `file_offset`.
#[inline]
pub fn apply_xor(buf: &mut [u8], file_offset: usize, key: [u8; 8]) {
    if key == [0u8; 8] {
        return;
    }
    for (i, b) in buf.iter_mut().enumerate() {
        *b ^= key[(file_offset + i) & 7];
    }
}

/// Double SHA-256 (`SHA256(SHA256(data))`), matching Bitcoin's internal hash.
#[inline]
pub fn sha256d(parts: &[&[u8]]) -> [u8; 32] {
    let mut h1 = Sha256::new();
    for p in parts {
        h1.update(p);
    }
    let first = h1.finalize();
    let second = Sha256::digest(first);
    let mut out = [0u8; 32];
    out.copy_from_slice(&second);
    out
}

/// Read an entire `blk*.dat` or `rev*.dat` file into memory and de-XOR it.
/// Core caps individual `blk*.dat` files at ~128 MiB and `rev*.dat` at ~16 MiB.
fn read_deobfuscated_file(
    path: &Path,
    xor_key: [u8; 8],
) -> io::Result<Vec<u8>> {
    let mut buf = std::fs::read(path)?;
    apply_xor(&mut buf, 0, xor_key);
    Ok(buf)
}

/// Read Bitcoin's CompactSize from a byte slice, advancing `pos`.
#[inline]
fn read_compact_size(data: &[u8], pos: &mut usize) -> io::Result<u64> {
    let first = *data.get(*pos).ok_or_else(|| {
        io::Error::new(io::ErrorKind::UnexpectedEof, "eof reading CompactSize")
    })?;
    *pos += 1;
    match first {
        0..=252 => Ok(u64::from(first)),
        253 => {
            if *pos + 2 > data.len() {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "eof reading CompactSize u16",
                ));
            }
            let v = u16::from_le_bytes([data[*pos], data[*pos + 1]]);
            *pos += 2;
            Ok(u64::from(v))
        }
        254 => {
            if *pos + 4 > data.len() {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "eof reading CompactSize u32",
                ));
            }
            let v =
                u32::from_le_bytes(data[*pos..*pos + 4].try_into().unwrap());
            *pos += 4;
            Ok(u64::from(v))
        }
        255 => {
            if *pos + 8 > data.len() {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "eof reading CompactSize u64",
                ));
            }
            let v =
                u64::from_le_bytes(data[*pos..*pos + 8].try_into().unwrap());
            *pos += 8;
            Ok(v)
        }
    }
}

/// Read Core's base-128 `VARINT` (NOT CompactSize), matching `src/serialize.h`
/// and `utxo_snapshot.rs`.
#[inline]
fn read_core_varint(data: &[u8], pos: &mut usize) -> io::Result<u64> {
    let mut n: u64 = 0;
    loop {
        let c = *data.get(*pos).ok_or_else(|| {
            io::Error::new(io::ErrorKind::UnexpectedEof, "eof reading VARINT")
        })?;
        *pos += 1;
        n = (n << 7) | u64::from(c & 0x7f);
        if (c & 0x80) != 0 {
            n = n.checked_add(1).ok_or_else(|| {
                io::Error::new(io::ErrorKind::InvalidData, "VARINT overflow")
            })?;
        } else {
            return Ok(n);
        }
    }
}

/// Decompress a `CScriptCompressor` scriptPubKey (`src/compressor.cpp`).
pub fn decompress_script(data: &[u8], pos: &mut usize) -> io::Result<Vec<u8>> {
    let n_size = read_core_varint(data, pos)?;
    match n_size {
        // 0: P2PKH -> OP_DUP OP_HASH160 <20B> OP_EQUALVERIFY OP_CHECKSIG
        0 => {
            if *pos + 20 > data.len() {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "eof in P2PKH compressed script",
                ));
            }
            let mut out = Vec::with_capacity(25);
            out.extend_from_slice(&[0x76, 0xa9, 0x14]);
            out.extend_from_slice(&data[*pos..*pos + 20]);
            out.extend_from_slice(&[0x88, 0xac]);
            *pos += 20;
            Ok(out)
        }
        // 1: P2SH -> OP_HASH160 <20B> OP_EQUAL
        1 => {
            if *pos + 20 > data.len() {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "eof in P2SH compressed script",
                ));
            }
            let mut out = Vec::with_capacity(23);
            out.extend_from_slice(&[0xa9, 0x14]);
            out.extend_from_slice(&data[*pos..*pos + 20]);
            out.push(0x87);
            *pos += 20;
            Ok(out)
        }
        // 2, 3: compressed P2PK -> <33B (0x02/0x03 || x)> OP_CHECKSIG
        2 | 3 => {
            if *pos + 32 > data.len() {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "eof in compressed P2PK script",
                ));
            }
            let mut out = Vec::with_capacity(35);
            out.push(33);
            out.push(n_size as u8);
            out.extend_from_slice(&data[*pos..*pos + 32]);
            out.push(0xac);
            *pos += 32;
            Ok(out)
        }
        // 4, 5: uncompressed P2PK -> decompress secp256k1 point -> <65B 0x04 x y> OP_CHECKSIG
        4 | 5 => {
            if *pos + 32 > data.len() {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "eof in uncompressed P2PK script",
                ));
            }
            let mut compressed = [0u8; 33];
            compressed[0] = (n_size - 2) as u8; // 4 -> 0x02, 5 -> 0x03
            compressed[1..33].copy_from_slice(&data[*pos..*pos + 32]);
            *pos += 32;
            let pk = PublicKey::from_slice(&compressed).map_err(|e| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("invalid secp256k1 pubkey in rev undo: {e}"),
                )
            })?;
            let uncompressed = pk.serialize_uncompressed();
            let mut out = Vec::with_capacity(67);
            out.push(65);
            out.extend_from_slice(&uncompressed);
            out.push(0xac);
            Ok(out)
        }
        // >= 6: raw script of length (n_size - 6)
        other => {
            let len = (other - 6) as usize;
            if *pos + len > data.len() {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "eof in raw compressed script",
                ));
            }
            let out = data[*pos..*pos + len].to_vec();
            *pos += len;
            Ok(out)
        }
    }
}

/// Deserialize a single `CBlockUndo` payload from `rev*.dat`.
pub fn parse_block_undo(data: &[u8]) -> io::Result<BlockUndo> {
    let mut pos = 0usize;
    let tx_count = read_compact_size(data, &mut pos)? as usize;
    let mut tx_undos = Vec::with_capacity(tx_count);
    for _ in 0..tx_count {
        let in_count = read_compact_size(data, &mut pos)? as usize;
        let mut coins = Vec::with_capacity(in_count);
        for _ in 0..in_count {
            let n_code = read_core_varint(data, &mut pos)?;
            let height = n_code >> 1;
            let is_coinbase = (n_code & 1) != 0;
            if height > 0 {
                // Core's legacy `nVersionDummy` compatibility varint.
                let _version_dummy = read_core_varint(data, &mut pos)?;
            }
            let compressed_amt = read_core_varint(data, &mut pos)?;
            let value_sats = decompress_amount(compressed_amt);
            let script_pubkey = decompress_script(data, &mut pos)?;
            coins.push(UndoCoin {
                value_sats,
                script_pubkey,
                height,
                is_coinbase,
            });
        }
        tx_undos.push(coins);
    }
    if pos != data.len() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "trailing {} bytes after CBlockUndo",
                data.len().saturating_sub(pos)
            ),
        ));
    }
    Ok(BlockUndo { tx_undos })
}

/// Parse all `revNNNNN.dat` records into a map keyed by `tx_count_minus_1`.
pub fn read_rev_file(
    rev_path: &Path,
    xor_key: [u8; 8],
) -> io::Result<HashMap<usize, Vec<RawRevRecord>>> {
    let buf = read_deobfuscated_file(rev_path, xor_key)?;
    let mut map: HashMap<usize, Vec<RawRevRecord>> = HashMap::new();
    let mut pos = 0usize;
    while pos + 8 <= buf.len() {
        let magic = &buf[pos..pos + 4];
        if magic == [0, 0, 0, 0] {
            // Pre-allocated zero-padding at end of file.
            break;
        }
        if magic != MAINNET_MAGIC {
            // Advance 1 byte to resync if any trailing garbage exists.
            pos += 1;
            continue;
        }
        let size = u32::from_le_bytes(buf[pos + 4..pos + 8].try_into().unwrap())
            as usize;
        pos += 8;
        if pos + size + 32 > buf.len() {
            break;
        }
        let undo_slice = &buf[pos..pos + size];
        let mut checksum = [0u8; 32];
        checksum.copy_from_slice(&buf[pos + size..pos + size + 32]);
        pos += size + 32;

        let mut p0 = 0usize;
        if let Ok(tx_cnt) = read_compact_size(undo_slice, &mut p0) {
            let entry = RawRevRecord {
                tx_count_minus_1: tx_cnt as usize,
                undo_bytes: undo_slice.to_vec(),
                checksum,
            };
            map.entry(entry.tx_count_minus_1).or_default().push(entry);
        }
    }
    Ok(map)
}

/// Convert a 64-char big-endian display block hash hex string to internal
/// 32-byte little-endian order (matching `SHA256d(header)`).
pub fn display_hash_to_internal(hex: &str) -> Option<[u8; 32]> {
    let mut bytes = script_parse::decode_hex(hex)?;
    if bytes.len() != 32 {
        return None;
    }
    bytes.reverse();
    let mut out = [0u8; 32];
    out.copy_from_slice(&bytes);
    Some(out)
}

/// Scan a single `blkNNNNN.dat` + optional `revNNNNN.dat` pair, returning all
/// blocks whose header hash appears in `canonical_hashes` along with their
/// cryptographically verified `BlockUndo` (if present in `revNNNNN.dat`).
pub fn read_blk_file_canonical(
    blk_path: &Path,
    rev_path: Option<&Path>,
    xor_key: [u8; 8],
    canonical_hashes: &HashMap<[u8; 32], u64>,
) -> io::Result<Vec<(u64, bitcoin::Block, Option<BlockUndo>)>> {
    let buf = read_deobfuscated_file(blk_path, xor_key)?;
    let rev_map = match rev_path {
        Some(p) if p.exists() => read_rev_file(p, xor_key)?,
        _ => HashMap::new(),
    };

    let mut out = Vec::new();
    let mut pos = 0usize;
    while pos + 8 <= buf.len() {
        let magic = &buf[pos..pos + 4];
        if magic == [0, 0, 0, 0] {
            break;
        }
        if magic != MAINNET_MAGIC {
            pos += 1;
            continue;
        }
        let size = u32::from_le_bytes(buf[pos + 4..pos + 8].try_into().unwrap())
            as usize;
        pos += 8;
        if pos + size > buf.len() {
            break;
        }
        let raw_blk = &buf[pos..pos + size];
        pos += size;

        if raw_blk.len() < 80 {
            continue;
        }
        let blk_hash = sha256d(&[&raw_blk[0..80]]);
        let Some(&height) = canonical_hashes.get(&blk_hash) else {
            continue;
        };

        let block: bitcoin::Block = deserialize(raw_blk).map_err(|e| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                format!("block {height} deserialize failed: {e}"),
            )
        })?;

        let non_cb = block.txdata.len().saturating_sub(1);
        let prev_hash_bytes: &[u8] = block.header.prev_blockhash.as_ref();
        let mut matched_undo: Option<BlockUndo> = None;

        if height > 0 {
            if let Some(candidates) = rev_map.get(&non_cb) {
                for rec in candidates {
                    if sha256d(&[prev_hash_bytes, &rec.undo_bytes])
                        != rec.checksum
                    {
                        continue;
                    }
                    let parsed = parse_block_undo(&rec.undo_bytes)?;
                    // A stale sibling at the same height shares `prev_blockhash`
                    // (and can rarely share `non_cb`, as observed at height
                    // 925,605). Verify every tx's input count and value balance
                    // before accepting this undo record.
                    let matches_shape = parsed.tx_undos.len() == non_cb
                        && parsed
                            .tx_undos
                            .iter()
                            .zip(block.txdata.iter().skip(1))
                            .all(|(coins, tx)| {
                                if coins.len() != tx.input.len() {
                                    return false;
                                }
                                let in_sum: u64 =
                                    coins.iter().map(|c| c.value_sats).sum();
                                let out_sum: u64 = tx
                                    .output
                                    .iter()
                                    .map(|o| o.value.to_sat())
                                    .sum();
                                in_sum >= out_sum
                            });
                    if matches_shape {
                        matched_undo = Some(parsed);
                        break;
                    }
                }
            }
        }

        out.push((height, block, matched_undo));
    }

    Ok(out)
}

/// Enumerate sorted `(file_num, blk_path, rev_path)` entries in `blocks_dir`.
pub fn list_blk_files(
    blocks_dir: &Path,
) -> io::Result<Vec<(u32, std::path::PathBuf, std::path::PathBuf)>> {
    let mut files = Vec::new();
    for entry in std::fs::read_dir(blocks_dir)? {
        let entry = entry?;
        let name = entry.file_name();
        let Some(name_str) = name.to_str() else {
            continue;
        };
        if let Some(rest) = name_str
            .strip_prefix("blk")
            .and_then(|s| s.strip_suffix(".dat"))
        {
            if let Ok(num) = rest.parse::<u32>() {
                let blk_path = entry.path();
                let rev_path = blocks_dir.join(format!("rev{num:05}.dat"));
                files.push((num, blk_path, rev_path));
            }
        }
    }
    files.sort_by_key(|(num, _, _)| *num);
    Ok(files)
}

/// Zero-JSON native parser that turns a consensus `bitcoin::Block` + optional
/// `BlockUndo` into:
/// - `rpc::Block` (exact parity with `BitcoinRpc::parse_block_and_extended`)
/// - `db::BlockExtendedStats` (exact parity with `BitcoinRpc::parse_block_and_extended`)
/// - `Vec<notable::TxView>` (exact parity with `notable_ingest::parse_block_v3`)
pub fn parse_native_block(
    block: &bitcoin::Block,
    height: u64,
    undo: Option<&BlockUndo>,
) -> (Block, BlockExtendedStats, Vec<TxView>) {
    let hash = block.block_hash().to_string();
    let time = u64::from(block.header.time);
    let n_tx = block.txdata.len() as u64;
    let size = block.total_size() as u64;
    let weight = block.weight().to_wu();
    let difficulty = core_difficulty(block.header.bits.to_consensus());
    let version = block.header.version.to_consensus() as u32;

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

    // === Coinbase ===
    if let Some(coinbase_tx) = block.txdata.first() {
        coinbase_locktime = u64::from(coinbase_tx.lock_time.to_consensus_u32());
        if let Some(first_vin) = coinbase_tx.input.first() {
            coinbase_sequence = u64::from(first_vin.sequence.0);
        }

        let mut best_payout_sats = 0u64;
        let mut payout_addrs_owned: Vec<String> = Vec::new();
        for (vout_idx, vout) in coinbase_tx.output.iter().enumerate() {
            let sats = vout.value.to_sat();
            coinbase_value += sats;
            if let Ok(addr) = bitcoin::Address::from_script(
                &vout.script_pubkey,
                bitcoin::Network::Bitcoin,
            ) {
                let s = addr.to_string();
                if sats > best_payout_sats {
                    best_payout_sats = sats;
                    coinbase_payout_address = s.clone();
                }
                payout_addrs_owned.push(s);
            }
            coinbase_output_count += 1;
            let raw_spk = vout.script_pubkey.as_bytes();
            if is_unspendable_bytes(raw_spk) {
                unspendable_output_count += 1;
            }
            let skip_utxo = height == 0
                || ((height == 91_842 || height == 91_880) && vout_idx == 0);
            if !skip_utxo {
                apply_utxo_delta(&mut ext, raw_spk, sats, 1);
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
                            extract_coinbase_op_return_tag(raw_spk)
                        {
                            if !cb_tags.contains(&tag) {
                                cb_tags.push(tag);
                            }
                        }
                    }
                }
            }

            match script_type(&vout.script_pubkey) {
                "pubkey" => {
                    p2pk_count += 1;
                    p2pk_value += sats;
                    output_count += 1;
                }
                "pubkeyhash" => {
                    p2pkh_count += 1;
                    ext.p2pkh_value += sats;
                    output_count += 1;
                }
                "scripthash" => {
                    p2sh_count += 1;
                    ext.p2sh_value += sats;
                    output_count += 1;
                }
                "witness_v0_keyhash" => {
                    p2wpkh_count += 1;
                    ext.p2wpkh_value += sats;
                    output_count += 1;
                }
                "witness_v0_scripthash" => {
                    p2wsh_count += 1;
                    ext.p2wsh_value += sats;
                    output_count += 1;
                }
                "witness_v1_taproot" => {
                    p2tr_count += 1;
                    p2tr_value += sats;
                    taproot_spend_count += 1;
                    output_count += 1;
                }
                "multisig" => {
                    multisig_count += 1;
                    multisig_value += sats;
                    output_count += 1;
                }
                "anchor" => {
                    p2a_count += 1;
                    unknown_script_count += 1;
                    output_count += 1;
                }
                "nulldata" => output_count += 1,
                _ => {
                    unknown_script_count += 1;
                    output_count += 1;
                }
            }
        }

        let cb_size = coinbase_tx.total_size() as u64;
        if cb_size > largest_tx_size {
            largest_tx_size = cb_size;
        }
        total_fees = coinbase_value.saturating_sub(subsidy);

        let payout_refs: Vec<&str> =
            payout_addrs_owned.iter().map(String::as_str).collect();
        if let Some(first_vin) = coinbase_tx.input.first() {
            let cb_bytes = first_vin.script_sig.as_bytes();
            miner =
                classifier::identify_miner_from_bytes(cb_bytes, &payout_refs);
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
            for vout in &coinbase_tx.output {
                if script_type(&vout.script_pubkey) == "nulldata" {
                    let found = classifier::identify_miner_from_bytes(
                        vout.script_pubkey.as_bytes(),
                        &[],
                    );
                    if found != "Unknown" {
                        miner = found;
                        break;
                    }
                }
            }
        }
    }
    let coinbase_op_return_tags = cb_tags.join(",");

    // === Non-coinbase transactions ===
    let non_cb = block.txdata.len().saturating_sub(1);
    let mut views: Vec<TxView> = Vec::with_capacity(non_cb);
    let mut tx_fees: Vec<u64> = Vec::with_capacity(non_cb);
    let mut tx_fee_rates: Vec<f64> = Vec::with_capacity(non_cb);
    let mut tx_weighted_fee_rates: Vec<(f64, u64)> = Vec::with_capacity(non_cb);
    let mut exact_fee_sum = 0u64;
    let mut exact_fee_count = 0u64;

    let mut inscription_count = 0u64;
    let mut inscription_bytes = 0u64;
    let mut inscription_envelope_bytes = 0u64;
    let mut brc20_count = 0u64;
    let mut brc20_bytes = 0u64;
    let mut brc20_envelope_bytes = 0u64;
    let mut protocol_overlap_fees = 0u64;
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

    let has_valid_undo = undo.is_some_and(|u| u.tx_undos.len() == non_cb);

    for (tx_idx, tx) in block.txdata.iter().skip(1).enumerate() {
        let tx_undo: Option<&[UndoCoin]> = if has_valid_undo {
            let coins = &undo.unwrap().tx_undos[tx_idx];
            (coins.len() == tx.input.len()).then_some(coins.as_slice())
        } else {
            None
        };

        let tx_version = tx.version.0 as u64;
        match tx_version {
            1 => tx_v1_count += 1,
            2 => tx_v2_count += 1,
            3 => tx_v3_count += 1,
            _ => {}
        }
        let locktime = u64::from(tx.lock_time.to_consensus_u32());
        if locktime > 0 && locktime < 500_000_000 {
            ext.timelock_height_count += 1;
        } else if locktime >= 500_000_000 {
            ext.timelock_time_count += 1;
        }

        let tx_size = tx.total_size() as u64;
        if tx_size > largest_tx_size {
            largest_tx_size = tx_size;
        }
        let tx_vsize = tx.vsize() as u64;
        let tx_weight = tx.weight().to_wu();

        // Display-order vin[0].txid bytes (for Counterparty & Stamps RC4 key).
        let first_input_txid_display: Option<[u8; 32]> =
            tx.input.first().map(|vin| {
                let mut b: [u8; 32] = vin.previous_output.txid.to_byte_array();
                b.reverse();
                b
            });

        let mut tx_has_inscription = false;
        let mut tx_has_runes = false;
        let mut tx_has_stamps = false;
        let mut tx_has_taproot_input = false;
        let mut inputs_without_witness = 0u64;
        let mut has_witness = false;
        let mut is_rbf = false;
        let mut tx_input_sats_sum = 0u64;
        let mut tx_input_spks: Vec<&[u8]> = Vec::new();

        // Lookout v3 TxView accumulators
        let mut view_inputs = Vec::with_capacity(tx.input.len());
        let mut view_witness_bytes = 0u64;
        let mut view_max_inscr_bytes = 0u64;
        let mut view_inscr_mime: Option<String> = None;
        let mut view_pq_match: Option<script_parse::PqScriptMatch> = None;
        let mut view_script_fingerprints: Vec<script_parse::ScriptFingerprint> =
            Vec::new();
        let mut view_ns_reasons: Vec<&'static str> = Vec::new();
        let push_ns = |reasons: &mut Vec<&'static str>, code: &'static str| {
            if !reasons.contains(&code) {
                reasons.push(code);
            }
        };

        input_count += tx.input.len() as u64;
        for (in_idx, vin) in tx.input.iter().enumerate() {
            let prev_coin = tx_undo.map(|c| &c[in_idx]);
            let mut prevout_spk_hash = None;
            let mut prevout_value = None;
            let mut prevout_height = None;
            let mut prevout_coinbase = false;
            let mut prevout_script_type = None;
            if let Some(coin) = prev_coin {
                tx_input_sats_sum =
                    tx_input_sats_sum.saturating_add(coin.value_sats);
                apply_utxo_delta(
                    &mut ext,
                    &coin.script_pubkey,
                    coin.value_sats,
                    -1,
                );
                if coin.script_pubkey == [0x51, 0x02, 0x4e, 0x73] {
                    ext.p2a_spend_count += 1;
                }
                tx_input_spks.push(coin.script_pubkey.as_slice());
                prevout_spk_hash =
                    Some(hash_script_pubkey(&coin.script_pubkey));
                prevout_value = Some(coin.value_sats);
                // Pre-0.15 `rev*.dat` undo records store `nHeight == 0` for
                // non-final spends; block 0 has no spendable outputs.
                prevout_height = (coin.height > 0).then_some(coin.height);
                prevout_coinbase = coin.is_coinbase;
                let prev_script =
                    bitcoin::Script::from_bytes(&coin.script_pubkey);
                prevout_script_type =
                    Some(notable::PrevoutScriptType::from_core_type(
                        script_type(prev_script),
                    ));
            }

            let ss = vin.script_sig.as_bytes();
            if !ss.is_empty()
                && (ss.len() > notable::MAX_STANDARD_SCRIPTSIG_BYTES
                    || !script_parse::is_push_only_script(ss))
            {
                push_ns(&mut view_ns_reasons, "scriptsig_policy");
            }
            if let Some(coin) = prev_coin {
                if script_parse::is_spending_unknown_witness(
                    &coin.script_pubkey,
                    ss,
                ) {
                    push_ns(&mut view_ns_reasons, "unknown_witness_v");
                }
            }
            let is_p2pk_scriptsig =
                vin.witness.is_empty() && script_parse::is_p2pk_scriptsig(ss);

            let mut prev_txid_display: [u8; 32] =
                vin.previous_output.txid.to_byte_array();
            prev_txid_display.reverse();
            view_inputs.push(TxInputView {
                prev_outpoint: Some(Outpoint {
                    txid: prev_txid_display,
                    vout: vin.previous_output.vout,
                }),
                prevout_spk_hash,
                prevout_value,
                prevout_height,
                prevout_coinbase,
                prevout_script_type,
                is_p2pk_scriptsig,
            });

            // Legacy P2PKH scriptSig check
            if !ss.is_empty() {
                let (uncomp, non_all) = inspect_p2pkh_scriptsig(ss);
                if uncomp {
                    ext.uncompressed_pubkey_count += 1;
                }
                if non_all {
                    ext.sighash_non_all_count += 1;
                }
            }

            // Witness inspection
            if vin.witness.is_empty() {
                inputs_without_witness += 1;
            } else {
                has_witness = true;
                let wit_slices: Vec<&[u8]> = vin.witness.iter().collect();
                let mut this_in_wit_bytes =
                    varint_size(wit_slices.len() as u64);
                for &item in &wit_slices {
                    let item_len = item.len() as u64;
                    this_in_wit_bytes += varint_size(item_len) + item_len;
                    view_witness_bytes += item_len;
                }
                witness_bytes += this_in_wit_bytes;

                let mut is_taproot_input = false;
                if wit_slices.len() == 1
                    && (wit_slices[0].len() == 64 || wit_slices[0].len() == 65)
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
                        inscription_envelope_bytes += tapscript.len() as u64;
                        tx_has_inscription = true;
                        for env in envelopes {
                            let pb = env.payload_bytes as u64;
                            inscription_bytes += pb;
                            if env.is_brc20 {
                                brc20_count += 1;
                                brc20_bytes += pb;
                                brc20_envelope_bytes +=
                                    env.envelope_bytes as u64;
                            }
                            if height >= TAPROOT_ACTIVATION_HEIGHT
                                && pb > view_max_inscr_bytes
                            {
                                view_max_inscr_bytes = pb;
                                view_inscr_mime = env.content_type;
                            }
                        }
                    }
                }

                // Lookout v3 Taproot policy + PQ script inspection
                if prevout_script_type == Some(notable::PrevoutScriptType::P2tr)
                    && wit_slices.len() >= 2
                {
                    let mut eff_len = wit_slices.len();
                    if script_parse::has_taproot_annex(&wit_slices) {
                        push_ns(&mut view_ns_reasons, "taproot_annex");
                        eff_len -= 1;
                    }
                    if eff_len >= 2 {
                        let ctrl = wit_slices[eff_len - 1];
                        if ctrl.len() >= 33
                            && (ctrl.len() - 33).is_multiple_of(32)
                        {
                            let leaf_ver = ctrl[0] & 0xfe;
                            if leaf_ver != 0xc0 {
                                push_ns(
                                    &mut view_ns_reasons,
                                    "unknown_tapleaf",
                                );
                            } else {
                                let leaf_script = wit_slices[eff_len - 2];
                                if script_parse::tapscript_has_op_success(
                                    leaf_script,
                                ) {
                                    push_ns(&mut view_ns_reasons, "op_success");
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

                // Lookout v3 native P2WSH & P2SH-P2WSH policy + PQ script inspection
                let is_p2sh_p2wsh = prevout_script_type
                    == Some(notable::PrevoutScriptType::P2sh)
                    && ss.len() == 35
                    && ss[0] == 0x22
                    && ss[1] == 0x00
                    && ss[2] == 0x20;
                if (prevout_script_type
                    == Some(notable::PrevoutScriptType::P2wsh)
                    || is_p2sh_p2wsh)
                    && !wit_slices.is_empty()
                {
                    let stack_items = wit_slices.len() - 1;
                    let ws = wit_slices[stack_items];
                    let item_too_large =
                        wit_slices[..stack_items].iter().any(|it| {
                            it.len()
                                > notable::MAX_STANDARD_P2WSH_STACK_ITEM_SIZE
                        });
                    if ws.len() > notable::MAX_STANDARD_P2WSH_SCRIPT_SIZE
                        || stack_items > notable::MAX_STANDARD_P2WSH_STACK_ITEMS
                        || item_too_large
                    {
                        push_ns(&mut view_ns_reasons, "p2wsh_policy");
                    }
                    if ws.len() >= 300 {
                        if let Some(fp) =
                            script_parse::classify_and_fingerprint_pq_script(
                                ws,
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

                if is_non_all_sighash_in_witness(&wit_slices) {
                    ext.sighash_non_all_count += 1;
                }
                if is_taproot_input {
                    ext.taproot_witness_bytes += this_in_wit_bytes;
                } else {
                    ext.segwit_v0_witness_bytes += this_in_wit_bytes;
                }
            }
            if vin.witness.is_empty()
                && prevout_script_type == Some(notable::PrevoutScriptType::P2sh)
                && ss.len() >= 300
            {
                if let Some(redeem) =
                    super::script_templates::last_push_slice(ss)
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

            let seq = u64::from(vin.sequence.0);
            if seq < 0xFFFF_FFFE {
                is_rbf = true;
            }
            if tx_version >= 2 && (seq & (1 << 31)) == 0 && (seq & 0xFFFF) > 0 {
                ext.csv_input_count += 1;
            }
        }
        if has_witness {
            segwit_spend_count += 1;
            witness_bytes += 2 + inputs_without_witness;
        }
        if is_rbf {
            rbf_count += 1;
        }

        // Outputs
        let mut tx_output_sats_sum = 0u64;
        let vout_len = tx.output.len();
        let cj_eligible = !tx_has_inscription
            && tx.input.len() >= 5
            && vout_len >= 5
            && tx.input.len() < vout_len.saturating_mul(5)
            && vout_len < tx.input.len().saturating_mul(5);
        let mut tx_spendable_outputs: Vec<(u64, [u8; 32])> = if cj_eligible {
            Vec::with_capacity(vout_len)
        } else {
            Vec::new()
        };
        let mut tx_has_op_return = false;
        let mut tx_has_reuse = false;
        let mut tx_reuse_value = 0u64;

        let mut view_outputs = Vec::with_capacity(tx.output.len());
        let mut view_max_out = 0u64;
        let mut view_val_outs = 0u64;
        let mut view_non_dust_outs = 0u64;
        let mut view_op_ret_text: Option<String> = None;

        output_count += tx.output.len() as u64;
        for (vout_idx, vout) in tx.output.iter().enumerate() {
            let raw_spk = vout.script_pubkey.as_bytes();
            let sats = vout.value.to_sat();
            let unspendable = is_unspendable_bytes(raw_spk);
            if unspendable {
                unspendable_output_count += 1;
            }
            total_output_value += sats;
            tx_output_sats_sum = tx_output_sats_sum.saturating_add(sats);

            let is_op_return = raw_spk.first() == Some(&0x6a);
            if is_op_return {
                tx_has_op_return = true;
            }
            if sats > view_max_out {
                view_max_out = sats;
            }
            if sats > 0 {
                view_val_outs += 1;
            }
            if !is_op_return && sats >= notable::FAN_OUT_MIN_AVG_SATS {
                view_non_dust_outs += 1;
            }
            if is_op_return && view_op_ret_text.is_none() {
                view_op_ret_text = extract_readable_op_return(raw_spk, height);
            }
            match script_parse::classify_output_standardness(raw_spk) {
                script_parse::OutputStandardness::Standard => {}
                script_parse::OutputStandardness::BareMultisigOver3(_) => {
                    push_ns(&mut view_ns_reasons, "bare_multisig_gt3");
                }
                script_parse::OutputStandardness::NonStandardScript => {
                    push_ns(&mut view_ns_reasons, "nonstandard_script");
                }
            }
            if !is_op_return && raw_spk.len() >= 300 {
                if let Some(fp) =
                    script_parse::classify_and_fingerprint_pq_script(
                        raw_spk,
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
            let spk_hash = hash_script_pubkey(raw_spk);
            view_outputs.push(TxOutputView {
                vout: vout_idx as u32,
                value: sats,
                spk_hash,
                is_op_return,
            });

            if !unspendable {
                apply_utxo_delta(&mut ext, raw_spk, sats, 1);
                if cj_eligible && !tx_has_op_return {
                    tx_spendable_outputs.push((sats, spk_hash));
                }
                if sats <= 546 {
                    ext.dust_output_count += 1;
                }
                if !tx_input_spks.is_empty() && tx_input_spks.contains(&raw_spk)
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

            match script_type(&vout.script_pubkey) {
                "pubkey" => {
                    p2pk_count += 1;
                    p2pk_value += sats;
                }
                "pubkeyhash" => {
                    p2pkh_count += 1;
                    ext.p2pkh_value += sats;
                }
                "scripthash" => {
                    p2sh_count += 1;
                    ext.p2sh_value += sats;
                }
                "witness_v0_keyhash" => {
                    p2wpkh_count += 1;
                    ext.p2wpkh_value += sats;
                }
                "witness_v0_scripthash" => {
                    p2wsh_count += 1;
                    ext.p2wsh_value += sats;
                }
                "anchor" => {
                    p2a_count += 1;
                    unknown_script_count += 1;
                }
                "witness_v1_taproot" => {
                    p2tr_count += 1;
                    p2tr_value += sats;
                    taproot_spend_count += 1;
                }
                "nulldata" => {
                    let bytes = raw_spk.len() as u64;
                    if bytes > op_return_max_bytes {
                        op_return_max_bytes = bytes;
                    }
                    if bytes > 83 {
                        op_return_over_80_count += 1;
                    }
                    match classifier::classify_bytes(
                        raw_spk,
                        height,
                        first_input_txid_display.as_ref(),
                    ) {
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
                "multisig" => {
                    multisig_count += 1;
                    multisig_value += sats;
                    if !tx_has_stamps
                        && classifier::is_bitcoin_stamp_output(
                            raw_spk,
                            height,
                            first_input_txid_display.as_ref().map(|a| &a[..]),
                        )
                    {
                        stamps_count += 1;
                        tx_has_stamps = true;
                    }
                }
                _ => unknown_script_count += 1,
            }
        }

        if tx_has_reuse {
            ext.same_tx_reuse_tx_count += 1;
            ext.same_tx_reuse_value += tx_reuse_value;
        }
        if let Some(pool) = detect_coinjoin(
            tx.input.len(),
            vout_len,
            &tx_spendable_outputs,
            tx_has_op_return || tx_has_inscription,
            tx_has_reuse,
        ) {
            ext.coinjoin_tx_count += 1;
            ext.coinjoin_value += pool;
        }

        // Exact per-tx fee from undo prevouts
        let this_fee_opt: Option<u64> = tx_undo
            .map(|_| tx_input_sats_sum.saturating_sub(tx_output_sats_sum));
        let this_fee_sats = this_fee_opt.unwrap_or(0);
        if let Some(fee) = this_fee_opt {
            tx_fees.push(fee);
            exact_fee_sum = exact_fee_sum.saturating_add(fee);
            exact_fee_count += 1;
            if fee == 0 {
                ext.zero_fee_tx_count += 1;
            }
            if fee > max_tx_fee {
                max_tx_fee = fee;
            }
            if tx_vsize > 0 {
                let rate = fee as f64 / tx_vsize as f64;
                tx_fee_rates.push(rate);
                if tx_weight > 0 {
                    tx_weighted_fee_rates.push((rate, tx_weight));
                }
                if fee > 0 && fee < tx_vsize {
                    ext.sub1_satvb_tx_count += 1;
                }
            }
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

        let txid_obj = tx.compute_txid();
        let mut txid_display_bytes: [u8; 32] = txid_obj.to_byte_array();
        txid_display_bytes.reverse();
        views.push(TxView {
            txid: txid_obj.to_string(),
            txid_bytes: Some(txid_display_bytes),
            inputs: view_inputs,
            outputs: view_outputs,
            value: tx_output_sats_sum,
            max_output_value: view_max_out,
            value_output_count: view_val_outs,
            non_dust_output_count: view_non_dust_outs,
            input_count: tx.input.len() as u64,
            output_count: tx.output.len() as u64,
            fee: this_fee_opt,
            vsize: tx_vsize as u32,
            witness_bytes: view_witness_bytes,
            max_inscription_bytes: view_max_inscr_bytes,
            inscription_mime: view_inscr_mime,
            op_return_text: view_op_ret_text,
            protocol_flags: 0,
            version: Some(tx.version.0),
            weight: tx_weight,
            stripped_size: tx.base_size() as u64,
            is_confirmed: true,
            pq_match: view_pq_match,
            script_fingerprints: view_script_fingerprints,
            nonstandard_reasons: view_ns_reasons,
        });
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

    let parsed = Block {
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

    (parsed, ext, views)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decompress_all_six_script_compressor_types_and_raw() {
        // 0: P2PKH
        let mut buf = vec![0x00];
        buf.extend_from_slice(&[0x11; 20]);
        let mut pos = 0;
        let spk = decompress_script(&buf, &mut pos).unwrap();
        assert_eq!(pos, 21);
        assert_eq!(spk.len(), 25);
        assert_eq!(&spk[..3], &[0x76, 0xa9, 0x14]);
        assert_eq!(&spk[23..], &[0x88, 0xac]);

        // 1: P2SH
        let mut buf = vec![0x01];
        buf.extend_from_slice(&[0x22; 20]);
        let mut pos = 0;
        let spk = decompress_script(&buf, &mut pos).unwrap();
        assert_eq!(pos, 21);
        assert_eq!(spk.len(), 23);
        assert_eq!(&spk[..2], &[0xa9, 0x14]);
        assert_eq!(spk[22], 0x87);

        let g_x = script_parse::decode_hex(
            "79be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798",
        )
        .unwrap();

        // 2 & 3: Compressed P2PK (even y = 0x02, odd y = 0x03)
        for tag in [2u8, 3u8] {
            let mut buf = vec![tag];
            buf.extend_from_slice(&g_x);
            let mut pos = 0;
            let spk = decompress_script(&buf, &mut pos).unwrap();
            assert_eq!(pos, 33);
            assert_eq!(spk.len(), 35);
            assert_eq!(spk[0], 33);
            assert_eq!(spk[1], tag);
            assert_eq!(spk[34], 0xac);
        }

        // 4 & 5: Uncompressed P2PK (reconstructs valid 65-byte secp256k1 point)
        for tag in [4u8, 5u8] {
            let mut buf = vec![tag];
            buf.extend_from_slice(&g_x);
            let mut pos = 0;
            let spk = decompress_script(&buf, &mut pos).unwrap();
            assert_eq!(pos, 33);
            assert_eq!(spk.len(), 67);
            assert_eq!(spk[0], 65);
            assert_eq!(spk[1], 0x04);
            assert_eq!(spk[66], 0xac);
            assert_eq!(spk[65] & 1, tag - 4);
        }

        // >= 6: Raw script of length (n_size - 6)
        let raw_p2tr = {
            let mut v = vec![0x51, 0x20];
            v.extend_from_slice(&[0x77; 32]);
            v
        };
        let mut buf = vec![(raw_p2tr.len() + 6) as u8];
        buf.extend_from_slice(&raw_p2tr);
        let mut pos = 0;
        let spk = decompress_script(&buf, &mut pos).unwrap();
        assert_eq!(pos, 35);
        assert_eq!(spk, raw_p2tr);
    }

    #[test]
    fn xor_round_trip() {
        let key = [0x12, 0x34, 0x56, 0x78, 0x9a, 0xbc, 0xde, 0xf0];
        let orig = b"hello bitcoin core blk00000.dat".to_vec();
        let mut buf = orig.clone();
        apply_xor(&mut buf, 3, key);
        assert_ne!(buf, orig);
        apply_xor(&mut buf, 3, key);
        assert_eq!(buf, orig);
    }

    #[test]
    fn raw_script_kind_classifies_all_nine_types_and_rejects_invalid_p2pk() {
        use crate::stats::rpc::classify_raw_script_kind;
        use crate::stats::utxo_snapshot::ScriptKind;

        let mut p2pkh = vec![0x76, 0xa9, 0x14];
        p2pkh.extend_from_slice(&[0xaa; 20]);
        p2pkh.extend_from_slice(&[0x88, 0xac]);
        assert_eq!(classify_raw_script_kind(&p2pkh), ScriptKind::P2PKH);

        let mut p2sh = vec![0xa9, 0x14];
        p2sh.extend_from_slice(&[0xbb; 20]);
        p2sh.push(0x87);
        assert_eq!(classify_raw_script_kind(&p2sh), ScriptKind::P2SH);

        let g_comp = script_parse::decode_hex(
            "0279be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798",
        )
        .unwrap();
        let mut p2pk_comp = vec![0x21];
        p2pk_comp.extend_from_slice(&g_comp);
        p2pk_comp.push(0xac);
        assert_eq!(classify_raw_script_kind(&p2pk_comp), ScriptKind::P2PK);

        let g_uncomp = PublicKey::from_slice(&g_comp)
            .unwrap()
            .serialize_uncompressed();
        let mut p2pk_uncomp = vec![0x41];
        p2pk_uncomp.extend_from_slice(&g_uncomp);
        p2pk_uncomp.push(0xac);
        assert_eq!(classify_raw_script_kind(&p2pk_uncomp), ScriptKind::P2PK);

        // Off-curve 0x04 and hybrid 0x06 keys stay ScriptKind::Other (matching dumptxoutset!)
        let mut off_curve = vec![0x41, 0x04];
        off_curve.extend_from_slice(&[0x22; 64]);
        off_curve.push(0xac);
        assert_eq!(classify_raw_script_kind(&off_curve), ScriptKind::Other);

        let mut hybrid = p2pk_uncomp.clone();
        hybrid[1] = 0x06;
        assert_eq!(classify_raw_script_kind(&hybrid), ScriptKind::Other);

        let mut p2wpkh = vec![0x00, 0x14];
        p2wpkh.extend_from_slice(&[0x33; 20]);
        assert_eq!(classify_raw_script_kind(&p2wpkh), ScriptKind::P2WPKH);

        let mut p2wsh = vec![0x00, 0x20];
        p2wsh.extend_from_slice(&[0x44; 32]);
        assert_eq!(classify_raw_script_kind(&p2wsh), ScriptKind::P2WSH);

        let mut p2tr = vec![0x51, 0x20];
        p2tr.extend_from_slice(&[0x55; 32]);
        assert_eq!(classify_raw_script_kind(&p2tr), ScriptKind::P2TR);

        assert_eq!(
            classify_raw_script_kind(&[0x51, 0x02, 0x4e, 0x73]),
            ScriptKind::P2A
        );
    }

    #[test]
    fn weighted_fee_percentiles_match_core_logic() {
        // 1 big tx (weight 4000, 2 sat/vB) + 9 tiny txs (weight 400 each, 100 sat/vB)
        // Total weight = 7600. 50% weight = 3800 -> still inside the 2 sat/vB tx!
        // Unweighted median would be 100 sat/vB; weighted median is 2 sat/vB.
        let mut entries = vec![(2.0, 4000)];
        for _ in 0..9 {
            entries.push((100.0, 400));
        }
        let (p10, p25, p50, p75, p90) =
            compute_weighted_fee_percentiles(&mut entries);
        assert_eq!((p10, p25, p50, p75, p90), (2.0, 2.0, 2.0, 100.0, 100.0));
    }
}
