//! SSR-only authoritative in-memory state owner for Heartbeat Phase 2 sync.
//!
//! [`HeartbeatStore`] wraps [`HeartbeatMirror`] behind a fast in-memory
//! `std::sync::RwLock` so the server and every connected client run the exact
//! same deterministic state reducer. The lock is strictly in-memory: it is
//! never held across RPC, SQLite, network I/O, or snapshot JSON serialization.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, RwLock, RwLockReadGuard, RwLockWriteGuard};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use axum::body::Bytes;
use tokio::sync::broadcast;
use uuid::Uuid;

use super::block_template::{
    build_next_block_projection, BlockMatchTracker, GreedyAncestorPacker,
    MempoolDag, ProjectionOpsSummary, StashedDagNode, DEFAULT_TX_WEIGHT_BUDGET,
};
use super::heartbeat_sync::{
    ApplyOutcome, CanonicalBlock, CompactTx, Coverage, DeltaKind,
    HeartbeatDelta, HeartbeatMirror, HeartbeatSnapshot, NodeMempoolAggregate,
    ResyncRequired, TxLookupStatus, TxMetadataHydration, PROTOCOL_VERSION,
};
use super::rpc::VerboseMempoolEntry;

/// Maximum number of sequenced deltas retained in the in-memory replay buffer.
pub const MAX_REPLAY_EVENTS: usize = 10_000;

/// Approximate memory cap (in bytes) for the in-memory replay buffer so a burst
/// of large `BlockInclusion` frames cannot exhaust droplet RAM.
pub const MAX_REPLAY_BYTES: usize = 16 * 1024 * 1024;

/// Maximum number of deltas replayed inline to a single reconnecting SSE client.
/// Clients further behind receive `resync_required` so they fetch the pre-compressed
/// snapshot instead of pinning multi-megabyte replay slices in slow connections.
pub const MAX_SUBSCRIBER_REPLAY_EVENTS: usize = 1_500;

/// Maximum total serialized bytes replayed inline to a single reconnecting SSE client.
pub const MAX_SUBSCRIBER_REPLAY_BYTES: usize = 2 * 1024 * 1024;

/// Capacity of the live broadcast channel fanning deltas and resync signals out
/// to connected SSE subscribers.
pub const LIVE_CHANNEL_CAPACITY: usize = 4_096;

/// Maximum combined `added + removed` count applied incrementally on a
/// checkpoint before rotating `stream_epoch` and requesting a full resync.
pub const CHECKPOINT_RESET_DIFF_THRESHOLD: usize = 1_000;

/// Maximum age of a cached serialized snapshot while its `seq` remains inside
/// the replay window. Callers catch up seamlessly via `/heartbeat/v2?after=seq`.
pub const SNAPSHOT_CACHE_TTL: Duration = Duration::from_secs(30);

/// Soft age after which a served cache hit triggers an asynchronous background
/// refresh (stale-while-revalidate) so visitors rarely wait on cold gzip builds.
pub const SNAPSHOT_CACHE_SOFT_TTL: Duration = Duration::from_secs(8);

/// Maximum delta lag allowed for a cached snapshot before rebuilding, keeping
/// post-snapshot SSE catch-up replay fast (<5ms).
pub const MAX_CACHED_SNAPSHOT_LAG: u64 = 500;

/// Soft lag threshold that triggers background stale-while-revalidate refresh.
const SOFT_CACHED_SNAPSHOT_LAG: u64 = 150;

/// Generate a compact 12-hex-char (48-bit random) stream epoch identifier,
/// saving 48 bytes per SSE frame compared to a 36-char hyphenated UUID while
/// remaining collision-free across decades of restarts.
fn new_stream_epoch() -> String {
    format!("{:012x}", Uuid::new_v4().as_u128() & 0xffff_ffff_ffff)
}

/// Pre-serialized SSE delta shared across the replay buffer and every connected
/// `/heartbeat/v2` SSE subscriber so JSON encoding and SSE ID formatting happen
/// once per delta instead of once per client.
///
/// Stores only `(seq, sse_id, json)` without retaining the structured
/// `HeartbeatDelta` tree, roughly halving replay-buffer RAM and doubling the
/// effective 16 MB replay window.
#[derive(Clone, Debug)]
pub struct SerializedDelta {
    pub seq: u64,
    pub sse_id: Arc<str>,
    pub json: Arc<str>,
}

impl SerializedDelta {
    /// Extract the stream epoch prefix from `sse_id` (`"<epoch>:<seq>"`) with
    /// zero extra storage or allocation.
    #[inline]
    pub fn stream_epoch(&self) -> &str {
        self.sse_id.split(':').next().unwrap_or("")
    }
}

#[cfg(test)]
impl SerializedDelta {
    pub(crate) fn parsed_delta(&self) -> HeartbeatDelta {
        serde_json::from_str(&self.json)
            .expect("SerializedDelta json is always valid HeartbeatDelta")
    }
}

/// In-memory Heartbeat health metrics surfaced by `GET /api/stats/health`.
#[derive(Clone, Debug, serde::Serialize)]
pub struct HeartbeatHealthSummary {
    pub initialized: bool,
    pub coverage: &'static str,
    pub member_count: usize,
    pub seq: u64,
    pub last_tx_age_secs: Option<u64>,
}

/// Pre-serialized `resync_required` SSE payload shared across live subscribers.
#[derive(Clone, Debug)]
pub struct SerializedResync {
    pub resync: ResyncRequired,
    pub json: Arc<str>,
}

impl std::ops::Deref for SerializedResync {
    type Target = ResyncRequired;

    fn deref(&self) -> &Self::Target {
        &self.resync
    }
}

impl SerializedResync {
    fn new(resync: ResyncRequired) -> Arc<Self> {
        let json: Arc<str> = serde_json::to_string(&resync)
            .unwrap_or_else(|_| "{}".to_string())
            .into();
        Arc::new(Self { resync, json })
    }
}

/// Event fanned out to connected `/heartbeat/v2` SSE streams.
#[derive(Clone, Debug)]
pub enum StoreEvent {
    Delta(Arc<SerializedDelta>),
    Resync(Arc<SerializedResync>),
}

/// Immutable serialized snapshot payload shared across concurrent visitors.
///
/// Carries raw UTF-8 JSON plus pre-compressed `brotli` (q4) and `gzip` (q6)
/// copies built once on `spawn_blocking` so concurrent visitors and
/// thundering-herd resyncs skip per-request Tower compression CPU completely.
#[derive(Clone, Debug)]
pub struct SerializedSnapshot {
    pub snapshot_id: String,
    pub stream_epoch: String,
    pub seq: u64,
    pub json: Bytes,
    pub gzip: Bytes,
    pub brotli: Bytes,
    pub built_at: Instant,
    /// Cumulative `StoreInner::replay_total_bytes` at snapshot capture so
    /// `can_reuse_cached` can verify replay byte lag stays within
    /// `MAX_SUBSCRIBER_REPLAY_BYTES` in O(1).
    replay_bytes_at: u64,
    /// `StoreInner::snapshot_invalidation_gen` at snapshot capture so an
    /// in-flight `warm_snapshot_async()` started before a block inclusion or
    /// reorg can never overwrite a post-block cache invalidation.
    invalidation_gen: u64,
}

/// Result of an atomic replay-to-live subscription attempt.
#[derive(Debug)]
pub enum SubscribeResult {
    Stream {
        replay: Vec<Arc<SerializedDelta>>,
        live_rx: broadcast::Receiver<Arc<StoreEvent>>,
        last_replayed: u64,
    },
    Resync(ResyncRequired),
}

const STAGED_ENRICHMENT_CAP: usize = 2_048;
const STAGED_ENRICHMENT_TTL: Duration = Duration::from_secs(10);

struct StagedEnrichment {
    fee: u64,
    vsize: u32,
    weight: u32,
    value: u64,
    flags: u32,
    op_return_text: Option<String>,
    depends: Option<Vec<String>>,
    staged_at: Instant,
}

struct ReplayEntry {
    delta: Arc<SerializedDelta>,
    approx_bytes: usize,
}

struct StoreInner {
    mirror: HeartbeatMirror,
    stream_epoch: String,
    seq: u64,
    initialized: bool,
    node_observed_at: Option<u64>,
    replay: VecDeque<ReplayEntry>,
    replay_bytes: usize,
    /// Monotonic cumulative bytes pushed into `replay` during the current
    /// `stream_epoch`, enabling O(1) replay byte-lag checks in `can_reuse_cached`.
    replay_total_bytes: u64,
    /// Monotonic counter bumped whenever `snapshot_cache` is explicitly
    /// invalidated (block inclusion, block details, reorg, checkpoint reset)
    /// so an older in-flight background snapshot build cannot install stale bytes.
    snapshot_invalidation_gen: u64,
    /// Rolling 60-second window of live ZMQ tx arrival instants for Readings tx/s.
    arrival_times: VecDeque<Instant>,
    first_arrival_at: Option<Instant>,
    /// Bounded 10s staging buffer for `rawtx` enrichments that beat ZMQ
    /// `sequence A` by a few milliseconds; consumed immediately on `observe_add`
    /// without ever admitting or resurrecting non-members.
    staged_enrichments: std::collections::HashMap<String, StagedEnrichment>,
    staged_enrichment_order: VecDeque<String>,
    /// Server-side exact-weight mempool dependency graph for Block-1 template
    /// packing (`weight` and `depends` stay strictly server-side).
    dag: MempoolDag,
    /// Txids optimistically evicted from `dag` on ZMQ `sequence R` while
    /// awaiting the 500 ms `observe_remove` batch flush. Stores the evicted
    /// node snapshot (if enriched) so:
    ///   - in-flight `enrich_tx_with_dag` cannot resurrect an RBF-evicted tx,
    ///   - a fast `Remove -> Add` re-admission within 500 ms restores the node
    ///     (and its `depends` edges) losslessly into `dag`.
    pending_dag_removals:
        std::collections::HashMap<String, Option<StashedDagNode>>,
    /// Rolling 12-block empirical match tracker comparing pre-block projections
    /// against confirmed `BlockInclusion` txids.
    match_tracker: BlockMatchTracker,
    /// Most recent server-computed Block-1 included txid set (updated on every
    /// pack even when minor <2% churn suppresses an SSE delta).
    last_included_txids: HashSet<String>,
    /// Most recent server-computed contested-floor txid set.
    last_contested_floor_txids: HashSet<String>,
    /// `structural_epoch` at which `last_included_txids` was computed; cleared
    /// on block confirmation, reorg, or checkpoint reset so back-to-back blocks
    /// can never score against a stale pre-block template.
    last_included_structural_epoch: u64,
    /// Whether `last_included_txids` was built from a package-graph-seeded DAG
    /// (scoring before initial verbose seed would under-report accuracy).
    last_projection_package_aware: bool,
    /// Wall-clock unix timestamp when `last_included_txids` was computed, used
    /// to exclude post-projection arrivals from empirical match scoring.
    last_projection_computed_at: u64,
    /// `dag.generation()` at the last completed projection pack.
    last_projection_dag_gen: u64,
    /// True when the latest pack deferred a minor large-list exception diff
    /// under the 15s/20s coalesce window so an idle mempool still flushes cleanly.
    projection_deferred_flush: bool,
    /// Monotonic counter bumped on structural events (`apply_block_inclusion`,
    /// `disconnect_block`, and checkpoint resets) so an in-flight off-lock pack
    /// started before a block/reorg can never commit stale pre-block state.
    structural_epoch: u64,
    /// Monotonic broadcast projection generation counter.
    projection_gen: u64,
    /// Wall-clock duration of the latest template pack in milliseconds.
    last_projection_build_ms: u64,
}

/// Authoritative server-side owner of Heartbeat v2 state, replay buffer,
/// serialized snapshot cache, and live event fan-out.
pub struct HeartbeatStore {
    inner: RwLock<StoreInner>,
    /// Separate lock from `inner` so snapshot serialization runs completely
    /// outside any lock. Whenever both locks are acquired, `inner` is always
    /// locked before `snapshot_cache`.
    snapshot_cache: RwLock<Option<Arc<SerializedSnapshot>>>,
    /// Coalesces concurrent async snapshot cache-miss builds so a thundering
    /// herd after `resync_required` serializes the snapshot once. Never held
    /// while waiting on another async lock; `inner` and `snapshot_cache` are
    /// only briefly locked inside it.
    snapshot_build_lock: tokio::sync::Mutex<()>,
    live_tx: broadcast::Sender<Arc<StoreEvent>>,
    /// Wakes the background next-block projection worker immediately on block
    /// confirmation, reorg, checkpoint reset, or initial verbose DAG seed.
    projection_notify: Arc<tokio::sync::Notify>,
    /// Set on `disconnect_block` so the reconcile loop performs a one-shot
    /// verbose DAG refresh to restore stripped parent edges on re-admitted txs.
    reorg_dag_refresh_pending: AtomicBool,
    max_replay_events: usize,
    max_replay_bytes: usize,
}

impl Default for HeartbeatStore {
    fn default() -> Self {
        Self::new()
    }
}

impl HeartbeatStore {
    /// Construct a fresh store in the `Unknown("uninitialized")` state at `seq = 0`.
    pub fn new() -> Self {
        Self::with_replay_limits(MAX_REPLAY_EVENTS, MAX_REPLAY_BYTES)
    }

    /// Construct a store with custom replay bounds (used by tests to exercise
    /// event-count and byte-budget eviction without large allocations).
    pub(crate) fn with_replay_limits(
        max_replay_events: usize,
        max_replay_bytes: usize,
    ) -> Self {
        let stream_epoch = new_stream_epoch();
        let now = now_unix_secs();
        let mut mirror = HeartbeatMirror::default();
        mirror
            .install_snapshot(HeartbeatSnapshot {
                protocol_version: PROTOCOL_VERSION,
                stream_epoch: stream_epoch.clone(),
                snapshot_id: Uuid::new_v4().to_string(),
                seq: 0,
                generated_at: now,
                node_observed_at: None,
                coverage: Coverage::default(),
                node_mempool: None,
                pending_blocks: Vec::new(),
                recent_blocks: Vec::new(),
                recent_confirmations: Vec::new(),
                next_block: None,
                transactions: Vec::new(),
            })
            .expect("initial HeartbeatSnapshot is always valid");

        let (live_tx, _) = broadcast::channel(LIVE_CHANNEL_CAPACITY);

        Self {
            inner: RwLock::new(StoreInner {
                mirror,
                stream_epoch,
                seq: 0,
                initialized: false,
                node_observed_at: None,
                replay: VecDeque::new(),
                replay_bytes: 0,
                replay_total_bytes: 0,
                snapshot_invalidation_gen: 0,
                arrival_times: VecDeque::new(),
                first_arrival_at: None,
                staged_enrichments: std::collections::HashMap::new(),
                staged_enrichment_order: VecDeque::new(),
                dag: MempoolDag::new(),
                pending_dag_removals: std::collections::HashMap::new(),
                match_tracker: BlockMatchTracker::new(),
                last_included_txids: HashSet::new(),
                last_contested_floor_txids: HashSet::new(),
                last_included_structural_epoch: 0,
                last_projection_package_aware: false,
                last_projection_computed_at: 0,
                last_projection_dag_gen: 0,
                projection_deferred_flush: false,
                structural_epoch: 0,
                projection_gen: 0,
                last_projection_build_ms: 0,
            }),
            snapshot_cache: RwLock::new(None),
            snapshot_build_lock: tokio::sync::Mutex::new(()),
            live_tx,
            projection_notify: Arc::new(tokio::sync::Notify::new()),
            reorg_dag_refresh_pending: AtomicBool::new(false),
            max_replay_events,
            max_replay_bytes,
        }
    }

    fn read_inner(&self) -> RwLockReadGuard<'_, StoreInner> {
        self.inner.read().unwrap_or_else(|e| e.into_inner())
    }

    fn write_inner(&self) -> RwLockWriteGuard<'_, StoreInner> {
        self.inner.write().unwrap_or_else(|e| e.into_inner())
    }

    fn read_snapshot_cache(
        &self,
    ) -> RwLockReadGuard<'_, Option<Arc<SerializedSnapshot>>> {
        self.snapshot_cache
            .read()
            .unwrap_or_else(|e| e.into_inner())
    }

    fn write_snapshot_cache(
        &self,
    ) -> RwLockWriteGuard<'_, Option<Arc<SerializedSnapshot>>> {
        self.snapshot_cache
            .write()
            .unwrap_or_else(|e| e.into_inner())
    }

    /// Return the current `(stream_epoch, seq)` revision.
    pub fn current_revision(&self) -> (String, u64) {
        let inner = self.read_inner();
        (inner.stream_epoch.clone(), inner.seq)
    }

    /// Whether at least one authoritative checkpoint has been installed.
    pub fn is_initialized(&self) -> bool {
        self.read_inner().initialized
    }

    /// Lightweight health summary for `GET /api/stats/health` (strictly in-memory).
    pub fn health_summary(&self) -> HeartbeatHealthSummary {
        let inner = self.read_inner();
        let coverage = match inner.mirror.coverage() {
            Coverage::Complete => "complete",
            Coverage::Partial { .. } => "partial",
            Coverage::Unknown { .. } => "unknown",
        };
        let member_count = inner.mirror.members().len();
        let last_tx_age_secs =
            inner.arrival_times.back().map(|t| t.elapsed().as_secs());
        HeartbeatHealthSummary {
            initialized: inner.initialized,
            coverage,
            member_count,
            seq: inner.seq,
            last_tx_age_secs,
        }
    }

    /// True when at least one pending block was observed within `max_wait_secs`
    /// and has not yet received its `BlockInclusion` delta (`height.is_none()`).
    ///
    /// Used by the shadow sequence task to avoid running a `getrawmempool`
    /// checkpoint ahead of an in-flight `getblock_txids` call, which would
    /// otherwise strip mined transactions via `checkpoint_reset` before
    /// `apply_block_inclusion` can record their confirmations and animate their
    /// absorption into the block spike.
    pub fn has_pending_inclusion(
        &self,
        now_secs: u64,
        max_wait_secs: u64,
    ) -> bool {
        let inner = self.read_inner();
        inner.mirror.pending_blocks().iter().any(|b| {
            b.height.is_none()
                && now_secs.saturating_sub(b.observed_at) < max_wait_secs
        })
    }

    /// Look up a single transaction's status against current mempool membership
    /// and retained recent confirmations.
    pub fn lookup_tx(&self, txid: &str) -> TxLookupStatus {
        self.read_inner().mirror.lookup_tx(txid)
    }

    /// Whether `flush_persist_batch` should write an unconfirmed `mempool_txs` /
    /// `notable_txs` row for `txid` (D2).
    ///
    /// Suppresses writes only when the mirror is initialized AND proves `txid`
    /// already confirmed or is definitively absent under `Coverage::Complete`
    /// without a staged `rawtx` enrichment awaiting `sequence A`. This keeps
    /// ghost confirmed rows out while avoiding silent drops during `rawtx`/
    /// `sequence` races and post-block `Coverage::Partial` windows.
    pub fn should_persist_unconfirmed(&self, txid: &str) -> bool {
        let inner = self.read_inner();
        if !inner.initialized {
            return true;
        }
        match inner.mirror.lookup_tx(txid) {
            TxLookupStatus::Unconfirmed(_) => true,
            TxLookupStatus::Confirmed { .. }
            | TxLookupStatus::Replaced { .. } => false,
            TxLookupStatus::Absent { coverage } => {
                !coverage.is_complete()
                    || inner.staged_enrichments.contains_key(txid)
            }
        }
    }

    fn can_reuse_cached(
        cached: &SerializedSnapshot,
        inner: &StoreInner,
    ) -> bool {
        if cached.stream_epoch != inner.stream_epoch {
            return false;
        }
        if cached.invalidation_gen != inner.snapshot_invalidation_gen {
            return false;
        }
        if cached.built_at.elapsed() >= SNAPSHOT_CACHE_TTL {
            return false;
        }
        if cached.seq == inner.seq {
            return true;
        }
        if cached.seq > inner.seq {
            return false;
        }
        if inner.seq - cached.seq > MAX_CACHED_SNAPSHOT_LAG {
            return false;
        }
        if inner
            .replay_total_bytes
            .saturating_sub(cached.replay_bytes_at)
            > MAX_SUBSCRIBER_REPLAY_BYTES as u64
        {
            return false;
        }
        let Some(first_needed) = cached.seq.checked_add(1) else {
            return false;
        };
        inner
            .replay
            .front()
            .is_some_and(|entry| entry.delta.seq <= first_needed)
    }

    fn cached_snapshot_with_lag(
        &self,
    ) -> Option<(Arc<SerializedSnapshot>, u64, u64)> {
        let inner = self.read_inner();
        let cache = self.read_snapshot_cache();
        cache
            .as_ref()
            .filter(|cached| Self::can_reuse_cached(cached, &inner))
            .map(|cached| {
                let seq_lag = inner.seq.saturating_sub(cached.seq);
                let bytes_lag = inner
                    .replay_total_bytes
                    .saturating_sub(cached.replay_bytes_at);
                (Arc::clone(cached), seq_lag, bytes_lag)
            })
    }

    fn cached_snapshot(&self) -> Option<Arc<SerializedSnapshot>> {
        self.cached_snapshot_with_lag().map(|(snap, _, _)| snap)
    }

    fn clone_snapshot_for_serialization(
        &self,
    ) -> (HeartbeatSnapshot, Vec<(CompactTx, u64)>, u64, u64) {
        let inner = self.read_inner();
        let (snapshot, ranked) = inner
            .mirror
            .to_snapshot_unsorted_with_ranks(
                Uuid::new_v4().to_string(),
                now_unix_secs(),
                inner.node_observed_at,
            )
            .expect("HeartbeatStore mirror is always initialized");
        (
            snapshot,
            ranked,
            inner.replay_total_bytes,
            inner.snapshot_invalidation_gen,
        )
    }

    fn serialize_snapshot_with_guard(
        (mut snapshot, ranked_txs, replay_bytes_at, invalidation_gen): (
            HeartbeatSnapshot,
            Vec<(CompactTx, u64)>,
            u64,
            u64,
        ),
        abort_if_stale: Option<&Self>,
    ) -> Option<Arc<SerializedSnapshot>> {
        use std::io::Write as _;

        // Canonical `(first_seen, order_rank, txid)` sort runs off-lock (inside
        // `spawn_blocking` for async callers) so ZMQ writers never stall behind
        // a 50k-tx sort while same-second peel chains keep ZMQ admission order.
        snapshot.transactions =
            HeartbeatMirror::sort_ranked_transactions(ranked_txs);
        // Trim older already-revealed blocks from the HTTP wire payload while
        // keeping the latest confirmed block (plus any matching pending blocks)
        // intact for resync harvest & regtest checks. The server mirror keeps
        // the full 10k confirmation ring for `/api/stats/heartbeat/tx/{txid}`.
        if snapshot.recent_confirmations.len() > 1 {
            let max_height = snapshot
                .recent_confirmations
                .iter()
                .map(|c| c.height)
                .max()
                .unwrap_or(0);
            let pending_hashes: HashSet<&str> = snapshot
                .pending_blocks
                .iter()
                .map(|b| b.hash.as_str())
                .collect();
            snapshot.recent_confirmations.retain(|c| {
                c.height == max_height
                    || pending_hashes.contains(c.hash.as_str())
            });
        }
        // Bail before running expensive JSON/gzip/brotli compression when a
        // background warm build has already been superseded by a block or
        // checkpoint invalidation.
        if let Some(store) = abort_if_stale {
            if store.read_inner().snapshot_invalidation_gen != invalidation_gen
            {
                return None;
            }
        }
        let mut json_vec = serde_json::to_vec(&snapshot)
            .expect("HeartbeatSnapshot serialization is infallible");
        json_vec.shrink_to_fit();
        if let Some(store) = abort_if_stale {
            if store.read_inner().snapshot_invalidation_gen != invalidation_gen
            {
                return None;
            }
        }
        let mut gz = flate2::write::GzEncoder::new(
            Vec::with_capacity(json_vec.len() / 3),
            flate2::Compression::new(6),
        );
        let gzip = if gz.write_all(&json_vec).is_ok() {
            gz.finish()
                .map(|mut v| {
                    v.shrink_to_fit();
                    Bytes::from(v)
                })
                .unwrap_or_default()
        } else {
            Bytes::new()
        };
        if let Some(store) = abort_if_stale {
            if store.read_inner().snapshot_invalidation_gen != invalidation_gen
            {
                return None;
            }
        }
        let brotli = {
            let mut br_out = Vec::with_capacity(json_vec.len() / 4);
            let ok = {
                let mut br =
                    brotli::CompressorWriter::new(&mut br_out, 4096, 4, 22);
                br.write_all(&json_vec).is_ok()
            };
            if ok {
                br_out.shrink_to_fit();
                Bytes::from(br_out)
            } else {
                Bytes::new()
            }
        };
        Some(Arc::new(SerializedSnapshot {
            snapshot_id: snapshot.snapshot_id,
            stream_epoch: snapshot.stream_epoch,
            seq: snapshot.seq,
            json: Bytes::from(json_vec),
            gzip,
            brotli,
            built_at: Instant::now(),
            replay_bytes_at,
            invalidation_gen,
        }))
    }

    fn serialize_snapshot(
        input: (HeartbeatSnapshot, Vec<(CompactTx, u64)>, u64, u64),
    ) -> Arc<SerializedSnapshot> {
        Self::serialize_snapshot_with_guard(input, None)
            .expect("unguarded snapshot serialization always succeeds")
    }

    /// Store `serialized` into `snapshot_cache` if still reusable. Returns
    /// `true` when `serialized`'s `invalidation_gen` is still current (so a
    /// background warm build does not need to retry), or `false` when a
    /// block/checkpoint invalidation bumped `snapshot_invalidation_gen` while
    /// compression was in flight.
    fn store_snapshot_if_usable(
        &self,
        serialized: &Arc<SerializedSnapshot>,
    ) -> bool {
        let inner = self.read_inner();
        let gen_current =
            serialized.invalidation_gen == inner.snapshot_invalidation_gen;
        if Self::can_reuse_cached(serialized, &inner) {
            let mut cache = self.write_snapshot_cache();
            let should_store = cache.as_ref().is_none_or(|existing| {
                !Self::can_reuse_cached(existing, &inner)
                    || existing.seq < serialized.seq
                    || (existing.seq == serialized.seq
                        && serialized.built_at > existing.built_at)
            });
            if should_store {
                *cache = Some(Arc::clone(serialized));
            }
        }
        gen_current
    }

    /// Return a shared immutable serialized snapshot, coalescing concurrent
    /// cache-miss rebuilds and running both snapshot cloning and JSON/gzip/br
    /// serialization on `spawn_blocking` so Tokio worker threads never block
    /// on large mempool snapshots.
    ///
    /// A cached snapshot is reused across subsequent deltas while its
    /// `stream_epoch` and invalidation generation match, its age is within
    /// [`SNAPSHOT_CACHE_TTL`], and its lag remains within both event-count and
    /// byte-budget replay limits so `/heartbeat/v2` can catch callers up cleanly.
    pub async fn snapshot_async(self: &Arc<Self>) -> Arc<SerializedSnapshot> {
        if let Some(cached) = self.cached_snapshot() {
            return cached;
        }

        let _build_guard = self.snapshot_build_lock.lock().await;
        if let Some(cached) = self.cached_snapshot() {
            return cached;
        }

        let store = Arc::clone(self);
        let serialized = tokio::task::spawn_blocking(move || {
            let snapshot = store.clone_snapshot_for_serialization();
            Self::serialize_snapshot(snapshot)
        })
        .await
        .expect("snapshot serialization task panicked");

        self.store_snapshot_if_usable(&serialized);
        serialized
    }

    /// Return a cached pre-compressed snapshot immediately when valid (within
    /// [`SNAPSHOT_CACHE_TTL`] and [`MAX_CACHED_SNAPSHOT_LAG`]), triggering a
    /// coalesced background refresh when past the soft TTL/lag thresholds so
    /// subsequent visitors also get sub-millisecond TTFB.
    pub async fn snapshot_async_swr(
        self: &Arc<Self>,
    ) -> Arc<SerializedSnapshot> {
        if let Some((cached, lag, bytes_lag)) = self.cached_snapshot_with_lag()
        {
            if lag > 0
                && (cached.built_at.elapsed() >= SNAPSHOT_CACHE_SOFT_TTL
                    || lag >= SOFT_CACHED_SNAPSHOT_LAG
                    || bytes_lag >= (MAX_SUBSCRIBER_REPLAY_BYTES as u64) / 2)
            {
                self.warm_snapshot_async();
            }
            return cached;
        }
        self.snapshot_async().await
    }

    /// Trigger a non-blocking, coalesced background snapshot build and store it
    /// into `snapshot_cache`. No-ops if a build is already in flight. If a
    /// block/checkpoint invalidation fires mid-build, aborts before expensive
    /// gzip/brotli compression and retries once so the post-block pre-warm is
    /// not dropped by a `try_lock()` collision.
    pub fn warm_snapshot_async(self: &Arc<Self>) {
        let store = Arc::clone(self);
        tokio::spawn(async move {
            let Ok(_build_guard) = store.snapshot_build_lock.try_lock() else {
                return;
            };
            for _attempt in 0..2 {
                let store_for_build = Arc::clone(&store);
                match tokio::task::spawn_blocking(move || {
                    let snapshot =
                        store_for_build.clone_snapshot_for_serialization();
                    Self::serialize_snapshot_with_guard(
                        snapshot,
                        Some(&store_for_build),
                    )
                })
                .await
                {
                    Ok(Some(serialized)) => {
                        if store.store_snapshot_if_usable(&serialized) {
                            break;
                        }
                        // Invalidated mid-compression; retry once against the
                        // fresh state while holding `_build_guard`.
                        continue;
                    }
                    Ok(None) => {
                        // Superseded mid-build before compression; retry once
                        // against the fresh state while holding `_build_guard`.
                        continue;
                    }
                    Err(e) => {
                        tracing::error!(
                            "Background heartbeat snapshot warm task failed: {e}"
                        );
                        break;
                    }
                }
            }
        });
    }

    /// Synchronous snapshot helper used by non-async tests.
    pub fn snapshot(&self) -> Arc<SerializedSnapshot> {
        if let Some(cached) = self.cached_snapshot() {
            return cached;
        }

        let snapshot = self.clone_snapshot_for_serialization();
        let serialized = Self::serialize_snapshot(snapshot);
        self.store_snapshot_if_usable(&serialized);
        serialized
    }

    /// Atomically subscribe to live events and collect any missing replay
    /// deltas after `(epoch, after)`.
    ///
    /// Subscribes to `live_tx` before reading `replay` while holding the read
    /// lock so no delta published concurrently can slip between replay and live
    /// handoff.
    pub fn subscribe_from(
        &self,
        epoch: Option<&str>,
        after: Option<u64>,
    ) -> SubscribeResult {
        let inner = self.read_inner();
        let live_rx = self.live_tx.subscribe();

        if epoch != Some(inner.stream_epoch.as_str()) {
            return SubscribeResult::Resync(ResyncRequired {
                protocol_version: PROTOCOL_VERSION,
                stream_epoch: inner.stream_epoch.clone(),
                reason: "epoch_mismatch".to_string(),
                latest_seq: inner.seq,
            });
        }

        let Some(cursor) = after else {
            return SubscribeResult::Resync(ResyncRequired {
                protocol_version: PROTOCOL_VERSION,
                stream_epoch: inner.stream_epoch.clone(),
                reason: "missing_cursor".to_string(),
                latest_seq: inner.seq,
            });
        };

        if cursor == inner.seq {
            return SubscribeResult::Stream {
                replay: Vec::new(),
                live_rx,
                last_replayed: cursor,
            };
        }

        if cursor > inner.seq {
            return SubscribeResult::Resync(ResyncRequired {
                protocol_version: PROTOCOL_VERSION,
                stream_epoch: inner.stream_epoch.clone(),
                reason: "cursor_ahead".to_string(),
                latest_seq: inner.seq,
            });
        }

        let Some(first_needed) = cursor.checked_add(1) else {
            return SubscribeResult::Resync(ResyncRequired {
                protocol_version: PROTOCOL_VERSION,
                stream_epoch: inner.stream_epoch.clone(),
                reason: "cursor_expired".to_string(),
                latest_seq: inner.seq,
            });
        };

        let Some(front) = inner.replay.front() else {
            return SubscribeResult::Resync(ResyncRequired {
                protocol_version: PROTOCOL_VERSION,
                stream_epoch: inner.stream_epoch.clone(),
                reason: "cursor_expired".to_string(),
                latest_seq: inner.seq,
            });
        };

        if front.delta.seq > first_needed {
            return SubscribeResult::Resync(ResyncRequired {
                protocol_version: PROTOCOL_VERSION,
                stream_epoch: inner.stream_epoch.clone(),
                reason: "cursor_expired".to_string(),
                latest_seq: inner.seq,
            });
        }

        let start_idx = (first_needed - front.delta.seq) as usize;
        let needed_events = inner.replay.len().saturating_sub(start_idx);
        if needed_events > MAX_SUBSCRIBER_REPLAY_EVENTS {
            return SubscribeResult::Resync(ResyncRequired {
                protocol_version: PROTOCOL_VERSION,
                stream_epoch: inner.stream_epoch.clone(),
                reason: "replay_too_large".to_string(),
                latest_seq: inner.seq,
            });
        }

        let mut total_bytes: usize = 0;
        let mut replay = Vec::with_capacity(needed_events);
        for entry in inner.replay.iter().skip(start_idx) {
            total_bytes = total_bytes.saturating_add(entry.approx_bytes);
            if total_bytes > MAX_SUBSCRIBER_REPLAY_BYTES {
                return SubscribeResult::Resync(ResyncRequired {
                    protocol_version: PROTOCOL_VERSION,
                    stream_epoch: inner.stream_epoch.clone(),
                    reason: "replay_too_large".to_string(),
                    latest_seq: inner.seq,
                });
            }
            replay.push(Arc::clone(&entry.delta));
        }

        debug_assert_eq!(replay.first().map(|d| d.seq), Some(first_needed));
        debug_assert_eq!(replay.last().map(|d| d.seq), Some(inner.seq));

        SubscribeResult::Stream {
            replay,
            live_rx,
            last_replayed: inner.seq,
        }
    }

    /// Immediately drop a ZMQ-removed txid from the server projection DAG
    /// before the 500 ms SSE `MembershipRemove` batch flushes so RBF-replaced
    /// parents are never double-counted alongside their replacement.
    ///
    /// Stashes the evicted DAG metadata in `pending_dag_removals` so an
    /// in-flight `enrich_tx_with_dag` cannot resurrect it during the 500 ms
    /// window, while a fast `Remove -> Add` re-admission restores it losslessly.
    pub fn remove_from_dag(&self, txid: &str) {
        let mut inner = self.write_inner();
        let snap = inner.dag.snapshot_node(txid);
        if snap.is_some() || inner.dag.has_children(txid) {
            inner.dag.remove_txids(&[txid.to_string()]);
        }
        if inner.pending_dag_removals.len() >= 4_096 {
            inner.pending_dag_removals.clear();
        }
        match inner.pending_dag_removals.entry(txid.to_string()) {
            std::collections::hash_map::Entry::Occupied(mut occ) => {
                // Never overwrite an already-stashed `Some(StashedDagNode)`
                // with `None` on duplicate `remove_from_dag` calls.
                if snap.is_some() {
                    *occ.get_mut() = snap;
                }
            }
            std::collections::hash_map::Entry::Vacant(vac) => {
                vac.insert(snap);
            }
        }
    }

    /// Admit a mempool transaction observed via ZMQ `sequence` `A`.
    pub fn observe_add(&self, txid: String, first_seen: u64) {
        let mut inner = self.write_inner();
        let pending_removed = inner.pending_dag_removals.remove(&txid);
        if inner.mirror.has_tx(&txid) {
            // Fast `Remove -> Add` within the 500 ms batch window: `mirror`
            // still holds the tx, so restore its evicted DAG node + edges now
            // instead of leaving it permanently missing from `inner.dag`.
            if let Some(stashed) = pending_removed {
                if let Some(mut node) = stashed {
                    // Drop any parent that left the mempool or is itself
                    // pending removal during the 500 ms window so we never
                    // recreate dangling reverse `children` edges.
                    let StoreInner {
                        ref mirror,
                        ref pending_dag_removals,
                        ref mut dag,
                        ..
                    } = *inner;
                    node.depends.retain(|p| {
                        mirror.has_tx(p)
                            && !pending_dag_removals.contains_key(p)
                    });
                    dag.restore_stashed(txid, node);
                } else {
                    let existing_meta =
                        inner.mirror.get_tx(&txid).and_then(|existing| {
                            let fee = existing.fee?;
                            let vsize = existing.vsize?;
                            (vsize > 0).then_some((
                                fee,
                                vsize,
                                existing.first_seen,
                            ))
                        });
                    if let Some((fee, vsize, fs)) = existing_meta {
                        inner.dag.upsert(txid, fee, vsize, 0, fs, None);
                    }
                }
            }
            return;
        }
        let now_inst = Instant::now();
        if inner.first_arrival_at.is_none() {
            inner.first_arrival_at = Some(now_inst);
        }
        inner.arrival_times.push_back(now_inst);
        let cutoff = Duration::from_secs(60);
        while inner
            .arrival_times
            .front()
            .is_some_and(|t| now_inst.saturating_duration_since(*t) > cutoff)
        {
            inner.arrival_times.pop_front();
        }
        let staged = inner.staged_enrichments.remove(&txid).filter(|s| {
            now_inst.saturating_duration_since(s.staged_at)
                <= STAGED_ENRICHMENT_TTL
        });
        self.emit_delta_locked(
            &mut inner,
            first_seen,
            DeltaKind::MembershipAdd {
                txid: txid.clone(),
                first_seen,
            },
        );
        if let Some(s) = staged {
            let now = now_unix_secs();
            if s.vsize > 0 {
                inner.dag.upsert(
                    txid.clone(),
                    s.fee,
                    s.vsize,
                    s.weight,
                    first_seen,
                    s.depends,
                );
            }
            self.emit_delta_locked(
                &mut inner,
                now,
                DeltaKind::TxDetails {
                    txid,
                    fee: s.fee,
                    vsize: s.vsize,
                    value: Some(s.value),
                    flags: s.flags,
                    op_return_text: s.op_return_text,
                    first_seen: None,
                },
            );
        }
    }

    /// Live transaction arrival rate (tx/s) over the trailing 60-second window.
    /// Returns `None` until ZMQ has observed arrivals for at least 3 seconds.
    pub fn arrival_rate_tx_per_sec(&self) -> Option<f64> {
        let inner = self.read_inner();
        let first = inner.first_arrival_at?;
        let now = Instant::now();
        let elapsed = now.saturating_duration_since(first).as_secs_f64();
        if elapsed < 3.0 {
            return None;
        }
        let cutoff = Duration::from_secs(60);
        let count = inner
            .arrival_times
            .iter()
            .rev()
            .take_while(|t| now.saturating_duration_since(**t) <= cutoff)
            .count();
        let window = elapsed.min(60.0);
        Some((count as f64 / window * 10.0).round() / 10.0)
    }

    /// Remove a batch of non-block departed transactions observed via ZMQ
    /// `sequence` `R`. Skips empty batches or txids not currently tracked.
    pub fn observe_remove(&self, mut txids: Vec<String>) {
        if txids.is_empty() {
            return;
        }
        let mut inner = self.write_inner();
        for txid in &txids {
            inner.pending_dag_removals.remove(txid.as_str());
        }
        txids.retain(|txid| inner.mirror.has_tx(txid));
        if txids.is_empty() {
            return;
        }
        inner.dag.remove_txids(&txids);
        let now = now_unix_secs();
        self.emit_delta_locked(
            &mut inner,
            now,
            DeltaKind::MembershipRemove { txids },
        );
    }

    /// Attach fee/vsize/value/notable details from ZMQ `rawtx`.
    ///
    /// Strictly details-only: if `txid` is not yet a member (e.g. `rawtx` beat
    /// ZMQ `sequence A` by a few milliseconds), stage the enrichment in a tiny
    /// bounded 10s buffer for `observe_add` to consume without ever admitting
    /// or resurrecting non-members.
    pub fn enrich_tx(
        &self,
        txid: String,
        fee: u64,
        vsize: u32,
        value: u64,
        flags: u32,
        op_return_text: Option<String>,
    ) {
        self.enrich_tx_with_dag(
            txid,
            fee,
            vsize,
            value,
            flags,
            op_return_text,
            0,
            None,
        );
    }

    /// Attach fee/vsize/value/notable details plus server-side exact `weight`
    /// and unconfirmed `depends` edges for the next-block template DAG.
    #[allow(clippy::too_many_arguments)]
    pub fn enrich_tx_with_dag(
        &self,
        txid: String,
        fee: u64,
        vsize: u32,
        value: u64,
        flags: u32,
        op_return_text: Option<String>,
        weight: u32,
        depends: Option<Vec<String>>,
    ) {
        let mut inner = self.write_inner();
        let Some(existing) = inner.mirror.get_tx(&txid).cloned() else {
            let now_inst = Instant::now();
            // Opportunistically evict expired front entries to keep the staging
            // map tiny even during bursty traffic.
            while let Some(front_id) = inner.staged_enrichment_order.front() {
                let expired =
                    inner.staged_enrichments.get(front_id).is_none_or(|e| {
                        now_inst.saturating_duration_since(e.staged_at)
                            > STAGED_ENRICHMENT_TTL
                    });
                if expired {
                    if let Some(old_id) =
                        inner.staged_enrichment_order.pop_front()
                    {
                        inner.staged_enrichments.remove(&old_id);
                    }
                } else {
                    break;
                }
            }
            let (prev_staged_flags, prev_weight, prev_depends) =
                match inner.staged_enrichments.get(&txid) {
                    Some(s) => (s.flags, s.weight, s.depends.clone()),
                    None => (0, 0, None),
                };
            let entry = StagedEnrichment {
                fee,
                vsize,
                weight: if weight > 0 { weight } else { prev_weight },
                value,
                flags: prev_staged_flags | flags,
                op_return_text,
                depends: depends.or(prev_depends),
                staged_at: now_inst,
            };
            if inner
                .staged_enrichments
                .insert(txid.clone(), entry)
                .is_none()
            {
                inner.staged_enrichment_order.push_back(txid);
                while inner.staged_enrichments.len() > STAGED_ENRICHMENT_CAP {
                    if let Some(evicted) =
                        inner.staged_enrichment_order.pop_front()
                    {
                        inner.staged_enrichments.remove(&evicted);
                    } else {
                        break;
                    }
                }
            }
            return;
        };
        if vsize > 0 {
            if let Some(slot) = inner.pending_dag_removals.get_mut(&txid) {
                // Tx is awaiting its 500 ms `observe_remove` flush: update the
                // stashed entry instead of resurrecting it in `inner.dag`.
                let (prev_deps, prev_children, prev_weight) = slot
                    .as_ref()
                    .map(|n| (n.depends.clone(), n.children.clone(), n.weight))
                    .unwrap_or_default();
                let next_deps = depends.unwrap_or(prev_deps);
                let next_weight = if weight > 0 { weight } else { prev_weight };
                *slot = Some(StashedDagNode {
                    fee,
                    vsize,
                    weight: next_weight,
                    first_seen: existing.first_seen,
                    depends: next_deps,
                    children: prev_children,
                });
            } else {
                inner.dag.upsert(
                    txid.clone(),
                    fee,
                    vsize,
                    weight,
                    existing.first_seen,
                    depends,
                );
            }
        }
        let merged_flags = existing.flags | flags;
        if existing.fee == Some(fee)
            && existing.vsize == Some(vsize)
            && existing.value == Some(value)
            && merged_flags == existing.flags
            && (op_return_text.is_none()
                || existing.op_return_text == op_return_text)
        {
            return;
        }
        let now = now_unix_secs();
        self.emit_delta_locked(
            &mut inner,
            now,
            DeltaKind::TxDetails {
                txid,
                fee,
                vsize,
                value: Some(value),
                flags: merged_flags,
                op_return_text,
                first_seen: None,
            },
        );
    }

    /// Record a newly observed block hash before its inclusion list or summary
    /// lands. Idempotent for hashes already pending or canonical.
    pub fn observe_block(&self, hash: String, observed_at: u64) {
        let mut inner = self.write_inner();
        if inner.mirror.pending_blocks().iter().any(|b| b.hash == hash)
            || inner.mirror.recent_blocks().iter().any(|b| b.hash == hash)
        {
            return;
        }
        self.emit_delta_locked(
            &mut inner,
            observed_at,
            DeltaKind::BlockObserved { hash, observed_at },
        );
    }

    /// Publish exact transaction inclusion for an accepted block hash.
    /// Scores the pre-block next-block projection before removing confirmed
    /// transactions from the mirror and DAG, invalidates `snapshot_cache`, and
    /// wakes the background projection worker immediately.
    pub fn apply_block_inclusion(
        &self,
        hash: String,
        height: u64,
        txids: Vec<String>,
    ) {
        {
            let mut inner = self.write_inner();
            // Live ZMQ `sequence` transitions `Complete -> Partial("block_connected")`
            // immediately on `Notification::Connect` before `accepted_ids()` calls
            // `apply_block_inclusion`, so both `Complete` and `"block_connected"`
            // represent an intact pre-block mempool window eligible for scoring.
            let coverage_scorable = match inner.mirror.coverage() {
                Coverage::Complete => true,
                Coverage::Partial { reason } => reason == "block_connected",
                Coverage::Unknown { .. } => false,
            };
            // Score ONLY when the stored pre-block projection was built from a
            // package-aware DAG on this exact structural_epoch (prevents
            // back-to-back blocks from scoring Block N+1 against Block N's
            // already-mined template).
            if inner.initialized
                && coverage_scorable
                && inner.last_projection_package_aware
                && inner.last_included_structural_epoch
                    == inner.structural_epoch
                && !inner.last_included_txids.is_empty()
            {
                let last_computed_at = inner.last_projection_computed_at;
                let StoreInner {
                    ref mirror,
                    ref dag,
                    ref mut match_tracker,
                    ref last_included_txids,
                    ref last_contested_floor_txids,
                    ..
                } = *inner;
                if let Some(sample) = match_tracker.record_block(
                    &hash,
                    height,
                    &txids,
                    |id| {
                        dag.contains(id)
                            && mirror.get_tx(id).is_some_and(|tx| {
                                tx.first_seen <= last_computed_at
                            })
                    },
                    last_included_txids,
                    last_contested_floor_txids,
                ) {
                    tracing::info!(
                        height = sample.height,
                        known = sample.mined_known,
                        unknown = sample.mined_unknown,
                        exact_bps = sample.exact_match_bps,
                        floor_bps = sample.match_bps,
                        "Heartbeat next-block projection scored against mined block"
                    );
                }
            }
            // Invalidate the scored pre-block template immediately so a rapid
            // follow-up block cannot reuse stale pre-block sets.
            inner.last_included_txids.clear();
            inner.last_contested_floor_txids.clear();
            inner.last_projection_package_aware = false;
            inner.structural_epoch = inner.structural_epoch.wrapping_add(1);
            // Honor the mirror's `observed_order <= cutoff` re-add fence so a
            // transaction re-admitted after `BlockObserved` is never stripped
            // from the projection DAG while remaining in `mirror`. Also include
            // unenriched parents with reverse `children` edges so mined parents
            // never leave dangling edges behind.
            let fenced_dag_removals: Vec<String> = txids
                .iter()
                .filter(|txid| {
                    let eligible =
                        inner.mirror.eligible_for_block_inclusion(&hash, txid);
                    if eligible {
                        inner.pending_dag_removals.remove(txid.as_str());
                    }
                    eligible
                        && (inner.dag.contains(txid.as_str())
                            || inner.dag.has_children(txid.as_str()))
                })
                .cloned()
                .collect();
            if !fenced_dag_removals.is_empty() {
                inner.dag.remove_txids(&fenced_dag_removals);
            }
            let now = now_unix_secs();
            self.emit_delta_locked(
                &mut inner,
                now,
                DeltaKind::BlockInclusion {
                    hash,
                    height,
                    txids,
                },
            );
            inner.snapshot_invalidation_gen =
                inner.snapshot_invalidation_gen.wrapping_add(1);
            *self.write_snapshot_cache() = None;
        }
        self.projection_notify.notify_one();
    }

    /// Publish canonical block measurements once `getblock` and `getblockstats`
    /// have completed. Invalidates `snapshot_cache` so visitors immediately see
    /// the finalized tip block without replaying a stale pre-block reveal.
    pub fn apply_block_details(&self, block: CanonicalBlock) {
        let mut inner = self.write_inner();
        let observed_at = now_unix_secs();
        self.emit_delta_locked(
            &mut inner,
            observed_at,
            DeltaKind::BlockDetails(block),
        );
        inner.snapshot_invalidation_gen =
            inner.snapshot_invalidation_gen.wrapping_add(1);
        *self.write_snapshot_cache() = None;
    }

    /// Retract a disconnected block hash (reorg), revoke its match sample if
    /// scored, schedule a one-shot verbose DAG refresh to restore stripped
    /// parent edges on re-admitted transactions, and invalidate `snapshot_cache`.
    pub fn disconnect_block(&self, hash: String) {
        {
            let mut inner = self.write_inner();
            if inner.match_tracker.revoke_block(&hash) {
                tracing::info!(
                    hash = %hash,
                    "Revoked orphaned block from Heartbeat next-block match tracker"
                );
            }
            inner.last_included_txids.clear();
            inner.last_contested_floor_txids.clear();
            inner.last_projection_package_aware = false;
            inner.structural_epoch = inner.structural_epoch.wrapping_add(1);
            let now = now_unix_secs();
            self.emit_delta_locked(
                &mut inner,
                now,
                DeltaKind::BlockDisconnected { hash },
            );
            inner.snapshot_invalidation_gen =
                inner.snapshot_invalidation_gen.wrapping_add(1);
            *self.write_snapshot_cache() = None;
        }
        self.reorg_dag_refresh_pending
            .store(true, Ordering::Release);
        self.projection_notify.notify_one();
    }

    /// Consume the one-shot flag indicating a reorg occurred and the reconcile
    /// loop should run a verbose DAG refresh to restore stripped parent edges.
    pub fn take_reorg_dag_refresh_pending(&self) -> bool {
        self.reorg_dag_refresh_pending.swap(false, Ordering::AcqRel)
    }

    /// Update mempool coverage status, emitting only when the status changes.
    pub fn set_coverage(&self, coverage: Coverage) {
        let mut inner = self.write_inner();
        if *inner.mirror.coverage() == coverage {
            return;
        }
        let now = now_unix_secs();
        self.emit_delta_locked(
            &mut inner,
            now,
            DeltaKind::CoverageChanged { coverage },
        );
    }

    /// Update node-reported aggregate mempool counters, skipping unchanged
    /// `(tx_count, vbytes, stale)` readings so frequent polling does not spam
    /// `MetricsUpdated` deltas.
    pub fn update_node_mempool(&self, agg: Option<NodeMempoolAggregate>) {
        let mut inner = self.write_inner();
        let unchanged = match (inner.mirror.node_mempool(), agg.as_ref()) {
            (None, None) => true,
            (Some(prev), Some(next)) => {
                prev.tx_count == next.tx_count
                    && prev.vbytes == next.vbytes
                    && prev.stale == next.stale
            }
            _ => false,
        };
        if unchanged {
            return;
        }
        let observed_at =
            agg.as_ref().map_or_else(now_unix_secs, |a| a.observed_at);
        if let Some(a) = &agg {
            inner.node_observed_at = Some(a.observed_at);
        }
        self.emit_delta_locked(
            &mut inner,
            observed_at,
            DeltaKind::MetricsUpdated { node_mempool: agg },
        );
    }

    /// Reconcile the store against an authoritative membership checkpoint.
    ///
    /// On initial bootstrap or when the symmetric difference exceeds
    /// [`CHECKPOINT_RESET_DIFF_THRESHOLD`], atomically replaces membership
    /// (preserving enriched details on surviving txids), rotates
    /// `stream_epoch`, clears the replay log, resets `seq = 1`, invalidates the
    /// snapshot cache, and notifies live subscribers with `ResyncRequired`.
    ///
    /// Otherwise emits minimal incremental `MembershipRemove`, `MembershipAdd`,
    /// and `CoverageChanged` deltas so connected clients stay synced without a
    /// reconnect.
    pub fn install_checkpoint(
        &self,
        members: &[&String],
        complete: bool,
        observed_at: u64,
    ) {
        self.install_checkpoint_with_hydration(
            members,
            complete,
            observed_at,
            &[],
        );
    }

    /// Reconcile the store against an authoritative membership checkpoint,
    /// applying optional details-only `initial_hydration` entries onto the
    /// checkpoint snapshot before installing and publishing on the reset path.
    pub fn install_checkpoint_with_hydration(
        &self,
        members: &[&String],
        complete: bool,
        observed_at: u64,
        initial_hydration: &[TxMetadataHydration],
    ) {
        let target_coverage = if complete {
            Coverage::Complete
        } else {
            Coverage::Partial {
                reason: "reconciling".to_string(),
            }
        };

        let mut inner = self.write_inner();

        let incoming_set: HashSet<&str> =
            members.iter().map(|s| s.as_str()).collect();

        let mut removed = Vec::new();
        for (txid, _) in inner.mirror.members() {
            if !incoming_set.contains(txid) {
                removed.push(txid.to_string());
            }
        }

        let mut added = Vec::new();
        for &txid in &incoming_set {
            if !inner.mirror.has_tx(txid) {
                added.push(txid.to_string());
            }
        }
        added.sort_unstable();

        let total_diff = added.len().saturating_add(removed.len());
        let must_reset =
            !inner.initialized || total_diff > CHECKPOINT_RESET_DIFF_THRESHOLD;

        if must_reset {
            let was_initial = !inner.initialized;
            let new_epoch = new_stream_epoch();

            let (mut snapshot, ranked) = inner
                .mirror
                .to_snapshot_unsorted_with_ranks(
                    Uuid::new_v4().to_string(),
                    now_unix_secs(),
                    Some(observed_at),
                )
                .expect("HeartbeatStore mirror is always initialized");
            snapshot.stream_epoch = new_epoch.clone();
            snapshot.seq = 1;
            snapshot.coverage = target_coverage;
            snapshot.node_observed_at = Some(observed_at);

            let mut surviving_by_id: HashMap<String, (CompactTx, u64)> = ranked
                .into_iter()
                .filter(|(tx, _)| incoming_set.contains(tx.txid.as_str()))
                .map(|(tx, rank)| (tx.txid.clone(), (tx, rank)))
                .collect();

            let mut tx_by_id: HashMap<&str, (CompactTx, u64)> =
                HashMap::with_capacity(incoming_set.len());
            for &txid in &incoming_set {
                let entry = surviving_by_id.remove(txid).unwrap_or_else(|| {
                    (CompactTx::pending(txid.to_string(), 0), 0)
                });
                tx_by_id.insert(txid, entry);
            }
            for entry in initial_hydration {
                if let Some((tx, _)) = tx_by_id.get_mut(entry.txid.as_str()) {
                    tx.apply_hydration(entry);
                }
            }
            snapshot.transactions = HeartbeatMirror::sort_ranked_transactions(
                tx_by_id.into_values().collect(),
            );
            // Never carry stale pre-checkpoint cutoffs/exception keys across a
            // reset epoch: the projection worker is woken immediately below and
            // broadcasts a fresh `NextBlockUpdated` against the new membership.
            snapshot.next_block = None;

            inner
                .mirror
                .install_snapshot(snapshot)
                .expect("generated checkpoint snapshot is valid");
            // Keep `dag` synchronized with the checkpoint membership while
            // preserving any exact `weight` / `depends` already seeded by
            // `getrawmempool true` or live ZMQ.
            {
                let StoreInner {
                    ref mirror,
                    ref mut dag,
                    ..
                } = *inner;
                dag.retain_members(&incoming_set);
                for (txid, tx) in mirror.members() {
                    if let (Some(fee), Some(vsize)) = (tx.fee, tx.vsize) {
                        if vsize > 0 && !dag.contains(txid) {
                            dag.upsert(
                                txid.to_string(),
                                fee,
                                vsize,
                                0,
                                tx.first_seen,
                                None,
                            );
                        }
                    }
                }
            }
            inner.stream_epoch = new_epoch.clone();
            inner.seq = 1;
            inner.initialized = true;
            inner.last_included_txids.clear();
            inner.last_contested_floor_txids.clear();
            inner.last_projection_package_aware = false;
            inner.structural_epoch = inner.structural_epoch.wrapping_add(1);
            inner.node_observed_at = Some(observed_at);
            inner.replay.clear();
            inner.replay_bytes = 0;
            inner.replay_total_bytes = 0;
            inner.pending_dag_removals.clear();
            inner.snapshot_invalidation_gen =
                inner.snapshot_invalidation_gen.wrapping_add(1);

            *self.write_snapshot_cache() = None;

            let resync = SerializedResync::new(ResyncRequired {
                protocol_version: PROTOCOL_VERSION,
                stream_epoch: new_epoch,
                reason: if was_initial {
                    "initial_checkpoint".to_string()
                } else {
                    "checkpoint_reset".to_string()
                },
                latest_seq: 1,
            });
            let _ = self.live_tx.send(Arc::new(StoreEvent::Resync(resync)));
            drop(inner);
            self.projection_notify.notify_one();
            return;
        }

        inner.node_observed_at = Some(observed_at);

        // Reconcile any optimistic `remove_from_dag` stashes against the
        // authoritative checkpoint membership (`heartbeat_shadow` clears
        // `store_removed` before calling us, so `observe_remove` will not fire
        // for those txids). Txids still present in `incoming_set` are restored
        // cleanly into `inner.dag`; departed ones are dropped.
        if !inner.pending_dag_removals.is_empty() {
            let drained = std::mem::take(&mut inner.pending_dag_removals);
            for (txid, stashed) in drained {
                if !incoming_set.contains(txid.as_str())
                    || inner.dag.contains(&txid)
                {
                    continue;
                }
                if let Some(mut node) = stashed {
                    node.depends.retain(|p| incoming_set.contains(p.as_str()));
                    inner.dag.restore_stashed(txid, node);
                } else {
                    let existing_meta =
                        inner.mirror.get_tx(&txid).and_then(|existing| {
                            let fee = existing.fee?;
                            let vsize = existing.vsize?;
                            (vsize > 0).then_some((
                                fee,
                                vsize,
                                existing.first_seen,
                            ))
                        });
                    if let Some((fee, vsize, fs)) = existing_meta {
                        inner.dag.upsert(txid, fee, vsize, 0, fs, None);
                    }
                }
            }
        }

        if !removed.is_empty() {
            inner.dag.remove_txids(&removed);
            self.emit_delta_locked(
                &mut inner,
                observed_at,
                DeltaKind::MembershipRemove { txids: removed },
            );
        }

        for txid in added {
            self.emit_delta_locked(
                &mut inner,
                observed_at,
                DeltaKind::MembershipAdd {
                    txid,
                    first_seen: 0,
                },
            );
        }

        if *inner.mirror.coverage() != target_coverage {
            self.emit_delta_locked(
                &mut inner,
                observed_at,
                DeltaKind::CoverageChanged {
                    coverage: target_coverage,
                },
            );
        }
    }

    /// Return up to `max_count` mempool member txids that are still missing
    /// `fee`/`vsize` details and have been waiting at least `min_age_secs`
    /// (giving the normal ZMQ `rawtx` enrichment path time to arrive first).
    ///
    /// Txids present in `exclude` (for example entries currently backing off
    /// after an RPC error) are skipped *before* applying `max_count` so a
    /// handful of unresolvable txids can never starve other pending members.
    pub fn unenriched_txids(
        &self,
        max_count: usize,
        min_age_secs: u64,
        now_secs: u64,
        exclude: &HashSet<String>,
    ) -> Vec<String> {
        if max_count == 0 {
            return Vec::new();
        }
        let inner = self.read_inner();
        if !inner.initialized || inner.mirror.pending_details_count() == 0 {
            return Vec::new();
        }
        inner
            .mirror
            .members()
            .filter(|(txid, tx)| {
                !exclude.contains(*txid)
                    && (tx.fee.is_none() || tx.vsize.is_none())
                    && (tx.first_seen == 0
                        || now_secs.saturating_sub(tx.first_seen)
                            >= min_age_secs)
            })
            .take(max_count)
            .map(|(txid, _)| txid.to_string())
            .collect()
    }

    /// Return up to `max_count` initialized mempool members that already have
    /// `fee`/`vsize` metadata but have not yet had their raw scripts parsed
    /// (`TxFlags::SCRIPT_PARSED == 0`).
    ///
    /// Skips txids in `exclude` before applying `max_count` so unresolvable
    /// entries never starve the rest of the backlog.
    pub fn unparsed_script_txids(
        &self,
        max_count: usize,
        exclude: &HashSet<String>,
    ) -> Vec<String> {
        if max_count == 0 {
            return Vec::new();
        }
        let inner = self.read_inner();
        if !inner.initialized {
            return Vec::new();
        }
        inner
            .mirror
            .members()
            .filter(|(txid, tx)| {
                !exclude.contains(*txid)
                    && tx.fee.is_some()
                    && tx.vsize.is_some_and(|v| v > 0)
                    && (tx.flags
                        & super::heartbeat_sync::TxFlags::SCRIPT_PARSED)
                        == 0
            })
            .take(max_count)
            .map(|(txid, _)| txid.to_string())
            .collect()
    }

    /// Details-only bulk metadata hydration for existing mempool members
    /// (for example from SQLite history or `getrawmempool(true)`).
    ///
    /// Strictly details-only: never admits membership for unknown txids.
    /// Returns the number of distinct members whose metadata changed.
    ///
    /// Small updates (`<= 256` members on an initialized store whose updated
    /// members all carry `fee` and `vsize`) emit incremental
    /// `DeltaKind::TxDetails` frames without rotating `stream_epoch`.
    /// Larger bulk hydrations (`> 256` members) on an initialized store update
    /// the mirror in place, clear `snapshot_cache`, and always rotate
    /// `stream_epoch` (`seq = 1`) with
    /// `ResyncRequired { reason: "metadata_hydrated" }` so resuming clients
    /// cannot replay across an unlogged bulk mutation.
    pub fn hydrate_details(&self, entries: &[TxMetadataHydration]) -> usize {
        if entries.is_empty() {
            return 0;
        }
        let mut inner = self.write_inner();
        self.hydrate_details_locked(&mut inner, entries, true)
    }

    fn hydrate_details_locked(
        &self,
        inner: &mut StoreInner,
        entries: &[TxMetadataHydration],
        upsert_dag: bool,
    ) -> usize {
        let mut updated_count = 0usize;
        let mut updated_txids: Vec<String> = Vec::new();
        let mut seen_updated: HashSet<String> = HashSet::new();

        for entry in entries {
            if inner.mirror.hydrate_member_details(entry) {
                if updated_count <= 256 {
                    if seen_updated.insert(entry.txid.clone()) {
                        updated_count += 1;
                        if updated_count <= 256 {
                            updated_txids.push(entry.txid.clone());
                        } else {
                            // Exceeded incremental delta threshold: drop
                            // per-txid allocations immediately so bulk seed
                            // does not clone 100k txid strings twice.
                            updated_txids.clear();
                            updated_txids.shrink_to_fit();
                            seen_updated.clear();
                            seen_updated.shrink_to_fit();
                        }
                    }
                } else {
                    updated_count += 1;
                }
            }
            if upsert_dag {
                let hydrated_meta =
                    inner.mirror.get_tx(&entry.txid).and_then(|tx| {
                        let fee = tx.fee?;
                        let vsize = tx.vsize?;
                        (vsize > 0).then_some((fee, vsize, tx.first_seen))
                    });
                if let Some((fee, vsize, first_seen)) = hydrated_meta {
                    if let Some(slot) =
                        inner.pending_dag_removals.get_mut(&entry.txid)
                    {
                        let (prev_deps, prev_children, prev_weight) = slot
                            .as_ref()
                            .map(|n| {
                                (
                                    n.depends.clone(),
                                    n.children.clone(),
                                    n.weight,
                                )
                            })
                            .unwrap_or_default();
                        *slot = Some(StashedDagNode {
                            fee,
                            vsize,
                            weight: prev_weight,
                            first_seen,
                            depends: prev_deps,
                            children: prev_children,
                        });
                    } else {
                        inner.dag.upsert(
                            entry.txid.clone(),
                            fee,
                            vsize,
                            0,
                            first_seen,
                            None,
                        );
                    }
                }
            }
        }

        if updated_count == 0 {
            return 0;
        }

        let can_emit_deltas = inner.initialized
            && updated_count <= 256
            && updated_txids.iter().all(|txid| {
                inner
                    .mirror
                    .get_tx(txid)
                    .is_some_and(|tx| tx.fee.is_some() && tx.vsize.is_some())
            });

        if can_emit_deltas {
            let now = now_unix_secs();
            for txid in updated_txids {
                if let Some(tx) = inner.mirror.get_tx(&txid).cloned() {
                    if let (Some(fee), Some(vsize)) = (tx.fee, tx.vsize) {
                        self.emit_delta_locked(
                            inner,
                            now,
                            DeltaKind::TxDetails {
                                txid,
                                fee,
                                vsize,
                                value: tx.value,
                                flags: tx.flags,
                                op_return_text: tx.op_return_text,
                                first_seen: (tx.first_seen > 0)
                                    .then_some(tx.first_seen),
                            },
                        );
                    }
                }
            }
            // Keep `snapshot_cache` valid: every updated member was emitted as a
            // sequenced `TxDetails` delta into `replay`, so clients downloading
            // the cached snapshot catch up seamlessly via `/heartbeat/v2` replay.
            return updated_count;
        }

        inner.snapshot_invalidation_gen =
            inner.snapshot_invalidation_gen.wrapping_add(1);
        *self.write_snapshot_cache() = None;
        if inner.initialized {
            let new_epoch = new_stream_epoch();
            inner.mirror.reset_revision(new_epoch.clone(), 1);
            inner.stream_epoch = new_epoch.clone();
            inner.seq = 1;
            inner.replay.clear();
            inner.replay_bytes = 0;
            inner.replay_total_bytes = 0;

            let resync = SerializedResync::new(ResyncRequired {
                protocol_version: PROTOCOL_VERSION,
                stream_epoch: new_epoch,
                reason: "metadata_hydrated".to_string(),
                latest_seq: 1,
            });
            let _ = self.live_tx.send(Arc::new(StoreEvent::Resync(resync)));
        }

        updated_count
    }

    fn hydrate_dag_from_verbose_locked(
        inner: &mut StoreInner,
        entries: &[VerboseMempoolEntry],
        mark_seeded: bool,
    ) -> (usize, bool) {
        let initialized = inner.initialized;
        let StoreInner {
            ref mirror,
            ref mut dag,
            ref mut pending_dag_removals,
            ..
        } = *inner;
        let was_seeded = dag.is_package_graph_seeded();
        let mut updated = 0usize;
        let mut changed = false;
        for entry in entries {
            if entry.vsize == 0 {
                continue;
            }
            if initialized && !mirror.has_tx(&entry.txid) {
                continue;
            }
            let first_seen = if entry.time > 0 {
                entry.time
            } else {
                mirror.get_tx(&entry.txid).map_or(0, |t| t.first_seen)
            };
            if let Some(slot) = pending_dag_removals.get_mut(&entry.txid) {
                let prev_children = slot
                    .as_ref()
                    .map(|n| n.children.clone())
                    .unwrap_or_default();
                *slot = Some(StashedDagNode {
                    fee: entry.fee,
                    vsize: entry.vsize,
                    weight: entry.weight,
                    first_seen,
                    depends: entry.depends.clone(),
                    children: prev_children,
                });
                updated += 1;
                continue;
            }
            if dag.upsert(
                entry.txid.clone(),
                entry.fee,
                entry.vsize,
                entry.weight,
                first_seen,
                Some(entry.depends.clone()),
            ) {
                changed = true;
            }
            updated += 1;
        }
        if mark_seeded && (!entries.is_empty() || mirror.tx_count() == 0) {
            dag.mark_package_graph_seeded();
            if !was_seeded {
                changed = true;
            }
        }
        (updated, changed)
    }

    /// Combined single-lock hydration for boot seed and verbose backfill:
    /// applies mirror metadata details and exact DAG `weight`/`depends` under
    /// one write lock, skipping redundant weight-0 DAG upserts and waking the
    /// projection worker only when the DAG actually changed.
    pub fn hydrate_details_and_dag(
        &self,
        hydration: &[TxMetadataHydration],
        entries: &[VerboseMempoolEntry],
        mark_seeded: bool,
    ) -> (usize, usize) {
        let (hydrated, dag_updated, dag_changed) = {
            let mut inner = self.write_inner();
            let h = if hydration.is_empty() {
                0
            } else {
                self.hydrate_details_locked(&mut inner, hydration, false)
            };
            let (d, changed) = Self::hydrate_dag_from_verbose_locked(
                &mut inner,
                entries,
                mark_seeded,
            );
            (h, d, changed)
        };
        if dag_changed {
            self.projection_notify.notify_one();
        }
        (hydrated, dag_updated)
    }

    /// Incrementally OR new flag bits (e.g. live `TxFlags::PACKAGE*` parent
    /// propagation) onto already-tracked or staged transactions WITHOUT ever
    /// rotating `stream_epoch`.
    ///
    /// - Priced members (`fee.is_some() && vsize.is_some()`) emit a normal
    ///   sequenced `DeltaKind::TxDetails` frame (so connected, replaying, and
    ///   cached-snapshot clients all receive the merged flags).
    /// - Pending members (`fee.is_none() || vsize.is_none()`) have their flags
    ///   merged in place on the mirror; when their own `enrich_tx` arrives
    ///   milliseconds later it emits `existing.flags | flags` so clients stay
    ///   in exact parity without a disruptive epoch resync.
    /// - Staged (pre-`sequence A`) entries have their flags ORed in place so
    ///   `observe_add` delivers them immediately upon membership admission.
    pub fn propagate_tx_flags(&self, updates: &[(String, u32)]) -> usize {
        if updates.is_empty() {
            return 0;
        }
        let mut inner = self.write_inner();
        let now = now_unix_secs();
        let mut updated = 0usize;

        for (txid, add_flags) in updates {
            let add_flags = *add_flags;
            if add_flags == 0 {
                continue;
            }
            if let Some(tx) = inner.mirror.get_tx(txid).cloned() {
                let merged_flags = tx.flags | add_flags;
                if merged_flags == tx.flags {
                    continue;
                }
                if let (Some(fee), Some(vsize)) = (tx.fee, tx.vsize) {
                    self.emit_delta_locked(
                        &mut inner,
                        now,
                        DeltaKind::TxDetails {
                            txid: txid.clone(),
                            fee,
                            vsize,
                            value: tx.value,
                            flags: merged_flags,
                            op_return_text: tx.op_return_text,
                            first_seen: (tx.first_seen > 0)
                                .then_some(tx.first_seen),
                        },
                    );
                } else {
                    let _ = inner.mirror.hydrate_member_details(
                        &TxMetadataHydration {
                            txid: txid.clone(),
                            first_seen: None,
                            fee: None,
                            vsize: None,
                            value: None,
                            flags: add_flags,
                            op_return_text: None,
                        },
                    );
                }
                updated += 1;
            } else if let Some(staged) = inner.staged_enrichments.get_mut(txid)
            {
                let merged = staged.flags | add_flags;
                if merged != staged.flags {
                    staged.flags = merged;
                    updated += 1;
                }
            }
        }
        updated
    }

    /// Populate exact `weight` and `depends` edges in the server-side
    /// [`MempoolDag`] from a `getrawmempool true` pass (`VerboseMempoolEntry`).
    ///
    /// Safe in any boot order: before `initialized == true`, all entries seed
    /// the DAG so `install_checkpoint_with_hydration` retains surviving members
    /// with full package edges intact; once initialized, only current mirror
    /// members are updated.
    pub fn hydrate_dag_from_verbose(
        &self,
        entries: &[VerboseMempoolEntry],
        mark_seeded: bool,
    ) -> usize {
        let (updated, changed) = {
            let mut inner = self.write_inner();
            Self::hydrate_dag_from_verbose_locked(
                &mut inner,
                entries,
                mark_seeded,
            )
        };
        if changed {
            self.projection_notify.notify_one();
        }
        updated
    }

    /// Upsert exact `(txid, fee, vsize, weight, depends)` entries for current
    /// mirror members (used by the pending-detail repair loop).
    pub fn upsert_dag_entries(
        &self,
        entries: &[(String, u64, u32, u32, Vec<String>)],
    ) -> usize {
        if entries.is_empty() {
            return 0;
        }
        let mut inner = self.write_inner();
        let StoreInner {
            ref mirror,
            ref mut dag,
            ..
        } = *inner;
        let mut updated = 0usize;
        for (txid, fee, vsize, weight, depends) in entries {
            if *vsize == 0 {
                continue;
            }
            let Some(tx) = mirror.get_tx(txid) else {
                continue;
            };
            dag.upsert(
                txid.clone(),
                *fee,
                *vsize,
                *weight,
                tx.first_seen,
                Some(depends.clone()),
            );
            updated += 1;
        }
        updated
    }

    /// Shared notifier woken immediately on block confirmations, reorgs,
    /// checkpoint resets, and verbose DAG seeds.
    pub fn projection_notify(&self) -> Arc<tokio::sync::Notify> {
        Arc::clone(&self.projection_notify)
    }

    /// Recompute the Block-1 template projection off-lock and broadcast
    /// `DeltaKind::NextBlockUpdated` when `force_emit` is true or the new
    /// projection differs materially from the previous broadcast.
    ///
    /// Returns `true` when a new `NextBlockUpdated` delta was emitted.
    pub fn recompute_next_block_projection(&self, force_emit: bool) -> bool {
        let (
            snapshot,
            dag_gen,
            snap_structural_epoch,
            next_proj_gen,
            recent_match,
        ) = {
            let inner = self.read_inner();
            if !inner.initialized {
                return false;
            }
            let deferred_due = inner.projection_deferred_flush
                && inner.mirror.next_block_projection().is_some_and(|prev| {
                    let prev_exc = prev.total_exception_count();
                    let coalesce_secs = if prev_exc > 1_000 { 20 } else { 15 };
                    now_unix_secs()
                        >= prev.computed_at.saturating_add(coalesce_secs)
                });
            if !force_emit
                && !deferred_due
                && inner.dag.generation() == inner.last_projection_dag_gen
                && inner.mirror.next_block_projection().is_some()
            {
                return false;
            }
            let (floor_bps, _, blocks) = inner.match_tracker.rolling_summary();
            (
                inner.dag.snapshot(),
                inner.dag.generation(),
                inner.structural_epoch,
                inner.projection_gen.saturating_add(1),
                (floor_bps, blocks),
            )
        };

        // Pack completely outside any lock (typically 2-8 ms for 50k txs).
        let t0 = Instant::now();
        let computed_at = now_unix_secs();
        let built = build_next_block_projection(
            &GreedyAncestorPacker,
            &snapshot,
            next_proj_gen,
            computed_at,
            DEFAULT_TX_WEIGHT_BUDGET,
            recent_match,
        );
        let elapsed_ms = t0.elapsed().as_millis().min(u64::MAX as u128) as u64;

        let mut inner = self.write_inner();
        if !inner.initialized || inner.structural_epoch != snap_structural_epoch
        {
            // A block confirmation, reorg, or checkpoint reset landed while we
            // packed off-lock; discard this stale pre-event result cleanly.
            return false;
        }
        inner.last_projection_dag_gen = dag_gen;
        inner.last_projection_build_ms = elapsed_ms;
        inner.last_included_txids = built.included_txids;
        inner.last_contested_floor_txids = built.contested_floor_txids;
        inner.last_included_structural_epoch = snap_structural_epoch;
        inner.last_projection_package_aware = built.projection.package_aware;
        inner.last_projection_computed_at = computed_at;

        let prev_proj = inner.mirror.next_block_projection();
        let should_emit = force_emit
            || prev_proj.is_none_or(|prev| {
                built.projection.is_materially_different(prev)
            });
        if !should_emit {
            inner.projection_deferred_flush = prev_proj.is_some_and(|prev| {
                built.projection.all_exceptions_differ(prev)
                    || built.projection.any_cutoff_differs(prev)
            });
            return false;
        }

        inner.projection_deferred_flush = false;
        inner.projection_gen = next_proj_gen;
        self.emit_delta_locked(
            &mut inner,
            computed_at,
            DeltaKind::NextBlockUpdated {
                projection: Box::new(built.projection),
            },
        );
        true
    }

    /// Snapshot of server-side next-block projection health and empirical
    /// rolling block-match accuracy for `/ops` and Prometheus `/metrics`.
    pub fn projection_ops_summary(&self) -> ProjectionOpsSummary {
        let inner = self.read_inner();
        let (rolling_match_bps, rolling_exact_match_bps, rolling_blocks) =
            inner.match_tracker.rolling_summary();
        let last_sample = inner.match_tracker.last_sample();
        let (
            ready,
            projected_tx_count,
            projected_vbytes,
            cutoff_sat_per_vb_x100,
            cutoff_contested,
            included_exceptions,
            excluded_exceptions,
        ) = match inner.mirror.next_block_projection() {
            Some(p) => (
                true,
                p.projected_tx_count,
                p.projected_vbytes,
                (p.cutoff_sat_per_vb() * 100.0).round().max(0.0) as u32,
                p.cutoff_contested,
                p.included_exceptions.len() + p.included_tail_exceptions.len(),
                p.excluded_exceptions.len() + p.excluded_tail_exceptions.len(),
            ),
            None => (false, 0, 0, 0, false, 0, 0),
        };
        ProjectionOpsSummary {
            ready,
            package_aware: inner.dag.is_package_graph_seeded(),
            dag_nodes: inner.dag.node_count(),
            dag_edges: inner.dag.edge_count(),
            last_build_ms: inner.last_projection_build_ms,
            projected_tx_count,
            projected_vbytes,
            cutoff_sat_per_vb_x100,
            cutoff_contested,
            included_exceptions,
            excluded_exceptions,
            rolling_match_bps,
            rolling_exact_match_bps,
            rolling_blocks,
            last_block_height: last_sample.map(|s| s.height),
            last_block_match_bps: last_sample.map(|s| s.match_bps),
        }
    }

    fn emit_delta_locked(
        &self,
        inner: &mut StoreInner,
        observed_at: u64,
        kind: DeltaKind,
    ) {
        let next_seq = inner
            .seq
            .checked_add(1)
            .expect("heartbeat store sequence number exhausted");

        let delta = HeartbeatDelta {
            protocol_version: PROTOCOL_VERSION,
            stream_epoch: inner.stream_epoch.clone(),
            seq: next_seq,
            observed_at,
            kind,
        };

        let sse_id: Arc<str> =
            format!("{}:{}", delta.stream_epoch, delta.seq).into();
        let json: Arc<str> = serde_json::to_string(&delta)
            .expect("HeartbeatDelta serialization is infallible")
            .into();
        let approx_bytes =
            std::mem::size_of::<SerializedDelta>() + sse_id.len() + json.len();

        let outcome = inner.mirror.apply_delta_discard_effects(delta);
        debug_assert_eq!(
            outcome,
            ApplyOutcome::Applied,
            "server mirror must always apply its own sequenced delta"
        );
        inner.seq = next_seq;

        let arc_delta = Arc::new(SerializedDelta {
            seq: next_seq,
            sse_id,
            json,
        });

        inner.replay.push_back(ReplayEntry {
            delta: Arc::clone(&arc_delta),
            approx_bytes,
        });
        inner.replay_bytes = inner.replay_bytes.saturating_add(approx_bytes);
        inner.replay_total_bytes =
            inner.replay_total_bytes.saturating_add(approx_bytes as u64);

        while !inner.replay.is_empty()
            && (inner.replay.len() > self.max_replay_events
                || inner.replay_bytes > self.max_replay_bytes)
        {
            if let Some(evicted) = inner.replay.pop_front() {
                inner.replay_bytes =
                    inner.replay_bytes.saturating_sub(evicted.approx_bytes);
            }
        }

        // Send while holding the write lock so `subscribe_from` (which takes
        // the read lock and calls `live_tx.subscribe()` first) sees a strict
        // total order between `replay` and `live_rx`.
        let _ = self.live_tx.send(Arc::new(StoreEvent::Delta(arc_delta)));
    }
}

fn now_unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stats::heartbeat_sync::TxFlags;

    fn hex_id(seed: u64) -> String {
        format!("{seed:064x}")
    }

    #[test]
    fn enrich_tx_never_admits_non_member() {
        let store = HeartbeatStore::new();
        let txid = hex_id(1);
        let (_, seq_before) = store.current_revision();

        store.enrich_tx(
            txid.clone(),
            1_000,
            141,
            50_000,
            TxFlags::WHALE,
            Some("ghost".to_string()),
        );

        let (_, seq_after) = store.current_revision();
        assert_eq!(seq_before, seq_after);
        assert!(matches!(
            store.lookup_tx(&txid),
            TxLookupStatus::Absent { .. }
        ));
    }

    #[test]
    fn snapshot_cache_reuses_within_replay_window_and_invalidates_on_expiry_or_epoch(
    ) {
        // Replay cap = 2 so we can test both in-window reuse and replay expiry.
        let store = HeartbeatStore::with_replay_limits(2, MAX_REPLAY_BYTES);
        let s1 = store.snapshot();
        let s2 = store.snapshot();
        assert!(Arc::ptr_eq(&s1, &s2));
        assert_eq!(s1.json.as_ptr(), s2.json.as_ptr());

        // Subsequent deltas within the replay window and TTL reuse `s1`,
        // because a client fetching `s1` can replay from `s1.seq` via `/v2`.
        store.observe_add(hex_id(1), 1_700_000_001);
        store.observe_add(hex_id(2), 1_700_000_002);
        let s3 = store.snapshot();
        assert!(Arc::ptr_eq(&s1, &s3));
        assert!(matches!(
            store.subscribe_from(Some(&s3.stream_epoch), Some(s3.seq)),
            SubscribeResult::Stream { ref replay, .. } if replay.len() == 2
        ));

        // A third delta evicts `s1.seq + 1` from the 2-event replay buffer:
        // cache must miss and rebuild at the latest seq.
        store.observe_add(hex_id(3), 1_700_000_003);
        let s4 = store.snapshot();
        assert!(!Arc::ptr_eq(&s1, &s4));
        assert_eq!(s4.seq, 3);

        // An epoch reset via initial checkpoint must invalidate the cache.
        let tx = hex_id(4);
        store.install_checkpoint(&[&tx], true, 1_700_000_004);
        let s5 = store.snapshot();
        assert!(!Arc::ptr_eq(&s4, &s5));
        assert_ne!(s4.stream_epoch, s5.stream_epoch);
        assert_eq!(s5.seq, 1);
    }

    #[tokio::test]
    async fn snapshot_async_coalesces_concurrent_misses() {
        let store = Arc::new(HeartbeatStore::new());
        let tx = hex_id(1);
        store.install_checkpoint(&[&tx], true, 1_700_000_000);

        let mut tasks = Vec::new();
        for _ in 0..16 {
            let store = Arc::clone(&store);
            tasks.push(tokio::spawn(
                async move { store.snapshot_async().await },
            ));
        }

        let mut results = Vec::with_capacity(tasks.len());
        for task in tasks {
            results.push(task.await.expect("snapshot task"));
        }
        for snap in &results[1..] {
            assert!(
                Arc::ptr_eq(&results[0], snap),
                "concurrent cache misses must share one serialized snapshot"
            );
        }
    }

    #[tokio::test]
    async fn snapshot_async_swr_serves_cached_and_refreshes_past_soft_lag() {
        let store = Arc::new(HeartbeatStore::new());
        let tx0 = hex_id(1);
        store.install_checkpoint(&[&tx0], true, 1_700_000_000);

        // Warm cache at seq = 1.
        let s1 = store.snapshot_async_swr().await;
        assert_eq!(s1.seq, 1);

        // Advance past SOFT_CACHED_SNAPSHOT_LAG (150) but within MAX_CACHED_SNAPSHOT_LAG (500).
        for i in 0..(SOFT_CACHED_SNAPSHOT_LAG + 5) {
            store.observe_add(hex_id(i + 10), 1_700_000_001 + i);
        }
        // SWR serves the still-valid cached snapshot immediately (zero wait)
        // while kicking off an async background refresh.
        let s2 = store.snapshot_async_swr().await;
        assert!(Arc::ptr_eq(&s1, &s2));

        // Wait briefly for the spawned background refresh to land.
        for _ in 0..50 {
            let cur = store.snapshot_async_swr().await;
            if !Arc::ptr_eq(&s1, &cur) {
                assert!(cur.seq > s1.seq);
                return;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        panic!("expected SWR background refresh to replace stale snapshot");
    }

    #[test]
    fn block_transitions_invalidate_snapshot_cache_immediately() {
        let store = HeartbeatStore::new();
        let tx1 = hex_id(1);
        let tx2 = hex_id(2);
        store.install_checkpoint(&[&tx1, &tx2], true, 1_700_000_000);
        let s0 = store.snapshot();

        let blk_hash = hex_id(99);
        store.apply_block_inclusion(blk_hash.clone(), 900_000, vec![tx1]);
        let s1 = store.snapshot();
        assert!(
            !Arc::ptr_eq(&s0, &s1),
            "apply_block_inclusion must invalidate snapshot_cache"
        );

        store.apply_block_details(CanonicalBlock {
            height: 900_000,
            hash: blk_hash.clone(),
            timestamp: 1_700_000_010,
            tx_count: 1,
            total_fees: 1000,
            size: 500,
            weight: 2000,
            observed_at: 1_700_000_010,
            miner: None,
        });
        let s2 = store.snapshot();
        assert!(
            !Arc::ptr_eq(&s1, &s2),
            "apply_block_details must invalidate snapshot_cache"
        );

        store.disconnect_block(blk_hash);
        let s3 = store.snapshot();
        assert!(
            !Arc::ptr_eq(&s2, &s3),
            "disconnect_block must invalidate snapshot_cache"
        );
    }

    #[test]
    fn update_node_mempool_skips_unchanged_readings_regardless_of_observed_at()
    {
        let store = HeartbeatStore::new();
        let (_, seq0) = store.current_revision();

        // None -> None is a no-op.
        store.update_node_mempool(None);
        assert_eq!(store.current_revision().1, seq0);

        store.update_node_mempool(Some(NodeMempoolAggregate {
            tx_count: 100,
            vbytes: 50_000,
            observed_at: 1_700_000_001,
            stale: false,
        }));
        let seq1 = store.current_revision().1;
        assert_eq!(seq1, seq0 + 1);

        // Same (tx_count, vbytes, stale) with newer observed_at does not emit.
        store.update_node_mempool(Some(NodeMempoolAggregate {
            tx_count: 100,
            vbytes: 50_000,
            observed_at: 1_700_000_002,
            stale: false,
        }));
        assert_eq!(store.current_revision().1, seq1);

        // Changed stale flag emits.
        store.update_node_mempool(Some(NodeMempoolAggregate {
            tx_count: 100,
            vbytes: 50_000,
            observed_at: 1_700_000_003,
            stale: true,
        }));
        assert_eq!(store.current_revision().1, seq1 + 1);

        // Transition back to None emits.
        store.update_node_mempool(None);
        assert_eq!(store.current_revision().1, seq1 + 2);
    }

    #[test]
    fn checkpoint_preserves_details_on_reset_and_diffs_incrementally_when_small(
    ) {
        let store = HeartbeatStore::new();
        let tx1 = hex_id(1);
        let tx2 = hex_id(2);
        let tx3 = hex_id(3);

        // Pre-checkpoint observation + enrichment of tx1.
        store.observe_add(tx1.clone(), 1_700_000_000);
        store.enrich_tx(
            tx1.clone(),
            2_500,
            200,
            100_000,
            TxFlags::FEE_OUTLIER,
            None,
        );
        let (initial_epoch, _) = store.current_revision();

        // First checkpoint always resets epoch and preserves tx1's details.
        let initial_members = [&tx1, &tx2];
        store.install_checkpoint(&initial_members, true, 1_700_000_010);
        let (epoch_after_init, seq_after_init) = store.current_revision();
        assert_ne!(epoch_after_init, initial_epoch);
        assert_eq!(seq_after_init, 1);

        match store.lookup_tx(&tx1) {
            TxLookupStatus::Unconfirmed(tx) => {
                assert_eq!(tx.fee, Some(2_500));
                assert_eq!(tx.vsize, Some(200));
                assert_eq!(tx.flags, TxFlags::FEE_OUTLIER);
            }
            other => panic!("expected unconfirmed tx1, got {other:?}"),
        }

        // Small diff checkpoint (remove tx2, add tx3) stays on the same epoch.
        let next_members = [&tx1, &tx3];
        store.install_checkpoint(&next_members, true, 1_700_000_020);
        let (epoch_after_small, seq_after_small) = store.current_revision();
        assert_eq!(epoch_after_small, epoch_after_init);
        assert!(seq_after_small > seq_after_init);
        assert!(matches!(
            store.lookup_tx(&tx2),
            TxLookupStatus::Absent { .. }
        ));
        assert!(matches!(
            store.lookup_tx(&tx3),
            TxLookupStatus::Unconfirmed(_)
        ));
    }

    #[test]
    fn replay_buffer_enforces_event_and_byte_caps() {
        // Event cap = 3.
        let store = HeartbeatStore::with_replay_limits(3, MAX_REPLAY_BYTES);
        let (epoch, _) = store.current_revision();
        for i in 1..=5u64 {
            store.observe_add(hex_id(i), 1_700_000_000 + i);
        }
        // Only seqs 3, 4, 5 remain in replay: after=2 succeeds, after=1 expires.
        match store.subscribe_from(Some(&epoch), Some(2)) {
            SubscribeResult::Stream {
                replay,
                last_replayed,
                ..
            } => {
                let seqs: Vec<u64> = replay.iter().map(|d| d.seq).collect();
                assert_eq!(seqs, vec![3, 4, 5]);
                assert_eq!(last_replayed, 5);
            }
            other => panic!("expected replay stream, got {other:?}"),
        }
        match store.subscribe_from(Some(&epoch), Some(1)) {
            SubscribeResult::Resync(r) => {
                assert_eq!(r.reason, "cursor_expired");
                assert_eq!(r.latest_seq, 5);
            }
            other => panic!("expected resync, got {other:?}"),
        }

        // Byte cap = 1024 bytes: large BlockInclusion evicts earlier deltas.
        let byte_capped = HeartbeatStore::with_replay_limits(100, 1024);
        let (epoch_b, _) = byte_capped.current_revision();
        byte_capped.observe_add(hex_id(1), 100);
        let big_txids: Vec<String> = (10..30).map(hex_id).collect();
        byte_capped.apply_block_inclusion(hex_id(99), 900_000, big_txids);
        // The large BlockInclusion exceeds 1024 bytes on its own, so replay is
        // evicted and a reconnect from 0 cleanly requests a resync.
        assert!(matches!(
            byte_capped.subscribe_from(Some(&epoch_b), Some(0)),
            SubscribeResult::Resync(ResyncRequired { ref reason, .. })
                if reason == "cursor_expired"
        ));
    }

    #[test]
    fn mainnet_block_inclusion_before_checkpoint_avoids_reset_and_records_confirmations(
    ) {
        let store = HeartbeatStore::new();
        let initial_txids: Vec<String> = (1..=5_000u64).map(hex_id).collect();
        let initial_refs: Vec<&String> = initial_txids.iter().collect();
        store.install_checkpoint(&initial_refs, true, 1_700_000_000);

        let (epoch_before, seq_before) = store.current_revision();
        let mut live_rx = match store
            .subscribe_from(Some(&epoch_before), Some(seq_before))
        {
            SubscribeResult::Stream { live_rx, .. } => live_rx,
            other => panic!("expected live stream subscription, got {other:?}"),
        };

        let block_hash = hex_id(0xbb);
        let block_height = 900_000u64;
        let mined_txids: Vec<String> = initial_txids[..3_000].to_vec();

        store.observe_block(block_hash.clone(), 1_700_000_010);
        store.apply_block_inclusion(
            block_hash.clone(),
            block_height,
            mined_txids.clone(),
        );

        let new_txids: Vec<String> = (5_001..=5_005u64).map(hex_id).collect();
        let mut post_block_members: Vec<&String> =
            initial_txids[3_000..].iter().collect();
        post_block_members.extend(new_txids.iter());

        store.install_checkpoint(&post_block_members, true, 1_700_000_015);

        let (epoch_after, seq_after) = store.current_revision();
        assert_eq!(
            epoch_after, epoch_before,
            "stream_epoch must not rotate when BlockInclusion precedes checkpoint"
        );
        assert!(seq_after > seq_before);

        while let Ok(ev) = live_rx.try_recv() {
            assert!(
                matches!(ev.as_ref(), StoreEvent::Delta(_)),
                "no ResyncRequired should be emitted, got {ev:?}"
            );
        }

        for txid in &mined_txids {
            assert_eq!(
                store.lookup_tx(txid),
                TxLookupStatus::Confirmed {
                    txid: txid.clone(),
                    block_hash: block_hash.clone(),
                    block_height,
                }
            );
        }

        let snap: HeartbeatSnapshot =
            serde_json::from_slice(&store.snapshot().json)
                .expect("valid HeartbeatSnapshot");
        assert_eq!(snap.transactions.len(), 2_005);
        for txid in &post_block_members {
            assert!(matches!(
                store.lookup_tx(txid),
                TxLookupStatus::Unconfirmed(_)
            ));
        }
    }

    #[test]
    fn checkpoint_reset_preserves_recent_confirmations_and_pending_block_fence()
    {
        let store = HeartbeatStore::new();
        let tx_mined = hex_id(1);
        let tx_before_b2 = hex_id(2);
        let tx_after_b2 = hex_id(3);
        let block_1 = hex_id(0xb1);
        let block_2 = hex_id(0xb2);

        store.install_checkpoint(
            &[&tx_mined, &tx_before_b2],
            true,
            1_700_000_000,
        );
        store.observe_block(block_1.clone(), 1_700_000_005);
        store.apply_block_inclusion(
            block_1.clone(),
            900_000,
            vec![tx_mined.clone()],
        );

        // Observe pending block_2, then admit tx_after_b2 after block_2.
        store.observe_block(block_2.clone(), 1_700_000_010);
        store.observe_add(tx_after_b2.clone(), 1_700_000_012);

        // Force a checkpoint reset (> CHECKPOINT_RESET_DIFF_THRESHOLD added).
        let mut reset_members: Vec<String> =
            (100..(100 + CHECKPOINT_RESET_DIFF_THRESHOLD as u64 + 5))
                .map(hex_id)
                .collect();
        reset_members.push(tx_before_b2.clone());
        reset_members.push(tx_after_b2.clone());
        let reset_refs: Vec<&String> = reset_members.iter().collect();
        store.install_checkpoint(&reset_refs, true, 1_700_000_020);

        // Confirmation from block_1 survives the reset.
        assert_eq!(
            store.lookup_tx(&tx_mined),
            TxLookupStatus::Confirmed {
                txid: tx_mined,
                block_hash: block_1,
                block_height: 900_000,
            }
        );

        // Pending block_2's normalized observed_order fence survives the reset:
        // BlockInclusion for block_2 confirms tx_before_b2 but keeps tx_after_b2.
        store.apply_block_inclusion(
            block_2.clone(),
            900_001,
            vec![tx_before_b2.clone(), tx_after_b2.clone()],
        );
        assert_eq!(
            store.lookup_tx(&tx_before_b2),
            TxLookupStatus::Confirmed {
                txid: tx_before_b2,
                block_hash: block_2,
                block_height: 900_001,
            }
        );
        assert!(matches!(
            store.lookup_tx(&tx_after_b2),
            TxLookupStatus::Unconfirmed(_)
        ));
    }

    #[test]
    fn install_checkpoint_sets_unknown_first_seen_only_for_new_members() {
        let store = HeartbeatStore::new();
        let tx_existing = hex_id(1);
        let tx_boot = hex_id(2);
        let tx_incremental = hex_id(3);

        // Pre-checkpoint live arrival has a real first_seen timestamp.
        store.observe_add(tx_existing.clone(), 1_700_000_111);

        // Initial checkpoint (reset path) preserves tx_existing's first_seen
        // and stamps newly discovered tx_boot with first_seen = 0.
        store.install_checkpoint(
            &[&tx_existing, &tx_boot],
            true,
            1_700_000_222,
        );
        match store.lookup_tx(&tx_existing) {
            TxLookupStatus::Unconfirmed(tx) => {
                assert_eq!(tx.first_seen, 1_700_000_111);
            }
            other => panic!("expected tx_existing, got {other:?}"),
        }
        match store.lookup_tx(&tx_boot) {
            TxLookupStatus::Unconfirmed(tx) => {
                assert_eq!(tx.first_seen, 0);
            }
            other => panic!("expected tx_boot, got {other:?}"),
        }

        // Incremental checkpoint stamps newly discovered tx_incremental with 0.
        store.install_checkpoint(
            &[&tx_existing, &tx_boot, &tx_incremental],
            true,
            1_700_000_333,
        );
        match store.lookup_tx(&tx_incremental) {
            TxLookupStatus::Unconfirmed(tx) => {
                assert_eq!(tx.first_seen, 0);
            }
            other => panic!("expected tx_incremental, got {other:?}"),
        }
    }

    #[test]
    fn hydrate_details_is_details_only_invalidates_cache_and_notifies_cleanly()
    {
        let store = HeartbeatStore::new();
        let tx1 = hex_id(10);
        let tx2 = hex_id(11);
        let tx_unknown = hex_id(12);

        store.install_checkpoint(&[&tx1, &tx2], true, 1_700_000_000);
        let (epoch0, seq0) = store.current_revision();

        // Unknown txid is never admitted and returns 0.
        assert_eq!(
            store.hydrate_details(&[TxMetadataHydration {
                txid: tx_unknown.clone(),
                first_seen: Some(1_700_000_005),
                fee: Some(1_000),
                vsize: Some(140),
                value: Some(50_000),
                flags: TxFlags::WHALE,
                op_return_text: Some("ghost".to_string()),
            }]),
            0
        );
        assert!(matches!(
            store.lookup_tx(&tx_unknown),
            TxLookupStatus::Absent { .. }
        ));
        assert_eq!(store.current_revision(), (epoch0.clone(), seq0));

        // Populate snapshot cache and attach a live subscriber.
        let snap_before = store.snapshot();
        let mut live_rx = match store.subscribe_from(Some(&epoch0), Some(seq0))
        {
            SubscribeResult::Stream { live_rx, .. } => live_rx,
            other => panic!("expected live stream, got {other:?}"),
        };

        // Small partial-value + first_seen-backfilling hydration emits an
        // incremental DeltaKind::TxDetails with ZERO epoch rotation!
        assert_eq!(
            store.hydrate_details(&[TxMetadataHydration {
                txid: tx1.clone(),
                first_seen: Some(1_699_999_500),
                fee: Some(2_000),
                vsize: Some(200),
                value: None,
                flags: TxFlags::NONE,
                op_return_text: None,
            }]),
            1
        );
        let (epoch1, seq1) = store.current_revision();
        assert_eq!(epoch1, epoch0);
        assert_eq!(seq1, seq0 + 1);
        match live_rx.try_recv().expect("partial delta event").as_ref() {
            StoreEvent::Delta(d) => assert!(matches!(
                &d.parsed_delta().kind,
                DeltaKind::TxDetails {
                    txid,
                    fee: 2_000,
                    vsize: 200,
                    value: None,
                    flags,
                    op_return_text: None,
                    first_seen: Some(1_699_999_500),
                } if txid == &tx1 && *flags == TxFlags::NONE
            )),
            other => panic!("expected TxDetails delta, got {other:?}"),
        }
        match store.lookup_tx(&tx1) {
            TxLookupStatus::Unconfirmed(tx) => {
                assert_eq!(tx.first_seen, 1_699_999_500);
                assert_eq!(tx.fee, Some(2_000));
                assert_eq!(tx.vsize, Some(200));
                assert_eq!(tx.value, None);
            }
            other => panic!("expected hydrated tx1, got {other:?}"),
        }

        // Small complete-detail hydration emits incremental DeltaKind::TxDetails
        // without rotating epoch and invalidates snapshot_cache.
        assert_eq!(
            store.hydrate_details(&[TxMetadataHydration {
                txid: tx1.clone(),
                first_seen: None,
                fee: Some(2_000),
                vsize: Some(200),
                value: Some(500_000),
                flags: TxFlags::FEE_OUTLIER,
                op_return_text: None,
            }]),
            1
        );
        let (epoch2, seq2) = store.current_revision();
        assert_eq!(epoch2, epoch0);
        assert_eq!(seq2, seq1 + 1);
        match live_rx.try_recv().expect("delta event").as_ref() {
            StoreEvent::Delta(d) => assert!(matches!(
                &d.parsed_delta().kind,
                DeltaKind::TxDetails {
                    txid,
                    fee: 2_000,
                    vsize: 200,
                    value: Some(500_000),
                    flags,
                    op_return_text: None,
                    first_seen: Some(1_699_999_500),
                } if txid == &tx1 && *flags == TxFlags::FEE_OUTLIER
            )),
            other => panic!("expected TxDetails delta, got {other:?}"),
        }
        // Small delta-emitting hydration keeps snapshot_cache reusable because
        // both TxDetails deltas live in the replay window after snap_before.seq.
        let snap_mid = store.snapshot();
        assert!(Arc::ptr_eq(&snap_before, &snap_mid));
        match store
            .subscribe_from(Some(&snap_mid.stream_epoch), Some(snap_mid.seq))
        {
            SubscribeResult::Stream { replay, .. } => {
                assert_eq!(replay.len(), 2);
                assert!(replay
                    .iter()
                    .all(|d| !d.json.is_empty() && !d.sse_id.is_empty()));
            }
            other => {
                panic!("expected replay from cached snapshot, got {other:?}")
            }
        }

        // Bulk hydration (> 256 members) updates in place, clears snapshot_cache,
        // and ALWAYS rotates stream_epoch + resets seq = 1 + emits ResyncRequired.
        let bulk_store = HeartbeatStore::new();
        let bulk_ids: Vec<String> = (100..370u64).map(hex_id).collect();
        let bulk_refs: Vec<&String> = bulk_ids.iter().collect();
        bulk_store.install_checkpoint(&bulk_refs, true, 1_700_000_000);
        let (bulk_epoch0, bulk_seq0) = bulk_store.current_revision();
        assert_eq!(bulk_seq0, 1);

        // Even with ZERO subscribers and NO cached snapshot, bulk hydration
        // rotates stream_epoch so a resuming client at bulk_epoch0 cannot
        // replay across an unlogged bulk mutation.
        let bulk_entries: Vec<TxMetadataHydration> = bulk_ids
            .iter()
            .map(|id| TxMetadataHydration {
                txid: id.clone(),
                first_seen: Some(1_699_999_800),
                fee: Some(1_500),
                vsize: Some(150),
                value: None,
                flags: TxFlags::NONE,
                op_return_text: None,
            })
            .collect();
        assert_eq!(bulk_store.hydrate_details(&bulk_entries), bulk_ids.len());
        let (bulk_epoch1, bulk_seq1) = bulk_store.current_revision();
        assert_ne!(bulk_epoch1, bulk_epoch0);
        assert_eq!(bulk_seq1, 1);
        assert!(matches!(
            bulk_store.subscribe_from(Some(&bulk_epoch0), Some(bulk_seq0)),
            SubscribeResult::Resync(ResyncRequired { ref reason, .. })
                if reason == "epoch_mismatch"
        ));

        // With an active subscriber, a second bulk hydration (> 256) also sends
        // ResyncRequired { reason: "metadata_hydrated" }.
        let mut bulk_rx = match bulk_store
            .subscribe_from(Some(&bulk_epoch1), Some(bulk_seq1))
        {
            SubscribeResult::Stream { live_rx, .. } => live_rx,
            other => panic!("expected live stream, got {other:?}"),
        };
        let bulk_entries2: Vec<TxMetadataHydration> = bulk_ids
            .iter()
            .map(|id| TxMetadataHydration {
                txid: id.clone(),
                first_seen: None,
                fee: None,
                vsize: None,
                value: Some(123_456),
                flags: TxFlags::NONE,
                op_return_text: None,
            })
            .collect();
        assert_eq!(bulk_store.hydrate_details(&bulk_entries2), bulk_ids.len());
        let (bulk_epoch2, bulk_seq2) = bulk_store.current_revision();
        assert_ne!(bulk_epoch2, bulk_epoch1);
        assert_eq!(bulk_seq2, 1);
        match bulk_rx.try_recv().expect("resync event").as_ref() {
            StoreEvent::Resync(r) => {
                assert_eq!(r.reason, "metadata_hydrated");
                assert_eq!(r.stream_epoch, bulk_epoch2);
                assert_eq!(r.latest_seq, 1);
            }
            other => panic!("expected ResyncRequired, got {other:?}"),
        }

        // Subsequent live delta on the new epoch applies cleanly.
        bulk_store.observe_add(hex_id(999), 1_700_000_999);
        assert_eq!(bulk_store.current_revision(), (bulk_epoch2, 2));
    }

    #[test]
    fn install_checkpoint_with_hydration_applies_details_before_initial_checkpoint(
    ) {
        let store = HeartbeatStore::new();
        let tx_live = hex_id(1);
        let tx_sqlite = hex_id(2);
        let tx_unknown = hex_id(3);

        // Live pre-checkpoint observation establishes a known first_seen > 0.
        store.observe_add(tx_live.clone(), 1_700_000_500);
        let (epoch0, seq0) = store.current_revision();
        let mut live_rx = match store.subscribe_from(Some(&epoch0), Some(seq0))
        {
            SubscribeResult::Stream { live_rx, .. } => live_rx,
            other => panic!("expected live stream, got {other:?}"),
        };

        let hydration = vec![
            TxMetadataHydration {
                txid: tx_live.clone(),
                first_seen: Some(1_699_999_000),
                fee: Some(1_200),
                vsize: Some(140),
                value: Some(50_000),
                flags: TxFlags::FEE_OUTLIER,
                op_return_text: None,
            },
            TxMetadataHydration {
                txid: tx_sqlite.clone(),
                first_seen: Some(1_700_000_100),
                fee: Some(3_400),
                vsize: Some(220),
                value: Some(900_000),
                flags: TxFlags::WHALE,
                op_return_text: Some("boot".to_string()),
            },
            TxMetadataHydration {
                txid: tx_unknown.clone(),
                first_seen: Some(1_700_000_200),
                fee: Some(500),
                vsize: Some(100),
                value: Some(10_000),
                flags: TxFlags::NONE,
                op_return_text: None,
            },
        ];

        store.install_checkpoint_with_hydration(
            &[&tx_live, &tx_sqlite],
            true,
            1_700_000_600,
            &hydration,
        );

        let (epoch1, seq1) = store.current_revision();
        assert_ne!(epoch1, epoch0);
        assert_eq!(seq1, 1);

        // Exactly ONE ResyncRequired (initial_checkpoint), no second rotation.
        match live_rx.try_recv().expect("initial resync").as_ref() {
            StoreEvent::Resync(r) => {
                assert_eq!(r.reason, "initial_checkpoint");
                assert_eq!(r.stream_epoch, epoch1);
                assert_eq!(r.latest_seq, 1);
            }
            other => {
                panic!("expected initial_checkpoint resync, got {other:?}")
            }
        }
        assert!(live_rx.try_recv().is_err());

        // Unknown hydration txid was never admitted.
        assert!(matches!(
            store.lookup_tx(&tx_unknown),
            TxLookupStatus::Absent { .. }
        ));

        // Live member got hydrated details while preserving its live first_seen.
        match store.lookup_tx(&tx_live) {
            TxLookupStatus::Unconfirmed(tx) => {
                assert_eq!(tx.first_seen, 1_700_000_500);
                assert_eq!(tx.fee, Some(1_200));
                assert_eq!(tx.vsize, Some(140));
                assert_eq!(tx.value, Some(50_000));
                assert_eq!(tx.flags, TxFlags::FEE_OUTLIER);
            }
            other => panic!("expected tx_live, got {other:?}"),
        }

        // SQLite-hydrated checkpoint member has all fields populated immediately.
        match store.lookup_tx(&tx_sqlite) {
            TxLookupStatus::Unconfirmed(tx) => {
                assert_eq!(tx.first_seen, 1_700_000_100);
                assert_eq!(tx.fee, Some(3_400));
                assert_eq!(tx.vsize, Some(220));
                assert_eq!(tx.value, Some(900_000));
                assert_eq!(tx.flags, TxFlags::WHALE);
                assert_eq!(tx.op_return_text.as_deref(), Some("boot"));
            }
            other => panic!("expected tx_sqlite, got {other:?}"),
        }
    }

    #[test]
    fn unenriched_txids_respects_age_and_resolves_zero_fee_truc_tx() {
        let store = HeartbeatStore::new();
        let tx_old = hex_id(0x41);
        let tx_fresh = hex_id(0x42);
        let tx_done = hex_id(0x43);
        let empty = HashSet::new();

        store.install_checkpoint(&[&tx_old, &tx_done], true, 1_700_000_000);
        store.observe_add(tx_fresh.clone(), 1_700_000_098);
        store.enrich_tx(tx_done.clone(), 500, 140, 10_000, 0, None);

        // At now = 1_700_000_100, min_age_secs = 5: tx_old (first_seen=0) is
        // eligible, tx_fresh (age 2s) is too new, tx_done already has details.
        let pending = store.unenriched_txids(32, 5, 1_700_000_100, &empty);
        assert_eq!(pending, vec![tx_old.clone()]);

        // Hydrating a genuine 0-sat TRUC/package tx resolves it via incremental
        // delta and removes it from unenriched_txids without epoch rotation.
        let (epoch_before, _) = store.current_revision();
        let updated = store.hydrate_details(&[TxMetadataHydration {
            txid: tx_old.clone(),
            fee: Some(0),
            vsize: Some(139),
            value: None,
            flags: 0,
            op_return_text: None,
            first_seen: None,
        }]);
        assert_eq!(updated, 1);
        assert_eq!(store.current_revision().0, epoch_before);
        assert!(store
            .unenriched_txids(32, 5, 1_700_000_100, &empty)
            .is_empty());

        // Once tx_fresh ages past 5s, it becomes eligible.
        assert_eq!(
            store.unenriched_txids(32, 5, 1_700_000_105, &empty),
            vec![tx_fresh]
        );
    }

    #[test]
    fn unenriched_txids_excludes_backing_off_entries_before_limit() {
        let store = HeartbeatStore::new();
        let mut backing_off = HashSet::new();
        let mut checkpoint_ids = Vec::new();
        for i in 0..70u64 {
            let id = hex_id(i);
            if i < 66 {
                backing_off.insert(id.clone());
            }
            checkpoint_ids.push(id);
        }
        let refs: Vec<&String> = checkpoint_ids.iter().collect();
        store.install_checkpoint(&refs, true, 1_700_000_000);

        // Even though 66 unenriched txids exceed max_count=32, excluding them
        // before `.take(32)` ensures all 4 remaining eligible txids are returned.
        let mut eligible =
            store.unenriched_txids(32, 5, 1_700_000_100, &backing_off);
        eligible.sort();
        let mut expected: Vec<String> = (66..70u64).map(hex_id).collect();
        expected.sort();
        assert_eq!(eligible, expected);
    }

    #[test]
    fn has_pending_inclusion_tracks_unresolved_blocks_with_timeout() {
        let store = HeartbeatStore::new();
        let tx1 = hex_id(1);
        store.install_checkpoint(&[&tx1], true, 1_700_000_000);

        assert!(!store.has_pending_inclusion(1_700_000_005, 90));

        let block_hash = hex_id(99);
        store.observe_block(block_hash.clone(), 1_700_000_010);
        // Freshly observed block without BlockInclusion blocks premature checkpoint.
        assert!(store.has_pending_inclusion(1_700_000_010, 90));
        assert!(store.has_pending_inclusion(1_700_000_099, 90));
        // Past the 90s fallback ceiling, checkpoints are allowed again.
        assert!(!store.has_pending_inclusion(1_700_000_100, 90));

        // Once BlockInclusion arrives, height is populated and the hold clears immediately.
        store.apply_block_inclusion(block_hash, 900_000, vec![tx1]);
        assert!(!store.has_pending_inclusion(1_700_000_020, 90));
    }

    #[test]
    fn enrich_tx_before_observe_add_is_staged_and_applied_without_admitting_non_members(
    ) {
        let store = HeartbeatStore::new();
        let tx = hex_id(777);
        // rawtx arrives milliseconds before ZMQ sequence A.
        store.enrich_tx(
            tx.clone(),
            12_345,
            250,
            500_000_000,
            0x81,
            Some("hello".to_string()),
        );
        // Must NOT admit a non-member before observe_add.
        assert!(matches!(
            store.lookup_tx(&tx),
            TxLookupStatus::Absent { .. }
        ));

        // Once sequence A admits membership, the staged enrichment applies immediately.
        store.observe_add(tx.clone(), 1_700_000_123);
        match store.lookup_tx(&tx) {
            TxLookupStatus::Unconfirmed(m) => {
                assert_eq!(m.fee, Some(12_345));
                assert_eq!(m.vsize, Some(250));
                assert_eq!(m.value, Some(500_000_000));
                assert_eq!(m.flags & 0x81, 0x81);
                assert_eq!(m.op_return_text.as_deref(), Some("hello"));
            }
            other => panic!("expected enriched unconfirmed tx, got {other:?}"),
        }
    }

    #[test]
    fn cached_snapshot_precompresses_valid_gzip_matching_raw_json() {
        use std::io::Read as _;

        let store = HeartbeatStore::new();
        let tx1 = hex_id(1);
        let tx2 = hex_id(2);
        store.install_checkpoint(&[&tx1, &tx2], true, 1_700_000_000);
        let snap = store.snapshot();
        assert!(!snap.gzip.is_empty(), "gzip buffer must be populated");

        let mut decoder = flate2::read::GzDecoder::new(snap.gzip.as_ref());
        let mut decoded = Vec::new();
        decoder
            .read_to_end(&mut decoded)
            .expect("gzip payload must decompress cleanly");
        assert_eq!(decoded, snap.json.as_ref());
    }

    #[test]
    fn propagate_tx_flags_never_rotates_epoch_for_pending_priced_or_staged_parents(
    ) {
        use crate::stats::heartbeat_sync::TxFlags;

        let store = HeartbeatStore::new();
        let priced_parent = hex_id(901);
        let pending_parent = hex_id(902);
        let staged_parent = hex_id(903);

        store.install_checkpoint(
            &[&priced_parent, &pending_parent],
            true,
            1_700_000_000,
        );
        // Priced parent gets details first; pending parent stays pending (fee=None);
        // staged parent arrives via rawtx before ZMQ sequence A.
        store.enrich_tx(
            priced_parent.clone(),
            500,
            200,
            100_000,
            TxFlags::META_KNOWN | TxFlags::SEGWIT,
            None,
        );
        store.enrich_tx(
            staged_parent.clone(),
            0,
            140,
            50_000,
            TxFlags::META_KNOWN | TxFlags::SEGWIT,
            None,
        );

        let epoch_before = store.snapshot().stream_epoch.clone();
        let mut rx = store.live_tx.subscribe();

        let pkg_flags = TxFlags::PACKAGE | TxFlags::PACKAGE_1P1C;
        let n = store.propagate_tx_flags(&[
            (priced_parent.clone(), pkg_flags),
            (pending_parent.clone(), pkg_flags),
            (staged_parent.clone(), pkg_flags),
            (hex_id(999), pkg_flags), // absent tx ignored
        ]);
        assert_eq!(n, 3);

        // Epoch must NEVER rotate even though `pending_parent` had fee=None.
        assert_eq!(store.snapshot().stream_epoch, epoch_before);

        // Priced parent emitted an incremental TxDetails delta (not Resync).
        let ev = rx.try_recv().expect("delta for priced parent");
        match ev.as_ref() {
            StoreEvent::Delta(d) => match &d.parsed_delta().kind {
                DeltaKind::TxDetails { txid, flags, .. } => {
                    assert_eq!(txid, &priced_parent);
                    assert_eq!(*flags & pkg_flags, pkg_flags);
                }
                other => panic!("expected TxDetails, got {other:?}"),
            },
            StoreEvent::Resync(r) => {
                panic!("unexpected ResyncRequired: {r:?}")
            }
        }
        assert!(rx.try_recv().is_err(), "no Resync or spurious delta");

        // Now pending parent finishes enrich_tx -> clients must receive the
        // previously propagated PACKAGE_1P1C bits merged into TxDetails!
        store.enrich_tx(
            pending_parent.clone(),
            0,
            140,
            50_000,
            TxFlags::META_KNOWN | TxFlags::SEGWIT,
            None,
        );
        let ev = rx.try_recv().expect("delta for pending parent enrich");
        match ev.as_ref() {
            StoreEvent::Delta(d) => match &d.parsed_delta().kind {
                DeltaKind::TxDetails { txid, flags, .. } => {
                    assert_eq!(txid, &pending_parent);
                    assert_eq!(*flags & pkg_flags, pkg_flags);
                    assert_ne!(*flags & TxFlags::SEGWIT, 0);
                }
                other => panic!("expected TxDetails, got {other:?}"),
            },
            StoreEvent::Resync(r) => panic!("unexpected Resync: {r:?}"),
        }

        // Now staged parent gets sequence A -> observe_add delivers merged flags!
        store.observe_add(staged_parent.clone(), 1_700_000_050);
        match store.lookup_tx(&staged_parent) {
            TxLookupStatus::Unconfirmed(m) => {
                assert_eq!(m.flags & pkg_flags, pkg_flags);
                assert_ne!(m.flags & TxFlags::SEGWIT, 0);
            }
            other => {
                panic!("expected staged parent unconfirmed, got {other:?}")
            }
        }
        assert_eq!(store.snapshot().stream_epoch, epoch_before);
    }

    #[test]
    fn subscribe_from_requests_resync_when_subscriber_replay_exceeds_event_cap()
    {
        let store = HeartbeatStore::new();
        store.install_checkpoint(&[], true, 1_700_000_000);
        let (epoch, start_seq) = store.current_revision();
        for i in 0..(MAX_SUBSCRIBER_REPLAY_EVENTS + 5) {
            store.observe_add(format!("{i:064x}"), 1_700_000_001);
        }
        match store.subscribe_from(Some(&epoch), Some(start_seq)) {
            SubscribeResult::Resync(r) => {
                assert_eq!(r.reason, "replay_too_large");
                assert_eq!(r.stream_epoch, epoch);
            }
            SubscribeResult::Stream { .. } => {
                panic!("expected replay_too_large ResyncRequired")
            }
        }
        // A recent cursor within the cap still replays inline cleanly.
        let (_, latest_seq) = store.current_revision();
        match store.subscribe_from(Some(&epoch), Some(latest_seq - 10)) {
            SubscribeResult::Stream { replay, .. } => {
                assert_eq!(replay.len(), 10);
            }
            SubscribeResult::Resync(r) => {
                panic!("unexpected Resync for small lag: {r:?}")
            }
        }
    }

    #[test]
    fn should_persist_unconfirmed_keeps_partial_and_staged_while_blocking_confirmed(
    ) {
        let store = HeartbeatStore::new();
        let tx_unconf = hex_id(0x41);
        let tx_conf = hex_id(0x42);
        let tx_staged = hex_id(0x43);
        let tx_evicted = hex_id(0x44);

        // Before initial checkpoint completes (Partial coverage), unknown txids
        // may still be persisted because the in-memory mempool is incomplete.
        assert!(store.should_persist_unconfirmed(&tx_evicted));

        store.install_checkpoint(&[&tx_unconf, &tx_conf], true, 1_700_000_000);
        // Active unconfirmed member -> persist.
        assert!(store.should_persist_unconfirmed(&tx_unconf));
        // Evicted/absent member under Complete coverage -> drop stale persist.
        assert!(!store.should_persist_unconfirmed(&tx_evicted));

        // Staged enrichment (enriched before hash/rawtx arrived) -> persist.
        store.enrich_tx(tx_staged.clone(), 700, 140, 50_000, 0, None);
        assert!(store.should_persist_unconfirmed(&tx_staged));

        // Confirmed tx -> never re-insert as unconfirmed.
        let block_hash = hex_id(0xb1);
        store.observe_block(block_hash.clone(), 1_700_000_005);
        store.apply_block_inclusion(block_hash, 900_000, vec![tx_conf.clone()]);
        assert!(!store.should_persist_unconfirmed(&tx_conf));
    }

    #[test]
    fn snapshot_and_checkpoint_reset_preserve_same_second_admission_order() {
        let store = HeartbeatStore::new();
        let seed_tx = hex_id(1);
        store.install_checkpoint(&[&seed_tx], true, 1_700_000_000);

        let chain_ts = 1_700_000_500;
        let expected_chain: Vec<String> =
            (0..10u64).map(|i| hex_id(0xffff - i)).collect();
        for txid in &expected_chain {
            store.observe_add(txid.clone(), chain_ts);
        }

        let snap = store.snapshot();
        let parsed: HeartbeatSnapshot =
            serde_json::from_slice(&snap.json).expect("valid snapshot json");
        let got_chain: Vec<String> = parsed
            .transactions
            .iter()
            .filter(|t| t.first_seen == chain_ts)
            .map(|t| t.txid.clone())
            .collect();
        assert_eq!(got_chain, expected_chain);
        assert!(parsed.transactions.iter().all(|t| t.observed_order == 0));

        // Force a checkpoint_reset (> CHECKPOINT_RESET_DIFF_THRESHOLD) while
        // the 10-tx same-second chain survives; relative order must persist.
        let mut next_members: Vec<String> = expected_chain.clone();
        for i in 0..(CHECKPOINT_RESET_DIFF_THRESHOLD + 50) {
            next_members.push(hex_id(100_000 + i as u64));
        }
        let member_refs: Vec<&String> = next_members.iter().collect();
        store.install_checkpoint(&member_refs, true, 1_700_000_600);

        let post_reset = store.snapshot();
        let parsed_after: HeartbeatSnapshot =
            serde_json::from_slice(&post_reset.json)
                .expect("valid post-reset json");
        let got_after: Vec<String> = parsed_after
            .transactions
            .iter()
            .filter(|t| t.first_seen == chain_ts)
            .map(|t| t.txid.clone())
            .collect();
        assert_eq!(got_after, expected_chain);

        // Also test checkpoint_reset with initial_hydration introducing a new
        // same-second tx alongside surviving ranked ones: surviving chain keeps
        // its exact relative order.
        let hydrated_new = hex_id(0x0005);
        next_members.push(hydrated_new.clone());
        let mut reset_members2: Vec<String> = expected_chain.clone();
        reset_members2.push(hydrated_new.clone());
        for i in 0..(CHECKPOINT_RESET_DIFF_THRESHOLD + 50) {
            reset_members2.push(hex_id(200_000 + i as u64));
        }
        let refs2: Vec<&String> = reset_members2.iter().collect();
        store.install_checkpoint_with_hydration(
            &refs2,
            true,
            1_700_000_700,
            &[TxMetadataHydration {
                txid: hydrated_new.clone(),
                first_seen: Some(chain_ts),
                fee: Some(300),
                vsize: Some(150),
                value: Some(10_000),
                flags: 0,
                op_return_text: None,
            }],
        );
        let parsed_hydrated: HeartbeatSnapshot =
            serde_json::from_slice(&store.snapshot().json)
                .expect("valid hydrated reset json");
        let surviving_after: Vec<String> = parsed_hydrated
            .transactions
            .iter()
            .filter(|t| t.first_seen == chain_ts && t.txid != hydrated_new)
            .map(|t| t.txid.clone())
            .collect();
        assert_eq!(surviving_after, expected_chain);
    }

    #[test]
    fn next_block_projection_scores_mined_blocks_and_strips_confirmed_parents()
    {
        let store = HeartbeatStore::new();
        let parent = hex_id(1);
        let child = hex_id(2);
        let solo = hex_id(3);

        // Pre-init verbose DAG seed before install_checkpoint verifies boot-order safety.
        store.hydrate_dag_from_verbose(
            &[
                VerboseMempoolEntry {
                    txid: parent.clone(),
                    fee: 200,
                    vsize: 200,
                    weight: 800,
                    time: 1_700_000_001,
                    is_rbf: false,
                    is_segwit: true,
                    is_package: true,
                    is_1p1c: false,
                    is_cpfp: true,
                    is_chain: false,
                    depends: Vec::new(),
                },
                VerboseMempoolEntry {
                    txid: child.clone(),
                    fee: 5_000,
                    vsize: 150,
                    weight: 600,
                    time: 1_700_000_002,
                    is_rbf: false,
                    is_segwit: true,
                    is_package: true,
                    is_1p1c: false,
                    is_cpfp: true,
                    is_chain: false,
                    depends: vec![parent.clone()],
                },
                VerboseMempoolEntry {
                    txid: solo.clone(),
                    fee: 1_000,
                    vsize: 200,
                    weight: 800,
                    time: 1_700_000_003,
                    is_rbf: false,
                    is_segwit: true,
                    is_package: false,
                    is_1p1c: false,
                    is_cpfp: false,
                    is_chain: false,
                    depends: Vec::new(),
                },
            ],
            true,
        );

        let members = [&parent, &child, &solo];
        store.install_checkpoint(&members, true, 1_700_000_010);
        let summary_before = store.projection_ops_summary();
        assert!(summary_before.package_aware);
        assert_eq!(summary_before.dag_nodes, 3);
        assert_eq!(summary_before.dag_edges, 1);

        assert!(store.recompute_next_block_projection(false));
        let snap: HeartbeatSnapshot =
            serde_json::from_slice(&store.snapshot().json).unwrap();
        let proj = snap.next_block.expect("projection embedded in snapshot");
        assert!(proj.package_aware);
        assert_eq!(proj.projected_tx_count, 3);

        // Confirm parent + solo AFTER ZMQ `sequence` transitions coverage to
        // `Partial { reason: "block_connected" }` (exact live production order).
        // Coinbase sits at index 0.
        let blk_hash = hex_id(99);
        store.set_coverage(Coverage::Partial {
            reason: "block_connected".to_string(),
        });
        store.observe_block(blk_hash.clone(), 1_700_000_020);
        store.apply_block_inclusion(
            blk_hash,
            900_000,
            vec![hex_id(999), parent.clone(), solo.clone()],
        );

        let ops_after = store.projection_ops_summary();
        assert_eq!(ops_after.dag_nodes, 1);
        // Confirmed parent was stripped from surviving child's `depends`!
        assert_eq!(ops_after.dag_edges, 0);
        assert_eq!(ops_after.rolling_blocks, 1);
        assert_eq!(ops_after.rolling_match_bps, Some(10_000));
        assert_eq!(ops_after.last_block_height, Some(900_000));

        // Partial coverage for non-block reasons (e.g. `sequence_gap`) must NOT score.
        store.set_coverage(Coverage::Partial {
            reason: "sequence_gap".to_string(),
        });
        let blk_hash_2 = hex_id(100);
        store.observe_block(blk_hash_2.clone(), 1_700_000_030);
        store.apply_block_inclusion(
            blk_hash_2,
            900_001,
            vec![hex_id(1000), child.clone()],
        );
        assert_eq!(store.projection_ops_summary().rolling_blocks, 1);
    }

    #[test]
    fn back_to_back_blocks_and_reorgs_do_not_corrupt_match_tracker() {
        let store = HeartbeatStore::new();
        let tx1 = hex_id(1);
        let tx2 = hex_id(2);
        let tx3 = hex_id(3);

        // First test P1-4: before package_aware seed, scoring must be skipped.
        let members = [&tx1, &tx2, &tx3];
        store.install_checkpoint(&members, true, 1_700_000_000);
        store.enrich_tx(tx1.clone(), 1_000, 100, 10_000, 0, None);
        store.enrich_tx(tx2.clone(), 900, 100, 10_000, 0, None);
        store.enrich_tx(tx3.clone(), 800, 100, 10_000, 0, None);
        assert!(store.recompute_next_block_projection(true));
        assert!(!store.projection_ops_summary().package_aware);

        // Now seed package graph via combined single-lock `hydrate_details_and_dag`.
        let (h, d) = store.hydrate_details_and_dag(
            &[],
            &[
                VerboseMempoolEntry {
                    txid: tx1.clone(),
                    fee: 1_000,
                    vsize: 100,
                    weight: 400,
                    time: 1_700_000_001,
                    is_rbf: false,
                    is_segwit: true,
                    is_package: false,
                    is_1p1c: false,
                    is_cpfp: false,
                    is_chain: false,
                    depends: Vec::new(),
                },
                VerboseMempoolEntry {
                    txid: tx2.clone(),
                    fee: 900,
                    vsize: 100,
                    weight: 400,
                    time: 1_700_000_002,
                    is_rbf: false,
                    is_segwit: true,
                    is_package: false,
                    is_1p1c: false,
                    is_cpfp: false,
                    is_chain: false,
                    depends: Vec::new(),
                },
                VerboseMempoolEntry {
                    txid: tx3.clone(),
                    fee: 800,
                    vsize: 100,
                    weight: 400,
                    time: 1_700_000_003,
                    is_rbf: false,
                    is_segwit: true,
                    is_package: false,
                    is_1p1c: false,
                    is_cpfp: false,
                    is_chain: false,
                    depends: Vec::new(),
                },
            ],
            true,
        );
        assert_eq!(h, 0);
        assert_eq!(d, 3);
        assert!(store.recompute_next_block_projection(true));
        assert!(store.projection_ops_summary().package_aware);

        // Block N mines tx1 -> scores cleanly (1 block recorded).
        let blk_n = hex_id(500);
        store.observe_block(blk_n.clone(), 1_700_000_010);
        store.apply_block_inclusion(
            blk_n.clone(),
            900_010,
            vec![hex_id(901), tx1.clone()],
        );
        assert_eq!(store.projection_ops_summary().rolling_blocks, 1);

        // Back-to-back Block N+1 arrives BEFORE `recompute_next_block_projection`
        // runs: stale pre-Block-N template was cleared, so Block N+1 must NOT
        // score against stale sets!
        let blk_n1 = hex_id(501);
        store.observe_block(blk_n1.clone(), 1_700_000_011);
        store.apply_block_inclusion(
            blk_n1,
            900_011,
            vec![hex_id(902), tx2.clone()],
        );
        assert_eq!(store.projection_ops_summary().rolling_blocks, 1);

        // Reorg disconnects Block N -> revokes sample and sets reorg DAG refresh flag.
        assert!(!store.take_reorg_dag_refresh_pending());
        store.disconnect_block(blk_n);
        assert!(store.take_reorg_dag_refresh_pending());
        assert!(!store.take_reorg_dag_refresh_pending());
        assert_eq!(store.projection_ops_summary().rolling_blocks, 0);

        // Recompute and mine canonical replacement Block N' at height 900_010 -> scores!
        assert!(store.recompute_next_block_projection(true));
        let blk_n_canon = hex_id(502);
        store.observe_block(blk_n_canon.clone(), 1_700_000_020);
        store.apply_block_inclusion(
            blk_n_canon,
            900_010,
            vec![hex_id(903), tx3.clone()],
        );
        let ops = store.projection_ops_summary();
        assert_eq!(ops.rolling_blocks, 1);
        assert_eq!(ops.last_block_height, Some(900_010));
        assert_eq!(ops.rolling_match_bps, Some(10_000));
    }

    #[test]
    fn wave3_compact_epoch_dag_fence_remove_from_dag_and_invalidation_gen() {
        let store = HeartbeatStore::new();
        let (epoch0, _) = store.current_revision();
        assert_eq!(
            epoch0.len(),
            12,
            "stream_epoch must use compact 12-hex format, got {epoch0}"
        );

        let tx_pre = hex_id(601);
        let tx_readmit = hex_id(602);
        let tx_rbf = hex_id(603);
        store.install_checkpoint(&[&tx_pre, &tx_rbf], true, 1_700_000_000);
        store.enrich_tx_with_dag(
            tx_pre.clone(),
            500,
            100,
            10_000,
            TxFlags::SEGWIT,
            None,
            400,
            None,
        );
        store.enrich_tx_with_dag(
            tx_rbf.clone(),
            500,
            100,
            10_000,
            TxFlags::SEGWIT,
            None,
            400,
            None,
        );
        assert_eq!(store.projection_ops_summary().dag_nodes, 2);

        // Immediate RBF DAG removal drops tx_rbf from DAG before MembershipRemove flushes.
        store.remove_from_dag(&tx_rbf);
        assert_eq!(store.projection_ops_summary().dag_nodes, 1);
        assert!(matches!(
            store.lookup_tx(&tx_rbf),
            TxLookupStatus::Unconfirmed(_)
        ));

        // Re-add fence on apply_block_inclusion: tx_readmit arrives AFTER observe_block,
        // so BlockInclusion referencing both tx_pre and tx_readmit must strip tx_pre
        // from DAG while preserving tx_readmit in both mirror and DAG!
        let blk_hash = hex_id(777);
        store.observe_block(blk_hash.clone(), 1_700_000_010);
        store.observe_add(tx_readmit.clone(), 1_700_000_011);
        store.enrich_tx_with_dag(
            tx_readmit.clone(),
            600,
            100,
            10_000,
            TxFlags::SEGWIT,
            None,
            400,
            None,
        );
        assert_eq!(store.projection_ops_summary().dag_nodes, 2);

        // Capture a pre-block serialized snapshot to test snapshot_invalidation_gen guard.
        let pre_block_snap = store.snapshot();

        store.apply_block_inclusion(
            blk_hash,
            900_050,
            vec![tx_pre.clone(), tx_readmit.clone()],
        );
        assert_eq!(
            store.projection_ops_summary().dag_nodes,
            1,
            "re-admitted tx_readmit must survive in MempoolDag across fenced BlockInclusion"
        );
        assert!(matches!(
            store.lookup_tx(&tx_pre),
            TxLookupStatus::Confirmed { .. }
        ));
        assert!(matches!(
            store.lookup_tx(&tx_readmit),
            TxLookupStatus::Unconfirmed(_)
        ));

        // Attempting to store an older in-flight pre-block snapshot must be rejected
        // by snapshot_invalidation_gen even though stream_epoch matches.
        store.store_snapshot_if_usable(&pre_block_snap);
        assert!(
            store.cached_snapshot().is_none(),
            "stale pre-block snapshot must not overwrite post-block invalidation"
        );
    }

    #[test]
    fn wave2_wave3_review_dag_pending_removal_and_orphan_child_cleanup() {
        let store = HeartbeatStore::new();
        let tx_parent = hex_id(701);
        let tx_child = hex_id(702);
        let tx_unenriched_parent = hex_id(703);
        let tx_child_of_unenriched = hex_id(704);

        store.install_checkpoint(
            &[
                &tx_parent,
                &tx_child,
                &tx_unenriched_parent,
                &tx_child_of_unenriched,
            ],
            true,
            1_700_000_000,
        );
        store.enrich_tx_with_dag(
            tx_parent.clone(),
            400,
            100,
            10_000,
            TxFlags::SEGWIT,
            None,
            400,
            Some(vec![]),
        );
        store.enrich_tx_with_dag(
            tx_child.clone(),
            800,
            100,
            10_000,
            TxFlags::SEGWIT,
            None,
            400,
            Some(vec![tx_parent.clone()]),
        );
        // tx_unenriched_parent is deliberately NOT enriched in the DAG, while
        // tx_child_of_unenriched references it as an in-mempool parent.
        store.enrich_tx_with_dag(
            tx_child_of_unenriched.clone(),
            600,
            100,
            10_000,
            TxFlags::SEGWIT,
            None,
            400,
            Some(vec![tx_unenriched_parent.clone()]),
        );
        assert_eq!(store.projection_ops_summary().dag_nodes, 3);

        // 1. Immediate remove_from_dag evicts tx_parent and stashes it so a late
        //    rawtx enrichment (or duplicate remove_from_dag / verbose hydrate)
        //    during the 500ms sequence batch window cannot resurrect or wipe it.
        store.remove_from_dag(&tx_parent);
        store.remove_from_dag(&tx_parent); // duplicate remove must keep stashed node
        assert_eq!(store.projection_ops_summary().dag_nodes, 2);
        store.enrich_tx_with_dag(
            tx_parent.clone(),
            400,
            100,
            10_000,
            TxFlags::SEGWIT,
            None,
            400,
            Some(vec![]),
        );
        store.hydrate_dag_from_verbose(
            &[VerboseMempoolEntry {
                txid: tx_parent.clone(),
                vsize: 100,
                weight: 400,
                fee: 400,
                time: 1_700_000_000,
                is_rbf: false,
                is_segwit: true,
                is_package: false,
                is_1p1c: false,
                is_cpfp: false,
                is_chain: false,
                depends: vec![],
            }],
            false,
        );
        assert_eq!(
            store.projection_ops_summary().dag_nodes,
            2,
            "late enrichment or verbose hydration during pending_dag_removals must not resurrect evicted tx"
        );

        // 2. Fast Remove -> Add re-admission within 500ms restores tx_parent AND
        //    re-attaches its child edge in MempoolDag even though mirror still has tx_parent.
        store.observe_add(tx_parent.clone(), 1_700_000_002);
        assert_eq!(
            store.projection_ops_summary().dag_nodes,
            3,
            "fast Remove -> Add re-admission must restore stashed DAG node"
        );
        {
            let inner = store.read_inner();
            assert!(
                inner.dag.has_children(&tx_parent),
                "restored parent must re-attach reverse child edge"
            );
        }

        // 2b. Incremental checkpoint while tx_parent is in pending_dag_removals
        //     must drain pending_dag_removals and restore tx_parent if surviving.
        store.remove_from_dag(&tx_parent);
        assert_eq!(store.projection_ops_summary().dag_nodes, 2);
        store.install_checkpoint(
            &[
                &tx_parent,
                &tx_child,
                &tx_unenriched_parent,
                &tx_child_of_unenriched,
            ],
            true,
            1_700_000_005,
        );
        assert_eq!(
            store.projection_ops_summary().dag_nodes,
            3,
            "incremental checkpoint must reconcile pending_dag_removals for surviving members"
        );
        {
            let inner = store.read_inner();
            assert!(inner.pending_dag_removals.is_empty());
            assert!(inner.dag.has_children(&tx_parent));
        }

        // 3. Normal RBF eviction: remove_from_dag followed by observe_remove clears stash.
        store.remove_from_dag(&tx_parent);
        store.observe_remove(vec![tx_parent.clone()]);
        assert_eq!(store.projection_ops_summary().dag_nodes, 2);
        {
            let inner = store.read_inner();
            assert!(!inner.pending_dag_removals.contains_key(&tx_parent));
        }

        // 4. Mining an unenriched parent must still clean up reverse children edges.
        {
            let inner = store.read_inner();
            assert!(!inner.dag.contains(&tx_unenriched_parent));
            assert!(inner.dag.has_children(&tx_unenriched_parent));
        }
        let blk = hex_id(799);
        store.observe_block(blk.clone(), 1_700_000_010);
        store.apply_block_inclusion(
            blk,
            900_100,
            vec![tx_unenriched_parent.clone()],
        );
        {
            let inner = store.read_inner();
            assert!(
                !inner.dag.has_children(&tx_unenriched_parent),
                "mining an unenriched parent must still strip dangling reverse children links"
            );
        }
    }
}
