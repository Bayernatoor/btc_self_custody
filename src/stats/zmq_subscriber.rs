//! ZMQ subscriber: connects to bitcoind's ZMQ interface for real-time
//! mempool transactions and block notifications.
//!
//! ## ZMQ Topics
//!
//! - `rawtx` (port 28333): Raw serialized transactions entering the mempool.
//!   Parsed to extract txid and total output value, then enriched with fee/vsize
//!   from `getmempoolentry` RPC.
//! - `hashblock` (port 28332): 32-byte block hash after validation completes.
//!   Shares one hash-keyed enrichment job with the chain poller and sequence C.
//! - `sequence`: ordered membership A/R and chain C/D; its reducer is fenced
//!   by Core's ready mempool checkpoints. Raw transaction details do not admit a tx.
//!
//! ## Heartbeat Event Types
//!
//! - `Tx`: New mempool transaction with fee, vsize, value, and fee rate.
//! - `Block`: Block spike data (height, hash, fees, size, weight, tx_count).
//!   Whole-block size/weight come from getblock; fees come from getblockstats.
//! - `BlockMining`: Lightweight cue before the measurements are ready.
//!
//! Transactions are stored in SQLite (`mempool_txs` table) and broadcast
//! to SSE clients via a tokio broadcast channel.

use std::collections::{HashSet, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use sha2::{Digest, Sha256};
use tokio::sync::{broadcast, mpsc, Semaphore};
use zeromq::{Socket, SocketRecv, SubSocket};

use super::api::StatsState;
use super::db;
use super::error::StatsError;
use super::heartbeat_sync::TxFlags;
use super::notable::{
    classify_tx, extract_readable_op_return, hash_script_pubkey,
    ClassifyContext, Outpoint, ParsedTx, TxInputView, TxOutputView,
    FAN_OUT_MIN_AVG_SATS, TAPROOT_ACTIVATION_HEIGHT, WHALE_THRESHOLD_BTC_SATS,
    WHALE_THRESHOLD_USD,
};
use super::script_parse;

#[path = "heartbeat_block_jobs.rs"]
mod block_jobs;
pub(crate) use block_jobs::{observe_block, retire_block, BlockJobs};
#[cfg(test)]
#[path = "heartbeat_core_oracle.rs"]
mod core_oracle;
#[path = "heartbeat_shadow.rs"]
mod shadow;
pub(crate) use shadow::spawn_sequence;

/// Event broadcast to SSE clients via the heartbeat endpoint.
/// Tagged with `type` for JSON serialization so the frontend can dispatch by event kind.
#[derive(Clone, Debug, serde::Serialize)]
#[serde(tag = "type")]
pub enum HeartbeatEvent {
    /// New mempool transaction with fee and size data.
    #[serde(rename = "tx")]
    Tx {
        txid: String,
        /// Transaction fee in satoshis.
        fee: u64,
        /// Virtual size in vbytes.
        vsize: u32,
        /// Total output value in satoshis.
        value: u64,
        /// Fee rate in sat/vB.
        fee_rate: f64,
        /// Unix timestamp when this tx was observed.
        timestamp: u64,
        /// Whether this tx's total output value exceeds the whale threshold
        /// (WHALE_THRESHOLD_USD in notable.rs, currently $1M USD).
        #[serde(skip_serializing_if = "std::ops::Not::not")]
        whale: bool,
        /// Estimated USD value of outputs (value * cached_price / 1e8). Only set for whale txs.
        #[serde(skip_serializing_if = "is_zero_f64")]
        value_usd: f64,
        /// Whether this tx has an unusually high fee rate or absolute fee
        /// (FEE_RATE_OUTLIER_THRESHOLD / FEE_ABSOLUTE_OUTLIER_THRESHOLD in
        /// notable.rs, currently >2000 sat/vB or >0.1 BTC).
        #[serde(skip_serializing_if = "std::ops::Not::not")]
        fee_outlier: bool,
        /// Consolidation: many inputs (>50) funneled into few outputs.
        #[serde(skip_serializing_if = "std::ops::Not::not")]
        consolidation: bool,
        /// Fan-out: few inputs sprayed to many outputs (>50). Exchange batch payouts.
        #[serde(skip_serializing_if = "std::ops::Not::not")]
        fan_out: bool,
        /// Large inscription: witness data > 100KB.
        #[serde(skip_serializing_if = "std::ops::Not::not")]
        large_inscription: bool,
        /// OP_RETURN contains readable ASCII text (>= 4 printable chars).
        #[serde(skip_serializing_if = "std::ops::Not::not")]
        op_return_msg: bool,
        /// Decoded OP_RETURN text if op_return_msg is true.
        #[serde(skip_serializing_if = "String::is_empty", default)]
        op_return_text: String,
        /// Number of inputs in the transaction.
        input_count: u64,
        /// Number of outputs in the transaction.
        output_count: u64,
        /// Largest single output value in sats.
        #[serde(skip_serializing_if = "is_zero")]
        max_output_value: u64,
    },
    /// Block found - complete data (fees, size, weight all populated).
    /// Sent after node finishes validation and all metadata is fetched.
    #[serde(rename = "block")]
    Block {
        height: u64,
        hash: String,
        /// Block timestamp in unix seconds.
        timestamp: u64,
        tx_count: u64,
        /// Total fees in satoshis (from getblockstats).
        total_fees: u64,
        /// Block size in bytes.
        size: u64,
        /// Block weight in weight units.
        weight: u64,
        /// Number of tracked mempool txs confirmed in this block. Always 0 in
        /// the broadcast: DB confirmation is deferred off the spike's critical
        /// path, and the frontend uses `tx_count` first anyway.
        confirmed_count: u64,
    },
    /// Exact inclusion for the accepted hash. The list may precede the
    /// measurements; a client must join on hash, not height or receipt time.
    #[serde(rename = "block_txids")]
    BlockTxids {
        hash: String,
        height: u64,
        txids: Vec<String>,
    },
    /// Retract inclusion for this hash only; disconnection does not readmit txs.
    #[serde(rename = "block_disconnected")]
    BlockDisconnected { hash: String },
    /// A new block arrived: fired on the `hashblock` notification, before the
    /// (fast) metadata fetch. Frontend shows a mining overlay until the `Block`
    /// event lands.
    #[serde(rename = "block_mining")]
    BlockMining,
    /// Txids that left the mempool for a NON-block reason (RBF replacement,
    /// eviction, expiry), the `R` events from the ZMQ `sequence` topic. Batched.
    /// Block-confirmed txs are NOT included (Core excludes them from `R`), so this
    /// never overlaps the block harvest. The frontend removes the matching live
    /// bricks so the timeline tracks the real mempool instead of drifting upward.
    #[serde(rename = "tx_removed")]
    TxRemoved { txids: Vec<String> },
}

// Detection thresholds, classifier, and ParsedTx now live in `super::notable`.

fn is_zero_f64(v: &f64) -> bool {
    *v == 0.0
}

fn is_zero(v: &u64) -> bool {
    *v == 0
}

/// Spawn the ZMQ subscriber tasks. `rawtx` is on port 28333, block
/// notifications (`hashblock`) on a separate socket on port 28332.
pub fn spawn(
    state: Arc<StatsState>,
    tx_sender: broadcast::Sender<HeartbeatEvent>,
    zmq_tx_url: String,
    zmq_block_url: String,
) {
    // Dedicated batched SQLite persistence worker shared across rawtx
    // reconnects so 10-150 tx/s ZMQ arrivals collapse into <= 10 batched
    // IMMEDIATE SQLite transactions/sec instead of 1 spawn_blocking + 1
    // auto-commit transaction per tx.
    let persist_tx = spawn_sqlite_persist_worker(Arc::clone(&state));

    // rawtx subscriber (port 28333). Re-broadcast/duplicate txs are
    // de-duplicated inside the task via a local seen-txid set (see SeenTxids)
    //: no cross-task state needed.
    {
        let state = Arc::clone(&state);
        let sender = tx_sender.clone();
        let url = zmq_tx_url.clone();
        let persist_tx = persist_tx.clone();
        tokio::spawn(async move {
            loop {
                tracing::info!("ZMQ: connecting to rawtx at {url}");
                match subscribe_txs(&state, &sender, &persist_tx, &url).await {
                    Ok(()) => tracing::warn!(
                        "ZMQ rawtx stream ended, reconnecting..."
                    ),
                    Err(e) => tracing::error!(
                        "ZMQ rawtx error: {e}, reconnecting in 5s..."
                    ),
                }
                tokio::time::sleep(Duration::from_secs(5)).await;
            }
        });
    }

    // Block subscriber (hashblock on port 28332)
    {
        let state = Arc::clone(&state);
        let url = zmq_block_url.clone();
        tokio::spawn(async move {
            loop {
                tracing::info!("ZMQ: connecting to hashblock at {url}");
                match subscribe_blocks(&state, &url).await {
                    Ok(()) => tracing::warn!(
                        "ZMQ hashblock stream ended, reconnecting..."
                    ),
                    Err(e) => tracing::error!(
                        "ZMQ hashblock error: {e}, reconnecting in 5s..."
                    ),
                }
                tokio::time::sleep(Duration::from_secs(5)).await;
            }
        });
    }

    tracing::info!(
        "ZMQ subscribers spawned (tx: {zmq_tx_url}, block: {zmq_block_url})"
    );
}

/// Subscribe to the `rawtx` topic, micro-batch `getmempoolentry` RPCs, and
/// broadcast each enriched mempool tx.
async fn subscribe_txs(
    state: &Arc<StatsState>,
    sender: &broadcast::Sender<HeartbeatEvent>,
    persist_tx: &mpsc::Sender<PersistTxJob>,
    url: &str,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let mut socket = SubSocket::new();
    socket.connect(url).await?;
    socket.subscribe("rawtx").await?;
    tracing::info!("ZMQ: subscribed to rawtx");

    // Warm-up: wait briefly for the price cache before classifying. Whale
    // detection needs value_usd (= value x price), and the price refresh task
    // fetches immediately at startup but runs concurrently with this subscriber,
    // so the first rawtx can arrive before the price lands and miss its gold
    // flag. Bounded (~5s) so a dead price source never blocks tx flow; on
    // reconnect the cache is already warm and this returns instantly.
    for _ in 0..25 {
        if state.price_cache.get(&()).is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }

    // Each incoming rawtx needs `getmempoolentry` RPC metadata (fee/vsize).
    // Over WireGuard, individual HTTP round-trips cap throughput and load
    // Bitcoin Core's RPC workers. Micro-batching up to `RAWTX_RPC_BATCH_MAX`
    // (32) txs within `RAWTX_RPC_BATCH_WAIT_MS` (35ms — well under the client's
    // 120ms pending-add grace window) cuts RPC HTTP round-trips by 5x-25x while
    // keeping concurrent batches bounded by `RAWTX_BATCH_CONCURRENCY`.
    let sem = Arc::new(Semaphore::new(RAWTX_BATCH_CONCURRENCY));
    let tx_count = Arc::new(AtomicU64::new(0));
    let rpc_fail = Arc::new(AtomicU64::new(0));
    let persist_dropped = Arc::new(AtomicU64::new(0));
    let mut parse_fail = 0u64;
    // De-dup recently broadcast txids. Bitcoin Core re-emits a block's txs on
    // rawtx after confirmation, and ZMQ can deliver duplicates; skipping repeats
    // here means no worker/RPC is spent on them. Bounded, task-local, replaces
    // the old cross-task block_txids mutex.
    let mut seen = SeenTxids::new(SEEN_TXID_CAP);
    let mut pending_batch: Vec<(ParsedTx, u64)> =
        Vec::with_capacity(RAWTX_RPC_BATCH_MAX);
    let mut batch_deadline: Option<tokio::time::Instant> = None;
    let mut last_msg_at = Instant::now();

    let dispatch_batch =
        |batch: Vec<(ParsedTx, u64)>,
         sem: &Arc<Semaphore>,
         state: &Arc<StatsState>,
         sender: &broadcast::Sender<HeartbeatEvent>,
         persist_tx: &mpsc::Sender<PersistTxJob>,
         tx_count: &Arc<AtomicU64>,
         rpc_fail: &Arc<AtomicU64>,
         persist_dropped: &Arc<AtomicU64>| {
            let sem = Arc::clone(sem);
            let state = Arc::clone(state);
            let sender = sender.clone();
            let persist_tx = persist_tx.clone();
            let tx_count = Arc::clone(tx_count);
            let rpc_fail = Arc::clone(rpc_fail);
            let persist_dropped = Arc::clone(persist_dropped);
            async move {
                let Ok(permit) = sem.acquire_owned().await else {
                    return false;
                };
                tokio::spawn(async move {
                    let _permit = permit;
                    process_rawtx_batch(
                        &state,
                        &sender,
                        &persist_tx,
                        batch,
                        &tx_count,
                        &rpc_fail,
                        &persist_dropped,
                    )
                    .await;
                });
                true
            }
        };

    loop {
        let msg = if let Some(deadline) = batch_deadline {
            match tokio::time::timeout_at(deadline, socket.recv()).await {
                Ok(r) => r?,
                Err(_) => {
                    // Coalesce window elapsed: flush buffered batch immediately.
                    let batch = std::mem::replace(
                        &mut pending_batch,
                        Vec::with_capacity(RAWTX_RPC_BATCH_MAX),
                    );
                    batch_deadline = None;
                    if !batch.is_empty()
                        && !dispatch_batch(
                            batch,
                            &sem,
                            state,
                            sender,
                            persist_tx,
                            &tx_count,
                            &rpc_fail,
                            &persist_dropped,
                        )
                        .await
                    {
                        break;
                    }
                    continue;
                }
            }
        } else {
            let watchdog_left = Duration::from_secs(RAWTX_RECV_TIMEOUT_SECS)
                .saturating_sub(last_msg_at.elapsed());
            if watchdog_left.is_zero() {
                return Err(format!(
                    "ZMQ rawtx: no message in {RAWTX_RECV_TIMEOUT_SECS}s — connection likely dead"
                )
                .into());
            }
            match tokio::time::timeout(watchdog_left, socket.recv()).await {
                Ok(r) => r?,
                Err(_) => {
                    return Err(format!(
                        "ZMQ rawtx: no message in {RAWTX_RECV_TIMEOUT_SECS}s — connection likely dead"
                    )
                    .into());
                }
            }
        };

        last_msg_at = Instant::now();
        let frames: Vec<_> = msg.into_vec();
        if frames.len() < 2 {
            continue;
        }

        // First frame is the topic. We only subscribe to rawtx, but guard
        // against anything else the socket might surface.
        let topic = std::str::from_utf8(&frames[0]).unwrap_or("");
        if topic != "rawtx" {
            if tx_count.load(Ordering::Relaxed) == 0 {
                tracing::debug!(
                    "ZMQ: unexpected topic '{}' (len={})",
                    topic,
                    frames[0].len()
                );
            }
            continue;
        }

        // Handle rawtx events
        let raw_tx = &frames[1];
        let parsed = match parse_raw_tx(raw_tx) {
            Some(p) => p,
            None => {
                parse_fail += 1;
                if parse_fail <= 5 {
                    tracing::warn!(
                        "ZMQ: failed to parse raw tx ({} bytes)",
                        raw_tx.len()
                    );
                }
                continue;
            }
        };

        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();

        // Skip txids we've already broadcast (block re-broadcasts + duplicate
        // ZMQ delivery). Cheap, inline, so no worker/RPC is spent on repeats.
        if !seen.insert(&parsed.txid) {
            continue;
        }

        if pending_batch.is_empty() {
            batch_deadline = Some(
                tokio::time::Instant::now()
                    + Duration::from_millis(RAWTX_RPC_BATCH_WAIT_MS),
            );
        }
        pending_batch.push((parsed, now));

        if pending_batch.len() >= RAWTX_RPC_BATCH_MAX {
            let batch = std::mem::replace(
                &mut pending_batch,
                Vec::with_capacity(RAWTX_RPC_BATCH_MAX),
            );
            batch_deadline = None;
            if !dispatch_batch(
                batch,
                &sem,
                state,
                sender,
                persist_tx,
                &tx_count,
                &rpc_fail,
                &persist_dropped,
            )
            .await
            {
                break;
            }
        }
    }

    if !pending_batch.is_empty() {
        let _ = dispatch_batch(
            pending_batch,
            &sem,
            state,
            sender,
            persist_tx,
            &tx_count,
            &rpc_fail,
            &persist_dropped,
        )
        .await;
    }

    Ok(())
}

/// Maximum transactions coalesced into one `getmempoolentry` JSON-RPC batch.
const RAWTX_RPC_BATCH_MAX: usize = 32;

/// Maximum coalesce wait before flushing a partial `rawtx` RPC batch. Keeps
/// per-tx enrichment latency well inside the client's 120ms grace window.
const RAWTX_RPC_BATCH_WAIT_MS: u64 = 35;

/// Concurrent in-flight `getmempoolentry` batch workers (4 × 32 = 128 txs in
/// flight max, with ~8x fewer HTTP round-trips than single-tx dispatch).
const RAWTX_BATCH_CONCURRENCY: usize = 4;

/// Dedicated SQLite persistence batch size and flush cadence for live ZMQ txs.
const SQLITE_PERSIST_BATCH_MAX: usize = 64;
const SQLITE_PERSIST_FLUSH_MS: u64 = 100;
const SQLITE_PERSIST_CHANNEL_CAP: usize = 2_048;

/// Inactivity watchdog for the rawtx recv loop. Txs flow constantly even in a
/// quiet mempool, so this much silence means a half-dead TCP connection (the
/// socket stays "connected" but delivers nothing); returning an error triggers
/// the outer reconnect. NOT applied to hashblock: blocks are ~10min apart, so a
/// short timeout there would reconnect constantly; a missed block is instead
/// covered by the 15s poller re-broadcasting it (see ingest::poll_new_blocks).
const RAWTX_RECV_TIMEOUT_SECS: u64 = 90;

/// How many recently-seen txids to remember for de-duplication. A block holds
/// ~3-4k txs, so this covers ~10+ blocks of history, far more than the window
/// in which Core re-broadcasts or ZMQ redelivers a tx. Evicting an older txid
/// only risks a rare duplicate brick, never a correctness problem.
const SEEN_TXID_CAP: usize = 50_000;

/// Bounded FIFO set of recently-broadcast txids. `insert` returns whether the
/// txid is new (should be processed) or a repeat (should be skipped). When over
/// capacity the oldest txid is evicted. Task-local, no locking, because it is
/// only touched by the single-threaded rawtx recv loop.
struct SeenTxids {
    set: HashSet<String>,
    order: VecDeque<String>,
    cap: usize,
}

impl SeenTxids {
    fn new(cap: usize) -> Self {
        Self {
            set: HashSet::with_capacity(cap),
            order: VecDeque::with_capacity(cap),
            cap,
        }
    }

    /// Record a txid. Returns `true` if it was not seen before (caller should
    /// process it), `false` if it is a duplicate (caller should skip).
    fn insert(&mut self, txid: &str) -> bool {
        if self.set.contains(txid) {
            return false;
        }
        self.set.insert(txid.to_string());
        self.order.push_back(txid.to_string());
        if self.order.len() > self.cap {
            if let Some(evicted) = self.order.pop_front() {
                self.set.remove(&evicted);
            }
        }
        true
    }
}

/// Enrich a parsed mempool tx into an SSE event plus the fields the DB
/// persistence path needs. Pure function of its inputs (unit-tested): all
/// notable classification and USD math lives here, so the broadcast and the
/// DB write can never disagree about a tx's flags.
struct EnrichedTx {
    event: HeartbeatEvent,
    /// Compact notable + protocol/X-Ray bitmask for Heartbeat v2 `TxDetails`.
    flags_bits: u32,
    /// Notable-only bitmask (`TxFlags` bits 0..=6) for `notable_txs.flags`.
    notable_flags_bits: u32,
    /// Rarer-first primary notable label, if any.
    notable_type: Option<&'static str>,
    /// Whether any notable flag fired.
    is_notable: bool,
    /// Total output value in USD (0.0 when not notable or price unknown).
    value_usd: f64,
    /// Self-change-adjusted transfer value (sats).
    effective_value: u64,
    /// Self-change-adjusted transfer value (USD).
    effective_value_usd: f64,
    /// Matched round-number output target (sats), or 0.
    matched_output_value: u64,
    /// Oldest qualifying dormant coin age in blocks, or 0.
    coin_age_blocks: u64,
    /// Primary Core IsStandardTx violation code (confirmed only; None in mempool).
    nonstandard_reason: Option<String>,
    /// Compact structured JSON metadata for Lookout v3 badges.
    detail_meta: Option<String>,
}

#[cfg(test)]
fn enrich_tx(
    parsed: &ParsedTx,
    fee: u64,
    vsize: u32,
    price_usd: f64,
    now: u64,
) -> EnrichedTx {
    enrich_tx_with_context(
        parsed,
        Some(fee),
        vsize,
        price_usd,
        5.0,
        TAPROOT_ACTIVATION_HEIGHT + 200_000,
        now,
    )
}

fn enrich_tx_with_context(
    parsed: &ParsedTx,
    fee_opt: Option<u64>,
    vsize: u32,
    price_usd: f64,
    baseline_sat_vb: f64,
    height: u64,
    now: u64,
) -> EnrichedTx {
    let fee = fee_opt.unwrap_or(0);
    let fee_rate = if vsize > 0 && fee_opt.is_some() {
        fee as f64 / vsize as f64
    } else {
        0.0
    };

    let view = parsed.to_tx_view(fee_opt, vsize);
    let ctx = ClassifyContext {
        height,
        price_usd,
        baseline_sat_vb,
    };
    let cls = classify_tx(&view, &ctx, None);
    let flags = cls.flags;
    let flags_bits = parsed.protocol_flags | cls.flags_bits;
    let notable_type = cls.primary_type;
    let is_notable = cls.flags_bits != 0;

    let value_usd = if is_notable { cls.value_usd } else { 0.0 };
    let effective_value_usd = if is_notable {
        cls.effective_value_usd
    } else {
        0.0
    };

    let event = HeartbeatEvent::Tx {
        txid: parsed.txid.clone(),
        fee,
        vsize,
        value: parsed.value,
        fee_rate,
        timestamp: now,
        whale: flags.whale,
        value_usd,
        fee_outlier: flags.fee_outlier,
        consolidation: flags.consolidation,
        fan_out: flags.fan_out,
        large_inscription: flags.large_inscription,
        op_return_msg: flags.op_return_msg,
        op_return_text: parsed.op_return_text.clone().unwrap_or_default(),
        input_count: parsed.input_count,
        output_count: parsed.output_count,
        max_output_value: parsed.max_output_value,
    };

    EnrichedTx {
        event,
        flags_bits,
        notable_flags_bits: cls.flags_bits,
        notable_type,
        is_notable,
        value_usd,
        effective_value: cls.effective_value,
        effective_value_usd,
        matched_output_value: cls.matched_output_value,
        coin_age_blocks: cls.coin_age_blocks,
        nonstandard_reason: cls.nonstandard_reason,
        detail_meta: cls.detail_meta,
    }
}

struct PersistTxJob {
    txid: String,
    mempool_meta: Option<(u64, u32)>,
    fee_opt: Option<u64>,
    vsize: u32,
    value: u64,
    now: u64,
    input_count: u64,
    output_count: u64,
    max_output_value: u64,
    witness_bytes: u64,
    max_inscription_bytes: u64,
    inscription_mime: Option<String>,
    op_return_text: Option<String>,
    notable_type: Option<&'static str>,
    is_notable: bool,
    value_usd: f64,
    effective_value: u64,
    effective_value_usd: f64,
    matched_output_value: u64,
    coin_age_blocks: u64,
    nonstandard_reason: Option<String>,
    detail_meta: Option<String>,
    notable_flags_bits: u32,
    tx_flags: u32,
    detected_rbf_replacements: Vec<super::notable::DetectedRbfReplacement>,
    superseded_fee_txids: Vec<String>,
    script_fingerprints: Vec<script_parse::ScriptFingerprint>,
}

fn spawn_sqlite_persist_worker(
    state: Arc<StatsState>,
) -> mpsc::Sender<PersistTxJob> {
    let (tx, mut rx) =
        mpsc::channel::<PersistTxJob>(SQLITE_PERSIST_CHANNEL_CAP);
    tokio::spawn(async move {
        let mut shutdown_rx = state.shutdown_tx.subscribe();
        let mut batch = Vec::with_capacity(SQLITE_PERSIST_BATCH_MAX);
        loop {
            let mut shutting_down = *shutdown_rx.borrow();
            if !shutting_down {
                tokio::select! {
                    biased;
                    _ = shutdown_rx.changed() => {
                        shutting_down = true;
                    }
                    first = rx.recv() => {
                        let Some(first) = first else {
                            break;
                        };
                        batch.push(first);
                    }
                }
            }
            if shutting_down {
                // Drain any already-queued jobs before exiting so shutdown WAL
                // checkpoint runs with zero lost buffered writes (S9).
                while batch.len() < SQLITE_PERSIST_BATCH_MAX {
                    match rx.try_recv() {
                        Ok(job) => batch.push(job),
                        Err(_) => break,
                    }
                }
            } else {
                let deadline = tokio::time::Instant::now()
                    + Duration::from_millis(SQLITE_PERSIST_FLUSH_MS);
                while batch.len() < SQLITE_PERSIST_BATCH_MAX {
                    tokio::select! {
                        biased;
                        _ = shutdown_rx.changed() => {
                            shutting_down = true;
                            break;
                        }
                        res = tokio::time::timeout_at(deadline, rx.recv()) => {
                            match res {
                                Ok(Some(job)) => batch.push(job),
                                Ok(None) | Err(_) => break,
                            }
                        }
                    }
                }
            }
            if batch.is_empty() {
                if shutting_down {
                    break;
                }
                continue;
            }
            let to_write = std::mem::replace(
                &mut batch,
                Vec::with_capacity(SQLITE_PERSIST_BATCH_MAX),
            );
            let db = state.db.clone();
            let tx_detail_cache = Arc::clone(&state.tx_detail_cache);
            let heartbeat_store = Arc::clone(&state.heartbeat_store);
            let _ = tokio::task::spawn_blocking(move || {
                let Ok(mut conn) = db.get() else {
                    return;
                };
                if let Err(e) = flush_persist_batch(
                    &mut conn,
                    &tx_detail_cache,
                    Some(&heartbeat_store),
                    &to_write,
                ) {
                    tracing::warn!(
                        batch_len = to_write.len(),
                        "ZMQ SQLite batch persist failed: {e}"
                    );
                }
            })
            .await;
            if shutting_down {
                break;
            }
        }
    });
    tx
}

/// Write a batch of live ZMQ transactions inside a single `IMMEDIATE` SQLite
/// transaction and invalidate `tx_detail_cache` for any RBF chains *after*
/// commit so concurrent API lookups never cache a pre-insert or truncated chain.
///
/// When `heartbeat_store` is supplied and initialized, skips unconfirmed
/// `mempool_txs` / `notable_txs` inserts for any txid that already confirmed or
/// departed during the 100ms batch window (preventing ghost unconfirmed rows
/// and post-reorg `awaiting_readmission` resurrection).
fn flush_persist_batch<V: Clone + Send + Sync + 'static>(
    conn: &mut rusqlite::Connection,
    tx_detail_cache: &super::cache::Cache<String, V>,
    heartbeat_store: Option<&super::heartbeat_state::HeartbeatStore>,
    batch: &[PersistTxJob],
) -> rusqlite::Result<usize> {
    if batch.is_empty() {
        return Ok(0);
    }
    let db_tx = conn
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let mut rbf_to_invalidate: Vec<(String, Vec<String>)> = Vec::new();
    let mut written = 0usize;

    for job in batch {
        let still_unconfirmed = heartbeat_store
            .is_none_or(|store| store.should_persist_unconfirmed(&job.txid));
        if let Some((fee, vsize)) = job.mempool_meta {
            if still_unconfirmed {
                let value_usd_opt =
                    if job.is_notable && job.effective_value_usd > 0.0 {
                        Some(job.effective_value_usd)
                    } else {
                        None
                    };
                let hb_op_return = super::notable::truncate_heartbeat_op_return(
                    job.op_return_text.as_deref(),
                );
                let _ = db::insert_mempool_tx(
                    &db_tx,
                    &db::MempoolTxInsert {
                        txid: &job.txid,
                        fee,
                        vsize,
                        value: job.value,
                        first_seen: job.now,
                        notable_type: job.notable_type,
                        value_usd: value_usd_opt,
                        input_count: job.input_count,
                        output_count: job.output_count,
                        op_return_text: hb_op_return.as_deref(),
                        tx_flags: job.tx_flags,
                    },
                );
                written += 1;
            }
            for rep in &job.detected_rbf_replacements {
                let _ = db::insert_rbf_replacement(
                    &db_tx,
                    &db::RbfReplacementInsert {
                        replaced_txid: &rep.replaced_txid,
                        replacing_txid: &job.txid,
                        replaced_fee: Some(rep.replaced_fee),
                        replaced_vsize: Some(rep.replaced_vsize),
                        replacing_fee: Some(fee),
                        replacing_vsize: Some(vsize),
                        replaced_first_seen: rep.replaced_first_seen,
                        replaced_at: job.now,
                    },
                );
            }
            if !job.detected_rbf_replacements.is_empty() {
                rbf_to_invalidate.push((
                    job.txid.clone(),
                    job.detected_rbf_replacements
                        .iter()
                        .map(|r| r.replaced_txid.clone())
                        .collect(),
                ));
            }
        }

        for old_txid in &job.superseded_fee_txids {
            let _ = db::delete_unconfirmed_notable_tx(&db_tx, old_txid);
        }

        if job.is_notable && still_unconfirmed {
            let _ = db::insert_notable_tx(
                &db_tx,
                &db::NotableTxInsert {
                    txid: &job.txid,
                    notable_type: job.notable_type.unwrap_or(""),
                    flags: job.notable_flags_bits,
                    fee: job.fee_opt.unwrap_or(0),
                    vsize: job.vsize,
                    value: job.value,
                    max_output_value: job.max_output_value,
                    value_usd: job.value_usd,
                    effective_value: job.effective_value,
                    effective_value_usd: job.effective_value_usd,
                    matched_output_value: job.matched_output_value,
                    input_count: job.input_count,
                    output_count: job.output_count,
                    witness_bytes: job.witness_bytes,
                    inscription_bytes: job.max_inscription_bytes,
                    inscription_mime: job.inscription_mime.as_deref(),
                    op_return_text: job.op_return_text.as_deref(),
                    first_seen: job.now,
                    confirmed_height: None,
                    confirmed_at: None,
                    confirmed_hash: None,
                    classifier_version: 0,
                    coin_age_blocks: job.coin_age_blocks,
                    nonstandard_reason: job.nonstandard_reason.as_deref(),
                    detail_meta: job.detail_meta.as_deref(),
                },
            );
        }

        if still_unconfirmed && !job.script_fingerprints.is_empty() {
            for fp in &job.script_fingerprints {
                let _ = db::record_script_template_observation(
                    &db_tx, fp, &job.txid, None, job.now,
                );
            }
        }
    }

    db_tx.commit()?;

    // Invalidate cached `/api/stats/tx/{txid}` payloads *after* commit so no
    // concurrent lookup caches a pre-insert or truncated RBF timeline.
    for (replacing_txid, replaced_txids) in rbf_to_invalidate {
        let mut keys: Vec<String> =
            Vec::with_capacity(1 + replaced_txids.len());
        keys.push(replacing_txid.clone());
        keys.extend(replaced_txids);
        if let Ok(Some(chain)) = db::query_rbf_chain(conn, &replacing_txid) {
            for hop in chain.timeline {
                keys.push(hop.txid);
            }
        }
        tx_detail_cache.invalidate_keys(keys.iter().map(String::as_str));
    }

    Ok(written)
}

/// Process a micro-batch of rawtx messages with a single `getmempoolentry`
/// JSON-RPC batch round-trip, then finalize each tx into HeartbeatStore and
/// enqueue it for batched SQLite persistence.
async fn process_rawtx_batch(
    state: &Arc<StatsState>,
    sender: &broadcast::Sender<HeartbeatEvent>,
    persist_tx: &mpsc::Sender<PersistTxJob>,
    batch: Vec<(ParsedTx, u64)>,
    tx_count: &AtomicU64,
    rpc_fail: &AtomicU64,
    persist_dropped: &AtomicU64,
) {
    if batch.is_empty() {
        return;
    }
    let txids: Vec<String> =
        batch.iter().map(|(p, _)| p.txid.clone()).collect();
    let rpc_results: Vec<Option<super::rpc::MempoolEntryInfo>> =
        match state.rpc.get_mempool_entries_batch(&txids).await {
            Ok(entries) if entries.len() == batch.len() => entries
                .into_iter()
                .map(|(txid, opt)| match opt {
                    Some(entry) => Some(entry),
                    None => {
                        let n = rpc_fail.fetch_add(1, Ordering::Relaxed) + 1;
                        if n <= 5 {
                            tracing::debug!(
                                "ZMQ: getmempoolentry failed for {txid} (evaluating non-fee categories)"
                            );
                        }
                        None
                    }
                })
                .collect(),
            Err(e) => {
                let prev = rpc_fail
                    .fetch_add(batch.len() as u64, Ordering::Relaxed);
                if prev < 5 {
                    tracing::debug!(
                        batch_len = batch.len(),
                        error = %e,
                        "ZMQ: getmempoolentry batch failed (evaluating non-fee categories)"
                    );
                }
                vec![None; batch.len()]
            }
            Ok(entries) => {
                let prev = rpc_fail
                    .fetch_add(batch.len() as u64, Ordering::Relaxed);
                if prev < 5 {
                    tracing::debug!(
                        batch_len = batch.len(),
                        got_len = entries.len(),
                        "ZMQ: getmempoolentry batch length mismatch (evaluating non-fee categories)"
                    );
                }
                vec![None; batch.len()]
            }
        };

    // Finalize fast normal txs first so a rare candidate whale (requiring
    // `gettxout` RPCs) or fee-outlier baseline query never head-of-line blocks
    // the rest of the 32-tx batch.
    let price_usd = state.price_cache.get(&()).map(|p| p.usd).unwrap_or(0.0);
    let mut slow_items = Vec::new();
    for ((parsed, now), mempool_meta) in batch.into_iter().zip(rpc_results) {
        let raw_usd = if price_usd > 0.0 {
            parsed.value as f64 * price_usd / 100_000_000.0
        } else {
            0.0
        };
        let is_whale_candidate = (raw_usd >= WHALE_THRESHOLD_USD
            || parsed.value >= WHALE_THRESHOLD_BTC_SATS)
            && !parsed.inputs.is_empty()
            && parsed.inputs.len() <= 20;
        let is_p2pk_candidate =
            parsed.inputs.iter().any(|inp| inp.is_p2pk_scriptsig);
        let is_fee_candidate = mempool_meta.as_ref().is_some_and(|e| {
            e.vsize > 0
                && (e.fee as f64 / e.vsize as f64 >= 50.0 || e.fee >= 500_000)
        });
        if is_whale_candidate || is_p2pk_candidate || is_fee_candidate {
            slow_items.push((parsed, now, mempool_meta));
        } else {
            finalize_rawtx(
                state,
                sender,
                persist_tx,
                parsed,
                now,
                mempool_meta,
                tx_count,
                rpc_fail,
                persist_dropped,
            )
            .await;
        }
    }
    for (parsed, now, mempool_meta) in slow_items {
        finalize_rawtx(
            state,
            sender,
            persist_tx,
            parsed,
            now,
            mempool_meta,
            tx_count,
            rpc_fail,
            persist_dropped,
        )
        .await;
    }
}

/// Finalize one rawtx after its batched `getmempoolentry` metadata has arrived:
/// enrich rare whale/fee-outlier candidates, update HeartbeatStore & SSE, track
/// RBF replacements, and enqueue onto the batched SQLite writer.
#[allow(clippy::too_many_arguments)]
async fn finalize_rawtx(
    state: &Arc<StatsState>,
    sender: &broadcast::Sender<HeartbeatEvent>,
    persist_tx: &mpsc::Sender<PersistTxJob>,
    mut parsed: ParsedTx,
    now: u64,
    mempool_meta: Option<super::rpc::MempoolEntryInfo>,
    tx_count: &AtomicU64,
    rpc_fail: &AtomicU64,
    persist_dropped: &AtomicU64,
) {
    let (fee_opt, vsize) = match &mempool_meta {
        Some(e) => (Some(e.fee), e.vsize),
        None => (None, parsed.computed_vsize),
    };
    if let Some(e) = &mempool_meta {
        if e.is_package || e.is_1p1c || e.is_cpfp || e.is_chain {
            parsed.protocol_flags |= TxFlags::PACKAGE;
        }
        if e.is_1p1c {
            parsed.protocol_flags |= TxFlags::PACKAGE_1P1C;
        }
        if e.is_cpfp {
            parsed.protocol_flags |= TxFlags::PACKAGE_CPFP;
        }
        if e.is_chain {
            parsed.protocol_flags |= TxFlags::PACKAGE_CHAIN;
        }
    }

    let price_usd = state.price_cache.get(&()).map(|p| p.usd).unwrap_or(0.0);

    // Determine which inputs (if any) need live `gettxout(..., false)` metadata:
    // - Whale candidates (<= 20 inputs): all inputs (self-change + dormancy).
    // - Rare P2PK scriptSig spends (e.g. Satoshi-era coinbase wakes): matching
    //   inputs only, capped at 5 per tx.
    let raw_usd = if price_usd > 0.0 {
        parsed.value as f64 * price_usd / 100_000_000.0
    } else {
        0.0
    };
    let is_whale_candidate = (raw_usd >= WHALE_THRESHOLD_USD
        || parsed.value >= WHALE_THRESHOLD_BTC_SATS)
        && !parsed.inputs.is_empty()
        && parsed.inputs.len() <= 20;
    let p2pk_indices: Vec<usize> = if !is_whale_candidate {
        parsed
            .inputs
            .iter()
            .enumerate()
            .filter_map(|(i, inp)| inp.is_p2pk_scriptsig.then_some(i))
            .take(5)
            .collect()
    } else {
        Vec::new()
    };
    let needs_prevout_lookup = is_whale_candidate || !p2pk_indices.is_empty();
    let is_fee_candidate = fee_opt.is_some_and(|fee| {
        vsize > 0 && (fee as f64 / vsize as f64 >= 50.0 || fee >= 500_000)
    });

    // Only touch SQLite for tip height / rolling 144-block fee baseline when
    // the tx actually needs it, and reuse the per-tip `fee_baseline_cache`
    // (`OnNewBlock` invalidated) so `>= 50 sat/vB` fee spikes never run a
    // SQLite rolling-median query on every arriving transaction.
    let (baseline_sat_vb, known_tip) =
        if is_fee_candidate || needs_prevout_lookup {
            if let Some(cached) = state.fee_baseline_cache.get(&()) {
                cached
            } else {
                let db = state.db.clone();
                let computed = tokio::task::spawn_blocking(move || {
                    let Ok(conn) = db.get() else {
                        return None;
                    };
                    let tip = db::max_height(&conn).ok().flatten();
                    let h = tip
                        .unwrap_or(TAPROOT_ACTIVATION_HEIGHT + 200_000)
                        .saturating_add(1);
                    let med = db::query_rolling_median_fee_rate(
                        &conn,
                        h,
                        super::notable_ingest::FEE_BASELINE_WINDOW_BLOCKS,
                    )
                    .unwrap_or(5.0);
                    Some((med, tip))
                })
                .await
                .ok()
                .flatten();
                if let Some(pair) = computed {
                    state.fee_baseline_cache.insert((), pair);
                    pair
                } else {
                    (5.0, None)
                }
            }
        } else {
            (5.0, None)
        };
    let approx_height = known_tip
        .map(|t| t.saturating_add(1))
        .unwrap_or(TAPROOT_ACTIVATION_HEIGHT + 200_000);

    if needs_prevout_lookup {
        let target_indices: Vec<usize> = if is_whale_candidate {
            (0..parsed.inputs.len()).collect()
        } else {
            p2pk_indices
        };
        let mut lookups = tokio::task::JoinSet::new();
        for idx in target_indices {
            if let Some(op) = parsed.inputs[idx].prev_outpoint {
                let st = Arc::clone(state);
                let prev_hex: String =
                    op.txid.iter().map(|b| format!("{b:02x}")).collect();
                let vout = op.vout;
                lookups.spawn(async move {
                    let meta = st
                        .rpc
                        .get_txout_prevout_meta(&prev_hex, vout)
                        .await
                        .ok()
                        .flatten();
                    (idx, meta)
                });
            }
        }
        while let Some(res) = lookups.join_next().await {
            if let Ok((idx, Some(meta))) = res {
                if let Some(spk_bytes) = script_parse::decode_hex(&meta.spk_hex)
                {
                    parsed.inputs[idx].prevout_spk_hash =
                        Some(hash_script_pubkey(&spk_bytes));
                }
                parsed.inputs[idx].prevout_value = Some(meta.value_sats);
                if let Some(tip) = known_tip {
                    let next_h = tip.saturating_add(1);
                    if meta.confirmations > 0 && next_h > meta.confirmations {
                        parsed.inputs[idx].prevout_height =
                            Some(next_h - meta.confirmations);
                    }
                }
                parsed.inputs[idx].prevout_coinbase = meta.coinbase;
                parsed.inputs[idx].prevout_script_type =
                    Some(super::notable::PrevoutScriptType::from_core_type(
                        &meta.spk_type,
                    ));
            }
        }
    }

    let mut enriched = enrich_tx_with_context(
        &parsed,
        fee_opt,
        vsize,
        price_usd,
        baseline_sat_vb,
        approx_height,
        now,
    );

    // Live Structural Script Fingerprinting ("Mempool Goggles"):
    // O(1) RAM lookup against `TemplateRegistry`. Sets `TxFlags::NOVEL_SCRIPT`
    // on sightings #1..=#5 (only after historical backfill readiness) and fires
    // an optional rate-limited webhook on strictly first-ever sightings (`0 -> 1`).
    if !parsed.script_fingerprints.is_empty() {
        let novelty = state
            .template_registry
            .write()
            .map(|mut reg| {
                reg.evaluate_and_track_live(
                    &parsed.txid,
                    &parsed.script_fingerprints,
                    now,
                )
            })
            .unwrap_or_default();
        if novelty.is_novel {
            enriched.flags_bits |= TxFlags::NOVEL_SCRIPT;
            tracing::info!(
                txid = %parsed.txid,
                template_hash = ?novelty.headline_hash,
                seen_count = novelty.seen_count_after,
                first_ever = novelty.is_first_ever,
                "ZMQ: novel structural script template detected in live mempool"
            );
        }
        if novelty.is_first_ever {
            if let Some(fp) = novelty.headline_fp {
                state
                    .novel_script_notifier
                    .notify_novel_first_sighting(parsed.txid.clone(), fp);
            }
        }
        if let Some(headline_hash) = novelty.headline_hash {
            if let Some(ref existing_meta) = enriched.detail_meta {
                if let Ok(mut v) =
                    serde_json::from_str::<serde_json::Value>(existing_meta)
                {
                    if let Some(obj) = v.as_object_mut() {
                        obj.insert(
                            "template_hash".into(),
                            serde_json::json!(headline_hash),
                        );
                        enriched.detail_meta = Some(v.to_string());
                    }
                }
            }
        }
    }

    if let Some(nt) = enriched.notable_type {
        tracing::info!(
            "ZMQ: notable tx [{}] {} — {:.4} BTC (eff {:.4} BTC), {:?} sat fee, {}in/{}out, {}B witness",
            nt,
            parsed.txid,
            parsed.value as f64 / 100_000_000.0,
            enriched.effective_value as f64 / 100_000_000.0,
            fee_opt,
            parsed.input_count,
            parsed.output_count,
            parsed.witness_bytes,
        );
    }

    // Only publish to Heartbeat v2 store & SSE when `getmempoolentry` succeeded
    // (preserving Heartbeat membership/fee invariants).
    if let Some(entry) = &mempool_meta {
        let (fee, vsize) = (entry.fee, entry.vsize);
        let hb_op_return = super::notable::truncate_heartbeat_op_return(
            parsed.op_return_text.as_deref(),
        );
        state.heartbeat_store.enrich_tx_with_dag(
            parsed.txid.clone(),
            fee,
            vsize,
            parsed.value,
            enriched.flags_bits,
            hb_op_return,
            entry.weight,
            Some(entry.depends.clone()),
        );

        // Live parent package propagation: when a child arrives spending an
        // unconfirmed parent already sitting in HeartbeatStore, immediately
        // tag those direct parents with `TxFlags::PACKAGE` (plus `PACKAGE_1P1C`,
        // `PACKAGE_CPFP`, or `PACKAGE_CHAIN` when applicable) so both parent
        // and child light up together in the Packages X-Ray spotlight with
        // zero extra RPCs.
        if !entry.depends.is_empty() {
            let mut parent_flags = TxFlags::PACKAGE;
            if entry.is_1p1c {
                parent_flags |= TxFlags::PACKAGE_1P1C;
            }
            if entry.is_cpfp {
                parent_flags |= TxFlags::PACKAGE_CPFP;
            }
            if entry.is_chain {
                parent_flags |= TxFlags::PACKAGE_CHAIN;
            }
            let parent_updates: Vec<(String, u32)> = entry
                .depends
                .iter()
                .map(|parent_txid| (parent_txid.clone(), parent_flags))
                .collect();
            state.heartbeat_store.propagate_tx_flags(&parent_updates);
        }

        if sender.receiver_count() > 0 {
            let _ = sender.send(enriched.event);
        }

        let n = tx_count.fetch_add(1, Ordering::Relaxed) + 1;
        if n == 1 {
            tracing::info!(
                "ZMQ: first tx processed — {fee} sats fee, {vsize} vB"
            );
        } else if n.is_multiple_of(100) {
            tracing::info!(
                "ZMQ: processed {n} transactions (rpc_fail={})",
                rpc_fail.load(Ordering::Relaxed)
            );
        }
    }

    // Track general mempool RBF replacements whenever Core admitted the tx
    // (`mempool_meta.is_some()` proves it passed mempool acceptance and evicted
    // any conflicting earlier mempool transaction spending the same outpoint).
    let detected_rbf_replacements: Vec<super::notable::DetectedRbfReplacement> =
        if let Some(entry) = &mempool_meta {
            let (fee, vsize) = (entry.fee, entry.vsize);
            let input_ops: Vec<super::notable::Outpoint> = parsed
                .inputs
                .iter()
                .filter_map(|inp| inp.prev_outpoint)
                .collect();
            let reps = if !input_ops.is_empty() {
                state
                    .rbf_tracker
                    .lock()
                    .map(|mut tracker| {
                        tracker.record_mempool_tx(
                            &parsed.txid,
                            &input_ops,
                            fee,
                            vsize,
                            now,
                        )
                    })
                    .unwrap_or_default()
            } else {
                Vec::new()
            };
            for rep in &reps {
                tracing::debug!(
                    "ZMQ: RBF replacement {} -> {} ({} -> {} sats)",
                    rep.replaced_txid,
                    parsed.txid,
                    rep.replaced_fee,
                    fee,
                );
            }
            reps
        } else {
            Vec::new()
        };

    // Track RBF replacement for unconfirmed fee_outliers so bidding wars
    // supersede the prior unconfirmed row instead of stacking dead ghosts.
    let mut superseded_fee_txids: Vec<String> = Vec::new();
    if (enriched.notable_flags_bits
        & super::heartbeat_sync::TxFlags::FEE_OUTLIER)
        != 0
    {
        if let Ok(mut guard) = state.fee_outlier_rbf_guard.lock() {
            if guard.len() > 10_000 {
                guard.clear();
            }
            for inp in &parsed.inputs {
                if let Some(op) = inp.prev_outpoint {
                    if let Some(prev_txid) =
                        guard.insert(op, parsed.txid.clone())
                    {
                        if prev_txid != parsed.txid
                            && !superseded_fee_txids.contains(&prev_txid)
                        {
                            superseded_fee_txids.push(prev_txid);
                        }
                    }
                }
            }
        }
    }

    // Skip enqueueing when nothing would be written to SQLite (e.g. failed RPC
    // for a non-notable tx with no superseded fee-outlier rows).
    if mempool_meta.is_none()
        && !enriched.is_notable
        && superseded_fee_txids.is_empty()
    {
        return;
    }

    // Enqueue onto the dedicated batched SQLite writer without blocking live
    // ZMQ/SSE fan-out during a SQLite WAL checkpoint.
    let job = PersistTxJob {
        txid: parsed.txid,
        mempool_meta: mempool_meta.map(|e| (e.fee, e.vsize)),
        fee_opt,
        vsize,
        value: parsed.value,
        now,
        input_count: parsed.input_count,
        output_count: parsed.output_count,
        max_output_value: parsed.max_output_value,
        witness_bytes: parsed.witness_bytes,
        max_inscription_bytes: parsed.max_inscription_bytes,
        inscription_mime: parsed.inscription_mime,
        op_return_text: parsed.op_return_text,
        notable_type: enriched.notable_type,
        is_notable: enriched.is_notable,
        value_usd: enriched.value_usd,
        effective_value: enriched.effective_value,
        effective_value_usd: enriched.effective_value_usd,
        matched_output_value: enriched.matched_output_value,
        coin_age_blocks: enriched.coin_age_blocks,
        nonstandard_reason: enriched.nonstandard_reason,
        detail_meta: enriched.detail_meta,
        notable_flags_bits: enriched.notable_flags_bits,
        tx_flags: enriched.flags_bits,
        detected_rbf_replacements,
        superseded_fee_txids,
        script_fingerprints: parsed.script_fingerprints,
    };
    if let Err(err) = persist_tx.try_send(job) {
        let dropped_job = err.into_inner();
        if !dropped_job.detected_rbf_replacements.is_empty() {
            let mut keys = Vec::with_capacity(
                1 + dropped_job.detected_rbf_replacements.len(),
            );
            keys.push(dropped_job.txid);
            keys.extend(
                dropped_job
                    .detected_rbf_replacements
                    .into_iter()
                    .map(|r| r.replaced_txid),
            );
            state.tx_detail_cache.invalidate_keys(&keys);
        }
        let dropped = persist_dropped.fetch_add(1, Ordering::Relaxed) + 1;
        if dropped == 1 || dropped.is_multiple_of(100) {
            tracing::warn!(
                dropped,
                "ZMQ SQLite persist queue full; skipping disk persistence to keep live stream responsive"
            );
        }
    }
}

/// Forward hash observations without parking the receive loop on a block RPC.
async fn subscribe_blocks(
    state: &Arc<StatsState>,
    url: &str,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let mut socket = SubSocket::new();
    socket.connect(url).await?;
    socket.subscribe("hashblock").await?;
    tracing::info!("ZMQ: subscribed to hashblock");

    loop {
        let msg = socket.recv().await?;
        let frames: Vec<_> = msg.into_vec();
        if frames.len() < 2 {
            continue;
        }

        let hash_bytes = &frames[1];
        if hash_bytes.len() != 32 {
            tracing::warn!(
                "ZMQ: unexpected hashblock size: {}",
                hash_bytes.len()
            );
            continue;
        }
        let hash = bytes_to_hex(hash_bytes);
        tracing::info!(source = "hashblock", stage = "receipt", %hash, "heartbeat_block");
        observe_block(state, &hash, "hashblock");
    }
}

/// Time the individual future inside `join!`; timing the join reports the slower
/// request's duration for both and hides which one held up the spike.
async fn timed_block_rpc<T>(
    hash: &str,
    method: &'static str,
    attempt: u32,
    call: impl std::future::Future<Output = Result<T, StatsError>>,
) -> Result<T, StatsError> {
    let start = Instant::now();
    let result = call.await;
    let outcome = match &result {
        Ok(_) => "ok",
        Err(StatsError::Http(e)) if e.is_timeout() => "timeout",
        Err(StatsError::Http(e)) if e.is_connect() => "connect_error",
        Err(StatsError::Http(_)) => "http_error",
        Err(StatsError::Rpc(reason)) => reason.as_str(),
        Err(_) => "error",
    };
    tracing::info!(
        source = "shared_block_job",
        stage = "rpc",
        hash,
        method,
        attempt,
        elapsed_ms = start.elapsed().as_millis(),
        outcome,
        "heartbeat_block"
    );
    result
}

// === Raw transaction parsing ===
//
// Classification logic, threshold constants, and the `ParsedTx` type now
// live in `super::notable`. This section owns only byte-level parsing:
// reading varints, SHA-256d for txids, and walking the segwit serialization
// to populate a `notable::ParsedTx`.

/// Parse a raw Bitcoin transaction to extract txid and total output value.
/// Handles both legacy and segwit (BIP 141) formats.
pub(crate) fn parse_raw_tx(data: &[u8]) -> Option<ParsedTx> {
    use super::heartbeat_sync::TxFlags;

    let mut cursor = 0;

    if data.len() < 10 {
        return None;
    }

    // Version: 4 bytes LE
    let version = read_u32_le(data, &mut cursor)?;

    // Check for segwit marker (0x00) + flag (0x01)
    let is_segwit =
        data.get(cursor) == Some(&0x00) && data.get(cursor + 1) == Some(&0x01);
    if is_segwit {
        cursor += 2;
    }

    let mut protocol_flags = TxFlags::META_KNOWN | TxFlags::SCRIPT_PARSED;
    if is_segwit {
        protocol_flags |= TxFlags::SEGWIT;
    }
    if version == 3 {
        protocol_flags |= TxFlags::V3_TRUC;
    }

    // Input count
    let input_count = read_varint(data, &mut cursor)?;

    // Walk inputs: capture outpoints, inspect sequence for BIP-125 RBF, and
    // scriptSig for revealed P2SH multisig or PQ redeemScripts.
    let mut is_rbf = false;
    let mut has_multisig = false;
    let mut pq_match: Option<script_parse::PqScriptMatch> = None;
    let mut script_fingerprints: Vec<script_parse::ScriptFingerprint> =
        Vec::new();
    let mut p2sh_pq_candidates: Vec<(usize, &[u8])> = Vec::new();
    let mut inputs = Vec::with_capacity((input_count as usize).min(4096));
    for in_idx in 0..(input_count as usize) {
        if cursor + 36 > data.len() {
            return None;
        }
        let mut prev_txid = [0u8; 32];
        prev_txid.copy_from_slice(&data[cursor..cursor + 32]);
        prev_txid.reverse();
        let prev_vout = u32::from_le_bytes([
            data[cursor + 32],
            data[cursor + 33],
            data[cursor + 34],
            data[cursor + 35],
        ]);
        cursor += 36;
        let script_len = read_varint(data, &mut cursor)? as usize;
        let script_end = cursor.checked_add(script_len)?;
        if script_end > data.len() {
            return None;
        }
        let scriptsig = &data[cursor..script_end];
        let is_p2pk_scriptsig = script_parse::is_p2pk_scriptsig(scriptsig);
        inputs.push(TxInputView {
            prev_outpoint: Some(Outpoint {
                txid: prev_txid,
                vout: prev_vout,
            }),
            prevout_spk_hash: None,
            prevout_value: None,
            prevout_height: None,
            prevout_coinbase: false,
            prevout_script_type: None,
            is_p2pk_scriptsig,
        });
        if script_len >= 37 {
            if let Some(redeem) = last_push_slice(scriptsig) {
                if !has_multisig
                    && redeem.len() >= 37
                    && script_has_opcode(redeem, &[0xae, 0xaf])
                {
                    has_multisig = true;
                }
                if redeem.len() >= 300 {
                    if is_segwit {
                        // Defer until witness loop confirms wit_count == 0 for this input.
                        p2sh_pq_candidates.push((in_idx, redeem));
                    } else if let Some(fp) =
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
        cursor = script_end;
        let sequence = read_u32_le(data, &mut cursor)?;
        if sequence < 0xffff_fffe {
            is_rbf = true;
        }
    }
    if is_rbf {
        protocol_flags |= TxFlags::RBF;
    }

    // Output count
    let output_count = read_varint(data, &mut cursor)?;

    // Parse outputs for value, track max output, and classify objective output scripts.
    let mut total_value = 0u64;
    let mut max_output_value = 0u64;
    let mut value_output_count = 0u64;
    let mut non_dust_output_count = 0u64;
    let mut op_return_text: Option<String> = None;
    let mut outputs = Vec::with_capacity((output_count as usize).min(4096));
    for vout_idx in 0..output_count {
        let value = read_u64_le(data, &mut cursor)?;
        total_value = total_value.saturating_add(value);
        if value > max_output_value {
            max_output_value = value;
        }
        if value > 0 {
            value_output_count += 1;
        }
        let script_len = read_varint(data, &mut cursor)? as usize;
        let script_end = cursor.checked_add(script_len)?;
        if script_end > data.len() {
            return None;
        }
        let spk = &data[cursor..script_end];
        let is_op_return = spk.first() == Some(&0x6a);
        if !is_op_return && value >= FAN_OUT_MIN_AVG_SATS {
            non_dust_output_count += 1;
        }
        if spk.len() == 34 && spk[0] == 0x51 && spk[1] == 0x20 {
            protocol_flags |= TxFlags::TAPROOT;
        } else if spk == [0x51, 0x02, 0x4e, 0x73] {
            protocol_flags |= TxFlags::P2A;
        } else if is_op_return {
            protocol_flags |= TxFlags::OP_RETURN;
            if spk.get(1) == Some(&0x5d) {
                protocol_flags |= TxFlags::RUNES;
            }
            // Detect readable human message via Lookout v2 pushdata parser.
            if op_return_text.is_none() && spk.len() >= 4 {
                op_return_text = extract_readable_op_return(
                    spk,
                    TAPROOT_ACTIVATION_HEIGHT + 200_000,
                );
            }
        } else {
            if !has_multisig && is_bare_multisig_bytes(spk) {
                has_multisig = true;
            }
            if spk.len() >= 300 {
                if let Some(fp) =
                    script_parse::classify_and_fingerprint_pq_script(
                        spk,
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
        }
        outputs.push(TxOutputView {
            vout: vout_idx as u32,
            value,
            spk_hash: hash_script_pubkey(spk),
            is_op_return,
        });
        cursor = script_end;
    }

    // Sanity check: Bitcoin supply is capped at 21M BTC = 2.1 * 10^15 sats.
    // Any higher value indicates parse corruption.
    const MAX_SUPPLY_SATS: u64 = 21_000_000 * 100_000_000;
    if total_value > MAX_SUPPLY_SATS {
        return None;
    }

    // For txid: use the non-witness serialization (version + inputs + outputs + locktime).
    // Build it by stripping segwit marker/flag and witness data.
    let mut total_witness_bytes = 0u64;
    let mut has_inscription = false;
    let mut max_inscription_bytes = 0u64;
    let mut inscription_mime: Option<String> = None;
    let (txid, computed_vsize) = if is_segwit {
        // Non-witness serialization: version(4) + vin + vout + locktime(4).
        let mut stripped = Vec::with_capacity(data.len());
        stripped.extend_from_slice(&data[0..4]); // version
        stripped.extend_from_slice(&data[6..cursor]); // skip marker + flag

        // Walk witness data to find locktime, tracking total witness bytes,
        // BIP-341 Ordinals inscription envelopes, PQ scripts, and revealed multisig spends.
        let mut wit_cursor = cursor;
        for in_idx in 0..(input_count as usize) {
            let wit_count = read_varint(data, &mut wit_cursor)?;
            if wit_count > 0 {
                if let Some(inp) = inputs.get_mut(in_idx) {
                    inp.is_p2pk_scriptsig = false;
                }
            } else if !p2sh_pq_candidates.is_empty() {
                for &(_, redeem) in
                    p2sh_pq_candidates.iter().filter(|(idx, _)| *idx == in_idx)
                {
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
            let mut wit_items: Vec<&[u8]> =
                Vec::with_capacity((wit_count as usize).min(64));
            for _ in 0..wit_count {
                let item_len = read_varint(data, &mut wit_cursor)? as usize;
                let item_end = wit_cursor.checked_add(item_len)?;
                if item_end > data.len() {
                    return None;
                }
                let item = &data[wit_cursor..item_end];
                total_witness_bytes += item_len as u64;
                wit_items.push(item);
                wit_cursor = item_end;
            }
            if wit_items.len() == 1 && wit_items[0].len() >= 300 {
                if let Some(fp) =
                    script_parse::classify_and_fingerprint_pq_script(
                        wit_items[0],
                        script_parse::ScriptContext::P2wsh,
                    )
                {
                    script_parse::update_pq_match(&mut pq_match, fp.pq_match);
                    script_parse::push_unique_fingerprint(
                        &mut script_fingerprints,
                        fp,
                    );
                }
            } else if wit_items.len() >= 2 {
                for env in
                    script_parse::parse_inscriptions_from_witness(&wit_items)
                {
                    has_inscription = true;
                    let pb = env.payload_bytes as u64;
                    if pb > max_inscription_bytes {
                        max_inscription_bytes = pb;
                        inscription_mime = env.content_type;
                    }
                }
                if let Some(leaf) = script_parse::extract_tapscript(&wit_items)
                {
                    if !has_multisig && script_has_opcode(leaf, &[0xba]) {
                        has_multisig = true;
                    }
                    if leaf.len() >= 300 {
                        if let Some(fp) =
                            script_parse::classify_and_fingerprint_pq_script(
                                leaf,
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
                } else {
                    let last = wit_items[wit_items.len() - 1];
                    if !has_multisig
                        && wit_items.len() >= 3
                        && last.len() >= 37
                        && script_has_opcode(last, &[0xae, 0xaf])
                    {
                        has_multisig = true;
                    }
                    if last.len() >= 300 {
                        if let Some(fp) =
                            script_parse::classify_and_fingerprint_pq_script(
                                last,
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
        }

        // Locktime: last 4 bytes after witness
        if wit_cursor + 4 > data.len() {
            return None;
        }
        stripped.extend_from_slice(&data[wit_cursor..wit_cursor + 4]);

        let base_size = stripped.len();
        let weight = base_size * 3 + data.len();
        let vsize = weight.div_ceil(4) as u32;
        (sha256d_hex(&stripped), vsize)
    } else {
        // Legacy tx: entire data is the serialization; vsize == byte length.
        (sha256d_hex(data), data.len() as u32)
    };

    if has_inscription {
        protocol_flags |= TxFlags::INSCRIPTION;
    }
    if has_multisig {
        protocol_flags |= TxFlags::MULTISIG;
    }
    let in_n = input_count as usize;
    let out_n = output_count as usize;
    let token_related = has_inscription
        || TxFlags::contains(protocol_flags, TxFlags::OP_RETURN);
    if !token_related
        && in_n >= 5
        && out_n >= 5
        && non_dust_output_count >= 5
        && in_n < out_n.saturating_mul(5)
        && out_n < in_n.saturating_mul(5)
    {
        let spendable_outputs: Vec<(u64, [u8; 32])> = outputs
            .iter()
            .filter(|o| !o.is_op_return)
            .map(|o| (o.value, o.spk_hash))
            .collect();
        if super::rpc::detect_coinjoin(
            in_n,
            out_n,
            &spendable_outputs,
            false,
            false,
        )
        .is_some()
        {
            protocol_flags |= TxFlags::COINJOIN;
        }
    }

    Some(ParsedTx {
        txid,
        value: total_value,
        input_count,
        output_count,
        value_output_count,
        non_dust_output_count,
        witness_bytes: total_witness_bytes,
        has_inscription,
        max_inscription_bytes,
        inscription_mime,
        max_output_value,
        op_return_text,
        protocol_flags,
        computed_vsize,
        inputs,
        outputs,
        pq_match,
        script_fingerprints,
    })
}

/// Walk a push-only script (such as a P2SH `scriptSig`) and return the final
/// pushed byte slice (the `redeemScript`), or `None` if malformed/non-push.
fn last_push_slice(script: &[u8]) -> Option<&[u8]> {
    let mut i = 0;
    let mut last: Option<&[u8]> = None;
    while i < script.len() {
        let op = script[i];
        i += 1;
        let len = match op {
            0x00 => {
                last = Some(&[]);
                continue;
            }
            0x01..=0x4b => op as usize,
            0x4c => {
                let n = *script.get(i)? as usize;
                i += 1;
                n
            }
            0x4d => {
                let b = script.get(i..i + 2)?;
                i += 2;
                u16::from_le_bytes([b[0], b[1]]) as usize
            }
            0x4e => {
                let b = script.get(i..i + 4)?;
                i += 4;
                u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as usize
            }
            0x4f..=0x60 => {
                last = None;
                continue;
            }
            _ => return None,
        };
        let end = i.checked_add(len)?;
        if end > script.len() {
            return None;
        }
        last = Some(&script[i..end]);
        i = end;
    }
    last
}

/// Walk Bitcoin script opcodes while skipping all pushdata payloads, returning
/// `true` iff any unpushed opcode in `targets` appears in a structurally valid script.
fn script_has_opcode(script: &[u8], targets: &[u8]) -> bool {
    let mut i = 0;
    let mut found = false;
    while i < script.len() {
        let op = script[i];
        i += 1;
        let skip = match op {
            0x01..=0x4b => op as usize,
            0x4c => {
                let Some(&n) = script.get(i) else {
                    return false;
                };
                i += 1;
                n as usize
            }
            0x4d => {
                let Some(b) = script.get(i..i + 2) else {
                    return false;
                };
                i += 2;
                u16::from_le_bytes([b[0], b[1]]) as usize
            }
            0x4e => {
                let Some(b) = script.get(i..i + 4) else {
                    return false;
                };
                i += 4;
                u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as usize
            }
            _ => {
                if targets.contains(&op) {
                    found = true;
                }
                continue;
            }
        };
        let Some(end) = i.checked_add(skip) else {
            return false;
        };
        if end > script.len() {
            return false;
        }
        i = end;
    }
    found
}

/// Exact bare multisig `scriptPubKey` check matching Bitcoin Core's `MatchMultisig`:
/// `OP_m <33/65-byte pubkey>... OP_n OP_CHECKMULTISIG` with `1 <= m <= n <= 20`.
fn is_bare_multisig_bytes(script: &[u8]) -> bool {
    if script.len() < 37 || *script.last().unwrap_or(&0) != 0xae {
        return false;
    }
    let Some(&first) = script.first() else {
        return false;
    };
    if !(0x51..=0x60).contains(&first) {
        return false;
    }
    let m = (first - 0x50) as usize;
    let mut i = 1;
    let mut keys = 0usize;
    let body_end = script.len() - 1;
    while i < body_end {
        let op = script[i];
        if op == 33 || op == 65 {
            let Some(end) = i.checked_add(1 + op as usize) else {
                return false;
            };
            if end >= body_end {
                return false;
            }
            keys += 1;
            if keys > 20 {
                return false;
            }
            i = end;
        } else {
            break;
        }
    }
    if keys == 0 || m > keys {
        return false;
    }
    // Remaining byte(s) before OP_CHECKMULTISIG must encode `n == keys`.
    let n = match &script[i..body_end] {
        [op] if (0x51..=0x60).contains(op) => (*op - 0x50) as usize,
        [0x01, v] if (17..=20).contains(v) => *v as usize,
        _ => return false,
    };
    n == keys
}

/// Double SHA256, return as reversed hex (Bitcoin txid convention).
fn sha256d_hex(data: &[u8]) -> String {
    let first = Sha256::digest(data);
    let second = Sha256::digest(first);
    bytes_to_hex_reversed(&second)
}

/// Convert bytes to hex string in reversed byte order (Bitcoin txid convention).
fn bytes_to_hex_reversed(bytes: &[u8]) -> String {
    bytes.iter().rev().map(|b| format!("{b:02x}")).collect()
}

/// Convert bytes to hex string in direct order.
fn bytes_to_hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Read a little-endian u32 from data at cursor position.
fn read_u32_le(data: &[u8], cursor: &mut usize) -> Option<u32> {
    if *cursor + 4 > data.len() {
        return None;
    }
    let val = u32::from_le_bytes(data[*cursor..*cursor + 4].try_into().ok()?);
    *cursor += 4;
    Some(val)
}

/// Read a little-endian u64 from data at cursor position.
fn read_u64_le(data: &[u8], cursor: &mut usize) -> Option<u64> {
    if *cursor + 8 > data.len() {
        return None;
    }
    let val = u64::from_le_bytes(data[*cursor..*cursor + 8].try_into().ok()?);
    *cursor += 8;
    Some(val)
}

/// Read a Bitcoin-style varint from data at cursor position.
fn read_varint(data: &[u8], cursor: &mut usize) -> Option<u64> {
    if *cursor >= data.len() {
        return None;
    }
    let first = data[*cursor];
    *cursor += 1;
    match first {
        0..=0xFC => Some(first as u64),
        0xFD => {
            if *cursor + 2 > data.len() {
                return None;
            }
            let val =
                u16::from_le_bytes(data[*cursor..*cursor + 2].try_into().ok()?);
            *cursor += 2;
            Some(val as u64)
        }
        0xFE => {
            if *cursor + 4 > data.len() {
                return None;
            }
            let val =
                u32::from_le_bytes(data[*cursor..*cursor + 4].try_into().ok()?);
            *cursor += 4;
            Some(val as u64)
        }
        0xFF => {
            if *cursor + 8 > data.len() {
                return None;
            }
            let val =
                u64::from_le_bytes(data[*cursor..*cursor + 8].try_into().ok()?);
            *cursor += 8;
            Some(val)
        }
    }
}

/// Delete mempool_txs entries older than 7 days. Runs on startup and then daily.
/// Keeps the table from growing unbounded since confirmed txs are never cleaned
/// automatically.
pub async fn prune_old_txs(state: &Arc<StatsState>) {
    let seven_days_ago = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
        .saturating_sub(7 * 24 * 3600);

    let pool = state.db.clone();
    let _ = tokio::task::spawn_blocking(move || {
        if let Ok(conn) = pool.get() {
            match db::prune_mempool_txs(&conn, seven_days_ago) {
                Ok(count) => {
                    if count > 0 {
                        tracing::info!(
                            "ZMQ: pruned {count} old mempool transactions"
                        );
                    }
                }
                Err(e) => tracing::warn!("ZMQ: prune failed: {e}"),
            }
            // Same 7-day horizon for notable txs that never confirmed. Only
            // the never-confirmed ghosts: confirmed notables are the Lookout's
            // historical record and are kept indefinitely. Capped per run so a
            // large first-time backlog clears over successive days instead of
            // holding one long write lock.
            match db::prune_unconfirmed_notable_txs(
                &conn,
                seven_days_ago,
                20_000,
            ) {
                Ok(count) => {
                    if count > 0 {
                        tracing::info!(
                            "ZMQ: pruned {count} unconfirmed notable txs"
                        );
                    }
                }
                Err(e) => {
                    tracing::warn!("ZMQ: notable prune failed: {e}")
                }
            }
            // Keep 30 days of RBF replacement edges for timeline lookup.
            let thirty_days_ago = seven_days_ago.saturating_sub(23 * 24 * 3600);
            match db::prune_rbf_replacements(&conn, thirty_days_ago) {
                Ok(count) => {
                    if count > 0 {
                        tracing::info!(
                            "ZMQ: pruned {count} old RBF replacement edges"
                        );
                    }
                }
                Err(e) => tracing::warn!("ZMQ: rbf prune failed: {e}"),
            }
        }
    })
    .await;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stats::notable::classify_notable;

    /// Decode hex string to bytes (test helper).
    fn hex_decode(hex: &str) -> Vec<u8> {
        (0..hex.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap())
            .collect()
    }

    // Classifier and extract_readable_text unit tests have moved to
    // `super::super::notable`. What remains here are parser tests
    // (inscription envelope detection in witness, OP_RETURN detection in
    // outputs) and a handful of real-world fixtures that exercise the full
    // parse → classify pipeline end to end.

    // --- INSCRIPTION ENVELOPE DETECTION IN PARSER ---

    #[test]
    fn test_inscription_envelope_in_witness() {
        // Build a minimal segwit tx with inscription envelope in witness
        let mut tx = Vec::new();
        tx.extend_from_slice(&1u32.to_le_bytes()); // version
        tx.push(0x00);
        tx.push(0x01); // segwit marker
        tx.push(0x01); // 1 input
        tx.extend_from_slice(&[0u8; 32]); // prev txid
        tx.extend_from_slice(&0u32.to_le_bytes()); // prev vout
        tx.push(0x00); // scriptSig length = 0
        tx.extend_from_slice(&0xFFFFFFFFu32.to_le_bytes()); // sequence
        tx.push(0x01); // 1 output
        tx.extend_from_slice(&50000u64.to_le_bytes()); // value
        tx.push(0x01);
        tx.push(0x51); // scriptPubKey: OP_TRUE
                       // Witness: BIP-341 Taproot script-path spend (tapscript + 33-byte control block)
        tx.push(0x02); // 2 witness items: [tapscript, control_block]
        let mut tapscript = vec![0x00, 0x63, 0x03, 0x6f, 0x72, 0x64]; // OP_FALSE OP_IF OP_PUSH3 "ord"
        tapscript.push(0x00); // OP_0 body separator
        tapscript.push(0x4c); // OP_PUSHDATA1
        tapscript.push(200u8); // 200-byte payload
        tapscript.extend_from_slice(&[0xAA; 200]);
        tapscript.push(0x68); // OP_ENDIF
        tx.push(tapscript.len() as u8);
        tx.extend_from_slice(&tapscript);
        let mut control_block = vec![0xc0]; // BIP-341 tapscript leaf version
        control_block.extend_from_slice(&[0xbb; 32]); // internal key
        tx.push(control_block.len() as u8);
        tx.extend_from_slice(&control_block);
        tx.extend_from_slice(&0u32.to_le_bytes()); // locktime

        let parsed = parse_raw_tx(&tx).expect("should parse");
        assert!(parsed.has_inscription);
        assert_eq!(parsed.max_inscription_bytes, 200);
        assert!(parsed.witness_bytes >= 200);
    }

    #[test]
    fn test_no_inscription_envelope_in_normal_witness() {
        // Normal segwit tx without inscription
        let mut tx = Vec::new();
        tx.extend_from_slice(&1u32.to_le_bytes());
        tx.push(0x00);
        tx.push(0x01);
        tx.push(0x01);
        tx.extend_from_slice(&[0u8; 32]);
        tx.extend_from_slice(&0u32.to_le_bytes());
        tx.push(0x00);
        tx.extend_from_slice(&0xFFFFFFFFu32.to_le_bytes());
        tx.push(0x01);
        tx.extend_from_slice(&50000u64.to_le_bytes());
        tx.push(0x01);
        tx.push(0x51);
        // Normal P2WPKH witness: 2 items (sig + pubkey)
        tx.push(0x02); // 2 witness items
        tx.push(0x48); // 72 byte signature
        tx.extend_from_slice(&[0xAA; 72]);
        tx.push(0x21); // 33 byte pubkey
        tx.extend_from_slice(&[0xBB; 33]);
        tx.extend_from_slice(&0u32.to_le_bytes());

        let parsed = parse_raw_tx(&tx).expect("should parse");
        assert!(!parsed.has_inscription);
    }

    // --- OP_RETURN DETECTION IN PARSER ---

    #[test]
    fn test_op_return_detected_in_output() {
        // Build a legacy tx with an OP_RETURN output containing readable text
        let mut tx = Vec::new();
        tx.extend_from_slice(&1u32.to_le_bytes()); // version
        tx.push(0x01); // 1 input
        tx.extend_from_slice(&[0u8; 32]); // prev txid
        tx.extend_from_slice(&0u32.to_le_bytes()); // prev vout
        tx.push(0x00); // scriptSig length = 0
        tx.extend_from_slice(&0xFFFFFFFFu32.to_le_bytes()); // sequence
        tx.push(0x02); // 2 outputs
                       // Output 0: normal
        tx.extend_from_slice(&50000u64.to_le_bytes());
        tx.push(0x01);
        tx.push(0x51); // OP_TRUE
                       // Output 1: OP_RETURN with text
        tx.extend_from_slice(&0u64.to_le_bytes()); // 0 value
        let msg = b"Hello from Bitcoin blockchain test!";
        let script_len = 1 + 1 + msg.len(); // OP_RETURN + push + data
        tx.push(script_len as u8);
        tx.push(0x6a); // OP_RETURN
        tx.push(msg.len() as u8); // push N bytes
        tx.extend_from_slice(msg);
        tx.extend_from_slice(&0u32.to_le_bytes()); // locktime

        let parsed = parse_raw_tx(&tx).expect("should parse");
        assert!(parsed.op_return_text.is_some());
        assert!(parsed
            .op_return_text
            .unwrap()
            .contains("Hello from Bitcoin"));
    }

    #[test]
    fn test_op_return_binary_not_detected() {
        // OP_RETURN with binary data (Runes etc) should NOT be detected as text
        let mut tx = Vec::new();
        tx.extend_from_slice(&1u32.to_le_bytes());
        tx.push(0x01);
        tx.extend_from_slice(&[0u8; 32]);
        tx.extend_from_slice(&0u32.to_le_bytes());
        tx.push(0x00);
        tx.extend_from_slice(&0xFFFFFFFFu32.to_le_bytes());
        tx.push(0x01);
        tx.extend_from_slice(&0u64.to_le_bytes());
        // OP_RETURN with binary data
        let binary_data = [
            0x6a, 0x5d, 0x14, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08,
            0x09, 0x0a,
        ];
        tx.push(binary_data.len() as u8);
        tx.extend_from_slice(&binary_data);
        tx.extend_from_slice(&0u32.to_le_bytes());

        let parsed = parse_raw_tx(&tx).expect("should parse");
        assert!(parsed.op_return_text.is_none());
    }

    // --- REAL-WORLD TX INTEGRATION TESTS ---
    // These use actual raw tx hex from mainnet to validate our parser
    // produces the correct fields for each detection type.

    #[test]
    fn test_real_whale_tx() {
        // txid: 6b70840bad4f5da8b0c61b00bf782cd85c241ebcb38e78b3c70249759c010dcf
        // 8 inputs, 15 outputs, 51.15 BTC total (whale at $100k)
        let hex = "01000000000108f7dfe87cefe0ef4dc78ffa71a38c5f335b9e9b647c315c9d666f328898da8df20000000000ffffffffdad6e8af7f34c918ffd363cafd83014bcba81e721220e2c53a712a7cf005bf210000000000ffffffff6790a5ef9cf354c4d182f90920ef525f141fd4f5696c7a4060806381d0f932040100000000ffffffffb000c9a69ef605410ea9a4c850a38c903f7c9d064cca3b5dd0a7d16fb10522650100000000ffffffff5ab53a567e842d4d805e04454deb2d939fccda9ece6f251679ae9b45fc6273890100000000ffffffffd6cbdf1b0f0500b5c96ed2e2f84e101890cae6f5ef8ab3d8f27ac58a9bcebcaa0100000000ffffffff755ea8572fc700e705991407429539050cd9da2cb0250ef9838735d73edbd9ed0100000000ffffffffa83ac3468118e07ad3989f73bb22d37eedcf1ddf56d8f2e8632bc976825afb800100000000ffffffff0f9ba907000000000017a914a6059d3e1bcb6e804e67c0929f27d38a5350d2c687820c040000000000220020467d42c580ee359538eaaac31c8e8e2caef8774a3881aec662df9e93c332dde351fc0000000000001976a914365e396e1b31a2960322fa0b6ae3e444a7177d7b88ac043d080000000000160014e7ee299d297e0fe41cee102a4ea7cf2026aae952330b020000000000160014c2d92562f55d1cb270168eff80637addd3d3a16da3ce000000000000160014d5214713f1d6b04a142f3e69d6806fc0b55c4d18ba4e580000000000160014b2077ce6dc7905fa42ed0db46e5bc2e08fccb4591410030000000000220020812d3cb2d0e102aa3f7c62b515c6475c8f2b7b487365f156394ff338e85452bb8f600f0000000000160014fa41e2ba60034ffb98ef604e5577ff417f34e9bc80aa0c000000000016001436084fdaf3c5be031bcc15859017f22b4a6eea7289040a00000000001600146e79d7c732a39af7581b77c227d327e8e3d0799e12480a0000000000160014d0646d3ccee8ce2e00c0b69f1ea990fa93fdfdc93fa51e0000000000160014e0b2b1f8e2bdbf6567fbb58592ac54ccf1f8cce4fbbe100000000000160014bf26026381c2db8842d260bda93ba7f03f3f1506671d16300100000016001424c8881db1970b80f3650e43bb96a0b53cb4ebc1024730440220432a347398c128459840d52bde8164f1146e84ee0272ec2a282b6746bb76982c02200e41d217591088e353e3efb01b5b29878868bcb12f748c0dfb7c5cba610092df012103dab9c0bd64a8b09cc45319c2af642ae06ca74a361b4dc086365a6b09b482796902473044022019a59a4ff37f2b1d45dd803ef86d1b54688546abb42455dace301fee9175b6d9022026ce767c92c59b2a4c83599cd4f8ecc496cc5755a812e8fa210e148eb3869026012102a5cbd14715c936dc917bcd0220235b5d6404d223c0c43b34d780614b533f222002483045022100cc21e7cb6077a8804a6c7e8ef60042c8376da2eb51504f4fd1b47899a412f1500220405f4917cdb29d5853b7f40f9dc81041e0dcf647ce20049ba95c29628ee2206d012102243c96ec52de618a10c13f5756026f877af427203c37df59183dd1be8ee4eaa102483045022100d6fe20f04c29dd2d015fb8c3faf13c2f9e32b7adfbd31d8ed1dd86590c8d93ec02203499f293568839e10249f0382a36cc69f7466bc6fe47186321d2e9d83d859372012102243c96ec52de618a10c13f5756026f877af427203c37df59183dd1be8ee4eaa10247304402207d564de4fa9463801f67443dcfd77960c10acb03a630b60d529baf1c6a4c934902200abd3bd55a028f2a2b59bdae6173538bcc78f686390785bb2893776d7157a70d012102243c96ec52de618a10c13f5756026f877af427203c37df59183dd1be8ee4eaa10247304402202b322a8634089a030f0dfe3beee4a4a133d310c7c74bff817bee510648b6f8650220687f5591f3089d5d39a7620df84726a8aef44f9ff67ba1c4f3fadeb2fbb2c1a0012102243c96ec52de618a10c13f5756026f877af427203c37df59183dd1be8ee4eaa102473044022028f409e29115981c5b9d371b13c3940c3c85abf1760bdf0fb41cbbacd6d4215e02206e0818e6ad24545f8308e8069e317748a0ec70e4d4b5378706f1b1be2f2ef0b2012102243c96ec52de618a10c13f5756026f877af427203c37df59183dd1be8ee4eaa102483045022100e8710468dbeaa2b040810387e8ec5b19436507bf34e48a7cf08f34a3bf83486c02207f7764215d5083cb95861399f68fcd00625e6d0913c9d36aae7d7514a1a38ecc01210399bb5e3f47f03e9b52e3a48b1aafce512863327a9d81b92410ba1cfccdab9e0700000000";
        let data = hex_decode(hex);
        let parsed = parse_raw_tx(&data).expect("should parse real whale tx");

        // Verify parser output matches known tx metadata
        assert_eq!(
            parsed.txid,
            "6b70840bad4f5da8b0c61b00bf782cd85c241ebcb38e78b3c70249759c010dcf"
        );
        assert_eq!(parsed.input_count, 8);
        assert_eq!(parsed.output_count, 15);
        assert!(!parsed.has_inscription);
        assert!(parsed.op_return_text.is_none());

        // 51.15543905 BTC = 5_115_543_905 sats
        assert_eq!(parsed.value, 5_115_543_905);

        // Classify: at $200k, 51.15 BTC = $10.23M >= $10M v2 whale threshold
        assert_eq!(
            classify_notable(&parsed, 5000, 5.0, 200_000.0).primary_type(),
            Some("whale")
        );
        // At $100k, 51.15 BTC = $5.1M < $10M -> not whale under v2
        assert_eq!(
            classify_notable(&parsed, 5000, 5.0, 100_000.0).primary_type(),
            None
        );
    }

    #[test]
    fn test_real_runestone_op_return_not_text() {
        // txid: 3d2b39abe41878bf59b9584afb8e50b20ae177190c7890c8175106099ca7d3a7
        // Runes protocol tx with OP_RETURN 6a5d... (binary Runestone payload).
        // Must NOT be detected as op_return_msg (it's binary protocol data).
        let hex = "0200000000010505f031c7adc676bad15cccf511106c2adf5318a2bba6e6ce4c3a2a39d4535fa30000000000ffffffff5430d727ff536c9292450d421e364e48531242a11d0f0f67a1d66595011565a60000000000ffffffff4376dc10d7e46523e323f569678f2d0245189e69427007f8429e8809c120ffa60100000000fffffffff493a80c3f0c62fcddaf0491a130ad1cbd3db4cd69da55fcc2cd03f49e60e4840200000000ffffffff89989ab646339aad624923851eb69f8ee9f3ca4fe82c23573118b8897d5d01420500000000ffffffff074a01000000000000225120e3552a2c24a4238a7344f655f04ceb0d14f381fbd9a4b90278d88257125444215827040000000000225120c01dcf308ab6e8e0791741beda33a700406a94621eb9a1ee22bc95f3ea7bc1e04a01000000000000225120707233b829840dfa85b440f8d8330e360e1ce32336eba4ff7c0c8b33ff5ea0d73f1306000000000016001457c4f4d8ac5f032d75a9cbf3d9f47537df01b87e4a01000000000000225120c72f0248f2f51b1a27474a748b49dabe2f29d3e2c55cca2d8939931f5b60bd1800000000000000001f6a5d1c00c0a23303fbf5998116000000b7b4f38a1d020000fdf2968dda01044281a80000000000225120f69d1fe8495729022a8777dc6c0572e6539e9c2e0e1adeddda52f8a10a5865c00140b06232f035168b376552877ea1b20ea42f275705417b04cf15aa09637982b91db8f2b9cda7506f78c52a87a9e74cf23cf16405d9668258f224ddb4768e13e344014073f83ee6885197b3a96570e0668d91776b5862c38f703058dc0e406c5f303f8e0a05925d669f4d4d2f6abd0b4542553c2545008b8ee5e07aa4b0f2cc730faeef01401949dd0b8afe961cd76f569075a1604baffec6d8bacb02363a4c66f67089fc9aa00e872cf0514ad25927c04baf182cf2c6b4ff863106521957f1a7fadc9404fc014072e481fe92f5df685bed7bf2ebdd6fdc660740a52eeabaaf4737a4860754bb7c72dba265bc7c3b163b03785f10c6042a7cad2a02644806caf3e302db987f99ac0141f9a1134a8b39c0c8c298eebf08006f3297518cb95e81bdd3c9dafc27e83ccd6e9ad1c9245905c19b072eed140ad12fca63db37aa5d13f8cdcb30fee879c88aa10100000000";
        let data = hex_decode(hex);
        let parsed = parse_raw_tx(&data).expect("should parse Runestone tx");

        assert_eq!(
            parsed.txid,
            "3d2b39abe41878bf59b9584afb8e50b20ae177190c7890c8175106099ca7d3a7"
        );
        assert_eq!(parsed.input_count, 5);
        assert_eq!(parsed.output_count, 7);
        // OP_RETURN payload is binary Runes data, not readable text
        assert!(
            parsed.op_return_text.is_none(),
            "Runestone binary should NOT be detected as text, got: {:?}",
            parsed.op_return_text
        );
        // Should not be flagged as notable at all
        assert_eq!(
            classify_notable(&parsed, 2_000, 3.0, 100_000.0).primary_type(),
            None
        );
    }

    #[test]
    fn test_real_small_inscription_not_flagged() {
        // txid: 6c3d7281f99cb3fd0b7c1a8efc5ca4e62a9e523fe81af7033419e600a15857b2
        // 1 in / 1 out, 217 bytes witness, HAS inscription envelope but too small.
        // This is a BRC-20 transfer (text/plain, 64 bytes payload).
        // Should NOT be flagged as large_inscription since witness < 100KB.
        let hex = "0200000000010102ff05fcf2669c140bca4fac2e7dc169ec45b52c95a6854ef1c1e0aaf7f565910000000000ffffffff014a01000000000000160014675ae0072f4515c9085cef2d3c5de690bb8707cb034003199cfc1b94e4077da9b4c5127709d36c03cd3c662e58b3297e857fdba867d9f3f8ef52508514688c6fb32f6e002e1279d3f4ad53164f1606c7df45bd90231b7820a063299cf5a7f3181b001db7b9e6f6ce65717bba7648ef9e8f4d9dba42694194ac0063036f726401010a746578742f706c61696e00407b2270223a226272632d3230222c226f70223a227472616e73666572222c227469636b223a22f09d9b91222c22616d74223a223134303030303030303030227d6821c1a063299cf5a7f3181b001db7b9e6f6ce65717bba7648ef9e8f4d9dba4269419400000000";
        let data = hex_decode(hex);
        let parsed =
            parse_raw_tx(&data).expect("should parse small inscription tx");

        assert_eq!(
            parsed.txid,
            "6c3d7281f99cb3fd0b7c1a8efc5ca4e62a9e523fe81af7033419e600a15857b2"
        );
        assert_eq!(parsed.input_count, 1);
        assert_eq!(parsed.output_count, 1);
        assert!(parsed.has_inscription); // envelope IS present
        assert!(parsed.witness_bytes < 100_000); // but witness is tiny

        // Should NOT be classified as notable (too small for large_inscription)
        assert_eq!(
            classify_notable(&parsed, 200, 1.5, 100_000.0).primary_type(),
            None
        );
    }

    // --- read_varint tests ---

    #[test]
    fn test_read_varint_single_byte() {
        let data = [0x05];
        let mut cursor = 0;
        assert_eq!(read_varint(&data, &mut cursor), Some(5));
        assert_eq!(cursor, 1);
    }

    #[test]
    fn test_read_varint_fd_prefix() {
        // 0xFD followed by u16 LE: 0x0100 = 256
        let data = [0xFD, 0x00, 0x01];
        let mut cursor = 0;
        assert_eq!(read_varint(&data, &mut cursor), Some(256));
        assert_eq!(cursor, 3);
    }

    #[test]
    fn test_read_varint_fe_prefix() {
        // 0xFE followed by u32 LE: 0x00010001 = 65537
        let data = [0xFE, 0x01, 0x00, 0x01, 0x00];
        let mut cursor = 0;
        assert_eq!(read_varint(&data, &mut cursor), Some(65537));
        assert_eq!(cursor, 5);
    }

    #[test]
    fn test_read_varint_ff_prefix() {
        // 0xFF followed by u64 LE: 0x0000000100000000 = 4294967296
        let data = [0xFF, 0x00, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00];
        let mut cursor = 0;
        assert_eq!(read_varint(&data, &mut cursor), Some(4294967296));
        assert_eq!(cursor, 9);
    }

    #[test]
    fn test_read_varint_empty_returns_none() {
        let data: [u8; 0] = [];
        let mut cursor = 0;
        assert_eq!(read_varint(&data, &mut cursor), None);
    }

    #[test]
    fn test_read_varint_truncated_fd() {
        // 0xFD but only 1 byte after instead of 2
        let data = [0xFD, 0x01];
        let mut cursor = 0;
        assert_eq!(read_varint(&data, &mut cursor), None);
    }

    // --- bytes_to_hex tests ---

    #[test]
    fn test_bytes_to_hex() {
        assert_eq!(bytes_to_hex(&[0x00, 0xab, 0xff]), "00abff");
    }

    #[test]
    fn test_bytes_to_hex_empty() {
        assert_eq!(bytes_to_hex(&[]), "");
    }

    // --- bytes_to_hex_reversed tests ---

    #[test]
    fn test_bytes_to_hex_reversed() {
        assert_eq!(bytes_to_hex_reversed(&[0x00, 0xab, 0xff]), "ffab00");
    }

    #[test]
    fn test_bytes_to_hex_reversed_empty() {
        assert_eq!(bytes_to_hex_reversed(&[]), "");
    }

    // --- sha256d_hex tests ---

    #[test]
    fn test_sha256d_hex_empty() {
        // SHA256("") = e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855
        // SHA256(above) = 5df6e0e2761359d30a8275058e299fcc0381534545f55cf43e41983f5d4c9456
        // Reversed: 56944c5d3f98413ef45cf54545538103cc9f298e0575820ad3591376e2e0f65d
        let result = sha256d_hex(&[]);
        assert_eq!(
            result,
            "56944c5d3f98413ef45cf54545538103cc9f298e0575820ad3591376e2e0f65d"
        );
    }

    // --- parse_raw_tx tests ---

    #[test]
    fn test_parse_raw_tx_satoshi_to_finney() {
        // First Bitcoin transaction: Satoshi -> Hal Finney
        // txid: f4184fc596403b9d638783cf57adfe4c75c605f6356fbc91338530e9831e9e16
        let hex = "0100000001c997a5e56e104102fa209c6a852dd90660a20b2d9c352423edce25857fcd3704000000004847304402204e45e16932b8af514961a1d3a1a25fdf3f4f7732e9d624c6c61548ab5fb8cd410220181522ec8eca07de4860a4acdd12909d831cc56cbbac4622082221a8768d1d0901ffffffff0200ca9a3b00000000434104ae1a62fe09c5f51b13905f07f06b99a2f7159b2225f374cd378d71302fa28414e7aab37397f554a7df5f142c21c1b7303b8a0626f1baded5c72a704f7e6cd84cac00286bee0000000043410411db93e1dcdb8a016b49840f8c53bc1eb68a382e97b1482ecad7b148a6909a5cb2e0eaddfb84ccf9744464f82e160bfa9b8b64f9d4c03f999b8643f656b412a3ac00000000";
        let data = hex_decode(hex);

        let parsed = parse_raw_tx(&data).expect("should parse legacy tx");

        assert_eq!(
            parsed.txid,
            "f4184fc596403b9d638783cf57adfe4c75c605f6356fbc91338530e9831e9e16"
        );
        // Output 0: 10 BTC = 1_000_000_000 sats
        // Output 1: 40 BTC = 4_000_000_000 sats
        assert_eq!(parsed.value, 5_000_000_000);
    }

    #[test]
    fn test_parse_raw_tx_truncated_returns_none() {
        // Less than 10 bytes should return None
        assert!(parse_raw_tx(&[0x01, 0x00, 0x00, 0x00, 0x01]).is_none());
        assert!(parse_raw_tx(&[]).is_none());
    }

    #[test]
    fn test_parse_raw_tx_segwit_detection() {
        // Construct a minimal segwit tx:
        // version(4) + marker(0x00) + flag(0x01) + input_count(1) +
        //   input: prev_txid(32) + prev_vout(4) + scriptSig_len(0) + sequence(4) +
        // output_count(1) +
        //   output: value(8) + scriptPubKey_len(1) + scriptPubKey(1) +
        // witness: 1 item with 1 byte +
        // locktime(4)
        let mut tx = Vec::new();
        // Version
        tx.extend_from_slice(&1u32.to_le_bytes());
        // Segwit marker + flag
        tx.push(0x00);
        tx.push(0x01);
        // 1 input
        tx.push(0x01);
        // prev txid (32 zeros)
        tx.extend_from_slice(&[0u8; 32]);
        // prev vout
        tx.extend_from_slice(&0u32.to_le_bytes());
        // scriptSig length = 0
        tx.push(0x00);
        // sequence
        tx.extend_from_slice(&0xFFFFFFFFu32.to_le_bytes());
        // 1 output
        tx.push(0x01);
        // value: 50000 sats
        tx.extend_from_slice(&50000u64.to_le_bytes());
        // scriptPubKey: OP_TRUE (1 byte)
        tx.push(0x01);
        tx.push(0x51);
        // Witness for input 0: 1 item
        tx.push(0x01);
        // Item: 1 byte (0xAA)
        tx.push(0x01);
        tx.push(0xAA);
        // Locktime
        tx.extend_from_slice(&0u32.to_le_bytes());

        let parsed = parse_raw_tx(&tx).expect("should parse segwit tx");
        assert_eq!(parsed.value, 50000);
        // txid should be a 64-char hex string
        assert_eq!(parsed.txid.len(), 64);
    }

    // --- read_u32_le / read_u64_le boundary tests ---

    #[test]
    fn test_read_u32_le_insufficient_data() {
        let data = [0x01, 0x02, 0x03];
        let mut cursor = 0;
        assert_eq!(read_u32_le(&data, &mut cursor), None);
    }

    #[test]
    fn test_read_u64_le_value() {
        let data = 42u64.to_le_bytes();
        let mut cursor = 0;
        assert_eq!(read_u64_le(&data, &mut cursor), Some(42));
        assert_eq!(cursor, 8);
    }

    // --- enrich_tx: pure classification → SSE event assembly ---

    fn parsed_fixture() -> ParsedTx {
        ParsedTx {
            txid: "a".repeat(64),
            value: 100_000, // 0.001 BTC
            input_count: 1,
            output_count: 2,
            max_output_value: 90_000,
            ..Default::default()
        }
    }

    /// Destructure the Tx variant for assertions (panics on other variants).
    fn as_tx(event: &HeartbeatEvent) -> (u64, u32, f64, bool, bool, f64, u64) {
        match event {
            HeartbeatEvent::Tx {
                fee,
                vsize,
                fee_rate,
                whale,
                fee_outlier,
                value_usd,
                timestamp,
                ..
            } => (
                *fee,
                *vsize,
                *fee_rate,
                *whale,
                *fee_outlier,
                *value_usd,
                *timestamp,
            ),
            other => panic!("expected Tx, got {other:?}"),
        }
    }

    #[test]
    fn test_enrich_plain_tx_no_flags() {
        let p = parsed_fixture();
        let e = enrich_tx(&p, 1_000, 250, 50_000.0, 1_700_000_000);
        assert!(!e.is_notable);
        assert_eq!(e.notable_type, None);
        assert_eq!(e.value_usd, 0.0);
        let (fee, vsize, fee_rate, whale, outlier, value_usd, ts) =
            as_tx(&e.event);
        assert_eq!(fee, 1_000);
        assert_eq!(vsize, 250);
        assert_eq!(fee_rate, 4.0); // 1000 / 250
        assert!(!whale);
        assert!(!outlier);
        assert_eq!(value_usd, 0.0);
        assert_eq!(ts, 1_700_000_000);
    }

    #[test]
    fn test_enrich_whale_sets_value_usd() {
        let mut p = parsed_fixture();
        p.value = 20_000_000_000; // 200 BTC
                                  // 200 BTC * $50k = $10M >= $1M whale threshold
        let e = enrich_tx(&p, 1_000, 250, 50_000.0, 1_700_000_000);
        assert!(e.is_notable);
        assert_eq!(e.notable_type, Some("whale"));
        assert_eq!(e.value_usd, 10_000_000.0);
        let (_, _, _, whale, _, value_usd, _) = as_tx(&e.event);
        assert!(whale);
        assert_eq!(value_usd, 10_000_000.0);
    }

    #[test]
    fn test_enrich_fee_outlier_by_rate() {
        let p = parsed_fixture();
        // fee_rate = 1_000_000 / 250 = 4000 >= 2000 sat/vB outlier threshold
        let e = enrich_tx(&p, 1_000_000, 250, 50_000.0, 1_700_000_000);
        assert!(e.is_notable);
        assert_eq!(e.notable_type, Some("fee_outlier"));
        let (_, _, fee_rate, whale, outlier, value_usd, _) = as_tx(&e.event);
        assert_eq!(fee_rate, 4000.0);
        assert!(!whale);
        assert!(outlier);
        // notable → USD populated even for a non-whale (tiny) value
        assert!(value_usd > 0.0);
    }

    #[test]
    fn test_enrich_zero_vsize_no_divide_by_zero() {
        let p = parsed_fixture();
        let e = enrich_tx(&p, 1_000, 0, 50_000.0, 1_700_000_000);
        let (_, vsize, fee_rate, ..) = as_tx(&e.event);
        assert_eq!(vsize, 0);
        assert_eq!(fee_rate, 0.0); // guarded, not NaN/inf
    }

    #[test]
    fn test_enrich_no_price_disables_usd_flags() {
        let mut p = parsed_fixture();
        p.value = 20_000_000_000; // 200 BTC — would be a whale if price known
        let e = enrich_tx(&p, 1_000, 250, 0.0, 1_700_000_000);
        // price 0 → whale/round_number cannot fire; this tx has no other flags
        assert!(!e.is_notable);
        assert_eq!(e.value_usd, 0.0);
    }

    // --- SeenTxids: bounded FIFO de-dup for rawtx re-broadcasts ---

    #[test]
    fn test_seen_txids_new_then_duplicate() {
        let mut seen = SeenTxids::new(10);
        assert!(seen.insert("aaa"), "first sighting is new");
        assert!(!seen.insert("aaa"), "second sighting is a duplicate");
        assert!(seen.insert("bbb"), "a different txid is new");
        assert!(!seen.insert("bbb"));
    }

    #[test]
    fn test_seen_txids_evicts_oldest_over_cap() {
        let mut seen = SeenTxids::new(3);
        for id in ["t0", "t1", "t2"] {
            assert!(seen.insert(id));
        }
        // Inserting t3 evicts t0 (the oldest).
        assert!(seen.insert("t3"));
        // t0 was evicted, so it now reads as new again.
        assert!(seen.insert("t0"), "evicted txid is treated as new again");
        // t2 is still within the window → still a duplicate.
        assert!(!seen.insert("t2"));
    }

    #[test]
    fn test_seen_txids_stays_bounded() {
        let mut seen = SeenTxids::new(5);
        for i in 0..1000 {
            seen.insert(&format!("tx{i}"));
        }
        assert_eq!(seen.set.len(), 5);
        assert_eq!(seen.order.len(), 5);
    }

    #[test]
    fn test_parse_raw_tx_extracts_xray_protocol_and_multisig_flags() {
        use super::super::heartbeat_sync::TxFlags;

        // Helper: build a minimal SegWit tx with custom version, sequence, outputs, and witness items.
        let build_segwit = |version: u32,
                            seq: u32,
                            outputs: &[Vec<u8>],
                            witness_items: &[Vec<u8>]|
         -> Vec<u8> {
            let mut raw = Vec::new();
            raw.extend_from_slice(&version.to_le_bytes());
            raw.extend_from_slice(&[0x00, 0x01]); // segwit marker+flag
            raw.push(1); // 1 input
            raw.extend_from_slice(&[0x11; 32]); // prev txid
            raw.extend_from_slice(&0u32.to_le_bytes()); // prev vout
            raw.push(0); // empty scriptSig
            raw.extend_from_slice(&seq.to_le_bytes());
            raw.push(outputs.len() as u8);
            for spk in outputs {
                raw.extend_from_slice(&1_000u64.to_le_bytes());
                raw.push(spk.len() as u8);
                raw.extend_from_slice(spk);
            }
            raw.push(witness_items.len() as u8);
            for item in witness_items {
                raw.push(item.len() as u8);
                raw.extend_from_slice(item);
            }
            raw.extend_from_slice(&0u32.to_le_bytes()); // locktime
            raw
        };

        // 1. v3/TRUC + RBF + Taproot + P2A + Runes (OP_RETURN 6a5d)
        let mut p2tr = vec![0x51, 0x20];
        p2tr.extend_from_slice(&[0xaa; 32]);
        let p2a = vec![0x51, 0x02, 0x4e, 0x73];
        let runes = vec![0x6a, 0x5d, 0x02, 0x00, 0x01];
        // A pushdata containing 0xae must NOT false-positive as Multisig.
        let non_ms_wit = vec![vec![0x30; 64], vec![0x02; 33]];
        let raw1 =
            build_segwit(3, 0xffff_fffd, &[p2tr, p2a, runes], &non_ms_wit);
        let p1 = parse_raw_tx(&raw1).expect("parse v3 tx");
        assert!(TxFlags::contains(
            p1.protocol_flags,
            TxFlags::META_KNOWN
                | TxFlags::SCRIPT_PARSED
                | TxFlags::SEGWIT
                | TxFlags::V3_TRUC
                | TxFlags::RBF
                | TxFlags::TAPROOT
                | TxFlags::P2A
                | TxFlags::OP_RETURN
                | TxFlags::RUNES
        ));
        assert!(!TxFlags::contains(p1.protocol_flags, TxFlags::MULTISIG));
        assert!(!TxFlags::contains(p1.protocol_flags, TxFlags::INSCRIPTION));

        // 2. P2WSH 2-of-2 multisig spend (witnessScript ends with OP_2 OP_CHECKMULTISIG)
        let mut ws = vec![0x52, 33];
        ws.extend_from_slice(&[0x02; 33]);
        ws.push(33);
        ws.extend_from_slice(&[0x03; 33]);
        ws.extend_from_slice(&[0x52, 0xae]);
        let p2wsh_raw = build_segwit(
            2,
            0xffff_ffff,
            &[vec![
                0x00, 0x14, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15,
                16, 17, 18, 19, 20,
            ]],
            &[vec![], vec![0x30; 64], vec![0x30; 64], ws],
        );
        let p2 = parse_raw_tx(&p2wsh_raw).expect("parse p2wsh multisig");
        assert!(TxFlags::contains(p2.protocol_flags, TxFlags::MULTISIG));
        assert!(!TxFlags::contains(p2.protocol_flags, TxFlags::RBF));

        // 3. Tapscript multisig spend (OP_CHECKSIGADD = 0xba inside tapscript leaf)
        let mut tapscript = vec![32];
        tapscript.extend_from_slice(&[0x11; 32]);
        tapscript.push(0xac); // OP_CHECKSIG
        tapscript.push(32);
        tapscript.extend_from_slice(&[0x22; 32]);
        tapscript.push(0xba); // OP_CHECKSIGADD
        tapscript.extend_from_slice(&[0x52, 0x9c]); // OP_2 OP_NUMEQUAL
        let mut ctrl = vec![0xc0];
        ctrl.extend_from_slice(&[0x33; 32]);
        let tr_ms_raw = build_segwit(
            2,
            0xffff_ffff,
            &[vec![0x51, 0x02, 0x4e, 0x73]],
            &[vec![0x44; 64], vec![0x55; 64], tapscript, ctrl],
        );
        let p3 = parse_raw_tx(&tr_ms_raw).expect("parse tapscript multisig");
        assert!(TxFlags::contains(p3.protocol_flags, TxFlags::MULTISIG));

        // 4. Pushdata containing 0xae inside a script does NOT trigger script_has_opcode
        let mut fake_script = vec![33];
        fake_script.extend_from_slice(&[0xae; 33]);
        fake_script.push(0xac);
        assert!(!script_has_opcode(&fake_script, &[0xae, 0xaf]));
    }

    #[test]
    fn flush_persist_batch_writes_mempool_rbf_notables_and_invalidates_cache() {
        let mut conn =
            rusqlite::Connection::open_in_memory().expect("in-mem db");
        db::init_schema(&conn).expect("init schema");

        let cache = super::super::cache::Cache::<String, String>::new(
            "test_tx_detail",
            Duration::from_secs(60),
        );
        let tx_a = "aa".repeat(32);
        let tx_b = "bb".repeat(32);
        let tx_c = "cc".repeat(32);
        cache.insert(tx_a.clone(), "cached-a".to_string());
        cache.insert(tx_b.clone(), "cached-b".to_string());
        cache.insert(tx_c.clone(), "cached-c".to_string());

        let batch = vec![
            PersistTxJob {
                txid: tx_a.clone(),
                mempool_meta: Some((1_000, 200)),
                fee_opt: Some(1_000),
                vsize: 200,
                value: 50_000,
                now: 1_700_000_000,
                input_count: 1,
                output_count: 2,
                max_output_value: 40_000,
                witness_bytes: 100,
                max_inscription_bytes: 0,
                inscription_mime: None,
                op_return_text: None,
                notable_type: None,
                is_notable: false,
                value_usd: 0.0,
                effective_value: 0,
                effective_value_usd: 0.0,
                matched_output_value: 0,
                coin_age_blocks: 0,
                nonstandard_reason: None,
                detail_meta: None,
                notable_flags_bits: 0,
                tx_flags: 0x03,
                detected_rbf_replacements: Vec::new(),
                superseded_fee_txids: Vec::new(),
                script_fingerprints: Vec::new(),
            },
            PersistTxJob {
                txid: tx_b.clone(),
                mempool_meta: Some((3_000, 200)),
                fee_opt: Some(3_000),
                vsize: 200,
                value: 50_000,
                now: 1_700_000_005,
                input_count: 1,
                output_count: 2,
                max_output_value: 40_000,
                witness_bytes: 100,
                max_inscription_bytes: 0,
                inscription_mime: None,
                op_return_text: None,
                notable_type: Some("whale"),
                is_notable: true,
                value_usd: 2_000_000.0,
                effective_value: 50_000,
                effective_value_usd: 2_000_000.0,
                matched_output_value: 50_000,
                coin_age_blocks: 0,
                nonstandard_reason: None,
                detail_meta: None,
                notable_flags_bits: 1,
                tx_flags: 0x07,
                detected_rbf_replacements: vec![
                    super::super::notable::DetectedRbfReplacement {
                        replaced_txid: tx_a.clone(),
                        replaced_fee: 1_000,
                        replaced_vsize: 200,
                        replaced_first_seen: 1_700_000_000,
                    },
                ],
                superseded_fee_txids: Vec::new(),
                script_fingerprints: Vec::new(),
            },
        ];

        let written = flush_persist_batch(&mut conn, &cache, None, &batch)
            .expect("flush batch");
        assert_eq!(written, 2);

        let rows = db::query_unconfirmed_txids(&conn, 100).expect("query");
        assert!(rows.contains(&tx_a) && rows.contains(&tx_b));
        let chain = db::query_rbf_chain(&conn, &tx_b)
            .expect("rbf chain")
            .expect("chain present");
        assert_eq!(chain.timeline.len(), 2);

        // RBF-involved keys invalidated post-commit; unrelated tx_c kept cached.
        assert!(cache.get(&tx_a).is_none());
        assert!(cache.get(&tx_b).is_none());
        assert_eq!(cache.get(&tx_c).as_deref(), Some("cached-c"));
    }

    #[test]
    fn flush_persist_batch_skips_already_confirmed_tx_in_heartbeat_store() {
        let mut conn = rusqlite::Connection::open_in_memory().unwrap();
        db::init_schema(&conn).unwrap();
        let cache: super::super::cache::Cache<String, String> =
            super::super::cache::Cache::new(
                "tx_detail_test2",
                Duration::from_secs(60),
            );
        let store = super::super::heartbeat_state::HeartbeatStore::new();
        let tx_confirmed = "d".repeat(64);
        let tx_live = "e".repeat(64);
        store.install_checkpoint(
            &[&tx_confirmed, &tx_live],
            true,
            1_700_000_000,
        );
        // Simulate BlockJobs observing + confirming tx_confirmed before the 100ms batch flushes.
        let blk_hash = "f".repeat(64);
        store.observe_block(blk_hash.clone(), 1_700_000_005);
        store.apply_block_inclusion(
            blk_hash,
            900_123,
            vec![tx_confirmed.clone()],
        );

        let make_job = |txid: &str| PersistTxJob {
            txid: txid.to_string(),
            mempool_meta: Some((1_000, 200)),
            fee_opt: Some(1_000),
            vsize: 200,
            value: 50_000,
            now: 1_700_000_001,
            input_count: 1,
            output_count: 2,
            max_output_value: 40_000,
            witness_bytes: 0,
            max_inscription_bytes: 0,
            inscription_mime: None,
            op_return_text: None,
            notable_type: None,
            is_notable: false,
            value_usd: 0.0,
            effective_value: 50_000,
            effective_value_usd: 0.0,
            matched_output_value: 0,
            coin_age_blocks: 0,
            nonstandard_reason: None,
            detail_meta: None,
            notable_flags_bits: 0,
            tx_flags: 0,
            detected_rbf_replacements: Vec::new(),
            superseded_fee_txids: Vec::new(),
            script_fingerprints: Vec::new(),
        };

        let batch = vec![make_job(&tx_confirmed), make_job(&tx_live)];
        let written =
            flush_persist_batch(&mut conn, &cache, Some(&store), &batch)
                .expect("flush batch");
        assert_eq!(
            written, 1,
            "only the still-unconfirmed tx should be written"
        );
        let rows = db::query_unconfirmed_txids(&conn, 100).expect("query");
        assert!(
            !rows.contains(&tx_confirmed),
            "confirmed tx must not become ghost row"
        );
        assert!(rows.contains(&tx_live));
    }

    #[test]
    fn parse_raw_tx_detects_coinjoin_flag() {
        let build_legacy_tx = |n_in: usize,
                               out_vals: &[u64],
                               distinct_scripts: bool|
         -> Vec<u8> {
            let mut raw = Vec::new();
            raw.extend_from_slice(&2u32.to_le_bytes()); // version
            raw.push(n_in as u8);
            for i in 0..n_in {
                raw.extend_from_slice(&[i as u8 + 1; 32]);
                raw.extend_from_slice(&0u32.to_le_bytes());
                raw.push(0); // empty scriptSig
                raw.extend_from_slice(&0xffff_fffdu32.to_le_bytes());
            }
            raw.push(out_vals.len() as u8);
            for (idx, &v) in out_vals.iter().enumerate() {
                raw.extend_from_slice(&v.to_le_bytes());
                // P2WPKH scriptPubKey (22 bytes)
                raw.push(22);
                raw.push(0x00);
                raw.push(0x14);
                let fill = if distinct_scripts {
                    idx as u8 + 1
                } else {
                    0xab
                };
                raw.extend_from_slice(&[fill; 20]);
            }
            raw.extend_from_slice(&0u32.to_le_bytes()); // locktime
            raw
        };

        // 5 inputs + 5 equal non-dust outputs (>= 10,000 sats) to distinct scripts -> COINJOIN
        let cj = parse_raw_tx(&build_legacy_tx(
            5,
            &[100_000, 100_000, 100_000, 100_000, 100_000, 32_100],
            true,
        ))
        .expect("parse coinjoin");
        assert!(TxFlags::contains(cj.protocol_flags, TxFlags::COINJOIN));

        // 5 inputs + 5 equal outputs all to the SAME script (UTXO splitter) -> NOT COINJOIN
        let same_spk = parse_raw_tx(&build_legacy_tx(
            5,
            &[900_000, 900_000, 900_000, 900_000, 900_000, 26_495],
            false,
        ))
        .expect("parse same-script splitter");
        assert!(!TxFlags::contains(
            same_spk.protocol_flags,
            TxFlags::COINJOIN
        ));

        // Only 4 inputs -> NOT COINJOIN
        let not_cj = parse_raw_tx(&build_legacy_tx(
            4,
            &[100_000, 100_000, 100_000, 100_000, 100_000],
            true,
        ))
        .expect("parse 4-in tx");
        assert!(!TxFlags::contains(not_cj.protocol_flags, TxFlags::COINJOIN));

        // 5 inputs + unequal outputs -> NOT COINJOIN
        let unequal = parse_raw_tx(&build_legacy_tx(
            5,
            &[100_000, 100_001, 100_002, 100_003, 100_004],
            true,
        ))
        .expect("parse unequal tx");
        assert!(!TxFlags::contains(
            unequal.protocol_flags,
            TxFlags::COINJOIN
        ));

        // 5 inputs + 5 distinct equal outputs + OP_RETURN -> NOT COINJOIN
        let mut with_opret = build_legacy_tx(
            5,
            &[100_000, 100_000, 100_000, 100_000, 100_000],
            true,
        );
        // Strip locktime, bump out_count from 5 -> 6, append OP_RETURN output, re-add locktime.
        with_opret.truncate(with_opret.len() - 4);
        let out_count_pos = 4 + 1 + 5 * (32 + 4 + 1 + 4);
        with_opret[out_count_pos] = 6;
        with_opret.extend_from_slice(&0u64.to_le_bytes());
        with_opret.push(4);
        with_opret.extend_from_slice(&[0x6a, 0x02, 0x68, 0x69]);
        with_opret.extend_from_slice(&0u32.to_le_bytes());
        let opret_tx = parse_raw_tx(&with_opret).expect("parse op_return tx");
        assert!(!TxFlags::contains(
            opret_tx.protocol_flags,
            TxFlags::COINJOIN
        ));

        // 5 inputs + 25 distinct outputs (1:5 batch payout ratio) -> NOT COINJOIN
        let mut batch_vals = vec![100_000u64; 5];
        for i in 0..20u64 {
            batch_vals.push(50_000 + i);
        }
        let batch_tx = parse_raw_tx(&build_legacy_tx(5, &batch_vals, true))
            .expect("parse batch payout");
        assert!(!TxFlags::contains(
            batch_tx.protocol_flags,
            TxFlags::COINJOIN
        ));
    }
}
