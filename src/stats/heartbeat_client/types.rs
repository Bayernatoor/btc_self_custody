//! Shared SSR + hydrate view DTOs for Heartbeat v2.

use serde::Deserialize;

use crate::stats::heartbeat_sync::RbfTimelineInfo;

// ---------------------------------------------------------------------------
// Shared view types (SSR + hydrate)
// ---------------------------------------------------------------------------

/// Lifecycle state of a transaction currently pinned in the Heartbeat detail panel.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PinnedTxStatus {
    Unconfirmed,
    Confirmed {
        block_hash: String,
        block_height: u64,
    },
    /// Superseded in the mempool by a higher-fee RBF replacement transaction.
    Replaced {
        replaced_by: String,
        final_txid: String,
        final_status: String,
        final_block_height: Option<u64>,
        replaced_at: Option<u64>,
    },
    /// Departed the node's mempool without a known confirmation or RBF match.
    Removed,
}

/// Compact input or output preview row returned by `/api/stats/tx/{txid}`
/// (capped server-side to 25 entries each).
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct TxIoEntry {
    /// Short canonical script type badge (e.g. `P2PK`, `P2WPKH`, `P2TR`, `OP_RETURN`).
    #[serde(default)]
    pub script_type: Option<String>,
    pub label: String,
    #[serde(default)]
    pub value: Option<u64>,
    /// Full copyable address, P2PK public key hex, or parent `txid` when applicable.
    #[serde(default)]
    pub copy: Option<String>,
}

pub use crate::stats::lineage::{LineageNode, PackageShape, TxLineage};

/// Structural script template badge metadata returned by `/api/stats/tx/{txid}`
/// when a transaction carries a fingerprinted PQ or Tapscript-VM script.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct TxScriptTemplateBadge {
    pub template_hash: String,
    #[serde(default)]
    pub context_label: String,
    #[serde(default)]
    pub family_label: String,
    #[serde(default)]
    pub seen_count: u64,
    #[serde(default)]
    pub first_seen_height: Option<u64>,
    #[serde(default)]
    pub is_origin: bool,
}

/// Deep node details fetched asynchronously from `/api/stats/tx/{txid}`.
#[derive(Clone, Debug, PartialEq)]
pub struct TxDeepDetails {
    pub inputs: Option<u64>,
    pub outputs: Option<u64>,
    pub size: Option<u64>,
    pub weight: Option<u64>,
    pub confirmations: Option<u64>,
    pub block_time: Option<u64>,
    pub input_items: Vec<TxIoEntry>,
    pub output_items: Vec<TxIoEntry>,
    pub features: Vec<String>,
    pub lineage: Option<TxLineage>,
    pub rbf: Option<RbfTimelineInfo>,
    pub script_template: Option<TxScriptTemplateBadge>,
}

/// Failure/retry state for the secondary `/api/stats/tx/{txid}` deep-detail fetch.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DeepDetailError {
    /// Transient node stall (5xx / timeout / network error) with an automatic
    /// retry scheduled so the panel shows a live retrying cue + manual retry.
    Retrying,
    /// Transient node stall persisted after retry.
    NodeBusy,
    /// Details could not be loaded (e.g. brief mempool race on an active tx).
    Unavailable,
}

/// Classify an unsuccessful `/api/stats/tx/{txid}` response to decide whether
/// to schedule a one-shot delayed retry and what UI status cue to show.
pub fn classify_deep_detail_failure(
    http_status: Option<u16>,
    tx_status: &PinnedTxStatus,
    can_auto_retry: bool,
) -> (bool, Option<DeepDetailError>) {
    let is_transient = match http_status {
        None => true,
        Some(code) => code == 408 || code == 429 || code >= 500,
    };
    if is_transient {
        if can_auto_retry {
            (true, Some(DeepDetailError::Retrying))
        } else {
            (false, Some(DeepDetailError::NodeBusy))
        }
    } else if matches!(tx_status, PinnedTxStatus::Removed)
        && http_status == Some(404)
    {
        (false, None)
    } else {
        (false, Some(DeepDetailError::Unavailable))
    }
}

/// Reactive view model for the in-place pinned transaction panel.
#[derive(Clone, Debug, PartialEq)]
pub struct PinnedTxView {
    pub txid: String,
    pub status: PinnedTxStatus,
    pub fee: Option<u64>,
    pub vsize: Option<u32>,
    pub value: Option<u64>,
    /// Unix timestamp in seconds when first seen; `0` means already waiting (time unknown).
    pub first_seen: u64,
    pub flags: u32,
    pub op_return_text: Option<String>,
    pub on_canvas: bool,
    pub deep: Option<TxDeepDetails>,
    pub deep_loading: bool,
    pub deep_error: Option<DeepDetailError>,
}

impl PinnedTxView {
    /// Fee rate in sat/vB when both fee and a non-zero vsize are known.
    pub fn fee_rate_sat_per_vb(&self) -> Option<f64> {
        let fee = self.fee?;
        let vsize = self.vsize?;
        (vsize > 0).then(|| fee as f64 / f64::from(vsize))
    }
}

/// Classification of a user query in the unified Heartbeat search bar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SearchQuery {
    /// Explicit `tx:` prefix (1..=64 hex) or bare 8..=63 hex prefix.
    Tx(String),
    /// Integer block height (optional `#` or `block:` prefix, optional commas).
    BlockHeight(u64),
    /// Explicit `block:<64-hex>` block hash.
    BlockHash(String),
    /// Bare 64-hex string without prefix (could be either a txid or a block hash).
    AmbiguousHex64(String),
}

/// Initial search parameter parsed from the page URL (`?tx=...` or `?block=...`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InitialSearchParam {
    Tx(String),
    Block(String),
}

/// Active historical-window view metadata mirrored from the JS canvas engine.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct HistoryModeInfo {
    pub target_height: u64,
    #[serde(default)]
    pub target_hash: String,
    pub from_height: u64,
    pub to_height: u64,
}

#[derive(Deserialize)]
struct BlockWindowPayloadMeta {
    target_height: u64,
    #[serde(default)]
    target_hash: Option<String>,
    #[serde(default)]
    from_height: Option<u64>,
    #[serde(default)]
    to_height: Option<u64>,
    #[serde(default)]
    blocks: Vec<BlockWindowRowHeight>,
}

#[derive(Deserialize)]
struct BlockWindowRowHeight {
    height: u64,
}

/// Extract `HistoryModeInfo` from either a JS `__hbHistoryModeChange` payload
/// or a `/api/stats/heartbeat/block/{query}` HTTP response body.
pub fn parse_history_mode_info(json: &str) -> Option<HistoryModeInfo> {
    let meta: BlockWindowPayloadMeta = serde_json::from_str(json).ok()?;
    let from_height = meta
        .from_height
        .or_else(|| meta.blocks.first().map(|b| b.height))
        .unwrap_or(meta.target_height);
    let to_height = meta
        .to_height
        .or_else(|| meta.blocks.last().map(|b| b.height))
        .unwrap_or(meta.target_height);
    Some(HistoryModeInfo {
        target_height: meta.target_height,
        target_hash: meta.target_hash.unwrap_or_default(),
        from_height,
        to_height,
    })
}

/// Pending block metadata for the top-of-canvas cue banner while block details are in flight.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingBlockBanner {
    pub hash: String,
    pub observed_at: u64,
    /// Client-side Unix timestamp (seconds) used to compute the 2s display grace
    /// period without being skewed by client/server clock drift.
    pub received_at_client: u64,
}

/// Deserialization shape for `/api/stats/tx/{txid}` JSON responses.
#[derive(Clone, Debug, Default, Deserialize)]
pub struct RawTxDetailResponse {
    #[serde(default)]
    pub inputs: Option<u64>,
    #[serde(default)]
    pub outputs: Option<u64>,
    #[serde(default)]
    pub size: Option<u64>,
    #[serde(default)]
    pub vsize: Option<u64>,
    #[serde(default)]
    pub weight: Option<u64>,
    #[serde(default)]
    pub fee: Option<u64>,
    #[serde(default)]
    pub fee_known: Option<bool>,
    #[serde(default)]
    pub is_coinbase: Option<bool>,
    #[serde(default)]
    pub total_output: Option<u64>,
    #[serde(default)]
    pub confirmed: Option<bool>,
    #[serde(default)]
    pub confirmations: Option<u64>,
    #[serde(default)]
    pub block_hash: Option<String>,
    #[serde(default)]
    pub block_height: Option<u64>,
    #[serde(default)]
    pub block_time: Option<u64>,
    #[serde(default)]
    pub input_items: Vec<TxIoEntry>,
    #[serde(default)]
    pub output_items: Vec<TxIoEntry>,
    #[serde(default)]
    pub features: Vec<String>,
    #[serde(default)]
    pub lineage: Option<TxLineage>,
    #[serde(default)]
    pub replaced: Option<bool>,
    #[serde(default)]
    pub rbf: Option<RbfTimelineInfo>,
    #[serde(default)]
    pub script_template: Option<TxScriptTemplateBadge>,
}

/// Rolling 60-second mempool arrival rate tracker (`tx/s`), fed by live
/// `MembershipAdd` deltas after snapshot install.
///
/// Waits 3 seconds after reset before reporting a rate so page load never
/// flashes a misleading `0.0 tx/s`, then divides by the elapsed observation
/// window clamped to `[3s, 60s]` so early readings converge smoothly.
#[derive(Clone, Debug, Default)]
pub struct ArrivalRateTracker {
    samples_ms: std::collections::VecDeque<f64>,
    started_at_ms: Option<f64>,
    last_now_ms: Option<f64>,
}

impl ArrivalRateTracker {
    const WINDOW_MS: f64 = 60_000.0;
    const MIN_WARMUP_MS: f64 = 3_000.0;

    pub fn reset(&mut self, now_ms: f64) {
        self.samples_ms.clear();
        self.started_at_ms = Some(now_ms);
        self.last_now_ms = Some(now_ms);
    }

    fn guard_monotonic(&mut self, now_ms: f64) {
        if !now_ms.is_finite() {
            return;
        }
        if self.last_now_ms.is_some_and(|prev| now_ms < prev) {
            self.reset(now_ms);
        } else {
            self.last_now_ms = Some(now_ms);
        }
    }

    pub fn record(&mut self, now_ms: f64) {
        self.guard_monotonic(now_ms);
        if self.started_at_ms.is_none() {
            self.started_at_ms = Some(now_ms);
        }
        self.samples_ms.push_back(now_ms);
        self.prune(now_ms);
    }

    fn prune(&mut self, now_ms: f64) {
        let cutoff = now_ms - Self::WINDOW_MS;
        while let Some(&front) = self.samples_ms.front() {
            if front < cutoff {
                self.samples_ms.pop_front();
            } else {
                break;
            }
        }
    }

    pub fn rate_tx_per_sec(&mut self, now_ms: f64) -> Option<f64> {
        self.guard_monotonic(now_ms);
        let started = self.started_at_ms?;
        self.prune(now_ms);
        let elapsed_ms = (now_ms - started).max(0.0);
        if elapsed_ms < Self::MIN_WARMUP_MS {
            return None;
        }
        let window_secs = (elapsed_ms.min(Self::WINDOW_MS)) / 1000.0;
        Some(self.samples_ms.len() as f64 / window_secs)
    }
}
