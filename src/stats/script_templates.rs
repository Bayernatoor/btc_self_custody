//! Structural Script Fingerprinting registry, targeted historical backfill,
//! and rate-limited novel-template webhook notifications ("Mempool Goggles").
//!
//! Keeps an O(1) in-memory map of all distinct PQ / Tapscript-VM script
//! templates (~50-200 entries, <50 KB RAM) loaded from SQLite `script_templates`
//! at startup. Live novelty flags and webhook alerts stay muted until the
//! one-shot `script_templates_backfill_v1` sentinel is present in
//! `schema_migrations`, eliminating cold-start false positives on first deploy.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

use rusqlite::Connection;

use super::db::{
    self, DbPool, TemplateObservationOutcome,
    SCRIPT_TEMPLATES_BACKFILL_MIGRATION,
};
use super::error::StatsError;
use super::rpc::BitcoinRpc;
use super::script_parse::{
    self, classify_and_fingerprint_pq_script, push_unique_fingerprint,
    ScriptContext, ScriptFingerprint,
};
use super::types::{NotableTxInfo, ScriptTemplateInfo};

/// Sightings `1..=NOVEL_SCRIPT_SEEN_THRESHOLD` (i.e. `prior_seen < 5`) receive
/// the live `TxFlags::NOVEL_SCRIPT` highlight in Heartbeat.
pub const NOVEL_SCRIPT_SEEN_THRESHOLD: u64 = 5;

/// Upper bound on `(template_hash, txid)` mempool dedup entries kept in RAM so
/// duplicate ZMQ deliveries never double-count while memory stays bounded.
const MAX_MEMPOOL_DEDUP_PAIRS: usize = 50_000;

/// Rolling webhook rate-limit: at most 5 alerts per 10 minutes so adversarial
/// script mutation spam can never flood a configured notification channel.
const MAX_WEBHOOK_PER_WINDOW: usize = 5;
const WEBHOOK_WINDOW: Duration = Duration::from_secs(600);

/// Result of evaluating a live transaction's script fingerprints against the
/// in-memory [`TemplateRegistry`].
#[derive(Debug, Clone, Default)]
pub struct LiveNoveltyResult {
    /// Headline template hash (rarest template present in the tx).
    pub headline_hash: Option<String>,
    /// Full fingerprint of the headline template.
    pub headline_fp: Option<ScriptFingerprint>,
    /// True iff the registry is warmed (`ready == true`) and the headline
    /// template had strictly fewer than [`NOVEL_SCRIPT_SEEN_THRESHOLD`] prior
    /// sightings across chain history.
    pub is_novel: bool,
    /// True iff the registry is warmed (`ready == true`) and this is the very
    /// first sighting (`prior_seen == 0`) of the headline template.
    pub is_first_ever: bool,
    /// Total sighting count of the headline template after tracking this tx.
    pub seen_count_after: u64,
}

/// Maximum unconfirmed-only (`confirmed_count == 0`) templates kept in RAM so
/// adversarial mempool churn cannot grow `TemplateRegistry` unboundedly on the
/// 4 GB host. Confirmed templates are never evicted.
const MAX_UNCONFIRMED_TEMPLATES_RAM: usize = 2_000;

/// In-memory O(1) structural script template registry on `StatsState`.
#[derive(Debug, Default)]
pub struct TemplateRegistry {
    ready: bool,
    templates: HashMap<String, ScriptTemplateInfo>,
    mempool_seen: HashSet<(String, String)>,
    mempool_seen_order: VecDeque<(String, String)>,
}

impl TemplateRegistry {
    /// Read `(ready, rows)` from SQLite without holding any `TemplateRegistry`
    /// lock (call inside `spawn_blocking`, then pass to [`Self::apply_snapshot`]).
    pub fn load_snapshot_from_conn(
        conn: &Connection,
    ) -> (bool, Vec<ScriptTemplateInfo>) {
        let ready = db::is_schema_migration_applied(
            conn,
            SCRIPT_TEMPLATES_BACKFILL_MIGRATION,
        )
        .unwrap_or(false);
        let rows = db::load_all_script_templates(conn).unwrap_or_default();
        (ready, rows)
    }

    /// Load all persisted templates and the `ready` backfill sentinel from SQLite.
    pub fn load_from_conn(conn: &Connection) -> Self {
        let (ready, rows) = Self::load_snapshot_from_conn(conn);
        let mut reg = Self {
            ready,
            templates: HashMap::with_capacity(rows.len()),
            mempool_seen: HashSet::new(),
            mempool_seen_order: VecDeque::new(),
        };
        reg.apply_snapshot(ready, rows);
        reg
    }

    pub fn is_ready(&self) -> bool {
        self.ready
    }

    pub fn set_ready(&mut self, ready: bool) {
        self.ready = ready;
    }

    pub fn len(&self) -> usize {
        self.templates.len()
    }

    pub fn is_empty(&self) -> bool {
        self.templates.is_empty()
    }

    /// Swap the in-memory template map from a pre-fetched SQLite snapshot
    /// (O(N) in-memory only, never performs I/O while holding `RwLock`).
    pub fn apply_snapshot(
        &mut self,
        ready: bool,
        rows: Vec<ScriptTemplateInfo>,
    ) {
        self.templates.clear();
        for row in rows {
            self.templates.insert(row.template_hash.clone(), row);
        }
        self.evict_excess_unconfirmed();
        self.ready = ready;
    }

    /// Reload templates + `ready` flag synchronously from SQLite (for sync callers/tests).
    pub fn reload_from_conn(&mut self, conn: &Connection) {
        let (ready, rows) = Self::load_snapshot_from_conn(conn);
        self.apply_snapshot(ready, rows);
    }

    /// Keep unconfirmed-only templates bounded in RAM; confirmed templates are
    /// never evicted.
    fn evict_excess_unconfirmed(&mut self) {
        let unconfirmed_count = self
            .templates
            .values()
            .filter(|t| t.confirmed_count == 0)
            .count();
        if unconfirmed_count <= MAX_UNCONFIRMED_TEMPLATES_RAM {
            return;
        }
        let excess = unconfirmed_count - MAX_UNCONFIRMED_TEMPLATES_RAM;
        let mut candidates: Vec<(u64, String)> = self
            .templates
            .iter()
            .filter(|(_, t)| t.confirmed_count == 0)
            .map(|(h, t)| (t.last_seen_at, h.clone()))
            .collect();
        candidates.sort_by_key(|(ts, _)| *ts);
        for (_, h) in candidates.into_iter().take(excess) {
            self.templates.remove(&h);
        }
    }

    pub fn get(&self, template_hash: &str) -> Option<ScriptTemplateInfo> {
        self.templates.get(template_hash).cloned()
    }

    /// Resolve a full 32-char hash or 8..=31-char lowercase hex prefix in RAM.
    pub fn resolve_prefix(&self, raw: &str) -> Option<String> {
        let norm = raw.trim().trim_start_matches('#').to_ascii_lowercase();
        if !(8..=32).contains(&norm.len())
            || !norm.bytes().all(|b| b.is_ascii_hexdigit())
        {
            return None;
        }
        if norm.len() == 32 {
            return self.templates.contains_key(&norm).then_some(norm);
        }
        self.templates
            .values()
            .filter(|t| t.template_hash.starts_with(&norm))
            .max_by_key(|t| t.seen_count)
            .map(|t| t.template_hash.clone())
    }

    /// Select the headline fingerprint for a multi-template transaction:
    /// prefers the **rarest** template (minimum `seen_count`), breaking ties by
    /// genuine PQ custody over Tapscript VM, then largest script size.
    pub fn select_headline<'a>(
        &self,
        fps: &'a [ScriptFingerprint],
    ) -> Option<&'a ScriptFingerprint> {
        fps.iter().min_by(|a, b| {
            let ca = self
                .templates
                .get(&a.template_hash)
                .map_or(0, |t| t.seen_count);
            let cb = self
                .templates
                .get(&b.template_hash)
                .map_or(0, |t| t.seen_count);
            ca.cmp(&cb)
                .then_with(|| {
                    b.pq_match
                        .family
                        .is_quantum_safe()
                        .cmp(&a.pq_match.family.is_quantum_safe())
                })
                .then_with(|| {
                    b.pq_match.script_bytes.cmp(&a.pq_match.script_bytes)
                })
        })
    }

    /// Evaluate live novelty for all fingerprints of a mempool transaction and
    /// update the in-memory registry idempotently (deduplicated per `(hash, txid)`).
    pub fn evaluate_and_track_live(
        &mut self,
        txid: &str,
        fps: &[ScriptFingerprint],
        seen_at: u64,
    ) -> LiveNoveltyResult {
        if fps.is_empty() {
            return LiveNoveltyResult::default();
        }

        // Choose headline BEFORE mutating counts so rarity comparison sees
        // pre-tx history cleanly.
        let headline_idx = self
            .select_headline(fps)
            .and_then(|h| {
                fps.iter().position(|f| f.template_hash == h.template_hash)
            })
            .unwrap_or(0);

        let headline_hash = fps[headline_idx].template_hash.clone();
        let headline_prior = self
            .templates
            .get(&headline_hash)
            .map_or(0, |t| t.seen_count);
        let headline_already_tracked = self
            .mempool_seen
            .contains(&(headline_hash.clone(), txid.to_string()));

        for fp in fps {
            let key = (fp.template_hash.clone(), txid.to_string());
            if self.mempool_seen.contains(&key) {
                continue;
            }
            if self.mempool_seen.len() >= MAX_MEMPOOL_DEDUP_PAIRS {
                if let Some(old) = self.mempool_seen_order.pop_front() {
                    self.mempool_seen.remove(&old);
                }
            }
            self.mempool_seen.insert(key.clone());
            self.mempool_seen_order.push_back(key);

            let entry = self
                .templates
                .entry(fp.template_hash.clone())
                .or_insert_with(|| ScriptTemplateInfo {
                    template_hash: fp.template_hash.clone(),
                    context: fp.context.slug().to_string(),
                    family: fp.pq_match.family.slug().to_string(),
                    script_bytes: fp.pq_match.script_bytes as u64,
                    max_script_bytes: fp.pq_match.script_bytes as u64,
                    op_count: fp.pq_match.opcodes,
                    hash_ops: fp.pq_match.hash_ops,
                    checksig_ops: fp.pq_match.checksig_ops,
                    commitments: fp.pq_match.commitments,
                    skeleton_summary: fp.skeleton_summary.clone(),
                    first_seen_txid: txid.to_string(),
                    first_seen_height: None,
                    first_seen_at: seen_at,
                    last_seen_txid: txid.to_string(),
                    last_seen_height: None,
                    last_seen_at: seen_at,
                    seen_count: 0,
                    confirmed_count: 0,
                });
            entry.seen_count = entry.seen_count.saturating_add(1);
            let sb = fp.pq_match.script_bytes as u64;
            if sb < entry.script_bytes {
                entry.script_bytes = sb;
            }
            if sb > entry.max_script_bytes {
                entry.max_script_bytes = sb;
            }
            if seen_at >= entry.last_seen_at {
                entry.last_seen_txid = txid.to_string();
                entry.last_seen_at = seen_at;
            }
        }
        self.evict_excess_unconfirmed();

        let seen_count_after = self
            .templates
            .get(&headline_hash)
            .map_or(1, |t| t.seen_count);

        let is_novel = self.ready
            && headline_prior < NOVEL_SCRIPT_SEEN_THRESHOLD
            && (!headline_already_tracked
                || seen_count_after <= NOVEL_SCRIPT_SEEN_THRESHOLD);
        let is_first_ever =
            self.ready && !headline_already_tracked && headline_prior == 0;

        LiveNoveltyResult {
            headline_hash: Some(headline_hash),
            headline_fp: Some(fps[headline_idx].clone()),
            is_novel,
            is_first_ever,
            seen_count_after,
        }
    }

    /// Synchronize a confirmed (or persisted) observation outcome into RAM.
    pub fn sync_observation(
        &mut self,
        fp: &ScriptFingerprint,
        txid: &str,
        confirmed_height: Option<u64>,
        seen_at: u64,
        outcome: &TemplateObservationOutcome,
    ) {
        let entry = self
            .templates
            .entry(fp.template_hash.clone())
            .or_insert_with(|| ScriptTemplateInfo {
                template_hash: fp.template_hash.clone(),
                context: fp.context.slug().to_string(),
                family: fp.pq_match.family.slug().to_string(),
                script_bytes: fp.pq_match.script_bytes as u64,
                max_script_bytes: fp.pq_match.script_bytes as u64,
                op_count: fp.pq_match.opcodes,
                hash_ops: fp.pq_match.hash_ops,
                checksig_ops: fp.pq_match.checksig_ops,
                commitments: fp.pq_match.commitments,
                skeleton_summary: fp.skeleton_summary.clone(),
                first_seen_txid: txid.to_string(),
                first_seen_height: confirmed_height,
                first_seen_at: seen_at,
                last_seen_txid: txid.to_string(),
                last_seen_height: confirmed_height,
                last_seen_at: seen_at,
                seen_count: outcome.seen_count,
                confirmed_count: outcome.confirmed_count,
            });
        entry.seen_count = outcome.seen_count;
        entry.confirmed_count = outcome.confirmed_count;
        let sb = fp.pq_match.script_bytes as u64;
        if sb < entry.script_bytes {
            entry.script_bytes = sb;
        }
        if sb > entry.max_script_bytes {
            entry.max_script_bytes = sb;
        }
        let earlier = match (confirmed_height, entry.first_seen_height) {
            (Some(nh), Some(ch)) => {
                nh < ch || (nh == ch && seen_at < entry.first_seen_at)
            }
            (Some(_), None) => true,
            (None, Some(_)) => false,
            (None, None) => seen_at < entry.first_seen_at,
        };
        if earlier {
            entry.first_seen_txid = txid.to_string();
            entry.first_seen_height = confirmed_height;
            entry.first_seen_at = seen_at;
        }
        let later = match (confirmed_height, entry.last_seen_height) {
            (Some(nh), Some(ch)) => {
                nh > ch || (nh == ch && seen_at > entry.last_seen_at)
            }
            (Some(_), None) => {
                seen_at >= entry.last_seen_at || entry.last_seen_txid == txid
            }
            (None, Some(_)) => seen_at > entry.last_seen_at,
            (None, None) => seen_at > entry.last_seen_at,
        };
        if later {
            entry.last_seen_txid = txid.to_string();
            entry.last_seen_height = confirmed_height;
            entry.last_seen_at = seen_at;
        }
        if confirmed_height.is_none() {
            self.evict_excess_unconfirmed();
        }
    }

    /// Populate live `template_hash`, `template_seen_count`, and
    /// `template_is_origin` on a Lookout [`NotableTxInfo`] row in O(1) RAM.
    pub fn hydrate_notable_info(&self, info: &mut NotableTxInfo) {
        if info.template_hash.is_none() {
            if let Some(meta) = info.detail_meta.as_deref() {
                if meta.contains("template_hash") {
                    if let Ok(v) =
                        serde_json::from_str::<serde_json::Value>(meta)
                    {
                        if let Some(h) =
                            v.get("template_hash").and_then(|x| x.as_str())
                        {
                            info.template_hash = Some(h.to_string());
                        }
                    }
                }
            }
        }
        if let Some(ref hash) = info.template_hash {
            if let Some(tpl) = self.templates.get(hash) {
                info.template_seen_count = Some(tpl.seen_count);
                info.template_is_origin = tpl.first_seen_txid == info.txid;
            }
        }
    }
}

/// Extract all deduplicated structural script fingerprints from raw consensus
/// transaction bytes (used by targeted backfill and parity tests).
///
/// Inspects the exact same four script sites as live ZMQ and confirmed block
/// ingestion: Tapscript (`0xc0`) leaves, P2WSH witness scripts, bare output
/// `scriptPubKey`s, and P2SH `redeemScript`s.
pub fn extract_tx_script_fingerprints_raw(
    raw_bytes: &[u8],
) -> Option<Vec<ScriptFingerprint>> {
    let tx: bitcoin::Transaction =
        bitcoin::consensus::deserialize(raw_bytes).ok()?;
    let mut fps: Vec<ScriptFingerprint> = Vec::new();

    for out in &tx.output {
        let spk = out.script_pubkey.as_bytes();
        if spk.first() != Some(&0x6a) && spk.len() >= 300 {
            if let Some(fp) =
                classify_and_fingerprint_pq_script(spk, ScriptContext::Bare)
            {
                push_unique_fingerprint(&mut fps, fp);
            }
        }
    }

    for inp in &tx.input {
        let wit_len = inp.witness.len();
        if wit_len > 0 {
            let wit_refs: Vec<&[u8]> = inp.witness.iter().collect();
            if wit_refs.len() >= 2 {
                if let Some(leaf) = script_parse::extract_tapscript(&wit_refs) {
                    if leaf.len() >= 300 {
                        if let Some(fp) = classify_and_fingerprint_pq_script(
                            leaf,
                            ScriptContext::Tapscript,
                        ) {
                            push_unique_fingerprint(&mut fps, fp);
                        }
                    }
                    continue;
                }
            }
            if let Some(last) = wit_refs.last() {
                if last.len() >= 300 {
                    if let Some(fp) = classify_and_fingerprint_pq_script(
                        last,
                        ScriptContext::P2wsh,
                    ) {
                        push_unique_fingerprint(&mut fps, fp);
                    }
                }
            }
        } else {
            let sig = inp.script_sig.as_bytes();
            if sig.len() >= 300 {
                if let Some(redeem) = last_push_slice(sig) {
                    if redeem.len() >= 300 {
                        if let Some(fp) = classify_and_fingerprint_pq_script(
                            redeem,
                            ScriptContext::P2sh,
                        ) {
                            push_unique_fingerprint(&mut fps, fp);
                        }
                    }
                }
            }
        }
    }

    Some(fps)
}

/// Extract the final pushdata slice from a push-only `scriptSig` (P2SH redeemScript).
/// Enforces BIP-16 push-only semantics (`OP_1NEGATE..=OP_16` clear `last` to `None`;
/// any non-push opcode `> 0x60` rejects the script as non-P2SH).
pub fn last_push_slice(script: &[u8]) -> Option<&[u8]> {
    let mut pos = 0usize;
    let mut last: Option<&[u8]> = None;
    while pos < script.len() {
        let op = script[pos];
        pos += 1;
        let len: usize = match op {
            0x00 => {
                last = Some(&[]);
                continue;
            }
            0x01..=0x4b => op as usize,
            0x4c => {
                let b = *script.get(pos)?;
                pos += 1;
                b as usize
            }
            0x4d => {
                let bytes = script.get(pos..pos + 2)?;
                pos += 2;
                u16::from_le_bytes([bytes[0], bytes[1]]) as usize
            }
            0x4e => {
                let bytes = script.get(pos..pos + 4)?;
                pos += 4;
                u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]])
                    as usize
            }
            0x4f..=0x60 => {
                last = None;
                continue;
            }
            _ => return None,
        };
        let end = pos.checked_add(len)?;
        if end > script.len() {
            return None;
        }
        last = Some(&script[pos..end]);
        pos = end;
    }
    last
}

// ---------------------------------------------------------------------------
// Targeted historical backfill (~5k PQ + Tapscript VM rows in ~15s)
// ---------------------------------------------------------------------------

/// Summary returned by [`run_template_backfill`].
#[derive(Debug, Default, Clone)]
pub struct TemplateBackfillReport {
    pub candidates_found: usize,
    pub fetched_ok: usize,
    pub fingerprinted_txs: usize,
    pub distinct_templates: usize,
    pub rpc_errors: usize,
    pub confirmed_rpc_errors: usize,
    pub elapsed_ms: u64,
}

/// Backfill structural script fingerprints for all `quantum_safe` + `tapscript_vm`
/// rows in `notable_txs` not yet recorded in `script_template_txs`.
///
/// Uses batched `getrawtransaction(txid, false)` (16 txs/batch, with automatic
/// per-tx fallback when jumbo Tapscript VM txs exceed the 8 MiB RPC cap) so the
/// entire ~5k-tx history finishes cleanly in ~15s with minimal memory overhead.
pub async fn run_template_backfill(
    rpc: &BitcoinRpc,
    pool: &DbPool,
    registry: Option<&Arc<RwLock<TemplateRegistry>>>,
    dry_run: bool,
) -> Result<TemplateBackfillReport, StatsError> {
    let started = Instant::now();
    let pending: Vec<(String, Option<u64>, u64)> = {
        let pool = pool.clone();
        tokio::task::spawn_blocking(move || {
            let conn = pool.get().map_err(|e| {
                StatsError::Db(rusqlite::Error::ToSqlConversionFailure(
                    Box::new(e),
                ))
            })?;
            db::query_pq_notable_txs_for_template_backfill(&conn)
                .map_err(StatsError::Db)
        })
        .await
        .map_err(|e| StatsError::Rpc(format!("task join: {e}")))??
    };

    let mut report = TemplateBackfillReport {
        candidates_found: pending.len(),
        ..Default::default()
    };

    if pending.is_empty() {
        if !dry_run {
            let db_pool = pool.clone();
            let snapshot = tokio::task::spawn_blocking(move || {
                let conn = db_pool.get().ok()?;
                let _ = db::mark_schema_migration_applied(
                    &conn,
                    SCRIPT_TEMPLATES_BACKFILL_MIGRATION,
                );
                Some(TemplateRegistry::load_snapshot_from_conn(&conn))
            })
            .await
            .ok()
            .flatten();
            if let Some((ready, rows)) = snapshot {
                report.distinct_templates = rows.len();
                if let Some(reg) = registry {
                    if let Ok(mut guard) = reg.write() {
                        guard.apply_snapshot(ready, rows);
                    }
                }
            }
        }
        report.elapsed_ms = started.elapsed().as_millis() as u64;
        return Ok(report);
    }

    let mut dry_templates: HashSet<String> = HashSet::new();
    let mut confirmed_rpc_errors: usize = 0;
    const BATCH_SIZE: usize = 16;

    for chunk in pending.chunks(BATCH_SIZE) {
        let txids: Vec<String> =
            chunk.iter().map(|(txid, _, _)| txid.clone()).collect();
        let raw_results: Vec<(String, Option<Vec<u8>>)> = match rpc
            .get_raw_transactions_hex_batch(&txids)
            .await
        {
            Ok(r) => r,
            Err(e) => {
                // Jumbo Tapscript VM / BitVM2 transactions can push a
                // multi-tx batch response over the 8 MiB RPC cap. Fall back
                // to single-tx fetches for this chunk so nothing is dropped.
                tracing::info!(
                    batch_len = chunk.len(),
                    error = %e,
                    "script template backfill: batch failed, falling back to per-tx fetch"
                );
                let mut single_results = Vec::with_capacity(txids.len());
                for txid in &txids {
                    match rpc
                        .get_raw_transactions_hex_batch(std::slice::from_ref(
                            txid,
                        ))
                        .await
                    {
                        Ok(mut v) => {
                            if let Some(pair) = v.pop() {
                                single_results.push(pair);
                            } else {
                                single_results.push((txid.clone(), None));
                            }
                        }
                        Err(se) => {
                            tracing::warn!(
                                txid = %txid,
                                error = %se,
                                "script template backfill: single-tx fetch failed"
                            );
                            single_results.push((txid.clone(), None));
                        }
                    }
                }
                single_results
            }
        };

        let mut parsed_batch: Vec<(
            String,
            Option<u64>,
            u64,
            Vec<ScriptFingerprint>,
        )> = Vec::with_capacity(chunk.len());

        for ((txid, conf_h, seen_at), (_, raw_opt)) in
            chunk.iter().zip(raw_results)
        {
            let Some(raw) = raw_opt else {
                report.rpc_errors += 1;
                if conf_h.is_some() {
                    confirmed_rpc_errors += 1;
                }
                continue;
            };
            report.fetched_ok += 1;
            let Some(fps) = extract_tx_script_fingerprints_raw(&raw) else {
                continue;
            };
            if fps.is_empty() {
                continue;
            }
            report.fingerprinted_txs += 1;
            for fp in &fps {
                dry_templates.insert(fp.template_hash.clone());
            }
            parsed_batch.push((txid.clone(), *conf_h, *seen_at, fps));
        }

        if !dry_run && !parsed_batch.is_empty() {
            let pool = pool.clone();
            tokio::task::spawn_blocking(move || -> Result<(), StatsError> {
                let mut conn = pool.get().map_err(|e| {
                    StatsError::Db(rusqlite::Error::ToSqlConversionFailure(
                        Box::new(e),
                    ))
                })?;
                let tx = conn
                    .transaction_with_behavior(
                        rusqlite::TransactionBehavior::Immediate,
                    )
                    .map_err(StatsError::Db)?;
                for (txid, conf_h, seen_at, fps) in &parsed_batch {
                    let mut best_headline: Option<(&ScriptFingerprint, u64)> =
                        None;
                    for fp in fps {
                        let outcome = db::record_script_template_observation(
                            &tx, fp, txid, *conf_h, *seen_at,
                        )
                        .map_err(StatsError::Db)?;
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
                                    std::cmp::Reverse(
                                        cur_fp.pq_match.script_bytes,
                                    ),
                                )
                            }
                        };
                        if is_better {
                            best_headline = Some((fp, outcome.seen_count));
                        }
                    }
                    if let Some((headline, _)) = best_headline {
                        db::stamp_notable_template_hash(
                            &tx,
                            txid,
                            &headline.template_hash,
                        )
                        .map_err(StatsError::Db)?;
                    }
                }
                tx.commit().map_err(StatsError::Db)?;
                Ok(())
            })
            .await
            .map_err(|e| StatsError::Rpc(format!("task join: {e}")))??;
        }
    }

    report.confirmed_rpc_errors = confirmed_rpc_errors;

    if !dry_run {
        let db_pool = pool.clone();
        let mark_done = confirmed_rpc_errors == 0;
        let (ready, rows) = tokio::task::spawn_blocking(
            move || -> Result<(bool, Vec<ScriptTemplateInfo>), StatsError> {
                let conn = db_pool.get().map_err(|e| {
                    StatsError::Db(rusqlite::Error::ToSqlConversionFailure(
                        Box::new(e),
                    ))
                })?;
                if mark_done {
                    db::mark_schema_migration_applied(
                        &conn,
                        SCRIPT_TEMPLATES_BACKFILL_MIGRATION,
                    )
                    .map_err(StatsError::Db)?;
                }
                Ok(TemplateRegistry::load_snapshot_from_conn(&conn))
            },
        )
        .await
        .map_err(|e| StatsError::Rpc(format!("task join: {e}")))??;

        report.distinct_templates = rows.len();
        if let Some(reg) = registry {
            if let Ok(mut guard) = reg.write() {
                guard.apply_snapshot(ready, rows);
            }
        }
    } else {
        report.distinct_templates = dry_templates.len();
    }
    report.elapsed_ms = started.elapsed().as_millis() as u64;

    Ok(report)
}

// ---------------------------------------------------------------------------
// Optional rate-limited live webhook notifier (`NOVEL_SCRIPT_WEBHOOK_URL`)
// ---------------------------------------------------------------------------

/// Configured format for outbound novel-script webhook notifications.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WebhookFormat {
    Ntfy,
    Discord,
    Telegram,
    Json,
}

impl WebhookFormat {
    pub fn detect(url: &str, explicit: Option<&str>) -> Self {
        if let Some(fmt) = explicit {
            match fmt.trim().to_ascii_lowercase().as_str() {
                "ntfy" => return Self::Ntfy,
                "discord" => return Self::Discord,
                "telegram" => return Self::Telegram,
                "json" => return Self::Json,
                _ => {}
            }
        }
        let lower = url.to_ascii_lowercase();
        if lower.contains("discord.com/api/webhooks/")
            || lower.contains("discordapp.com/api/webhooks/")
        {
            Self::Discord
        } else if lower.contains("api.telegram.org/bot") {
            Self::Telegram
        } else if lower.contains("ntfy.sh/") || lower.contains("/ntfy") {
            Self::Ntfy
        } else {
            Self::Json
        }
    }
}

/// Built outbound webhook payload (separated for pure unit testing).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WebhookPayloadSpec {
    pub format: WebhookFormat,
    pub content_type: &'static str,
    pub title: String,
    pub click_url: String,
    pub body: String,
}

pub fn build_webhook_payload(
    format: WebhookFormat,
    txid: &str,
    fp: &ScriptFingerprint,
    telegram_chat_id: Option<&str>,
) -> WebhookPayloadSpec {
    let short_hash = &fp.template_hash[..8.min(fp.template_hash.len())];
    let short_txid = &txid[..12.min(txid.len())];
    let family = fp.pq_match.family.label();
    let ctx = fp.context.label();
    let click_url = format!(
        "https://www.wehodlbtc.com/observatory/lookout?template={}",
        fp.template_hash
    );
    let title = format!("New {family} template #{short_hash} ({ctx})");
    let summary_text = format!(
        "First-ever sighting of {family} ({ctx}) template #{short_hash}\n\
         tx {short_txid}... | {} B | {} ops | {} hash ops | {} commitments\n\
         {click_url}",
        fp.pq_match.script_bytes,
        fp.pq_match.opcodes,
        fp.pq_match.hash_ops,
        fp.pq_match.commitments,
    );

    match format {
        WebhookFormat::Ntfy => WebhookPayloadSpec {
            format,
            content_type: "text/plain; charset=utf-8",
            title,
            click_url,
            body: summary_text,
        },
        WebhookFormat::Discord => WebhookPayloadSpec {
            format,
            content_type: "application/json",
            title,
            click_url,
            body: serde_json::json!({ "content": summary_text }).to_string(),
        },
        WebhookFormat::Telegram => {
            let mut obj = serde_json::Map::new();
            if let Some(cid) = telegram_chat_id.filter(|s| !s.trim().is_empty())
            {
                obj.insert("chat_id".into(), serde_json::json!(cid.trim()));
            }
            obj.insert("text".into(), serde_json::json!(summary_text));
            obj.insert(
                "disable_web_page_preview".into(),
                serde_json::json!(true),
            );
            WebhookPayloadSpec {
                format,
                content_type: "application/json",
                title,
                click_url,
                body: serde_json::Value::Object(obj).to_string(),
            }
        }
        WebhookFormat::Json => WebhookPayloadSpec {
            format,
            content_type: "application/json",
            title,
            click_url: click_url.clone(),
            body: serde_json::json!({
                "event": "novel_script_template",
                "txid": txid,
                "template_hash": fp.template_hash,
                "family": fp.pq_match.family.slug(),
                "family_label": family,
                "context": fp.context.slug(),
                "script_bytes": fp.pq_match.script_bytes,
                "op_count": fp.pq_match.opcodes,
                "hash_ops": fp.pq_match.hash_ops,
                "checksig_ops": fp.pq_match.checksig_ops,
                "commitments": fp.pq_match.commitments,
                "skeleton_summary": fp.skeleton_summary,
                "url": click_url,
            })
            .to_string(),
        },
    }
}

/// Optional rate-limited webhook dispatcher for first-ever script templates.
#[derive(Debug)]
pub struct NovelScriptNotifier {
    url: Option<String>,
    format: WebhookFormat,
    telegram_chat_id: Option<String>,
    client: reqwest::Client,
    sent_times: Mutex<VecDeque<Instant>>,
}

impl NovelScriptNotifier {
    /// Build from environment variables:
    /// - `NOVEL_SCRIPT_WEBHOOK_URL`: target URL (disabled when unset/empty)
    /// - `NOVEL_SCRIPT_WEBHOOK_FORMAT`: optional override (`ntfy` | `discord` | `telegram` | `json`)
    /// - `NOVEL_SCRIPT_TELEGRAM_CHAT_ID`: optional chat ID for Telegram bot URLs
    pub fn from_env() -> Self {
        let url = std::env::var("NOVEL_SCRIPT_WEBHOOK_URL")
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        let explicit_fmt = std::env::var("NOVEL_SCRIPT_WEBHOOK_FORMAT").ok();
        let format = url
            .as_deref()
            .map(|u| WebhookFormat::detect(u, explicit_fmt.as_deref()))
            .unwrap_or(WebhookFormat::Json);
        let telegram_chat_id = std::env::var("NOVEL_SCRIPT_TELEGRAM_CHAT_ID")
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(5))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self {
            url,
            format,
            telegram_chat_id,
            client,
            sent_times: Mutex::new(VecDeque::with_capacity(
                MAX_WEBHOOK_PER_WINDOW,
            )),
        }
    }

    pub fn is_enabled(&self) -> bool {
        self.url.is_some()
    }

    /// Consume one token from the rolling rate limiter. Returns `false` if
    /// already at [`MAX_WEBHOOK_PER_WINDOW`] within [`WEBHOOK_WINDOW`].
    fn try_take_rate_limit_slot(&self, now: Instant) -> bool {
        let Ok(mut guard) = self.sent_times.lock() else {
            return false;
        };
        while let Some(&front) = guard.front() {
            if now.saturating_duration_since(front) >= WEBHOOK_WINDOW {
                guard.pop_front();
            } else {
                break;
            }
        }
        if guard.len() >= MAX_WEBHOOK_PER_WINDOW {
            return false;
        }
        guard.push_back(now);
        true
    }

    /// Fire a detached non-blocking webhook alert when a brand-new (`prior_seen == 0`)
    /// script template hits the live mempool.
    pub fn notify_novel_first_sighting(
        self: &Arc<Self>,
        txid: String,
        fp: ScriptFingerprint,
    ) {
        let Some(url) = self.url.clone() else {
            return;
        };
        if !self.try_take_rate_limit_slot(Instant::now()) {
            tracing::warn!(
                template_hash = %fp.template_hash,
                txid = %txid,
                "Novel script webhook rate-limited (max {} / {}s)",
                MAX_WEBHOOK_PER_WINDOW,
                WEBHOOK_WINDOW.as_secs()
            );
            return;
        }
        let spec = build_webhook_payload(
            self.format,
            &txid,
            &fp,
            self.telegram_chat_id.as_deref(),
        );
        let client = self.client.clone();
        tokio::spawn(async move {
            let mut req =
                client.post(&url).header("Content-Type", spec.content_type);
            if spec.format == WebhookFormat::Ntfy {
                req = req
                    .header("Title", &spec.title)
                    .header("Click", &spec.click_url)
                    .header("Tags", "microscope,bitcoin");
            }
            match req.body(spec.body).send().await {
                Ok(resp) if resp.status().is_success() => {
                    tracing::info!(
                        template_hash = %fp.template_hash,
                        txid = %txid,
                        "Sent novel script template webhook notification"
                    );
                }
                Ok(resp) => {
                    tracing::warn!(
                        status = %resp.status(),
                        template_hash = %fp.template_hash,
                        "Novel script webhook returned non-2xx status"
                    );
                }
                Err(e) => {
                    tracing::warn!(
                        error = %e,
                        template_hash = %fp.template_hash,
                        "Novel script webhook request failed"
                    );
                }
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stats::script_parse::{PqScriptFamily, PqScriptMatch};

    fn sample_fp(
        hash: &str,
        bytes: usize,
        tapscript: bool,
    ) -> ScriptFingerprint {
        ScriptFingerprint {
            template_hash: hash.to_string(),
            context: if tapscript {
                ScriptContext::Tapscript
            } else {
                ScriptContext::P2wsh
            },
            pq_match: PqScriptMatch {
                family: if tapscript {
                    PqScriptFamily::TapscriptHashLadder
                } else {
                    PqScriptFamily::GrindPqP2wsh
                },
                script_bytes: bytes,
                opcodes: 340,
                commitments: 60,
                checksig_ops: 12,
                hash_ops: 30,
            },
            skeleton_summary: "<20B>\u{00d7}60 CODESEP SIZE".to_string(),
        }
    }

    #[test]
    fn registry_mutes_novelty_until_ready_and_picks_rarest_headline() {
        let mut reg = TemplateRegistry::default();
        let common = sample_fp("11111111111111111111111111111111", 1985, false);
        let novel = sample_fp("22222222222222222222222222222222", 1400, false);

        // Cold start (ready == false): tracks template, but mutes novelty & first_ever.
        let r0 = reg.evaluate_and_track_live(
            "tx_cold",
            std::slice::from_ref(&common),
            1_700_000_000,
        );
        assert!(!r0.is_novel);
        assert!(!r0.is_first_ever);
        assert_eq!(r0.seen_count_after, 1);

        // Mark ready after backfill; simulate common already seen 4850 times.
        reg.set_ready(true);
        reg.templates
            .get_mut(&common.template_hash)
            .unwrap()
            .seen_count = 4850;

        // Multi-input tx carrying BOTH common (1985 B, seen 4850x) AND novel (1400 B, seen 0x)
        // must choose the rarer `novel` template as headline and fire `is_first_ever`!
        let r1 = reg.evaluate_and_track_live(
            "tx_mixed",
            &[common.clone(), novel.clone()],
            1_700_000_100,
        );
        assert_eq!(
            r1.headline_hash.as_deref(),
            Some(novel.template_hash.as_str())
        );
        assert!(r1.is_novel);
        assert!(r1.is_first_ever);
        assert_eq!(r1.seen_count_after, 1);

        // Duplicate delivery of the exact same tx must NOT increment or re-fire `is_first_ever`.
        let r_dup = reg.evaluate_and_track_live(
            "tx_mixed",
            &[common.clone(), novel.clone()],
            1_700_000_101,
        );
        assert!(!r_dup.is_first_ever);
        assert_eq!(r_dup.seen_count_after, 1);

        // Sightings #2..=#5 stay `is_novel`, sighting #6 clears `is_novel`.
        for i in 2..=6u64 {
            let r = reg.evaluate_and_track_live(
                &format!("tx_n_{i}"),
                std::slice::from_ref(&novel),
                1_700_000_100 + i,
            );
            assert!(!r.is_first_ever);
            assert_eq!(r.seen_count_after, i);
            assert_eq!(r.is_novel, i <= NOVEL_SCRIPT_SEEN_THRESHOLD);
        }
    }

    #[test]
    fn webhook_format_detection_payloads_and_rate_limiter() {
        assert_eq!(
            WebhookFormat::detect("https://ntfy.sh/my-topic", None),
            WebhookFormat::Ntfy
        );
        assert_eq!(
            WebhookFormat::detect(
                "https://discord.com/api/webhooks/123/abc",
                None
            ),
            WebhookFormat::Discord
        );
        assert_eq!(
            WebhookFormat::detect(
                "https://api.telegram.org/botXYZ/sendMessage",
                None
            ),
            WebhookFormat::Telegram
        );
        assert_eq!(
            WebhookFormat::detect("https://example.com/hook", None),
            WebhookFormat::Json
        );
        assert_eq!(
            WebhookFormat::detect(
                "https://hooks.myhost.io/alerts",
                Some("ntfy")
            ),
            WebhookFormat::Ntfy
        );

        let fp = sample_fp("abcdef0123456789abcdef0123456789", 2848, false);
        let ntfy = build_webhook_payload(
            WebhookFormat::Ntfy,
            "799892b0deadbeef",
            &fp,
            None,
        );
        assert!(ntfy.title.contains("#abcdef01"));
        assert!(ntfy.click_url.ends_with(&fp.template_hash));

        let disc = build_webhook_payload(
            WebhookFormat::Discord,
            "799892b0deadbeef",
            &fp,
            None,
        );
        let v: serde_json::Value = serde_json::from_str(&disc.body).unwrap();
        assert!(v["content"].as_str().unwrap().contains("2848 B"));

        let tg = build_webhook_payload(
            WebhookFormat::Telegram,
            "799892b0deadbeef",
            &fp,
            Some("42"),
        );
        let v: serde_json::Value = serde_json::from_str(&tg.body).unwrap();
        assert_eq!(v["chat_id"], "42");

        let notifier = NovelScriptNotifier {
            url: Some("https://ntfy.sh/test".into()),
            format: WebhookFormat::Ntfy,
            telegram_chat_id: None,
            client: reqwest::Client::new(),
            sent_times: Mutex::new(VecDeque::new()),
        };
        let t0 = Instant::now();
        for _ in 0..MAX_WEBHOOK_PER_WINDOW {
            assert!(notifier.try_take_rate_limit_slot(t0));
        }
        assert!(
            !notifier.try_take_rate_limit_slot(t0 + Duration::from_secs(10)),
            "6th alert inside 10m window must be rate-limited"
        );
        assert!(
            notifier.try_take_rate_limit_slot(
                t0 + WEBHOOK_WINDOW + Duration::from_secs(1)
            ),
            "alert after 10m window expires must succeed"
        );
    }

    #[test]
    fn raw_and_zmq_script_fingerprint_extractors_have_full_parity() {
        use bitcoin::blockdata::locktime::absolute::LockTime;
        use bitcoin::blockdata::transaction::{
            OutPoint, Sequence, Transaction, TxIn, TxOut, Version,
        };
        use bitcoin::hashes::Hash;
        use bitcoin::{Amount, ScriptBuf, Txid, Witness};

        // Build a synthetic Grind-PQ script (~350 bytes: >=300B and fits inside
        // P2SH 520B as well as P2WSH, Tapscript, and Bare output).
        let mut pq_script = Vec::new();
        for i in 0u8..14 {
            pq_script.push(0x14); // push 20 bytes
            pq_script.extend_from_slice(&[i.wrapping_add(1); 20]);
        }
        pq_script.push(0xab); // OP_CODESEPARATOR
        pq_script.push(0x82); // OP_SIZE
        pq_script.push(0xa8); // OP_SHA256
        pq_script.push(0x14);
        pq_script.extend_from_slice(&[0xee; 20]);
        pq_script.push(0x88); // OP_EQUALVERIFY
        pq_script.extend(std::iter::repeat_n(0xac, 4)); // 4 x OP_CHECKSIG
        pq_script.push(0x51); // OP_1

        // Distinct P2WSH variant (extra OP_NOP at start) so hashes differ by context & body.
        let mut p2wsh_script = vec![0x61];
        p2wsh_script.extend_from_slice(&pq_script);

        // Distinct Tapscript variant (2x OP_NOP at start) with valid 33-byte control block.
        let mut tap_script = vec![0x61, 0x61];
        tap_script.extend_from_slice(&pq_script);
        let mut ctrl_block = vec![0xc0u8];
        ctrl_block.extend_from_slice(&[0x33u8; 32]);

        // P2SH scriptSig: push dummy sig + OP_PUSHDATA2 <len> <pq_script>.
        let mut p2sh_sig = vec![0x01, 0xaa, 0x4d];
        p2sh_sig.extend_from_slice(&(pq_script.len() as u16).to_le_bytes());
        p2sh_sig.extend_from_slice(&pq_script);

        // Bare output script (3x OP_NOP + pq_script).
        let mut bare_script = vec![0x61, 0x61, 0x61];
        bare_script.extend_from_slice(&pq_script);

        let mut p2wsh_wit = Witness::new();
        p2wsh_wit.push([0x01u8; 32]);
        p2wsh_wit.push(&p2wsh_script);

        let mut tap_wit = Witness::new();
        tap_wit.push([0x02u8; 32]);
        tap_wit.push(&tap_script);
        tap_wit.push(&ctrl_block);

        let tx = Transaction {
            version: Version::TWO,
            lock_time: LockTime::ZERO,
            input: vec![
                TxIn {
                    previous_output: OutPoint::new(Txid::all_zeros(), 0),
                    script_sig: ScriptBuf::new(),
                    sequence: Sequence::ENABLE_RBF_NO_LOCKTIME,
                    witness: p2wsh_wit,
                },
                TxIn {
                    previous_output: OutPoint::new(Txid::all_zeros(), 1),
                    script_sig: ScriptBuf::new(),
                    sequence: Sequence::ENABLE_RBF_NO_LOCKTIME,
                    witness: tap_wit,
                },
                TxIn {
                    previous_output: OutPoint::new(Txid::all_zeros(), 2),
                    script_sig: ScriptBuf::from_bytes(p2sh_sig),
                    sequence: Sequence::ENABLE_RBF_NO_LOCKTIME,
                    witness: Witness::new(),
                },
            ],
            output: vec![TxOut {
                value: Amount::from_sat(10_000),
                script_pubkey: ScriptBuf::from_bytes(bare_script),
            }],
        };

        let raw = bitcoin::consensus::serialize(&tx);
        let raw_fps = extract_tx_script_fingerprints_raw(&raw)
            .expect("raw extractor must succeed");
        let parsed = crate::stats::zmq_subscriber::parse_raw_tx(&raw)
            .expect("zmq parse_raw_tx must succeed");

        assert_eq!(
            raw_fps.len(),
            4,
            "must extract all 4 contexts (Bare, P2WSH, Tapscript, P2SH)"
        );
        let mut raw_hashes: Vec<String> =
            raw_fps.iter().map(|f| f.template_hash.clone()).collect();
        let mut zmq_hashes: Vec<String> = parsed
            .script_fingerprints
            .iter()
            .map(|f| f.template_hash.clone())
            .collect();
        raw_hashes.sort();
        zmq_hashes.sort();
        assert_eq!(
            raw_hashes, zmq_hashes,
            "extract_tx_script_fingerprints_raw and zmq parse_raw_tx must match"
        );
    }
}
