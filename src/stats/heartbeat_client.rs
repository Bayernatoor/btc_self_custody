//! Heartbeat v2 browser client state, pure view helpers, and hydrate sync loop.
//!
//! Pure types and formatting/reconciliation helpers compile on both `ssr` and
//! `hydrate` targets so they are directly unit-tested under `cargo test --features ssr`.
//! The browser network loop (`HeartbeatClient`) compiles only under `hydrate`.

use serde::{Deserialize, Serialize};

use super::heartbeat_sync::{
    ApplyEffect, CanonicalBlock, CompactTx, ConfirmedBlock, Coverage,
    HeartbeatMirror, PendingBlock, QueuePosition, RbfTimelineInfo, TxFlags,
};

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

pub use super::lineage::{LineageNode, PackageShape, TxLineage};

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

    // When a pinned unconfirmed tx transitions live to Replaced, the server's
    // minimal replaced fallback omits script/IO fields that Core already dropped.
    // Preserve previously fetched immutable details while clearing mempool lineage.
    if is_replaced {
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
            lineage: raw.lineage.clone(),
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
fn ambiguous_hex_not_found_message(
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

// ---------------------------------------------------------------------------
// JS interop bridge (hydrate externs + non-hydrate SSR stubs)
// ---------------------------------------------------------------------------

#[cfg(feature = "hydrate")]
mod js_bridge {
    use wasm_bindgen::prelude::*;

    #[wasm_bindgen]
    extern "C" {
        #[wasm_bindgen(js_name = hbV2InstallSnapshot, catch)]
        fn js_hb_v2_install_snapshot(
            json: &str,
            is_resync: bool,
        ) -> Result<(), JsValue>;

        #[wasm_bindgen(js_name = hbV2ApplyEffect, catch)]
        fn js_hb_v2_apply_effect(json: &str) -> Result<(), JsValue>;

        #[wasm_bindgen(js_name = hbV2FocusTx, catch)]
        fn js_hb_v2_focus_tx(txid: &str) -> Result<bool, JsValue>;

        #[wasm_bindgen(js_name = hbV2SetPinnedTx, catch)]
        fn js_hb_v2_set_pinned_tx(txid: Option<&str>) -> Result<(), JsValue>;

        #[wasm_bindgen(js_name = hbV2SetPinnedLineage, catch)]
        fn js_hb_v2_set_pinned_lineage(
            lineage_json: Option<&str>,
        ) -> Result<(), JsValue>;

        #[wasm_bindgen(js_name = hbV2SetSpotlightFilter, catch)]
        fn js_hb_v2_set_spotlight_filter(
            band_mask: u32,
            xray_mask: u32,
        ) -> Result<(), JsValue>;

        #[wasm_bindgen(js_name = hbV2StepSpotlight, catch)]
        fn js_hb_v2_step_spotlight(dir: i32) -> Result<String, JsValue>;

        // Pass JS Number (`f64`), not `u64` (BigInt), because JS compares
        // `seg.height === height` with strict equality against Number heights.
        #[wasm_bindgen(js_name = hbV2FocusBlockHeight, catch)]
        fn js_hb_v2_focus_block_height(height: f64) -> Result<bool, JsValue>;

        #[wasm_bindgen(js_name = hbV2SetConnectionState, catch)]
        fn js_hb_v2_set_connection_state(state: &str) -> Result<(), JsValue>;

        #[wasm_bindgen(js_name = hbV2EnterHistoryMode, catch)]
        fn js_hb_v2_enter_history_mode(
            payload_json: &str,
        ) -> Result<bool, JsValue>;

        #[wasm_bindgen(js_name = hbV2ExitHistoryMode, catch)]
        fn js_hb_v2_exit_history_mode() -> Result<(), JsValue>;

        #[wasm_bindgen(js_name = hbV2FocusPendingSlot, catch)]
        fn js_hb_v2_focus_pending_slot(hash: &str) -> Result<bool, JsValue>;

        #[wasm_bindgen(js_name = hbV2IsPendingSlotOffscreen, catch)]
        fn js_hb_v2_is_pending_slot_offscreen(
            hash: &str,
        ) -> Result<bool, JsValue>;

        #[wasm_bindgen(js_name = getHeartbeatRecentBlocks, catch)]
        fn js_get_heartbeat_recent_blocks() -> Result<String, JsValue>;

        #[wasm_bindgen(js_name = renderRhythmStrip, catch)]
        fn js_render_rhythm_strip(
            canvas_id: &str,
            blocks_json: &str,
        ) -> Result<(), JsValue>;
    }

    pub fn hb_v2_install_snapshot(json: &str, is_resync: bool) {
        let _ = js_hb_v2_install_snapshot(json, is_resync);
    }

    pub fn hb_v2_apply_effect(json: &str) {
        let _ = js_hb_v2_apply_effect(json);
    }

    pub fn hb_v2_focus_tx(txid: &str) -> bool {
        js_hb_v2_focus_tx(txid).unwrap_or(false)
    }

    pub fn hb_v2_set_pinned_tx(txid: Option<&str>) {
        let _ = js_hb_v2_set_pinned_tx(txid);
    }

    pub fn hb_v2_set_pinned_lineage(lineage_json: Option<&str>) {
        let _ = js_hb_v2_set_pinned_lineage(lineage_json);
    }

    pub fn hb_v2_set_spotlight_filter(band_mask: u16, xray_mask: u32) {
        let _ = js_hb_v2_set_spotlight_filter(u32::from(band_mask), xray_mask);
    }

    pub fn hb_v2_step_spotlight(dir: i32) -> Option<(String, usize, usize)> {
        let raw = js_hb_v2_step_spotlight(dir).ok()?;
        if raw.is_empty() {
            return None;
        }
        let v: serde_json::Value = serde_json::from_str(&raw).ok()?;
        let txid = v.get("txid")?.as_str()?.to_string();
        let index = v.get("index")?.as_u64()? as usize;
        let total = v.get("total")?.as_u64()? as usize;
        Some((txid, index, total))
    }

    pub fn hb_v2_focus_block_height(height: u64) -> bool {
        js_hb_v2_focus_block_height(height as f64).unwrap_or(false)
    }

    pub fn hb_v2_set_connection_state(state: &str) {
        let _ = js_hb_v2_set_connection_state(state);
    }

    pub fn hb_v2_enter_history_mode(payload_json: &str) -> bool {
        js_hb_v2_enter_history_mode(payload_json).unwrap_or(false)
    }

    pub fn hb_v2_exit_history_mode() {
        let _ = js_hb_v2_exit_history_mode();
    }

    pub fn hb_v2_focus_pending_slot(hash: &str) -> bool {
        js_hb_v2_focus_pending_slot(hash).unwrap_or(false)
    }

    pub fn hb_v2_is_pending_slot_offscreen(hash: &str) -> bool {
        js_hb_v2_is_pending_slot_offscreen(hash).unwrap_or(false)
    }

    pub fn refresh_rhythm_strip_from_canvas() {
        if let Ok(recent) = js_get_heartbeat_recent_blocks() {
            if recent.len() > 2 {
                let _ = js_render_rhythm_strip("rhythm-strip-canvas", &recent);
            }
        }
    }
}

#[cfg(not(feature = "hydrate"))]
mod js_bridge {
    pub fn hb_v2_install_snapshot(_json: &str, _is_resync: bool) {}
    pub fn hb_v2_apply_effect(_json: &str) {}
    pub fn hb_v2_focus_tx(_txid: &str) -> bool {
        false
    }
    pub fn hb_v2_set_pinned_tx(_txid: Option<&str>) {}
    pub fn hb_v2_set_pinned_lineage(_lineage_json: Option<&str>) {}
    pub fn hb_v2_set_spotlight_filter(_band_mask: u16, _xray_mask: u32) {}
    pub fn hb_v2_step_spotlight(_dir: i32) -> Option<(String, usize, usize)> {
        None
    }
    pub fn hb_v2_focus_block_height(_height: u64) -> bool {
        false
    }
    pub fn hb_v2_set_connection_state(_state: &str) {}
    pub fn hb_v2_enter_history_mode(_payload_json: &str) -> bool {
        false
    }
    pub fn hb_v2_exit_history_mode() {}
    pub fn hb_v2_focus_pending_slot(_hash: &str) -> bool {
        false
    }
    pub fn hb_v2_is_pending_slot_offscreen(_hash: &str) -> bool {
        false
    }
}

pub use js_bridge::{
    hb_v2_apply_effect, hb_v2_enter_history_mode, hb_v2_exit_history_mode,
    hb_v2_focus_block_height, hb_v2_focus_pending_slot, hb_v2_focus_tx,
    hb_v2_install_snapshot, hb_v2_is_pending_slot_offscreen,
    hb_v2_set_connection_state, hb_v2_set_pinned_lineage, hb_v2_set_pinned_tx,
    hb_v2_set_spotlight_filter, hb_v2_step_spotlight,
};

// ---------------------------------------------------------------------------
// Hydrate-only v2 mirror client
// ---------------------------------------------------------------------------

#[cfg(feature = "hydrate")]
mod client {
    use std::cell::{Cell, RefCell};
    use std::collections::{HashMap, VecDeque};
    use std::rc::{Rc, Weak};

    use leptos::prelude::*;
    use leptos::web_sys::{
        self, js_sys, AbortController, Event, EventSource, MessageEvent,
        RequestInit, Response,
    };
    use wasm_bindgen::prelude::*;
    use wasm_bindgen::JsCast;

    use super::{
        ambiguous_hex_not_found_message, apply_block_disconnected_to_pinned,
        apply_deep_details, build_canvas_effect_json,
        build_canvas_snapshot_json, classify_deep_detail_failure,
        compute_pinned_queue_position, connection_state_for_mirror,
        format_u64_commas, hb_v2_apply_effect, hb_v2_enter_history_mode,
        hb_v2_exit_history_mode, hb_v2_focus_block_height,
        hb_v2_focus_pending_slot, hb_v2_focus_tx, hb_v2_install_snapshot,
        hb_v2_set_connection_state, hb_v2_set_pinned_tx,
        hb_v2_set_spotlight_filter, hb_v2_step_spotlight, js_bridge,
        normalize_tx_query, parse_history_mode_info, parse_search_query,
        pinned_from_compact, pinned_from_confirmed, pinned_from_replaced,
        retry_delay_ms, update_pinned_from_mirror, ArrivalRateTracker,
        HistoryModeInfo, InitialSearchParam, PendingBlockBanner,
        PinnedTxStatus, PinnedTxView, RawTxDetailResponse, SearchQuery,
    };
    use crate::stats::heartbeat_sync::{
        ApplyEffect, ApplyOutcome, Coverage, FeeBandSummary, HeartbeatDelta,
        HeartbeatMirror, HeartbeatSnapshot, MirrorTxMatch, QueuePosition,
        TxFlags, TxLookupStatus, XRaySummary,
    };

    /// Reactive signals owned by `HeartbeatPage` and updated by `HeartbeatClient`.
    #[derive(Clone, Copy)]
    pub struct HeartbeatClientSignals {
        pub set_loading: WriteSignal<bool>,
        pub set_conn_state: WriteSignal<String>,
        pub set_coverage_note: WriteSignal<Option<String>>,
        pub set_pinned_tx: WriteSignal<Option<PinnedTxView>>,
        pub pinned_tx: ReadSignal<Option<PinnedTxView>>,
        pub set_pinned_queue: WriteSignal<Option<QueuePosition>>,
        pub set_search_feedback: WriteSignal<Option<(bool, String)>>,
        pub set_sse_height: WriteSignal<u64>,
        pub sse_height: ReadSignal<u64>,
        pub set_sse_ts: WriteSignal<u64>,
        pub set_pending_block: WriteSignal<Option<PendingBlockBanner>>,
        pub set_history_mode: WriteSignal<Option<HistoryModeInfo>>,
        pub set_fee_bands: WriteSignal<FeeBandSummary>,
        pub set_xray_summary: WriteSignal<XRaySummary>,
        pub set_spotlight_match_count: WriteSignal<Option<u64>>,
        pub set_arrival_rate: WriteSignal<Option<f64>>,
    }

    type EventListenerEntry = (&'static str, Closure<dyn FnMut(Event)>);

    fn client_now_unix_secs() -> u64 {
        (js_sys::Date::now() / 1000.0).max(0.0) as u64
    }

    /// Monotonic client clock in milliseconds (`performance.now()` with wall-clock fallback)
    /// for throttle intervals and rolling arrival-rate windows so NTP/VM steps cannot stall them.
    fn client_now_ms() -> f64 {
        let perf_now = web_sys::window().and_then(|w| {
            let perf =
                js_sys::Reflect::get(&w, &JsValue::from_str("performance"))
                    .ok()?;
            let now_fn = js_sys::Reflect::get(&perf, &JsValue::from_str("now"))
                .ok()?
                .dyn_into::<js_sys::Function>()
                .ok()?;
            now_fn.call0(&perf).ok()?.as_f64().filter(|v| v.is_finite())
        });
        perf_now.unwrap_or_else(js_sys::Date::now)
    }

    const TX_DETAIL_CACHE_CAP: usize = 64;
    const TX_DETAIL_UNCONFIRMED_FRESH_MS: f64 = 15_000.0;
    const TX_DETAIL_CONFIRMED_FRESH_MS: f64 = 300_000.0;

    #[derive(Clone)]
    struct CachedTxDetail {
        raw: RawTxDetailResponse,
        fetched_at_ms: f64,
        is_confirmed: bool,
    }

    #[derive(Default)]
    struct ClientState {
        mirror: HeartbeatMirror,
        event_source: Option<EventSource>,
        es_listeners: Vec<EventListenerEntry>,
        snapshot_abort: Option<AbortController>,
        lookup_abort: Option<AbortController>,
        block_lookup_abort: Option<AbortController>,
        retry_timer_id: Option<i32>,
        retry_closure: Option<Closure<dyn FnMut()>>,
        sync_watchdog_id: Option<i32>,
        sync_watchdog_closure: Option<Closure<dyn FnMut()>>,
        retry_count: u32,
        connected: bool,
        resume_attempted: bool,
        initial_search_param: Option<InitialSearchParam>,
        history_mode: Option<HistoryModeInfo>,
        pending_block: Option<PendingBlockBanner>,
        visibility_closure: Option<Closure<dyn FnMut(Event)>>,
        select_tx_closure: Option<Closure<dyn FnMut(String)>>,
        clear_pinned_closure: Option<Closure<dyn FnMut()>>,
        history_mode_change_closure: Option<Closure<dyn FnMut(JsValue)>>,
        resync_canvas_closure: Option<Closure<dyn FnMut()>>,
        /// Timestamp (ms) + last emitted value of the O(N) pinned-tx queue scan
        /// so high-rate mempool bursts throttle queue updates to <= once every 2.5s
        /// on their own signal without ever remounting the pinned TX panel.
        last_queue_refresh_ms: f64,
        last_pinned_queue: Option<QueuePosition>,
        /// Timestamp (ms) + last emitted values of the O(N) fee-band & X-Ray scan
        /// (throttled to <= once every 2.0s during steady-state deltas).
        last_bands_refresh_ms: f64,
        last_fee_bands: FeeBandSummary,
        last_xray_summary: XRaySummary,
        /// Active canvas spotlight filter (multi-select fee-band OR bitmask +
        /// multi-select X-Ray bitmask).
        spotlight_band_mask: u16,
        spotlight_xray: u32,
        last_spotlight_match: Option<u64>,
        /// Rolling 60s arrival rate tracker fed by live `MembershipAdd` deltas.
        arrival_tracker: ArrivalRateTracker,
        /// Last published arrival rate quantized to 0.1 tx/s (`None` = never sent)
        /// so the 1s heartbeat timer skips no-op signal updates.
        last_arrival_rate_tenths: Option<Option<u32>>,
        /// Short-lived client cache of `/api/stats/tx/{txid}` responses so walking
        /// back and forth between parent/child pills renders in 0ms without flicker.
        tx_detail_cache: HashMap<String, CachedTxDetail>,
        tx_detail_cache_order: VecDeque<String>,
        destroyed: bool,
    }

    impl ClientState {
        fn get_cached_tx_detail(
            &self,
            txid: &str,
            now_ms: f64,
        ) -> Option<(RawTxDetailResponse, bool)> {
            let entry = self.tx_detail_cache.get(txid)?;
            let ttl = if entry.is_confirmed {
                TX_DETAIL_CONFIRMED_FRESH_MS
            } else {
                TX_DETAIL_UNCONFIRMED_FRESH_MS
            };
            let is_fresh = now_ms >= entry.fetched_at_ms
                && (now_ms - entry.fetched_at_ms) < ttl;
            Some((entry.raw.clone(), is_fresh))
        }

        fn insert_cached_tx_detail(
            &mut self,
            txid: &str,
            raw: RawTxDetailResponse,
            now_ms: f64,
        ) {
            let is_confirmed = raw.confirmed.unwrap_or(false)
                || raw.confirmations.unwrap_or(0) > 0;
            let key = txid.to_ascii_lowercase();
            let existed = self.tx_detail_cache.contains_key(&key);
            self.tx_detail_cache.insert(
                key.clone(),
                CachedTxDetail {
                    raw,
                    fetched_at_ms: now_ms,
                    is_confirmed,
                },
            );
            if !existed {
                self.tx_detail_cache_order.push_back(key);
                while self.tx_detail_cache_order.len() > TX_DETAIL_CACHE_CAP {
                    if let Some(evicted) =
                        self.tx_detail_cache_order.pop_front()
                    {
                        self.tx_detail_cache.remove(&evicted);
                    }
                }
            }
        }

        fn invalidate_all_tx_details(&mut self) {
            self.tx_detail_cache.clear();
            self.tx_detail_cache_order.clear();
        }

        /// On block confirmation, evict newly confirmed txids and mark remaining
        /// unconfirmed entries stale so clicking them right after a block still
        /// renders cached details immediately while refreshing in the background.
        fn handle_block_inclusion_cache(&mut self, confirmed_txids: &[String]) {
            if self.tx_detail_cache.is_empty() {
                return;
            }
            for txid in confirmed_txids {
                self.invalidate_tx_detail(txid);
            }
            for entry in self.tx_detail_cache.values_mut() {
                if !entry.is_confirmed {
                    entry.fetched_at_ms = f64::NEG_INFINITY;
                }
            }
        }

        fn invalidate_tx_detail(&mut self, txid: &str) {
            if self.tx_detail_cache.is_empty() {
                return;
            }
            let key = txid.to_ascii_lowercase();
            if self.tx_detail_cache.remove(&key).is_some() {
                self.tx_detail_cache_order.retain(|k| k != &key);
            }
        }

        /// Hydrate `pv` synchronously from the client detail cache when present.
        /// Returns `true` when the caller should (re)fetch `/api/stats/tx/{txid}`.
        fn hydrate_from_cache_or_mark_loading(
            &self,
            pv: &mut PinnedTxView,
            now_ms: f64,
        ) -> bool {
            let key = pv.txid.to_ascii_lowercase();
            if let Some((cached, is_fresh)) =
                self.get_cached_tx_detail(&key, now_ms)
            {
                apply_deep_details(pv, &cached);
                !is_fresh
            } else {
                pv.deep_loading = true;
                pv.deep_error = None;
                true
            }
        }
    }

    struct ClientInner {
        /// Incremented on `destroy()` to invalidate every callback from this mount.
        generation: Cell<u64>,
        /// Incremented on every snapshot/SSE sync cycle and on `destroy()`.
        cycle_gen: Cell<u64>,
        /// Incremented on every tx search/select/clear and on `destroy()`.
        lookup_gen: Cell<u64>,
        /// Incremented on every block-window lookup, exit-to-LIVE, and `destroy()`.
        block_lookup_gen: Cell<u64>,
        signals: HeartbeatClientSignals,
        state: RefCell<ClientState>,
    }

    /// Browser-side Heartbeat v2 sync client with deterministic generation-guarded cleanup.
    #[derive(Clone)]
    pub struct HeartbeatClient {
        inner: Rc<ClientInner>,
    }

    impl HeartbeatClient {
        pub fn new(signals: HeartbeatClientSignals) -> Self {
            Self {
                inner: Rc::new(ClientInner {
                    generation: Cell::new(1),
                    cycle_gen: Cell::new(1),
                    lookup_gen: Cell::new(1),
                    block_lookup_gen: Cell::new(1),
                    signals,
                    state: RefCell::new(ClientState::default()),
                }),
            }
        }

        fn downgrade(&self) -> Weak<ClientInner> {
            Rc::downgrade(&self.inner)
        }

        fn is_mount_live(&self, mount_gen: u64) -> bool {
            self.inner.generation.get() == mount_gen
        }

        fn is_cycle_live(&self, mount_gen: u64, cycle_gen: u64) -> bool {
            self.inner.generation.get() == mount_gen
                && self.inner.cycle_gen.get() == cycle_gen
        }

        fn is_lookup_live(&self, mount_gen: u64, lookup_gen: u64) -> bool {
            self.inner.generation.get() == mount_gen
                && self.inner.lookup_gen.get() == lookup_gen
        }

        fn is_block_lookup_live(
            &self,
            mount_gen: u64,
            block_lookup_gen: u64,
        ) -> bool {
            self.inner.generation.get() == mount_gen
                && self.inner.block_lookup_gen.get() == block_lookup_gen
        }

        /// Start the v2 snapshot + SSE sync loop and attach window/document listeners.
        pub fn start(&self, initial_search_param: Option<InitialSearchParam>) {
            let mount_gen = self.inner.generation.get();

            // Register visibilitychange listener (reconnect only if stream is closed).
            let vis_client = self.downgrade();
            let vis_cb = Closure::<dyn FnMut(Event)>::new(move |_ev: Event| {
                let Some(vis_client) = upgrade_client(&vis_client) else {
                    return;
                };
                if !vis_client.is_mount_live(mount_gen) {
                    return;
                }
                let Some(doc) = web_sys::window().and_then(|w| w.document())
                else {
                    return;
                };
                if doc.hidden() {
                    return;
                }
                let needs_resync = {
                    let st = vis_client.inner.state.borrow();
                    if st.destroyed || st.snapshot_abort.is_some() {
                        false
                    } else {
                        match &st.event_source {
                            None => true,
                            Some(es) => {
                                es.ready_state() == EventSource::CLOSED
                                    || !st.connected
                                        && es.ready_state()
                                            != EventSource::CONNECTING
                            }
                        }
                    }
                };
                if needs_resync {
                    vis_client.fetch_and_connect(true);
                }
            });

            if let Some(doc) = web_sys::window().and_then(|w| w.document()) {
                let _ = doc.add_event_listener_with_callback(
                    "visibilitychange",
                    vis_cb.as_ref().unchecked_ref(),
                );
            }

            // `?block=` queries hit the DB-backed `/api/stats/heartbeat/block/{query}`
            // endpoint directly and do not depend on the live mempool snapshot.
            let (immediate_block, deferred_param) = match initial_search_param {
                Some(InitialSearchParam::Block(query)) => (Some(query), None),
                other => (None, other),
            };

            {
                let mut st = self.inner.state.borrow_mut();
                st.initial_search_param = deferred_param;
                st.visibility_closure = Some(vis_cb);
            }

            self.install_js_callbacks(mount_gen);
            self.fetch_and_connect(false);
            if let Some(query) = immediate_block {
                self.search(&format!("block:{query}"));
            }
        }

        fn install_js_callbacks(&self, mount_gen: u64) {
            // Register canvas/feed -> WASM selection and history-mode bridges on window.
            let sel_client = self.downgrade();
            let select_cb =
                Closure::<dyn FnMut(String)>::new(move |txid: String| {
                    let Some(sel_client) = upgrade_client(&sel_client) else {
                        return;
                    };
                    if !sel_client.is_mount_live(mount_gen) {
                        return;
                    }
                    sel_client.select_tx_from_canvas(&txid);
                });

            let clr_client = self.downgrade();
            let clear_cb = Closure::<dyn FnMut()>::new(move || {
                let Some(clr_client) = upgrade_client(&clr_client) else {
                    return;
                };
                if !clr_client.is_mount_live(mount_gen) {
                    return;
                }
                clr_client.clear_pinned_tx();
            });

            let hm_client = self.downgrade();
            let history_mode_cb =
                Closure::<dyn FnMut(JsValue)>::new(move |val: JsValue| {
                    let Some(hm_client) = upgrade_client(&hm_client) else {
                        return;
                    };
                    if !hm_client.is_mount_live(mount_gen) {
                        return;
                    }
                    let info_json = val.as_string().unwrap_or_default();
                    if info_json.trim().is_empty() {
                        let _ = hm_client.begin_block_lookup_generation();
                        hm_client.set_history_mode_if_changed(None);
                        return;
                    }
                    let next = parse_history_mode_info(&info_json);
                    hm_client.set_history_mode_if_changed(next);
                });

            let resync_client = self.downgrade();
            let resync_cb = Closure::<dyn FnMut()>::new(move || {
                let Some(resync_client) = upgrade_client(&resync_client) else {
                    return;
                };
                if !resync_client.is_mount_live(mount_gen) {
                    return;
                }
                let snapshot_json = {
                    let st = resync_client.inner.state.borrow();
                    if st.destroyed || st.mirror.revision().is_none() {
                        None
                    } else {
                        Some(build_canvas_snapshot_json(&st.mirror))
                    }
                };
                if let Some(json) = snapshot_json {
                    hb_v2_install_snapshot(&json, true);
                }
            });

            if let Some(win) = web_sys::window() {
                let _ = js_sys::Reflect::set(
                    &win,
                    &JsValue::from_str("__hbSelectTx"),
                    select_cb.as_ref().unchecked_ref(),
                );
                let _ = js_sys::Reflect::set(
                    &win,
                    &JsValue::from_str("__hbClearPinnedTx"),
                    clear_cb.as_ref().unchecked_ref(),
                );
                let _ = js_sys::Reflect::set(
                    &win,
                    &JsValue::from_str("__hbHistoryModeChange"),
                    history_mode_cb.as_ref().unchecked_ref(),
                );
                let _ = js_sys::Reflect::set(
                    &win,
                    &JsValue::from_str("__hbResyncCanvasFromMirror"),
                    resync_cb.as_ref().unchecked_ref(),
                );
            }

            {
                let mut st = self.inner.state.borrow_mut();
                st.select_tx_closure = Some(select_cb);
                st.clear_pinned_closure = Some(clear_cb);
                st.history_mode_change_closure = Some(history_mode_cb);
                st.resync_canvas_closure = Some(resync_cb);
            }
        }

        fn set_history_mode_if_changed(&self, next: Option<HistoryModeInfo>) {
            let changed = {
                let mut st = self.inner.state.borrow_mut();
                if st.history_mode != next {
                    st.history_mode = next.clone();
                    true
                } else {
                    false
                }
            };
            if changed {
                let _ = self.inner.signals.set_history_mode.try_set(next);
            }
        }

        fn set_pinned_queue_if_changed(&self, next: Option<QueuePosition>) {
            let changed = {
                let mut st = self.inner.state.borrow_mut();
                if st.last_pinned_queue != next {
                    st.last_pinned_queue = next;
                    true
                } else {
                    false
                }
            };
            if changed {
                let _ = self.inner.signals.set_pinned_queue.try_set(next);
            }
        }

        fn set_pending_block_if_changed(
            &self,
            next: Option<PendingBlockBanner>,
        ) {
            let changed = {
                let mut st = self.inner.state.borrow_mut();
                if st.pending_block != next {
                    st.pending_block = next.clone();
                    true
                } else {
                    false
                }
            };
            if changed {
                let _ = self.inner.signals.set_pending_block.try_set(next);
            }
        }

        /// Close active EventSource, abort in-flight fetches, clear timers, and detach all listeners.
        pub fn destroy(&self) {
            self.inner
                .generation
                .set(self.inner.generation.get().wrapping_add(1));
            self.inner
                .cycle_gen
                .set(self.inner.cycle_gen.get().wrapping_add(1));
            self.inner
                .lookup_gen
                .set(self.inner.lookup_gen.get().wrapping_add(1));
            self.inner
                .block_lookup_gen
                .set(self.inner.block_lookup_gen.get().wrapping_add(1));

            let (
                es,
                es_listeners,
                snap_abort,
                lookup_abort,
                block_lookup_abort,
                timer_id,
                _retry_cb,
                watchdog_id,
                _watchdog_cb,
                vis_cb,
                _sel_cb,
                _clr_cb,
                _hm_cb,
                _resync_cb,
            ) = {
                let mut st = self.inner.state.borrow_mut();
                st.destroyed = true;
                st.connected = false;
                st.history_mode = None;
                st.pending_block = None;
                st.mirror = HeartbeatMirror::default();
                (
                    st.event_source.take(),
                    std::mem::take(&mut st.es_listeners),
                    st.snapshot_abort.take(),
                    st.lookup_abort.take(),
                    st.block_lookup_abort.take(),
                    st.retry_timer_id.take(),
                    st.retry_closure.take(),
                    st.sync_watchdog_id.take(),
                    st.sync_watchdog_closure.take(),
                    st.visibility_closure.take(),
                    st.select_tx_closure.take(),
                    st.clear_pinned_closure.take(),
                    st.history_mode_change_closure.take(),
                    st.resync_canvas_closure.take(),
                )
            };

            teardown_event_source(es, es_listeners);
            if let Some(ac) = snap_abort {
                ac.abort();
            }
            if let Some(ac) = lookup_abort {
                ac.abort();
            }
            if let Some(ac) = block_lookup_abort {
                ac.abort();
            }
            if let Some(win) = web_sys::window() {
                if let Some(id) = timer_id {
                    win.clear_timeout_with_handle(id);
                }
                if let Some(id) = watchdog_id {
                    win.clear_timeout_with_handle(id);
                }
                let _ = js_sys::Reflect::delete_property(
                    &win,
                    &JsValue::from_str("__hbSelectTx"),
                );
                let _ = js_sys::Reflect::delete_property(
                    &win,
                    &JsValue::from_str("__hbClearPinnedTx"),
                );
                let _ = js_sys::Reflect::delete_property(
                    &win,
                    &JsValue::from_str("__hbHistoryModeChange"),
                );
                let _ = js_sys::Reflect::delete_property(
                    &win,
                    &JsValue::from_str("__hbResyncCanvasFromMirror"),
                );
                if let Some(doc) = win.document() {
                    if let Some(cb) = vis_cb {
                        let _ = doc.remove_event_listener_with_callback(
                            "visibilitychange",
                            cb.as_ref().unchecked_ref(),
                        );
                    }
                }
            }
        }

        fn close_event_source(&self) {
            let (es, es_listeners) = {
                let mut st = self.inner.state.borrow_mut();
                st.connected = false;
                (st.event_source.take(), std::mem::take(&mut st.es_listeners))
            };
            teardown_event_source(es, es_listeners);
        }

        fn clear_retry_timer(&self) {
            let (timer_id, _cb) = {
                let mut st = self.inner.state.borrow_mut();
                (st.retry_timer_id.take(), st.retry_closure.take())
            };
            if let Some(id) = timer_id {
                if let Some(win) = web_sys::window() {
                    win.clear_timeout_with_handle(id);
                }
            }
        }

        fn clear_sync_watchdog(&self) {
            let (timer_id, _cb) = {
                let mut st = self.inner.state.borrow_mut();
                (st.sync_watchdog_id.take(), st.sync_watchdog_closure.take())
            };
            if let Some(id) = timer_id {
                if let Some(win) = web_sys::window() {
                    win.clear_timeout_with_handle(id);
                }
            }
        }

        /// Guard against being stranded in `"syncing"` across a server restart
        /// (hung snapshot fetch, stalled EventSource CONNECTING, or a missed
        /// `resync_required` during initial boot checkpoint).
        fn arm_sync_watchdog(&self, mount_gen: u64, cycle_gen: u64) {
            const SYNC_WATCHDOG_MS: i32 = 20_000;
            self.clear_sync_watchdog();
            let wd_client = self.downgrade();
            let cb = Closure::<dyn FnMut()>::new(move || {
                let Some(wd_client) = upgrade_client(&wd_client) else {
                    return;
                };
                if !wd_client.is_cycle_live(mount_gen, cycle_gen) {
                    return;
                }
                {
                    let mut st = wd_client.inner.state.borrow_mut();
                    st.sync_watchdog_id = None;
                }
                wd_client.fetch_and_connect(true);
            });
            if let Some(win) = web_sys::window() {
                if let Ok(id) = win
                    .set_timeout_with_callback_and_timeout_and_arguments_0(
                        cb.as_ref().unchecked_ref(),
                        SYNC_WATCHDOG_MS,
                    )
                {
                    let mut st = self.inner.state.borrow_mut();
                    st.sync_watchdog_id = Some(id);
                    st.sync_watchdog_closure = Some(cb);
                }
            }
        }

        fn set_conn_state(&self, state: &str) {
            if state != "syncing" {
                self.clear_sync_watchdog();
            }
            let _ =
                self.inner.signals.set_conn_state.try_set(state.to_string());
            hb_v2_set_connection_state(state);
        }

        /// Fetch `/api/stats/heartbeat/snapshot`, install it into the mirror, and open `/api/stats/heartbeat/v2`.
        fn fetch_and_connect(&self, is_resync: bool) {
            let mount_gen = self.inner.generation.get();
            let cycle_gen = self.inner.cycle_gen.get().wrapping_add(1);
            self.inner.cycle_gen.set(cycle_gen);

            self.close_event_source();
            self.clear_retry_timer();

            let prev_abort = {
                let mut st = self.inner.state.borrow_mut();
                if st.destroyed {
                    return;
                }
                st.resume_attempted = true;
                st.snapshot_abort.take()
            };
            if let Some(ac) = prev_abort {
                ac.abort();
            }

            self.set_conn_state("syncing");
            self.arm_sync_watchdog(mount_gen, cycle_gen);

            let Ok(controller) = AbortController::new() else {
                self.schedule_retry(mount_gen, cycle_gen);
                return;
            };
            let fetch_controller = controller.clone();
            {
                let mut st = self.inner.state.borrow_mut();
                st.snapshot_abort = Some(controller);
            }

            let ok_client = self.downgrade();
            let err_client = self.downgrade();
            let on_ok = move |status: u16, body: String| {
                let Some(ok_client) = upgrade_client(&ok_client) else {
                    return;
                };
                if !ok_client.is_cycle_live(mount_gen, cycle_gen) {
                    return;
                }
                {
                    ok_client.inner.state.borrow_mut().snapshot_abort = None;
                }
                if status != 200 {
                    let _ = ok_client.inner.signals.set_loading.try_set(false);
                    ok_client.set_conn_state("disconnected");
                    ok_client.schedule_retry(mount_gen, cycle_gen);
                    return;
                }
                let Ok(snapshot) =
                    serde_json::from_str::<HeartbeatSnapshot>(&body)
                else {
                    let _ = ok_client.inner.signals.set_loading.try_set(false);
                    ok_client.set_conn_state("disconnected");
                    ok_client.schedule_retry(mount_gen, cycle_gen);
                    return;
                };
                ok_client.install_snapshot_and_open_stream(
                    snapshot,
                    Some(body),
                    is_resync,
                    mount_gen,
                    cycle_gen,
                );
            };
            let on_err = move |_err: String| {
                let Some(err_client) = upgrade_client(&err_client) else {
                    return;
                };
                if !err_client.is_cycle_live(mount_gen, cycle_gen) {
                    return;
                }
                {
                    err_client.inner.state.borrow_mut().snapshot_abort = None;
                }
                let _ = err_client.inner.signals.set_loading.try_set(false);
                err_client.set_conn_state("disconnected");
                err_client.schedule_retry(mount_gen, cycle_gen);
            };

            if !is_resync {
                if let Some(early_promise) = take_early_snapshot_promise() {
                    attach_response_promise(early_promise, on_ok, on_err);
                    return;
                }
            }

            fetch_text_with_abort(
                "/api/stats/heartbeat/snapshot",
                &fetch_controller,
                on_ok,
                on_err,
            );
        }

        fn install_snapshot_and_open_stream(
            &self,
            snapshot: HeartbeatSnapshot,
            raw_snapshot_json: Option<String>,
            is_resync: bool,
            mount_gen: u64,
            cycle_gen: u64,
        ) {
            if !self.is_cycle_live(mount_gen, cycle_gen) {
                return;
            }

            let existing_pinned =
                self.inner.signals.pinned_tx.try_get_untracked().flatten();

            let extracted = {
                let mut st = self.inner.state.borrow_mut();
                if st.destroyed {
                    return;
                }
                if st.mirror.install_snapshot(snapshot).is_err() {
                    drop(st);
                    let _ = self.inner.signals.set_loading.try_set(false);
                    self.set_conn_state("disconnected");
                    self.schedule_retry(mount_gen, cycle_gen);
                    return;
                }
                st.resume_attempted = false;
                let Some((epoch, seq)) = st.mirror.revision() else {
                    drop(st);
                    let _ = self.inner.signals.set_loading.try_set(false);
                    self.set_conn_state("disconnected");
                    self.schedule_retry(mount_gen, cycle_gen);
                    return;
                };
                let epoch = epoch.to_string();
                // Reuse the server's pre-sorted snapshot JSON directly when available,
                // avoiding a ~10 MB re-serialization + 50k-item sort inside WASM on mobile.
                let snapshot_json = raw_snapshot_json
                    .unwrap_or_else(|| build_canvas_snapshot_json(&st.mirror));
                let coverage_note =
                    st.mirror.coverage().reason().map(str::to_string);
                let newest_block = st
                    .mirror
                    .recent_blocks()
                    .last()
                    .map(|b| (b.height, b.timestamp));
                let client_now = client_now_unix_secs();
                let pending_banner =
                    st.mirror.pending_blocks().last().map(|pb| {
                        let received_at_client = st
                            .pending_block
                            .as_ref()
                            .filter(|existing| existing.hash == pb.hash)
                            .map(|existing| existing.received_at_client)
                            .unwrap_or_else(|| {
                                if pb.observed_at > 0 {
                                    pb.observed_at.min(client_now)
                                } else {
                                    client_now
                                }
                            });
                        PendingBlockBanner {
                            hash: pb.hash.clone(),
                            observed_at: pb.observed_at,
                            received_at_client,
                        }
                    });
                let (updated_pinned, updated_queue) = match existing_pinned
                    .as_ref()
                {
                    Some(existing) => {
                        let mut pv = existing.clone();
                        update_pinned_from_mirror(&mut pv, &st.mirror);
                        let q = compute_pinned_queue_position(&pv, &st.mirror);
                        let changed = (&pv != existing).then_some(pv);
                        (changed, q)
                    }
                    None => (None, None),
                };
                let now_ms = client_now_ms();
                st.last_queue_refresh_ms = now_ms;
                let (fee_bands, xray_summary) = st.mirror.mempool_breakdown();
                st.last_fee_bands = fee_bands;
                st.last_xray_summary = xray_summary;
                st.last_bands_refresh_ms = now_ms;
                let spotlight_match =
                    if st.spotlight_band_mask != 0 || st.spotlight_xray != 0 {
                        Some(st.mirror.count_matching_spotlight(
                            st.spotlight_band_mask,
                            st.spotlight_xray,
                        ))
                    } else {
                        None
                    };
                st.last_spotlight_match = spotlight_match;
                st.arrival_tracker.reset(now_ms);
                st.last_arrival_rate_tenths = Some(None);
                // Consume on the first successful snapshot install regardless of
                // `is_resync` so a transient initial snapshot failure cannot drop
                // `?tx=` deep links.
                let initial_search = st.initial_search_param.take();
                (
                    epoch,
                    seq,
                    snapshot_json,
                    coverage_note,
                    newest_block,
                    pending_banner,
                    updated_pinned,
                    updated_queue,
                    initial_search,
                    fee_bands,
                    xray_summary,
                    spotlight_match,
                )
            };

            let (
                epoch,
                seq,
                snapshot_json,
                coverage_note,
                newest_block,
                pending_banner,
                updated_pinned,
                updated_queue,
                initial_search,
                fee_bands,
                xray_summary,
                spotlight_match,
            ) = extracted;

            let _ = self.inner.signals.set_coverage_note.try_set(coverage_note);
            let _ = self.inner.signals.set_fee_bands.try_set(fee_bands);
            let _ = self.inner.signals.set_xray_summary.try_set(xray_summary);
            let _ = self
                .inner
                .signals
                .set_spotlight_match_count
                .try_set(spotlight_match);
            let _ = self.inner.signals.set_arrival_rate.try_set(None);
            self.set_pending_block_if_changed(pending_banner);
            self.set_pinned_queue_if_changed(updated_queue);

            if let Some(pv) = updated_pinned {
                let _ = self.inner.signals.set_pinned_tx.try_set(Some(pv));
            }

            if let Some((height, ts)) = newest_block {
                self.advance_header_block(height, ts);
            }

            hb_v2_install_snapshot(&snapshot_json, is_resync);
            let _ = self.inner.signals.set_loading.try_set(false);

            if let Some(param) = initial_search {
                match param {
                    InitialSearchParam::Tx(tx) => {
                        self.search(&format!("tx:{tx}"));
                    }
                    InitialSearchParam::Block(block) => {
                        self.search(&format!("block:{block}"));
                    }
                }
            }

            self.open_event_source(&epoch, seq, mount_gen, cycle_gen);
        }

        fn open_event_source(
            &self,
            epoch: &str,
            seq: u64,
            mount_gen: u64,
            cycle_gen: u64,
        ) {
            if !self.is_cycle_live(mount_gen, cycle_gen) {
                return;
            }
            let encoded_epoch: String =
                js_sys::encode_uri_component(epoch).into();
            let url = format!(
                "/api/stats/heartbeat/v2?epoch={encoded_epoch}&after={seq}"
            );
            let Ok(es) = EventSource::new(&url) else {
                self.set_conn_state("disconnected");
                self.schedule_retry(mount_gen, cycle_gen);
                return;
            };

            // 1. open
            let open_client = self.downgrade();
            let on_open =
                Closure::<dyn FnMut(Event)>::new(move |_ev: Event| {
                    let Some(open_client) = upgrade_client(&open_client) else {
                        return;
                    };
                    if !open_client.is_cycle_live(mount_gen, cycle_gen) {
                        return;
                    }
                    let (cs, note) = {
                        let mut st = open_client.inner.state.borrow_mut();
                        // Keep retry_count until an actual healthy delta arrives so a
                        // slow client stuck in an open -> resync_required loop still
                        // backs off exponentially instead of spinning infinitely.
                        st.connected = true;
                        st.resume_attempted = false;
                        // Reset the rolling arrival-rate window on every SSE open/resume
                        // so buffered replay deltas never produce an artificial tx/s spike.
                        st.arrival_tracker.reset(client_now_ms());
                        st.last_arrival_rate_tenths = Some(None);
                        let cs = connection_state_for_mirror(
                            true,
                            false,
                            false,
                            st.mirror.coverage(),
                        );
                        let note =
                            st.mirror.coverage().reason().map(str::to_string);
                        (cs, note)
                    };
                    open_client.set_conn_state(cs);
                    if cs == "syncing" {
                        open_client.arm_sync_watchdog(mount_gen, cycle_gen);
                    }
                    let _ = open_client
                        .inner
                        .signals
                        .set_arrival_rate
                        .try_set(None);
                    let _ = open_client
                        .inner
                        .signals
                        .set_coverage_note
                        .try_set(note);
                });

            // 2. delta
            let delta_client = self.downgrade();
            let on_delta =
                Closure::<dyn FnMut(Event)>::new(move |ev: Event| {
                    let Some(delta_client) = upgrade_client(&delta_client)
                    else {
                        return;
                    };
                    if !delta_client.is_cycle_live(mount_gen, cycle_gen) {
                        return;
                    }
                    let Ok(msg) = ev.dyn_into::<MessageEvent>() else {
                        return;
                    };
                    let Some(raw) = msg.data().as_string() else {
                        return;
                    };
                    let Ok(delta) =
                        serde_json::from_str::<HeartbeatDelta>(&raw)
                    else {
                        web_sys::console::warn_1(&JsValue::from_str(
                            "[heartbeat-v2] ignoring malformed delta frame",
                        ));
                        return;
                    };
                    delta_client.handle_delta(delta, mount_gen, cycle_gen);
                });

            // 3. resync_required: close EventSource and schedule jittered/backed-off
            //    snapshot resync so thundering herds and slow mobile loops throttle cleanly.
            let resync_client = self.downgrade();
            let on_resync =
                Closure::<dyn FnMut(Event)>::new(move |_ev: Event| {
                    let Some(resync_client) = upgrade_client(&resync_client)
                    else {
                        return;
                    };
                    if !resync_client.is_cycle_live(mount_gen, cycle_gen) {
                        return;
                    }
                    resync_client.close_event_source();
                    resync_client.inner.state.borrow_mut().resume_attempted =
                        true;
                    resync_client.set_conn_state("syncing");
                    resync_client.schedule_retry(mount_gen, cycle_gen);
                });

            // 4. error: immediately close EventSource and schedule exponential backoff retry.
            let err_client = self.downgrade();
            let on_error =
                Closure::<dyn FnMut(Event)>::new(move |_ev: Event| {
                    let Some(err_client) = upgrade_client(&err_client) else {
                        return;
                    };
                    if !err_client.is_cycle_live(mount_gen, cycle_gen) {
                        return;
                    }
                    err_client.close_event_source();
                    err_client.set_conn_state("disconnected");
                    err_client.schedule_retry(mount_gen, cycle_gen);
                });

            let listeners: Vec<EventListenerEntry> = vec![
                ("open", on_open),
                ("delta", on_delta),
                ("resync_required", on_resync),
                ("error", on_error),
            ];
            for (name, cb) in &listeners {
                let _ = es.add_event_listener_with_callback(
                    name,
                    cb.as_ref().unchecked_ref(),
                );
            }

            {
                let mut st = self.inner.state.borrow_mut();
                st.event_source = Some(es);
                st.es_listeners = listeners;
            }
        }

        fn handle_delta(
            &self,
            delta: HeartbeatDelta,
            mount_gen: u64,
            cycle_gen: u64,
        ) {
            if !self.is_cycle_live(mount_gen, cycle_gen) {
                return;
            }

            struct AppliedStep {
                effect_json: String,
                block_update: Option<(u64, u64)>,
                disconnected_reconcile: Option<Option<(u64, u64)>>,
                pending_update: Option<Option<PendingBlockBanner>>,
                coverage_update: Option<(&'static str, Option<String>)>,
                updated_pinned: Option<PinnedTxView>,
                queue_update: Option<Option<QueuePosition>>,
                fee_bands_update: Option<FeeBandSummary>,
                xray_update: Option<XRaySummary>,
                spotlight_match_update: Option<Option<u64>>,
            }

            enum Step {
                Ignore,
                Resync,
                Apply(Box<AppliedStep>),
            }

            let step = {
                let mut st = self.inner.state.borrow_mut();
                let (outcome, effect) =
                    st.mirror.apply_delta_with_effect(&delta);
                match outcome {
                    ApplyOutcome::DuplicateIgnored => Step::Ignore,
                    ApplyOutcome::ResyncNeeded(_) => Step::Resync,
                    ApplyOutcome::Applied => {
                        let Some(eff) = effect else {
                            return;
                        };
                        let effect_json = build_canvas_effect_json(&eff);
                        let block_update = match &eff {
                            ApplyEffect::BlockDetails(blk) => {
                                Some((blk.height, blk.timestamp))
                            }
                            _ => None,
                        };
                        let pending_update = match &eff {
                            ApplyEffect::BlockObserved {
                                hash,
                                observed_at,
                            } => Some(Some(PendingBlockBanner {
                                hash: hash.clone(),
                                observed_at: *observed_at,
                                received_at_client: client_now_unix_secs(),
                            })),
                            ApplyEffect::BlockDetails(_)
                            | ApplyEffect::BlockDisconnected { .. } => {
                                let client_now = client_now_unix_secs();
                                Some(st.mirror.pending_blocks().last().map(
                                    |pb| {
                                        let received_at_client = st
                                            .pending_block
                                            .as_ref()
                                            .filter(|existing| {
                                                existing.hash == pb.hash
                                            })
                                            .map(|existing| {
                                                existing.received_at_client
                                            })
                                            .unwrap_or_else(|| {
                                                if pb.observed_at > 0 {
                                                    pb.observed_at
                                                        .min(client_now)
                                                } else {
                                                    client_now
                                                }
                                            });
                                        PendingBlockBanner {
                                            hash: pb.hash.clone(),
                                            observed_at: pb.observed_at,
                                            received_at_client,
                                        }
                                    },
                                ))
                            }
                            _ => None,
                        };
                        let coverage_update = match &eff {
                            ApplyEffect::CoverageChanged { coverage } => {
                                let cs = connection_state_for_mirror(
                                    st.connected,
                                    false,
                                    false,
                                    coverage,
                                );
                                Some((
                                    cs,
                                    coverage.reason().map(str::to_string),
                                ))
                            }
                            _ => None,
                        };
                        let disconnected_hash = match &eff {
                            ApplyEffect::BlockDisconnected { hash } => {
                                Some(hash.as_str())
                            }
                            _ => None,
                        };
                        let disconnected_reconcile =
                            if disconnected_hash.is_some() {
                                Some(
                                    st.mirror
                                        .recent_blocks()
                                        .last()
                                        .map(|b| (b.height, b.timestamp)),
                                )
                            } else {
                                None
                            };
                        let force_queue_refresh = matches!(
                            eff,
                            ApplyEffect::BlockInclusion { .. }
                                | ApplyEffect::BlockDisconnected { .. }
                        );
                        match &eff {
                            ApplyEffect::BlockInclusion {
                                confirmed_txids,
                                ..
                            } => {
                                st.handle_block_inclusion_cache(
                                    confirmed_txids,
                                );
                            }
                            ApplyEffect::BlockDisconnected { .. } => {
                                // A reorg can invalidate previously cached confirmed
                                // tx details as well as unconfirmed lineage.
                                st.invalidate_all_tx_details();
                            }
                            ApplyEffect::MembershipRemove { txids } => {
                                for removed_id in txids {
                                    st.invalidate_tx_detail(removed_id);
                                }
                            }
                            _ => {}
                        }
                        // Healthy delta applied: reset backoff retry counter.
                        st.retry_count = 0;
                        let now_ms = client_now_ms();
                        // Only count genuine live arrivals (first_seen > 0) so
                        // checkpoint backfills (first_seen == 0) never spike tx/s.
                        if matches!(
                            eff,
                            ApplyEffect::MembershipAdd { first_seen, .. } if first_seen > 0
                        ) {
                            st.arrival_tracker.record(now_ms);
                        }
                        let bands_elapsed_ok = now_ms
                            < st.last_bands_refresh_ms
                            || (now_ms - st.last_bands_refresh_ms) >= 2_000.0;
                        let (
                            fee_bands_update,
                            xray_update,
                            spotlight_match_update,
                        ) = if force_queue_refresh || bands_elapsed_ok {
                            st.last_bands_refresh_ms = now_ms;
                            let (next_bands, next_xray) =
                                st.mirror.mempool_breakdown();
                            let fb = if next_bands != st.last_fee_bands {
                                st.last_fee_bands = next_bands;
                                Some(next_bands)
                            } else {
                                None
                            };
                            let xr = if next_xray != st.last_xray_summary {
                                st.last_xray_summary = next_xray;
                                Some(next_xray)
                            } else {
                                None
                            };
                            let next_match = if st.spotlight_band_mask != 0
                                || st.spotlight_xray != 0
                            {
                                Some(st.mirror.count_matching_spotlight(
                                    st.spotlight_band_mask,
                                    st.spotlight_xray,
                                ))
                            } else {
                                None
                            };
                            let sm = if next_match != st.last_spotlight_match {
                                st.last_spotlight_match = next_match;
                                Some(next_match)
                            } else {
                                None
                            };
                            (fb, xr, sm)
                        } else {
                            (None, None, None)
                        };
                        let (updated_pinned, queue_update) = self
                            .inner
                            .signals
                            .pinned_tx
                            .try_with_untracked(|opt| {
                                let Some(existing) = opt.as_ref() else {
                                    return (None, None);
                                };
                                let delta_affects_pinned = match &eff {
                                    ApplyEffect::MembershipAdd {
                                        txid, ..
                                    } => txid == &existing.txid,
                                    ApplyEffect::TxDetails { tx } => {
                                        tx.txid == existing.txid
                                    }
                                    ApplyEffect::MembershipRemove { txids } => {
                                        txids
                                            .iter()
                                            .any(|id| id == &existing.txid)
                                    }
                                    ApplyEffect::BlockInclusion { .. }
                                    | ApplyEffect::BlockDetails(_)
                                    | ApplyEffect::BlockDisconnected {
                                        ..
                                    } => true,
                                    _ => false,
                                };
                                let elapsed_ok = now_ms
                                    < st.last_queue_refresh_ms
                                    || (now_ms - st.last_queue_refresh_ms)
                                        >= 2_500.0;
                                if !delta_affects_pinned
                                    && !force_queue_refresh
                                    && !elapsed_ok
                                {
                                    return (None, None);
                                }
                                if !delta_affects_pinned {
                                    // Unrelated mempool delta: refresh queue position by
                                    // reference with zero PinnedTxView clones.
                                    if matches!(
                                        existing.status,
                                        PinnedTxStatus::Unconfirmed
                                    ) {
                                        st.last_queue_refresh_ms = now_ms;
                                    }
                                    let next_q = compute_pinned_queue_position(
                                        existing, &st.mirror,
                                    );
                                    let qu = if next_q != st.last_pinned_queue {
                                        st.last_pinned_queue = next_q;
                                        Some(next_q)
                                    } else {
                                        None
                                    };
                                    return (None, qu);
                                }
                                let mut pv = existing.clone();
                                if let Some(dhash) = disconnected_hash {
                                    apply_block_disconnected_to_pinned(
                                        &mut pv, dhash,
                                    );
                                }
                                update_pinned_from_mirror(&mut pv, &st.mirror);
                                let rate_or_status_changed = pv.fee
                                    != existing.fee
                                    || pv.vsize != existing.vsize
                                    || pv.status != existing.status;
                                let should_refresh_queue = !matches!(
                                    pv.status,
                                    PinnedTxStatus::Unconfirmed
                                )
                                    || force_queue_refresh
                                    || rate_or_status_changed
                                    || elapsed_ok;
                                let qu = if should_refresh_queue {
                                    if matches!(
                                        pv.status,
                                        PinnedTxStatus::Unconfirmed
                                    ) {
                                        st.last_queue_refresh_ms = now_ms;
                                    }
                                    let next_q = compute_pinned_queue_position(
                                        &pv, &st.mirror,
                                    );
                                    if next_q != st.last_pinned_queue {
                                        st.last_pinned_queue = next_q;
                                        Some(next_q)
                                    } else {
                                        None
                                    }
                                } else {
                                    None
                                };
                                ((&pv != existing).then_some(pv), qu)
                            })
                            .unwrap_or((None, None));
                        Step::Apply(Box::new(AppliedStep {
                            effect_json,
                            block_update,
                            disconnected_reconcile,
                            pending_update,
                            coverage_update,
                            updated_pinned,
                            queue_update,
                            fee_bands_update,
                            xray_update,
                            spotlight_match_update,
                        }))
                    }
                }
            };

            match step {
                Step::Ignore => {}
                Step::Resync => {
                    self.close_event_source();
                    self.inner.state.borrow_mut().resume_attempted = true;
                    self.set_conn_state("syncing");
                    self.schedule_retry(mount_gen, cycle_gen);
                }
                Step::Apply(applied) => {
                    let AppliedStep {
                        effect_json,
                        block_update,
                        disconnected_reconcile,
                        pending_update,
                        coverage_update,
                        updated_pinned,
                        queue_update,
                        fee_bands_update,
                        xray_update,
                        spotlight_match_update,
                    } = *applied;
                    hb_v2_apply_effect(&effect_json);
                    if let Some(bands) = fee_bands_update {
                        let _ = self.inner.signals.set_fee_bands.try_set(bands);
                    }
                    if let Some(xr) = xray_update {
                        let _ = self.inner.signals.set_xray_summary.try_set(xr);
                    }
                    if let Some(sm) = spotlight_match_update {
                        let _ = self
                            .inner
                            .signals
                            .set_spotlight_match_count
                            .try_set(sm);
                    }
                    if let Some(q) = queue_update {
                        let _ = self.inner.signals.set_pinned_queue.try_set(q);
                    }
                    if let Some(pb) = pending_update {
                        self.set_pending_block_if_changed(pb);
                    }
                    if let Some((height, ts)) = block_update {
                        self.advance_header_block(height, ts);
                        js_bridge::refresh_rhythm_strip_from_canvas();
                    }
                    if let Some(remaining_tip) = disconnected_reconcile {
                        self.reconcile_header_block(remaining_tip);
                        js_bridge::refresh_rhythm_strip_from_canvas();
                    }
                    if let Some((cs, note)) = coverage_update {
                        self.set_conn_state(cs);
                        let _ =
                            self.inner.signals.set_coverage_note.try_set(note);
                    }
                    if let Some(pv) = updated_pinned {
                        let check_rbf_txid =
                            matches!(pv.status, PinnedTxStatus::Removed)
                                .then(|| pv.txid.clone());
                        let _ =
                            self.inner.signals.set_pinned_tx.try_set(Some(pv));
                        // If a pinned mempool tx was just removed (not confirmed),
                        // check `/api/stats/tx/{txid}` (with one delayed retry for
                        // slow ZMQ `rawtx` -> `getmempoolentry` enrichment) to
                        // upgrade the panel when it was superseded via RBF.
                        if let Some(removed_id) = check_rbf_txid {
                            let (mg, lg) = self.begin_lookup_generation();
                            self.fetch_deep_tx_details_inner(
                                &removed_id,
                                mg,
                                lg,
                                true,
                                true,
                            );
                        }
                    }
                }
            }
        }

        fn advance_header_block(&self, height: u64, ts: u64) {
            let current = self
                .inner
                .signals
                .sse_height
                .try_get_untracked()
                .unwrap_or(0);
            if height > current {
                let _ = self.inner.signals.set_sse_height.try_set(height);
                if ts > 0 {
                    let now = (js_sys::Date::now() / 1000.0) as u64;
                    let _ = self.inner.signals.set_sse_ts.try_set(ts.min(now));
                }
            }
        }

        fn reconcile_header_block(&self, remaining_tip: Option<(u64, u64)>) {
            match remaining_tip {
                Some((height, ts)) => {
                    let _ = self.inner.signals.set_sse_height.try_set(height);
                    if ts > 0 {
                        let now = (js_sys::Date::now() / 1000.0) as u64;
                        let _ =
                            self.inner.signals.set_sse_ts.try_set(ts.min(now));
                    }
                }
                None => {
                    let _ = self.inner.signals.set_sse_height.try_set(0);
                    let _ = self.inner.signals.set_sse_ts.try_set(0);
                }
            }
        }

        fn schedule_retry(&self, mount_gen: u64, cycle_gen: u64) {
            if !self.is_cycle_live(mount_gen, cycle_gen) {
                return;
            }
            self.clear_retry_timer();
            let delay = {
                let mut st = self.inner.state.borrow_mut();
                if st.destroyed {
                    return;
                }
                let base = retry_delay_ms(st.retry_count);
                st.retry_count = st.retry_count.saturating_add(1);
                let jitter = 0.7 + js_sys::Math::random() * 0.6;
                (base as f64 * jitter).round() as i32
            };

            let retry_client = self.downgrade();
            let cb = Closure::<dyn FnMut()>::new(move || {
                let Some(retry_client) = upgrade_client(&retry_client) else {
                    return;
                };
                if !retry_client.is_cycle_live(mount_gen, cycle_gen) {
                    return;
                }
                let resume_target = {
                    let mut st = retry_client.inner.state.borrow_mut();
                    st.retry_timer_id = None;
                    if !st.resume_attempted
                        && st.mirror.resync_reason().is_none()
                    {
                        if let Some((epoch, seq)) = st.mirror.revision() {
                            let target = (epoch.to_string(), seq);
                            st.resume_attempted = true;
                            Some(target)
                        } else {
                            None
                        }
                    } else {
                        None
                    }
                };
                if let Some((epoch, seq)) = resume_target {
                    retry_client.set_conn_state("syncing");
                    retry_client.arm_sync_watchdog(mount_gen, cycle_gen);
                    retry_client
                        .open_event_source(&epoch, seq, mount_gen, cycle_gen);
                } else {
                    retry_client.fetch_and_connect(true);
                }
            });

            if let Some(win) = web_sys::window() {
                if let Ok(id) = win
                    .set_timeout_with_callback_and_timeout_and_arguments_0(
                        cb.as_ref().unchecked_ref(),
                        delay,
                    )
                {
                    let mut st = self.inner.state.borrow_mut();
                    st.retry_timer_id = Some(id);
                    st.retry_closure = Some(cb);
                }
            }
        }

        fn begin_lookup_generation(&self) -> (u64, u64) {
            let mount_gen = self.inner.generation.get();
            let lookup_gen = self.inner.lookup_gen.get().wrapping_add(1);
            self.inner.lookup_gen.set(lookup_gen);
            let prev = self.inner.state.borrow_mut().lookup_abort.take();
            if let Some(ac) = prev {
                ac.abort();
            }
            (mount_gen, lookup_gen)
        }

        fn begin_block_lookup_generation(&self) -> (u64, u64) {
            let mount_gen = self.inner.generation.get();
            let block_lookup_gen =
                self.inner.block_lookup_gen.get().wrapping_add(1);
            self.inner.block_lookup_gen.set(block_lookup_gen);
            let prev = self.inner.state.borrow_mut().block_lookup_abort.take();
            if let Some(ac) = prev {
                ac.abort();
            }
            (mount_gen, block_lookup_gen)
        }

        /// Unified search for a transaction (full txid or >= 8 hex prefix),
        /// block height (`840000`, `#840000`, `840,000`, `block:840000`), or block hash.
        pub fn search(&self, raw_query: &str) {
            let Some(query) = parse_search_query(raw_query) else {
                let _ = self.inner.signals.set_search_feedback.try_set(Some((
                    true,
                    "Enter a txid (8+ hex), block height (#840000), or block hash"
                        .to_string(),
                )));
                return;
            };

            match query {
                SearchQuery::Tx(needle) => {
                    if needle.len() < 8 {
                        let _ = self.inner.signals.set_search_feedback.try_set(
                            Some((
                                true,
                                "Enter at least 8 hex characters of a txid"
                                    .to_string(),
                            )),
                        );
                        return;
                    }
                    let (mount_gen, lookup_gen) =
                        self.begin_lookup_generation();
                    let local_match = {
                        let st = self.inner.state.borrow();
                        st.mirror.search_tx(&needle)
                    };
                    if let Some(m) = local_match {
                        self.handle_local_tx_match(m, mount_gen, lookup_gen);
                        return;
                    }
                    if needle.len() < 64 {
                        let _ = self.inner.signals.set_search_feedback.try_set(
                            Some((
                                true,
                                "Not found in live mempool (paste full 64-char txid to search confirmed blocks)"
                                    .to_string(),
                            )),
                        );
                        return;
                    }
                    let _ = self.inner.signals.set_search_feedback.try_set(
                        Some((false, "Searching node...".to_string())),
                    );
                    self.fetch_server_tx_lookup(
                        &needle, true, false, mount_gen, lookup_gen,
                    );
                }
                SearchQuery::BlockHeight(height) => {
                    let (mount_gen, block_gen) =
                        self.begin_block_lookup_generation();
                    let in_live_mode =
                        self.inner.state.borrow().history_mode.is_none();
                    if in_live_mode && hb_v2_focus_block_height(height) {
                        let _ = self.inner.signals.set_search_feedback.try_set(
                            Some((
                                false,
                                format!(
                                    "Focused block #{}",
                                    format_u64_commas(height)
                                ),
                            )),
                        );
                        return;
                    }
                    let _ =
                        self.inner.signals.set_search_feedback.try_set(Some((
                            false,
                            format!(
                                "Loading block #{}...",
                                format_u64_commas(height)
                            ),
                        )));
                    self.fetch_block_window(
                        &height.to_string(),
                        Some(height),
                        None,
                        None,
                        mount_gen,
                        block_gen,
                    );
                }
                SearchQuery::BlockHash(hash) => {
                    let (mount_gen, block_gen) =
                        self.begin_block_lookup_generation();
                    let (in_live_mode, local_height) = {
                        let st = self.inner.state.borrow();
                        let h = st
                            .mirror
                            .recent_blocks()
                            .iter()
                            .find(|b| b.hash.eq_ignore_ascii_case(&hash))
                            .map(|b| b.height);
                        (st.history_mode.is_none(), h)
                    };
                    if let Some(h) = local_height {
                        if in_live_mode && hb_v2_focus_block_height(h) {
                            let _ =
                                self.inner.signals.set_search_feedback.try_set(
                                    Some((
                                        false,
                                        format!(
                                            "Focused block #{}",
                                            format_u64_commas(h)
                                        ),
                                    )),
                                );
                            return;
                        }
                    }
                    let _ = self
                        .inner
                        .signals
                        .set_search_feedback
                        .try_set(Some((false, "Loading block...".to_string())));
                    self.fetch_block_window(
                        &hash,
                        local_height,
                        None,
                        None,
                        mount_gen,
                        block_gen,
                    );
                }
                SearchQuery::AmbiguousHex64(hex) => {
                    let (in_live_mode, local_block_height, local_tx) = {
                        let st = self.inner.state.borrow();
                        let blk_h = st
                            .mirror
                            .recent_blocks()
                            .iter()
                            .find(|b| b.hash.eq_ignore_ascii_case(&hex))
                            .map(|b| b.height);
                        let tx_m = if blk_h.is_none() {
                            st.mirror.search_tx(&hex)
                        } else {
                            None
                        };
                        (st.history_mode.is_none(), blk_h, tx_m)
                    };
                    if let Some(h) = local_block_height {
                        let (mount_gen, block_gen) =
                            self.begin_block_lookup_generation();
                        if in_live_mode && hb_v2_focus_block_height(h) {
                            let _ =
                                self.inner.signals.set_search_feedback.try_set(
                                    Some((
                                        false,
                                        format!(
                                            "Focused block #{}",
                                            format_u64_commas(h)
                                        ),
                                    )),
                                );
                            return;
                        }
                        let _ = self.inner.signals.set_search_feedback.try_set(
                            Some((
                                false,
                                format!(
                                    "Loading block #{}...",
                                    format_u64_commas(h)
                                ),
                            )),
                        );
                        self.fetch_block_window(
                            &hex,
                            Some(h),
                            None,
                            None,
                            mount_gen,
                            block_gen,
                        );
                        return;
                    }
                    if let Some(m) = local_tx {
                        let (mount_gen, lookup_gen) =
                            self.begin_lookup_generation();
                        self.handle_local_tx_match(m, mount_gen, lookup_gen);
                        return;
                    }

                    let _ = self.inner.signals.set_search_feedback.try_set(
                        Some((false, "Searching node...".to_string())),
                    );
                    if hex.starts_with("00000000") {
                        let (mount_gen, block_gen) =
                            self.begin_block_lookup_generation();
                        self.fetch_block_window(
                            &hex,
                            None,
                            Some(hex.clone()),
                            None,
                            mount_gen,
                            block_gen,
                        );
                    } else {
                        let (mount_gen, lookup_gen) =
                            self.begin_lookup_generation();
                        self.fetch_server_tx_lookup(
                            &hex, true, true, mount_gen, lookup_gen,
                        );
                    }
                }
            }
        }

        /// Backwards-compatible alias delegating to unified `search`.
        pub fn search_tx(&self, raw_query: &str) {
            self.search(raw_query);
        }

        /// Focus a block spike on the live canvas, or load its historical ~40-block window.
        pub fn view_block_height(&self, height: u64) {
            let (mount_gen, block_gen) = self.begin_block_lookup_generation();
            let in_live_mode = self.inner.state.borrow().history_mode.is_none();
            if in_live_mode && hb_v2_focus_block_height(height) {
                let _ = self.inner.signals.set_search_feedback.try_set(Some((
                    false,
                    format!("Focused block #{}", format_u64_commas(height)),
                )));
                return;
            }
            let _ = self.inner.signals.set_search_feedback.try_set(Some((
                false,
                format!("Loading block #{}...", format_u64_commas(height)),
            )));
            self.fetch_block_window(
                &height.to_string(),
                Some(height),
                None,
                None,
                mount_gen,
                block_gen,
            );
        }

        /// Exit historical block window mode and return to the live Heartbeat stream.
        pub fn exit_history_mode(&self) {
            let _ = self.begin_block_lookup_generation();
            let _ = self.inner.signals.set_search_feedback.try_set(None);
            hb_v2_exit_history_mode();
        }

        /// Focus the canvas camera on the pending-block slot for `hash`.
        pub fn focus_pending_slot(&self, hash: &str) {
            let _ = hb_v2_focus_pending_slot(hash);
        }

        /// Update the active canvas spotlight filter (multi-select fee-band OR
        /// bitmask + multi-select X-Ray pill mask) and immediately compute the
        /// exact matched transaction count.
        pub fn set_spotlight(&self, band_mask: u16, xray_mask: u32) {
            let match_count = {
                let mut st = self.inner.state.borrow_mut();
                if st.destroyed {
                    return;
                }
                st.spotlight_band_mask = band_mask;
                st.spotlight_xray = xray_mask;
                let count = if band_mask != 0 || xray_mask != 0 {
                    Some(
                        st.mirror
                            .count_matching_spotlight(band_mask, xray_mask),
                    )
                } else {
                    None
                };
                st.last_spotlight_match = count;
                count
            };
            hb_v2_set_spotlight_filter(band_mask, xray_mask);
            let _ = self
                .inner
                .signals
                .set_spotlight_match_count
                .try_set(match_count);
        }

        /// Step the canvas camera to the previous (`dir < 0`) or next (`dir > 0`)
        /// matching transaction under the active spotlight filter, opening its
        /// pinned TX inspector card and returning `(1_based_index, total_on_canvas)`.
        pub fn step_spotlight(&self, dir: i32) -> Option<(usize, usize)> {
            let (txid, index, total) = hb_v2_step_spotlight(dir)?;
            self.select_tx_from_canvas(&txid);
            Some((index, total))
        }

        /// Recompute and publish the rolling 60-second arrival rate (`tx/s`).
        /// Called on the page's existing 1s UI timer so quiet periods smoothly
        /// decay toward `0.0 tx/s` without allocating a second timer.
        /// Force an immediate snapshot resync + SSE reconnect (used by the
        /// stale-socket watchdog when a half-open EventSource stops delivering
        /// events without firing `onerror`).
        pub fn force_resync(&self) {
            self.fetch_and_connect(true);
        }

        pub fn refresh_arrival_rate(&self) {
            let now_ms = client_now_ms();
            let next_rate = {
                let mut st = self.inner.state.borrow_mut();
                if st.destroyed {
                    return;
                }
                let rate = if !st.connected {
                    None
                } else {
                    st.arrival_tracker.rate_tx_per_sec(now_ms)
                };
                let quantized = rate
                    .filter(|v| v.is_finite() && *v >= 0.0)
                    .map(|v| (v * 10.0).round() as u32);
                if st.last_arrival_rate_tenths == Some(quantized) {
                    return;
                }
                st.last_arrival_rate_tenths = Some(quantized);
                rate
            };
            let _ = self.inner.signals.set_arrival_rate.try_set(next_rate);
        }

        fn handle_local_tx_match(
            &self,
            m: MirrorTxMatch,
            mount_gen: u64,
            lookup_gen: u64,
        ) {
            match m {
                MirrorTxMatch::Unconfirmed(tx) => {
                    let on_canvas = hb_v2_focus_tx(&tx.txid);
                    if !on_canvas {
                        hb_v2_set_pinned_tx(Some(&tx.txid));
                    }
                    let mut pv = pinned_from_compact(&tx, on_canvas);
                    let (queue, needs_fetch) = {
                        let mut st = self.inner.state.borrow_mut();
                        let now_ms = client_now_ms();
                        st.last_queue_refresh_ms = now_ms;
                        let needs_fetch = st
                            .hydrate_from_cache_or_mark_loading(
                                &mut pv, now_ms,
                            );
                        let q = compute_pinned_queue_position(&pv, &st.mirror);
                        (q, needs_fetch)
                    };
                    let txid = tx.txid.clone();
                    let _ = self.inner.signals.set_pinned_tx.try_set(Some(pv));
                    self.set_pinned_queue_if_changed(queue);
                    let msg = if on_canvas {
                        "Found in mempool".to_string()
                    } else {
                        "In node mempool (outside rendered window)".to_string()
                    };
                    let _ = self
                        .inner
                        .signals
                        .set_search_feedback
                        .try_set(Some((false, msg)));
                    if needs_fetch {
                        self.fetch_deep_tx_details(
                            &txid, mount_gen, lookup_gen,
                        );
                    }
                }
                MirrorTxMatch::Confirmed {
                    txid,
                    block_hash,
                    block_height,
                } => {
                    hb_v2_set_pinned_tx(None);
                    let mut pv = pinned_from_confirmed(
                        txid.clone(),
                        block_hash,
                        block_height,
                    );
                    let needs_fetch = {
                        let st = self.inner.state.borrow();
                        st.hydrate_from_cache_or_mark_loading(
                            &mut pv,
                            client_now_ms(),
                        )
                    };
                    let _ = self.inner.signals.set_pinned_tx.try_set(Some(pv));
                    self.set_pinned_queue_if_changed(None);
                    let _ =
                        self.inner.signals.set_search_feedback.try_set(Some((
                            false,
                            format!(
                                "Confirmed in block #{}",
                                format_u64_commas(block_height)
                            ),
                        )));
                    if needs_fetch {
                        self.fetch_deep_tx_details(
                            &txid, mount_gen, lookup_gen,
                        );
                    }
                }
            }
        }

        /// Fetch `/api/stats/heartbeat/block/{query}?radius=40` and enter canvas history mode.
        fn fetch_block_window(
            &self,
            query: &str,
            requested_height: Option<u64>,
            fallback_tx_on_404: Option<String>,
            not_found_msg: Option<&'static str>,
            mount_gen: u64,
            block_lookup_gen: u64,
        ) {
            let Ok(controller) = AbortController::new() else {
                return;
            };
            let fetch_controller = controller.clone();
            {
                self.inner.state.borrow_mut().block_lookup_abort =
                    Some(controller);
            }

            let encoded: String = js_sys::encode_uri_component(query).into();
            let url = format!("/api/stats/heartbeat/block/{encoded}?radius=40");
            let fb_ok = fallback_tx_on_404.clone();
            let fb_err = fallback_tx_on_404;
            let ok_client = self.downgrade();
            let err_client = self.downgrade();

            fetch_text_with_abort(
                &url,
                &fetch_controller,
                move |status, body| {
                    let Some(ok_client) = upgrade_client(&ok_client) else {
                        return;
                    };
                    if !ok_client
                        .is_block_lookup_live(mount_gen, block_lookup_gen)
                    {
                        return;
                    }
                    {
                        ok_client.inner.state.borrow_mut().block_lookup_abort =
                            None;
                    }
                    if status == 200 {
                        let parsed_info = parse_history_mode_info(&body);
                        let target_height = parsed_info
                            .as_ref()
                            .map(|info| info.target_height)
                            .or(requested_height);
                        if hb_v2_enter_history_mode(&body) {
                            if let Some(info) = parsed_info {
                                ok_client
                                    .set_history_mode_if_changed(Some(info));
                            }
                            let msg = match target_height {
                                Some(h) => format!(
                                    "Historical view: block #{}",
                                    format_u64_commas(h)
                                ),
                                None => "Historical view loaded".to_string(),
                            };
                            let _ = ok_client
                                .inner
                                .signals
                                .set_search_feedback
                                .try_set(Some((false, msg)));
                        } else {
                            let _ = ok_client
                                .inner
                                .signals
                                .set_search_feedback
                                .try_set(Some((
                                    true,
                                    "Unable to display historical block window"
                                        .to_string(),
                                )));
                        }
                        return;
                    }

                    if status == 404 {
                        if let Some(txid) = fb_ok {
                            let (tx_mount_gen, tx_lookup_gen) =
                                ok_client.begin_lookup_generation();
                            ok_client.fetch_server_tx_lookup(
                                &txid,
                                true,
                                false,
                                tx_mount_gen,
                                tx_lookup_gen,
                            );
                            return;
                        }
                        let msg = if let Some(custom) = not_found_msg {
                            custom.to_string()
                        } else if let Some(h) = requested_height {
                            format!(
                                "Block #{} not found in database",
                                format_u64_commas(h)
                            )
                        } else {
                            "Block not found in database".to_string()
                        };
                        let _ = ok_client
                            .inner
                            .signals
                            .set_search_feedback
                            .try_set(Some((true, msg)));
                        return;
                    }

                    if let Some(txid) = fb_ok {
                        let (tx_mount_gen, tx_lookup_gen) =
                            ok_client.begin_lookup_generation();
                        ok_client.fetch_server_tx_lookup(
                            &txid,
                            true,
                            false,
                            tx_mount_gen,
                            tx_lookup_gen,
                        );
                        return;
                    }
                    let _ =
                        ok_client.inner.signals.set_search_feedback.try_set(
                            Some((
                                true,
                                "Failed to load block window".to_string(),
                            )),
                        );
                },
                move |_err| {
                    let Some(err_client) = upgrade_client(&err_client) else {
                        return;
                    };
                    if !err_client
                        .is_block_lookup_live(mount_gen, block_lookup_gen)
                    {
                        return;
                    }
                    {
                        err_client
                            .inner
                            .state
                            .borrow_mut()
                            .block_lookup_abort = None;
                    }
                    if let Some(txid) = fb_err {
                        let (tx_mount_gen, tx_lookup_gen) =
                            err_client.begin_lookup_generation();
                        err_client.fetch_server_tx_lookup(
                            &txid,
                            true,
                            false,
                            tx_mount_gen,
                            tx_lookup_gen,
                        );
                        return;
                    }
                    let _ =
                        err_client.inner.signals.set_search_feedback.try_set(
                            Some((
                                true,
                                "Failed to load block window".to_string(),
                            )),
                        );
                },
            );
        }

        /// Select a transaction clicked on the canvas or in The Lookout without jumping the camera.
        pub fn select_tx_from_canvas(&self, raw_txid: &str) {
            let Some(txid) = normalize_tx_query(raw_txid) else {
                return;
            };
            let (mount_gen, lookup_gen) = self.begin_lookup_generation();

            let local = {
                let st = self.inner.state.borrow();
                st.mirror.lookup_tx(&txid)
            };

            match local {
                TxLookupStatus::Unconfirmed(tx) => {
                    hb_v2_set_pinned_tx(Some(&tx.txid));
                    let mut pv = pinned_from_compact(&tx, true);
                    let (queue, needs_fetch) = {
                        let mut st = self.inner.state.borrow_mut();
                        let now_ms = client_now_ms();
                        st.last_queue_refresh_ms = now_ms;
                        let needs_fetch = st
                            .hydrate_from_cache_or_mark_loading(
                                &mut pv, now_ms,
                            );
                        let q = compute_pinned_queue_position(&pv, &st.mirror);
                        (q, needs_fetch)
                    };
                    let id = tx.txid.clone();
                    let _ = self.inner.signals.set_pinned_tx.try_set(Some(pv));
                    self.set_pinned_queue_if_changed(queue);
                    if needs_fetch {
                        self.fetch_deep_tx_details(&id, mount_gen, lookup_gen);
                    }
                }
                TxLookupStatus::Confirmed {
                    txid,
                    block_hash,
                    block_height,
                } => {
                    hb_v2_set_pinned_tx(None);
                    let mut pv = pinned_from_confirmed(
                        txid.clone(),
                        block_hash,
                        block_height,
                    );
                    let needs_fetch = {
                        let st = self.inner.state.borrow();
                        st.hydrate_from_cache_or_mark_loading(
                            &mut pv,
                            client_now_ms(),
                        )
                    };
                    let _ = self.inner.signals.set_pinned_tx.try_set(Some(pv));
                    self.set_pinned_queue_if_changed(None);
                    if needs_fetch {
                        self.fetch_deep_tx_details(
                            &txid, mount_gen, lookup_gen,
                        );
                    }
                }
                TxLookupStatus::Replaced { txid, rbf } => {
                    hb_v2_set_pinned_tx(None);
                    let pv = pinned_from_replaced(txid, rbf);
                    let _ = self.inner.signals.set_pinned_tx.try_set(Some(pv));
                    self.set_pinned_queue_if_changed(None);
                }
                TxLookupStatus::Absent { .. } => {
                    if txid.len() == 64 {
                        self.fetch_server_tx_lookup(
                            &txid, false, false, mount_gen, lookup_gen,
                        );
                    }
                }
            }
        }

        /// Clear the pinned transaction panel and canvas pin highlight.
        pub fn clear_pinned_tx(&self) {
            let _ = self.begin_lookup_generation();
            let _ = self.inner.signals.set_pinned_tx.try_set(None);
            self.set_pinned_queue_if_changed(None);
            hb_v2_set_pinned_tx(None);
        }

        fn fetch_server_tx_lookup(
            &self,
            txid: &str,
            focus_camera: bool,
            fallback_to_block: bool,
            mount_gen: u64,
            lookup_gen: u64,
        ) {
            let Ok(controller) = AbortController::new() else {
                return;
            };
            let fetch_controller = controller.clone();
            {
                self.inner.state.borrow_mut().lookup_abort = Some(controller);
            }

            let url = format!("/api/stats/heartbeat/tx/{txid}");
            let txid_ok = txid.to_string();
            let txid_err = txid.to_string();
            let ok_client = self.downgrade();
            let err_client = self.downgrade();

            fetch_text_with_abort(
                &url,
                &fetch_controller,
                move |status, body| {
                    let Some(ok_client) = upgrade_client(&ok_client) else {
                        return;
                    };
                    if !ok_client.is_lookup_live(mount_gen, lookup_gen) {
                        return;
                    }
                    if status == 200 {
                        if let Ok(parsed) =
                            serde_json::from_str::<TxLookupStatus>(&body)
                        {
                            match parsed {
                                TxLookupStatus::Unconfirmed(tx) => {
                                    let on_canvas = if focus_camera {
                                        let focused = hb_v2_focus_tx(&tx.txid);
                                        if !focused {
                                            hb_v2_set_pinned_tx(Some(&tx.txid));
                                        }
                                        focused
                                    } else {
                                        hb_v2_set_pinned_tx(Some(&tx.txid));
                                        false
                                    };
                                    let mut pv =
                                        pinned_from_compact(&tx, on_canvas);
                                    let queue = {
                                        let mut st =
                                            ok_client.inner.state.borrow_mut();
                                        st.last_queue_refresh_ms =
                                            client_now_ms();
                                        compute_pinned_queue_position(
                                            &pv, &st.mirror,
                                        )
                                    };
                                    pv.deep_loading = true;
                                    let id = tx.txid.clone();
                                    let _ = ok_client
                                        .inner
                                        .signals
                                        .set_pinned_tx
                                        .try_set(Some(pv));
                                    ok_client
                                        .set_pinned_queue_if_changed(queue);
                                    if focus_camera {
                                        let _ = ok_client
                                            .inner
                                            .signals
                                            .set_search_feedback
                                            .try_set(Some((
                                                false,
                                                "Found in node mempool"
                                                    .to_string(),
                                            )));
                                    }
                                    ok_client.fetch_deep_tx_details(
                                        &id, mount_gen, lookup_gen,
                                    );
                                    return;
                                }
                                TxLookupStatus::Confirmed {
                                    txid,
                                    block_hash,
                                    block_height,
                                } => {
                                    hb_v2_set_pinned_tx(None);
                                    let mut pv = pinned_from_confirmed(
                                        txid.clone(),
                                        block_hash,
                                        block_height,
                                    );
                                    pv.deep_loading = true;
                                    let _ = ok_client
                                        .inner
                                        .signals
                                        .set_pinned_tx
                                        .try_set(Some(pv));
                                    if focus_camera {
                                        let _ = ok_client
                                            .inner
                                            .signals
                                            .set_search_feedback
                                            .try_set(Some((
                                                false,
                                                format!(
                                                    "Confirmed in block #{}",
                                                    format_u64_commas(
                                                        block_height
                                                    )
                                                ),
                                            )));
                                    }
                                    ok_client.fetch_deep_tx_details(
                                        &txid, mount_gen, lookup_gen,
                                    );
                                    return;
                                }
                                TxLookupStatus::Replaced { txid, rbf } => {
                                    hb_v2_set_pinned_tx(None);
                                    let short_final: String = rbf
                                        .final_txid
                                        .chars()
                                        .take(12)
                                        .collect();
                                    let pv = pinned_from_replaced(txid, rbf);
                                    let _ = ok_client
                                        .inner
                                        .signals
                                        .set_pinned_tx
                                        .try_set(Some(pv));
                                    ok_client.set_pinned_queue_if_changed(None);
                                    if focus_camera {
                                        let _ = ok_client
                                            .inner
                                            .signals
                                            .set_search_feedback
                                            .try_set(Some((
                                                false,
                                                format!(
                                                    "Replaced via RBF \u{2192} {short_final}\u{2026}"
                                                ),
                                            )));
                                    }
                                    return;
                                }
                                TxLookupStatus::Absent { coverage } => {
                                    ok_client.fetch_historical_tx_fallback(
                                        &txid_ok,
                                        Some(coverage),
                                        focus_camera,
                                        fallback_to_block,
                                        mount_gen,
                                        lookup_gen,
                                    );
                                    return;
                                }
                            }
                        }
                    }
                    ok_client.fetch_historical_tx_fallback(
                        &txid_ok,
                        None,
                        focus_camera,
                        fallback_to_block,
                        mount_gen,
                        lookup_gen,
                    );
                },
                move |_err| {
                    let Some(err_client) = upgrade_client(&err_client) else {
                        return;
                    };
                    if !err_client.is_lookup_live(mount_gen, lookup_gen) {
                        return;
                    }
                    err_client.fetch_historical_tx_fallback(
                        &txid_err,
                        None,
                        focus_camera,
                        fallback_to_block,
                        mount_gen,
                        lookup_gen,
                    );
                },
            );
        }

        /// Fallback to `/api/stats/tx/{txid}` for confirmed txs older than the 10k confirmation ring.
        fn fetch_historical_tx_fallback(
            &self,
            txid: &str,
            coverage: Option<Coverage>,
            focus_camera: bool,
            fallback_to_block: bool,
            mount_gen: u64,
            lookup_gen: u64,
        ) {
            let Ok(controller) = AbortController::new() else {
                return;
            };
            let fetch_controller = controller.clone();
            {
                self.inner.state.borrow_mut().lookup_abort = Some(controller);
            }

            let url = format!("/api/stats/tx/{txid}");
            let txid_owned = txid.to_string();
            let txid_err = txid.to_string();
            let cov_err = coverage.clone();
            let ok_client = self.downgrade();
            let err_client = self.downgrade();

            fetch_text_with_abort(
                &url,
                &fetch_controller,
                move |status, body| {
                    let Some(ok_client) = upgrade_client(&ok_client) else {
                        return;
                    };
                    if !ok_client.is_lookup_live(mount_gen, lookup_gen) {
                        return;
                    }
                    if status == 200 {
                        if let Ok(raw) =
                            serde_json::from_str::<RawTxDetailResponse>(&body)
                        {
                            let is_confirmed = raw.confirmed.unwrap_or(false)
                                || raw.confirmations.unwrap_or(0) > 0;
                            let is_replaced =
                                !is_confirmed && raw.replaced.unwrap_or(false);
                            let block_height = raw.block_height.unwrap_or(0);
                            let block_hash =
                                raw.block_hash.clone().unwrap_or_default();
                            let (tx_status, on_canvas, feedback_msg) =
                                if is_replaced {
                                    hb_v2_set_pinned_tx(None);
                                    let (
                                        replaced_by,
                                        final_txid,
                                        final_status,
                                        final_block_height,
                                        replaced_at,
                                    ) = match raw.rbf.as_ref() {
                                        Some(r) => (
                                            r.replaced_by
                                                .clone()
                                                .unwrap_or_else(|| {
                                                    r.final_txid.clone()
                                                }),
                                            r.final_txid.clone(),
                                            r.final_status.clone(),
                                            r.final_block_height,
                                            r.replaced_at,
                                        ),
                                        None => (
                                            String::new(),
                                            String::new(),
                                            "unknown".to_string(),
                                            None,
                                            None,
                                        ),
                                    };
                                    let short_final: String =
                                        final_txid.chars().take(12).collect();
                                    (
                                        PinnedTxStatus::Replaced {
                                            replaced_by,
                                            final_txid,
                                            final_status,
                                            final_block_height,
                                            replaced_at,
                                        },
                                        false,
                                        format!(
                                            "Replaced via RBF \u{2192} {short_final}\u{2026}"
                                        ),
                                    )
                                } else if is_confirmed {
                                    hb_v2_set_pinned_tx(None);
                                    let msg = if block_height > 0 {
                                        format!(
                                            "Confirmed in block #{}",
                                            format_u64_commas(block_height)
                                        )
                                    } else {
                                        format!(
                                            "Confirmed ({} confirmations)",
                                            format_u64_commas(
                                                raw.confirmations.unwrap_or(1)
                                            )
                                        )
                                    };
                                    (
                                        PinnedTxStatus::Confirmed {
                                            block_hash,
                                            block_height,
                                        },
                                        false,
                                        msg,
                                    )
                                } else {
                                    let on_c = if focus_camera {
                                        hb_v2_focus_tx(&txid_owned)
                                    } else {
                                        hb_v2_set_pinned_tx(Some(&txid_owned));
                                        false
                                    };
                                    (
                                        PinnedTxStatus::Unconfirmed,
                                        on_c,
                                        "Found on node".to_string(),
                                    )
                                };

                            let mut pv = PinnedTxView {
                                txid: txid_owned.clone(),
                                status: tx_status,
                                fee: None,
                                vsize: None,
                                value: None,
                                first_seen: 0,
                                flags: TxFlags::NONE,
                                op_return_text: None,
                                on_canvas,
                                deep: None,
                                deep_loading: false,
                                deep_error: None,
                            };
                            apply_deep_details(&mut pv, &raw);
                            let queue = {
                                let mut st = ok_client.inner.state.borrow_mut();
                                let now_ms = client_now_ms();
                                st.insert_cached_tx_detail(
                                    &txid_owned,
                                    raw,
                                    now_ms,
                                );
                                st.last_queue_refresh_ms = now_ms;
                                compute_pinned_queue_position(&pv, &st.mirror)
                            };
                            let _ = ok_client
                                .inner
                                .signals
                                .set_pinned_tx
                                .try_set(Some(pv));
                            ok_client.set_pinned_queue_if_changed(queue);
                            if focus_camera {
                                let _ = ok_client
                                    .inner
                                    .signals
                                    .set_search_feedback
                                    .try_set(Some((false, feedback_msg)));
                            }
                            return;
                        }
                    }

                    if fallback_to_block {
                        let msg = ambiguous_hex_not_found_message(
                            coverage.as_ref(),
                            status >= 500,
                        );
                        let (blk_mount_gen, blk_gen) =
                            ok_client.begin_block_lookup_generation();
                        ok_client.fetch_block_window(
                            &txid_owned,
                            None,
                            None,
                            Some(msg),
                            blk_mount_gen,
                            blk_gen,
                        );
                        return;
                    }

                    if focus_camera {
                        let msg = match coverage {
                            Some(ref c) if !c.is_complete() => {
                                "Not in node mempool (coverage is currently partial)"
                                    .to_string()
                            }
                            _ => "Not in node mempool".to_string(),
                        };
                        let _ = ok_client
                            .inner
                            .signals
                            .set_search_feedback
                            .try_set(Some((true, msg)));
                    }
                },
                move |_err| {
                    let Some(err_client) = upgrade_client(&err_client) else {
                        return;
                    };
                    if !err_client.is_lookup_live(mount_gen, lookup_gen) {
                        return;
                    }
                    if fallback_to_block {
                        let msg = ambiguous_hex_not_found_message(
                            cov_err.as_ref(),
                            true,
                        );
                        let (blk_mount_gen, blk_gen) =
                            err_client.begin_block_lookup_generation();
                        err_client.fetch_block_window(
                            &txid_err,
                            None,
                            None,
                            Some(msg),
                            blk_mount_gen,
                            blk_gen,
                        );
                        return;
                    }
                    if focus_camera {
                        let msg = match cov_err {
                            Some(ref c) if !c.is_complete() => {
                                "Not in node mempool (coverage is currently partial)"
                                    .to_string()
                            }
                            _ => "Not in node mempool".to_string(),
                        };
                        let _ = err_client
                            .inner
                            .signals
                            .set_search_feedback
                            .try_set(Some((true, msg)));
                    }
                },
            );
        }

        /// Manually retry fetching `/api/stats/tx/{txid}` for the currently
        /// pinned transaction after a transient node stall.
        pub fn retry_pinned_deep_details(&self) {
            let txid = self
                .inner
                .signals
                .pinned_tx
                .try_with_untracked(|opt| opt.as_ref().map(|p| p.txid.clone()))
                .flatten();
            let Some(txid) = txid else {
                return;
            };
            let (mount_gen, lookup_gen) = self.begin_lookup_generation();
            let _ = self.inner.signals.set_pinned_tx.try_update(|opt| {
                if let Some(p) = opt.as_mut() {
                    if p.txid == txid {
                        p.deep_loading = true;
                        p.deep_error = None;
                    }
                }
            });
            self.fetch_deep_tx_details(&txid, mount_gen, lookup_gen);
        }

        fn fetch_deep_tx_details(
            &self,
            txid: &str,
            mount_gen: u64,
            lookup_gen: u64,
        ) {
            self.fetch_deep_tx_details_inner(
                txid, mount_gen, lookup_gen, false, true,
            );
        }

        fn handle_deep_detail_failure(
            &self,
            txid: &str,
            http_status: Option<u16>,
            mount_gen: u64,
            lookup_gen: u64,
            retry_transient_once: bool,
        ) {
            let current = self
                .inner
                .signals
                .pinned_tx
                .try_with_untracked(|opt| {
                    opt.as_ref().and_then(|p| {
                        (p.txid == txid)
                            .then(|| (p.status.clone(), p.deep.is_some()))
                    })
                })
                .flatten();
            let Some((tx_status, has_deep)) = current else {
                return;
            };

            // Preserve already-hydrated details on background SWR refresh errors.
            if has_deep {
                let _ = self.inner.signals.set_pinned_tx.try_update(|opt| {
                    if let Some(p) = opt.as_mut() {
                        if p.txid == txid {
                            p.deep_loading = false;
                            p.deep_error = None;
                        }
                    }
                });
                return;
            }

            let (should_auto_retry, err_cue) = classify_deep_detail_failure(
                http_status,
                &tx_status,
                retry_transient_once,
            );
            let _ = self.inner.signals.set_pinned_tx.try_update(|opt| {
                if let Some(p) = opt.as_mut() {
                    if p.txid == txid {
                        p.deep_loading = should_auto_retry;
                        p.deep_error = err_cue.clone();
                    }
                }
            });

            if should_auto_retry {
                let retry_client = self.downgrade();
                let retry_txid = txid.to_string();
                set_timeout(
                    move || {
                        let Some(c) = upgrade_client(&retry_client) else {
                            return;
                        };
                        if !c.is_lookup_live(mount_gen, lookup_gen) {
                            return;
                        }
                        let still_waiting = c
                            .inner
                            .signals
                            .pinned_tx
                            .try_with_untracked(|opt| {
                                opt.as_ref().is_some_and(|p| {
                                    p.txid == retry_txid && p.deep.is_none()
                                })
                            })
                            .unwrap_or(false);
                        if still_waiting {
                            c.fetch_deep_tx_details_inner(
                                &retry_txid,
                                mount_gen,
                                lookup_gen,
                                false,
                                false,
                            );
                        }
                    },
                    std::time::Duration::from_millis(5000),
                );
            }
        }

        fn fetch_deep_tx_details_inner(
            &self,
            txid: &str,
            mount_gen: u64,
            lookup_gen: u64,
            retry_rbf_once: bool,
            retry_transient_once: bool,
        ) {
            let Ok(controller) = AbortController::new() else {
                return;
            };
            let fetch_controller = controller.clone();
            {
                self.inner.state.borrow_mut().lookup_abort = Some(controller);
            }

            let url = format!("/api/stats/tx/{txid}");
            let txid_ok = txid.to_string();
            let txid_err = txid.to_string();
            let ok_client = self.downgrade();
            let err_client = self.downgrade();

            fetch_text_with_abort(
                &url,
                &fetch_controller,
                move |status, body| {
                    let Some(ok_client) = upgrade_client(&ok_client) else {
                        return;
                    };
                    if !ok_client.is_lookup_live(mount_gen, lookup_gen) {
                        return;
                    }
                    if status == 200 {
                        if let Ok(raw) =
                            serde_json::from_str::<RawTxDetailResponse>(&body)
                        {
                            {
                                ok_client
                                    .inner
                                    .state
                                    .borrow_mut()
                                    .insert_cached_tx_detail(
                                        &txid_ok,
                                        raw.clone(),
                                        client_now_ms(),
                                    );
                            }
                            let mut refreshed_pv: Option<PinnedTxView> = None;
                            let _ = ok_client
                                .inner
                                .signals
                                .set_pinned_tx
                                .try_update(|opt| {
                                    if let Some(p) = opt.as_mut() {
                                        if p.txid == txid_ok {
                                            apply_deep_details(p, &raw);
                                            refreshed_pv = Some(p.clone());
                                        }
                                    }
                                });
                            // If deep details hydrated a previously fee-pending tx,
                            // compute its queue position immediately instead of waiting.
                            if let Some(pv) = refreshed_pv {
                                let queue = {
                                    let mut st =
                                        ok_client.inner.state.borrow_mut();
                                    st.last_queue_refresh_ms = client_now_ms();
                                    compute_pinned_queue_position(
                                        &pv, &st.mirror,
                                    )
                                };
                                ok_client.set_pinned_queue_if_changed(queue);
                            }
                            return;
                        }
                    }
                    // ZMQ `sequence R` reaches the browser ahead of `rawtx`
                    // `getmempoolentry` + SQLite write for the replacing tx;
                    // retry once ~900ms later if this tx is still pinned as Removed.
                    if retry_rbf_once && status == 404 {
                        let retry_client = ok_client.downgrade();
                        let retry_txid = txid_ok.clone();
                        set_timeout(
                            move || {
                                let Some(c) = upgrade_client(&retry_client)
                                else {
                                    return;
                                };
                                if !c.is_lookup_live(mount_gen, lookup_gen) {
                                    return;
                                }
                                let still_removed = c
                                    .inner
                                    .signals
                                    .pinned_tx
                                    .try_get_untracked()
                                    .flatten()
                                    .is_some_and(|p| {
                                        p.txid == retry_txid
                                            && matches!(
                                                p.status,
                                                PinnedTxStatus::Removed
                                            )
                                    });
                                if still_removed {
                                    c.fetch_deep_tx_details_inner(
                                        &retry_txid,
                                        mount_gen,
                                        lookup_gen,
                                        false,
                                        false,
                                    );
                                }
                            },
                            std::time::Duration::from_millis(900),
                        );
                        return;
                    }
                    let failure_status = if status == 200 {
                        Some(502)
                    } else {
                        Some(status)
                    };
                    ok_client.handle_deep_detail_failure(
                        &txid_ok,
                        failure_status,
                        mount_gen,
                        lookup_gen,
                        retry_transient_once,
                    );
                },
                move |_err| {
                    let Some(err_client) = upgrade_client(&err_client) else {
                        return;
                    };
                    if !err_client.is_lookup_live(mount_gen, lookup_gen) {
                        return;
                    }
                    err_client.handle_deep_detail_failure(
                        &txid_err,
                        None,
                        mount_gen,
                        lookup_gen,
                        retry_transient_once,
                    );
                },
            );
        }
    }

    fn upgrade_client(weak: &Weak<ClientInner>) -> Option<HeartbeatClient> {
        weak.upgrade().map(|inner| HeartbeatClient { inner })
    }

    type FetchCallbacks =
        (Box<dyn FnOnce(u16, String)>, Box<dyn FnOnce(String)>);

    fn teardown_event_source(
        es: Option<EventSource>,
        listeners: Vec<EventListenerEntry>,
    ) {
        if let Some(source) = es {
            for (name, cb) in &listeners {
                let _ = source.remove_event_listener_with_callback(
                    name,
                    cb.as_ref().unchecked_ref(),
                );
            }
            source.close();
        }
        drop(listeners);
    }

    #[wasm_bindgen]
    extern "C" {
        type JsPromise;

        #[wasm_bindgen(method, js_name = "then")]
        fn then_js(
            this: &JsPromise,
            on_fulfilled: &JsValue,
            on_rejected: &JsValue,
        ) -> js_sys::Promise;

        #[wasm_bindgen(method, js_name = "catch")]
        fn catch_js(this: &JsPromise, on_rejected: &JsValue)
            -> js_sys::Promise;
    }

    fn promise_then2(
        promise: &js_sys::Promise,
        on_fulfilled: &JsValue,
        on_rejected: &JsValue,
    ) -> js_sys::Promise {
        promise
            .unchecked_ref::<JsPromise>()
            .then_js(on_fulfilled, on_rejected)
    }

    /// Start prefetching `/api/stats/heartbeat/snapshot` into `window.__hbEarlySnapshot`
    /// if a fresh (<15s) prefetch is not already in flight. Covers client-side SPA
    /// navigation onto `/observatory/heartbeat` (full page loads already start this
    /// fetch inside `<head>` before WASM boots).
    pub fn prefetch_heartbeat_snapshot() {
        let Some(win) = web_sys::window() else {
            return;
        };
        let key = JsValue::from_str("__hbEarlySnapshot");
        if let Ok(existing) = js_sys::Reflect::get(&win, &key) {
            if !existing.is_undefined() && !existing.is_null() {
                let ts =
                    js_sys::Reflect::get(&existing, &JsValue::from_str("ts"))
                        .ok()
                        .and_then(|v| v.as_f64())
                        .unwrap_or(0.0);
                if (js_sys::Date::now() - ts) < 15_000.0 {
                    return;
                }
            }
        }
        let promise = win.fetch_with_str("/api/stats/heartbeat/snapshot");
        // Attach a side-branch no-op catch handler so offline/unconsumed
        // prefetch rejections never emit `unhandledrejection`, while preserving
        // the original `promise` for `attach_response_promise` to observe errors.
        let noop_reject = Closure::once_into_js(|_: JsValue| {});
        let _ = promise.unchecked_ref::<JsPromise>().catch_js(&noop_reject);
        let obj = js_sys::Object::new();
        let _ = js_sys::Reflect::set(
            &obj,
            &JsValue::from_str("ts"),
            &JsValue::from_f64(js_sys::Date::now()),
        );
        let _ =
            js_sys::Reflect::set(&obj, &JsValue::from_str("promise"), &promise);
        let _ = js_sys::Reflect::set(&win, &key, &obj);
    }

    fn take_early_snapshot_promise() -> Option<js_sys::Promise> {
        let win = web_sys::window()?;
        let key = JsValue::from_str("__hbEarlySnapshot");
        let existing = js_sys::Reflect::get(&win, &key).ok()?;
        let _ = js_sys::Reflect::delete_property(&win, &key);
        if existing.is_undefined() || existing.is_null() {
            return None;
        }
        let ts = js_sys::Reflect::get(&existing, &JsValue::from_str("ts"))
            .ok()
            .and_then(|v| v.as_f64())
            .unwrap_or(0.0);
        if (js_sys::Date::now() - ts) > 15_000.0 {
            return None;
        }
        js_sys::Reflect::get(&existing, &JsValue::from_str("promise"))
            .ok()?
            .dyn_into::<js_sys::Promise>()
            .ok()
    }

    fn fetch_text_with_abort(
        url: &str,
        controller: &AbortController,
        on_ok: impl FnOnce(u16, String) + 'static,
        on_err: impl FnOnce(String) + 'static,
    ) {
        let Some(win) = web_sys::window() else {
            on_err("window unavailable".to_string());
            return;
        };
        let init = RequestInit::new();
        init.set_signal(Some(&controller.signal()));
        let promise = win.fetch_with_str_and_init(url, &init);
        attach_response_promise(promise, on_ok, on_err);
    }

    fn attach_response_promise(
        promise: js_sys::Promise,
        on_ok: impl FnOnce(u16, String) + 'static,
        on_err: impl FnOnce(String) + 'static,
    ) {
        // Hold both callbacks in one shared slot so whichever settlement path
        // runs takes and drops both closures immediately. Using
        // `Closure::once_into_js` frees the invoked JS-bound closure on call
        // and lets FinalizationRegistry reclaim the uninvoked sibling once the
        // Promise settles (zero `.forget()` WASM slab leaks).
        let callbacks: Rc<RefCell<Option<FetchCallbacks>>> =
            Rc::new(RefCell::new(Some((Box::new(on_ok), Box::new(on_err)))));
        let cbs_resp = Rc::clone(&callbacks);
        let cbs_fetch_err = Rc::clone(&callbacks);

        let on_resp = Closure::once_into_js(move |val: JsValue| {
            let Ok(resp) = val.dyn_into::<Response>() else {
                if let Some((_, on_err)) = cbs_resp.borrow_mut().take() {
                    on_err("invalid fetch response".to_string());
                }
                return;
            };
            let status = resp.status();
            match resp.text() {
                Ok(text_promise) => {
                    let cbs_text_ok = Rc::clone(&cbs_resp);
                    let cbs_text_err = Rc::clone(&cbs_resp);
                    let on_text_ok =
                        Closure::once_into_js(move |txt: JsValue| {
                            let body = txt.as_string().unwrap_or_default();
                            if let Some((on_ok, _)) =
                                cbs_text_ok.borrow_mut().take()
                            {
                                on_ok(status, body);
                            }
                        });
                    let on_text_err =
                        Closure::once_into_js(move |e: JsValue| {
                            if let Some((_, on_err)) =
                                cbs_text_err.borrow_mut().take()
                            {
                                on_err(format!("{e:?}"));
                            }
                        });
                    let _ =
                        promise_then2(&text_promise, &on_text_ok, &on_text_err);
                }
                Err(e) => {
                    if let Some((_, on_err)) = cbs_resp.borrow_mut().take() {
                        on_err(format!("{e:?}"));
                    }
                }
            }
        });

        let on_fetch_err = Closure::once_into_js(move |e: JsValue| {
            if let Some((_, on_err)) = cbs_fetch_err.borrow_mut().take() {
                on_err(format!("{e:?}"));
            }
        });

        let _ = promise_then2(&promise, &on_resp, &on_fetch_err);
    }
}

#[cfg(feature = "hydrate")]
pub use client::{
    prefetch_heartbeat_snapshot, HeartbeatClient, HeartbeatClientSignals,
};

// ---------------------------------------------------------------------------
// Unit tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stats::heartbeat_sync::{
        DeltaKind, HeartbeatDelta, HeartbeatSnapshot, PROTOCOL_VERSION,
    };

    const EPOCH: &str = "epoch-test-1";

    fn txid(seed: u8) -> String {
        format!("{seed:02x}").repeat(32)
    }

    fn base_snapshot(seq: u64, txs: Vec<CompactTx>) -> HeartbeatSnapshot {
        HeartbeatSnapshot {
            protocol_version: PROTOCOL_VERSION,
            stream_epoch: EPOCH.to_string(),
            snapshot_id: format!("snap-{seq}"),
            seq,
            generated_at: 1_700_000_000,
            node_observed_at: Some(1_700_000_000),
            coverage: Coverage::Complete,
            node_mempool: None,
            pending_blocks: vec![],
            recent_blocks: vec![],
            recent_confirmations: vec![],
            transactions: txs,
        }
    }

    fn delta(seq: u64, kind: DeltaKind) -> HeartbeatDelta {
        HeartbeatDelta {
            protocol_version: PROTOCOL_VERSION,
            stream_epoch: EPOCH.to_string(),
            seq,
            observed_at: 1_700_000_000 + seq,
            kind,
        }
    }

    #[test]
    fn fee_band_covers_pending_sub_one_and_extended_log_bands() {
        assert_eq!(fee_band_for_rate(None), ("Fee pending", "#64748b"));
        assert_eq!(
            fee_band_for_rate(Some(f64::NAN)),
            ("Fee pending", "#64748b")
        );
        assert_eq!(fee_band_for_rate(Some(0.0)), ("< 1 sat/vB", "#2864a8"));
        assert_eq!(fee_band_for_rate(Some(0.45)), ("< 1 sat/vB", "#2864a8"));
        assert_eq!(fee_band_for_rate(Some(0.999)), ("< 1 sat/vB", "#2864a8"));
        assert_eq!(fee_band_for_rate(Some(1.0)), ("1-2 sat/vB", "#3b96c8"));
        assert_eq!(fee_band_for_rate(Some(1.99)), ("1-2 sat/vB", "#3b96c8"));
        assert_eq!(fee_band_for_rate(Some(2.0)), ("2-5 sat/vB", "#34b37a"));
        assert_eq!(fee_band_for_rate(Some(4.9)), ("2-5 sat/vB", "#34b37a"));
        assert_eq!(fee_band_for_rate(Some(5.0)), ("5-15 sat/vB", "#e5b83b"));
        assert_eq!(fee_band_for_rate(Some(14.9)), ("5-15 sat/vB", "#e5b83b"));
        assert_eq!(fee_band_for_rate(Some(15.0)), ("15-50 sat/vB", "#f7931a"));
        assert_eq!(fee_band_for_rate(Some(49.9)), ("15-50 sat/vB", "#f7931a"));
        assert_eq!(fee_band_for_rate(Some(50.0)), ("50-100 sat/vB", "#e8643a"));
        assert_eq!(fee_band_for_rate(Some(99.9)), ("50-100 sat/vB", "#e8643a"));
        assert_eq!(
            fee_band_for_rate(Some(100.0)),
            ("100-300 sat/vB", "#d94f6b")
        );
        assert_eq!(
            fee_band_for_rate(Some(250.5)),
            ("100-300 sat/vB", "#d94f6b")
        );
        assert_eq!(fee_band_for_rate(Some(300.0)), ("300+ sat/vB", "#9b6de0"));
        assert_eq!(fee_band_for_rate(Some(850.0)), ("300+ sat/vB", "#9b6de0"));
    }

    #[test]
    fn overpay_multiple_scales_across_calm_and_congested_mempools() {
        // Unknown clearing fee never flags overpay
        assert_eq!(overpay_multiple(Some(500.0), 0.0), None);
        assert_eq!(overpay_multiple(None, 8.0), None);
        // Calm 1 sat/vB weekend: 15 sat/vB floor prevents wallet-default noise
        assert_eq!(overpay_multiple(Some(10.0), 1.0), None);
        assert_eq!(overpay_multiple(Some(15.0), 1.0), Some(15.0));
        // Busy 8 sat/vB mempool: threshold = 32 sat/vB
        assert_eq!(overpay_multiple(Some(25.0), 8.0), None);
        let m = overpay_multiple(Some(130.6), 8.0).unwrap();
        assert!((m - 16.325).abs() < 1e-6);
        assert_eq!(format_overpay_badge(m), "16\u{00d7}");
        // Congested 60 sat/vB storm: threshold = 240 sat/vB
        assert_eq!(overpay_multiple(Some(200.0), 60.0), None);
        let m_storm = overpay_multiple(Some(270.0), 60.0).unwrap();
        assert!((m_storm - 4.5).abs() < 1e-6);
        assert_eq!(format_overpay_badge(m_storm), "4.5\u{00d7}");
    }

    #[test]
    fn format_fee_rate_handles_pending_sub_one_and_above_one() {
        assert_eq!(format_fee_rate(None), "Pending");
        assert_eq!(format_fee_rate(Some(f64::INFINITY)), "Pending");
        assert_eq!(format_fee_rate(Some(0.0)), "0.0 sat/vB");
        assert_eq!(format_fee_rate(Some(0.45)), "0.45 sat/vB");
        assert_eq!(format_fee_rate(Some(0.994)), "0.99 sat/vB");
        assert_eq!(format_fee_rate(Some(1.0)), "1.0 sat/vB");
        assert_eq!(format_fee_rate(Some(12.34)), "12.3 sat/vB");
    }

    #[test]
    fn primary_notable_label_follows_priority_order() {
        assert_eq!(primary_notable_label(TxFlags::NONE), None);
        assert_eq!(
            primary_notable_label(TxFlags::ALL).map(|(l, _)| l),
            Some("PQ Script")
        );
        assert_eq!(
            primary_notable_label(
                TxFlags::TAPSCRIPT_VM | TxFlags::DORMANT_COIN
            )
            .map(|(l, _)| l),
            Some("BitVM / Tapscript")
        );
        assert_eq!(
            primary_notable_label(TxFlags::DORMANT_COIN | TxFlags::WHALE)
                .map(|(l, _)| l),
            Some("Dormant Coin")
        );
        assert_eq!(
            primary_notable_label(TxFlags::NON_STANDARD | TxFlags::WHALE)
                .map(|(l, _)| l),
            Some("Non-Standard")
        );
        assert_eq!(
            primary_notable_label(TxFlags::WHALE | TxFlags::LARGE_INSCRIPTION)
                .map(|(l, _)| l),
            Some("Whale")
        );
        assert_eq!(
            primary_notable_label(
                TxFlags::LARGE_INSCRIPTION | TxFlags::CONSOLIDATION
            )
            .map(|(l, _)| l),
            Some("Large Inscription")
        );
        assert_eq!(
            primary_notable_label(TxFlags::CONSOLIDATION | TxFlags::FAN_OUT)
                .map(|(l, _)| l),
            Some("Consolidation")
        );
        assert_eq!(
            primary_notable_label(TxFlags::FAN_OUT | TxFlags::FEE_OUTLIER)
                .map(|(l, _)| l),
            Some("Fan-out")
        );
        assert_eq!(
            primary_notable_label(
                TxFlags::FEE_OUTLIER | TxFlags::OP_RETURN_MSG
            )
            .map(|(l, _)| l),
            Some("Fee Outlier")
        );
        assert_eq!(
            primary_notable_label(TxFlags::OP_RETURN_MSG).map(|(l, _)| l),
            Some("OP_RETURN Msg")
        );
    }

    #[test]
    fn update_pinned_from_mirror_tracks_full_tx_lifecycle_in_place() {
        let id = txid(0xaa);
        let blk_hash = txid(0xbb);

        let mut mirror = HeartbeatMirror::default();
        mirror
            .install_snapshot(base_snapshot(
                10,
                vec![CompactTx::pending(id.clone(), 1_700_000_005)],
            ))
            .unwrap();

        // 1. Start pinned as Unconfirmed (fee pending) with deep details loaded.
        let mut pinned = pinned_from_compact(mirror.get_tx(&id).unwrap(), true);
        pinned.deep = Some(TxDeepDetails {
            inputs: Some(2),
            outputs: Some(3),
            size: Some(280),
            weight: Some(896),
            confirmations: Some(0),
            block_time: None,
            input_items: vec![],
            output_items: vec![],
            features: vec!["SegWit".to_string(), "RBF".to_string()],
            lineage: None,
            rbf: None,
            script_template: None,
        });
        assert_eq!(pinned.status, PinnedTxStatus::Unconfirmed);
        assert_eq!(pinned.fee, None);
        assert_eq!(compute_pinned_queue_position(&pinned, &mirror), None);

        // 2. TxDetails enriches fee/vsize/value/flags/op_return while preserving deep details.
        mirror.apply_delta(delta(
            11,
            DeltaKind::TxDetails {
                txid: id.clone(),
                fee: 1_500,
                vsize: 224,
                value: Some(12_500_000),
                flags: TxFlags::OP_RETURN_MSG,
                op_return_text: Some("gm bitcoin".to_string()),
                first_seen: None,
            },
        ));
        update_pinned_from_mirror(&mut pinned, &mirror);
        assert_eq!(pinned.status, PinnedTxStatus::Unconfirmed);
        assert_eq!(pinned.fee, Some(1_500));
        assert_eq!(pinned.vsize, Some(224));
        assert_eq!(pinned.value, Some(12_500_000));
        assert_eq!(pinned.flags, TxFlags::OP_RETURN_MSG);
        assert_eq!(pinned.op_return_text.as_deref(), Some("gm bitcoin"));
        assert!(pinned.deep.is_some());
        assert_eq!(
            compute_pinned_queue_position(&pinned, &mirror),
            Some(crate::stats::heartbeat_sync::QueuePosition {
                txs_ahead: 0,
                vbytes_ahead: 0,
                est_blocks: 1,
                unenriched_count: 0,
            })
        );

        // 3. BlockObserved + BlockInclusion confirms tx in place, preserving fee/vsize/value
        //    and clearing queue_position.
        mirror.apply_delta(delta(
            12,
            DeltaKind::BlockObserved {
                hash: blk_hash.clone(),
                observed_at: 1_700_000_012,
            },
        ));
        mirror.apply_delta(delta(
            13,
            DeltaKind::BlockInclusion {
                hash: blk_hash.clone(),
                height: 976_728,
                txids: vec![id.clone()],
            },
        ));
        update_pinned_from_mirror(&mut pinned, &mirror);
        assert_eq!(
            pinned.status,
            PinnedTxStatus::Confirmed {
                block_hash: blk_hash.clone(),
                block_height: 976_728,
            }
        );
        assert!(!pinned.on_canvas);
        assert_eq!(compute_pinned_queue_position(&pinned, &mirror), None);
        assert_eq!(pinned.fee, Some(1_500));
        assert_eq!(pinned.vsize, Some(224));
        assert_eq!(pinned.value, Some(12_500_000));

        // 4. BlockDisconnected retracts confirmation; re-admission returns it to Unconfirmed.
        mirror.apply_delta(delta(
            14,
            DeltaKind::BlockDisconnected {
                hash: blk_hash.clone(),
            },
        ));
        apply_block_disconnected_to_pinned(&mut pinned, &blk_hash);
        update_pinned_from_mirror(&mut pinned, &mirror);
        assert_eq!(pinned.status, PinnedTxStatus::Removed);

        mirror.apply_delta(delta(
            15,
            DeltaKind::MembershipAdd {
                txid: id.clone(),
                first_seen: 1_700_000_015,
            },
        ));
        update_pinned_from_mirror(&mut pinned, &mirror);
        assert_eq!(pinned.status, PinnedTxStatus::Unconfirmed);
        // Preserves known fee/vsize/value across reorg re-add.
        assert_eq!(pinned.fee, Some(1_500));
        assert_eq!(pinned.vsize, Some(224));

        // 5. MembershipRemove transitions Unconfirmed -> Removed (RBF / eviction).
        mirror.apply_delta(delta(
            16,
            DeltaKind::MembershipRemove {
                txids: vec![id.clone()],
            },
        ));
        update_pinned_from_mirror(&mut pinned, &mirror);
        assert_eq!(pinned.status, PinnedTxStatus::Removed);
        assert!(!pinned.on_canvas);
    }

    #[test]
    fn normalize_tx_query_and_parse_tx_param_validate_inputs() {
        let full = txid(0xab);
        assert_eq!(normalize_tx_query(&full), Some(full.clone()));
        assert_eq!(
            normalize_tx_query(&format!("  TX:{}  ", full.to_uppercase())),
            Some(full.clone())
        );
        assert_eq!(
            normalize_tx_query("tx:AbCd1234"),
            Some("abcd1234".to_string())
        );
        assert_eq!(normalize_tx_query(""), None);
        assert_eq!(normalize_tx_query("   "), None);
        assert_eq!(normalize_tx_query("tx:"), None);
        assert_eq!(normalize_tx_query("not-hex!"), None);
        assert_eq!(normalize_tx_query(&"a".repeat(65)), None);

        assert_eq!(
            parse_tx_param_from_search(&format!("?foo=1&tx={full}&bar=2")),
            Some(full.clone())
        );
        assert_eq!(
            parse_tx_param_from_search("?tx=ABCDEF12"),
            Some("abcdef12".to_string())
        );
        assert_eq!(
            parse_tx_param_from_search("?tx=tx%3AABCDEF12"),
            Some("abcdef12".to_string())
        );
        // Shorter than 8 hex chars rejected for URL param.
        assert_eq!(parse_tx_param_from_search("?tx=abcdef1"), None);
        assert_eq!(parse_tx_param_from_search("?other=abcdef12"), None);
    }

    #[test]
    fn normalize_tx_query_and_parse_tx_param_are_utf8_safe() {
        // Multi-byte UTF-8 characters spanning byte offsets 3 and 5 must never panic.
        assert_eq!(normalize_tx_query("abécd1234"), None);
        assert_eq!(normalize_tx_query("€12345678"), None);
        assert_eq!(normalize_tx_query("🔥abcd1234"), None);
        assert_eq!(normalize_tx_query("abcdé1234"), None);
        assert_eq!(parse_tx_param_from_search("?tx=ab%C3%A9cd1234"), None);
        assert_eq!(parse_tx_param_from_search("?tx=é"), None);
        assert_eq!(parse_tx_param_from_search("?tx=abcdé1234"), None);
        assert_eq!(parse_tx_param_from_search("?tx=€12345678"), None);
        assert_eq!(parse_tx_param_from_search("?tx=🔥abcd1234"), None);
    }

    #[test]
    fn apply_deep_details_preserves_verified_zero_sat_fee() {
        let mut pinned =
            pinned_from_compact(&CompactTx::pending(txid(0x55), 100), true);
        pinned.deep_loading = true;
        let raw = RawTxDetailResponse {
            inputs: Some(1),
            outputs: Some(1),
            size: Some(110),
            vsize: Some(110),
            weight: Some(440),
            fee: Some(0),
            fee_known: Some(true),
            is_coinbase: Some(false),
            total_output: Some(0),
            confirmed: Some(false),
            confirmations: Some(0),
            block_hash: None,
            block_height: None,
            block_time: None,
            input_items: vec![TxIoEntry {
                script_type: Some("P2WPKH".to_string()),
                label: "bc1qtestin".to_string(),
                value: Some(1_000),
                copy: Some("bc1qtestin".to_string()),
            }],
            output_items: vec![TxIoEntry {
                script_type: Some("P2A".to_string()),
                label: "Anchor".to_string(),
                value: Some(0),
                copy: None,
            }],
            features: vec!["Taproot".to_string(), "RBF".to_string()],
            lineage: None,
            replaced: None,
            rbf: None,
            script_template: None,
        };
        apply_deep_details(&mut pinned, &raw);
        assert!(!pinned.deep_loading);
        assert_eq!(pinned.fee, Some(0));
        assert_eq!(pinned.vsize, Some(110));
        assert_eq!(pinned.value, Some(0));
        assert_eq!(pinned.fee_rate_sat_per_vb(), Some(0.0));
        assert_eq!(format_fee_rate(pinned.fee_rate_sat_per_vb()), "0.0 sat/vB");
        let deep = pinned.deep.as_ref().expect("deep details populated");
        assert_eq!(deep.input_items.len(), 1);
        assert_eq!(deep.output_items[0].label, "Anchor");
        assert_eq!(deep.features, vec!["Taproot", "RBF"]);
    }

    #[test]
    fn apply_deep_details_skips_fee_for_coinbase_and_unknown_fee() {
        let mut cb =
            pinned_from_compact(&CompactTx::pending(txid(0x56), 100), true);
        let raw_cb = RawTxDetailResponse {
            fee: Some(0),
            fee_known: Some(false),
            is_coinbase: Some(true),
            vsize: Some(250),
            ..Default::default()
        };
        apply_deep_details(&mut cb, &raw_cb);
        assert_eq!(cb.fee, None);
        assert_eq!(cb.fee_rate_sat_per_vb(), None);

        let mut unk =
            pinned_from_compact(&CompactTx::pending(txid(0x57), 100), true);
        let raw_unk = RawTxDetailResponse {
            fee: Some(0),
            fee_known: Some(false),
            is_coinbase: Some(false),
            vsize: Some(250),
            ..Default::default()
        };
        apply_deep_details(&mut unk, &raw_unk);
        assert_eq!(unk.fee, None);
        assert_eq!(unk.fee_rate_sat_per_vb(), None);
    }

    #[test]
    fn arrival_rate_tracker_warms_up_windows_and_decays() {
        let mut tracker = ArrivalRateTracker::default();
        assert_eq!(tracker.rate_tx_per_sec(1_000.0), None);

        tracker.reset(10_000.0);
        // Under 3s warmup -> None (avoids flashing 0.0 tx/s at boot).
        assert_eq!(tracker.rate_tx_per_sec(12_500.0), None);

        // 10 arrivals over first 5s -> 2.0 tx/s.
        for i in 0..10 {
            tracker.record(10_000.0 + (i as f64) * 500.0);
        }
        let r5 = tracker.rate_tx_per_sec(15_000.0).unwrap();
        assert!((r5 - 2.0).abs() < 1e-6, "expected 2.0 tx/s, got {r5}");

        // After 60s full window with 120 arrivals -> 2.0 tx/s.
        let mut steady = ArrivalRateTracker::default();
        steady.reset(0.0);
        for i in 0..120 {
            steady.record((i as f64) * 500.0);
        }
        let r60 = steady.rate_tx_per_sec(60_000.0).unwrap();
        assert!((r60 - 2.0).abs() < 1e-6, "expected 2.0 tx/s, got {r60}");

        // 65s after last sample -> all pruned -> decays cleanly to 0.0 tx/s.
        let r_quiet = steady.rate_tx_per_sec(130_000.0).unwrap();
        assert_eq!(r_quiet, 0.0);
    }

    #[test]
    fn connection_state_for_mirror_respects_precedence() {
        let complete = Coverage::Complete;
        let partial = Coverage::Partial {
            reason: "hydrating".to_string(),
        };
        let unknown = Coverage::Unknown {
            reason: "starting".to_string(),
        };

        assert_eq!(
            connection_state_for_mirror(true, true, true, &complete),
            "disconnected"
        );
        assert_eq!(
            connection_state_for_mirror(true, false, true, &complete),
            "syncing"
        );
        assert_eq!(
            connection_state_for_mirror(false, false, false, &complete),
            "disconnected"
        );
        assert_eq!(
            connection_state_for_mirror(true, false, false, &partial),
            "partial"
        );
        assert_eq!(
            connection_state_for_mirror(true, false, false, &unknown),
            "partial"
        );
        assert_eq!(
            connection_state_for_mirror(true, false, false, &complete),
            "live"
        );
    }

    #[test]
    fn build_canvas_snapshot_json_emits_expected_wire_shape() {
        let mut mirror = HeartbeatMirror::default();
        let tx = CompactTx {
            txid: txid(0x11),
            first_seen: 1_700_000_001,
            fee: Some(500),
            vsize: Some(200),
            value: Some(100_000),
            flags: TxFlags::NONE,
            op_return_text: None,
            observed_order: 0,
        };
        let confirmed_tx = txid(0x22);
        let blk_hash = txid(0xbb);
        let mut snap = base_snapshot(42, vec![tx]);
        snap.recent_confirmations.push(ConfirmedBlock {
            hash: blk_hash.clone(),
            height: 900_000,
            txids: vec![confirmed_tx.clone()],
        });
        mirror.install_snapshot(snap).unwrap();

        let json = build_canvas_snapshot_json(&mirror);
        let parsed: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed["transactions"].as_array().unwrap().len(), 1);
        let tuple = parsed["transactions"][0].as_array().unwrap();
        assert_eq!(tuple[0].as_str().unwrap(), txid(0x11));
        assert_eq!(tuple[1].as_u64().unwrap(), 1_700_000_001);
        assert_eq!(tuple[2].as_u64().unwrap(), 500);
        assert_eq!(tuple[3].as_u64().unwrap(), 200);
        assert_eq!(tuple[4].as_u64().unwrap(), 100_000);
        assert_eq!(parsed["recent_blocks"].as_array().unwrap().len(), 0);
        assert_eq!(parsed["pending_blocks"].as_array().unwrap().len(), 0);
        let confs = parsed["recent_confirmations"].as_array().unwrap();
        assert_eq!(confs.len(), 1);
        assert_eq!(confs[0]["hash"].as_str().unwrap(), blk_hash);
        assert_eq!(confs[0]["height"].as_u64().unwrap(), 900_000);
        assert_eq!(
            confs[0]["txids"].as_array().unwrap()[0].as_str().unwrap(),
            confirmed_tx
        );
        assert_eq!(parsed["coverage"]["status"].as_str().unwrap(), "complete");
    }

    #[test]
    fn retry_delay_exponential_backoff_caps_at_15s() {
        assert_eq!(retry_delay_ms(0), 2_000);
        assert_eq!(retry_delay_ms(1), 3_000);
        assert_eq!(retry_delay_ms(2), 4_500);
        assert_eq!(retry_delay_ms(5), 15_000);
        assert_eq!(retry_delay_ms(8), 15_000);
        assert_eq!(retry_delay_ms(20), 15_000);
    }

    #[test]
    fn pinned_from_replaced_and_deep_upgrade_surface_rbf_status() {
        use super::super::heartbeat_sync::{RbfTimelineHop, RbfTimelineInfo};

        let old_id = txid(0x41);
        let new_id = txid(0x42);
        let rbf = RbfTimelineInfo {
            is_replaced: true,
            is_replacement: false,
            replaced_by: Some(new_id.clone()),
            final_txid: new_id.clone(),
            final_status: "unconfirmed".to_string(),
            final_block_height: None,
            replaced_at: Some(1_700_000_050),
            timeline: vec![
                RbfTimelineHop {
                    txid: old_id.clone(),
                    fee: Some(200),
                    vsize: Some(200),
                    first_seen: 1_700_000_000,
                    replaced_at: Some(1_700_000_050),
                },
                RbfTimelineHop {
                    txid: new_id.clone(),
                    fee: Some(504),
                    vsize: Some(200),
                    first_seen: 1_700_000_050,
                    replaced_at: None,
                },
            ],
        };

        let pv = pinned_from_replaced(old_id.clone(), rbf.clone());
        assert_eq!(pv.fee, Some(200));
        assert_eq!(pv.vsize, Some(200));
        assert!(matches!(
            pv.status,
            PinnedTxStatus::Replaced { ref final_txid, .. } if final_txid == &new_id
        ));
        assert!(pv.deep.as_ref().and_then(|d| d.rbf.as_ref()).is_some());

        // Live transition Removed -> Replaced via apply_deep_details preserves
        // previously fetched immutable fields (weight, features, I/O) while
        // clearing stale mempool lineage.
        let mut live_pv = PinnedTxView {
            txid: old_id.clone(),
            status: PinnedTxStatus::Removed,
            fee: Some(200),
            vsize: Some(200),
            value: Some(100_000),
            first_seen: 1_700_000_000,
            flags: TxFlags::NONE,
            op_return_text: None,
            on_canvas: false,
            deep: Some(TxDeepDetails {
                inputs: Some(1),
                outputs: Some(2),
                size: Some(240),
                weight: Some(800),
                confirmations: Some(0),
                block_time: None,
                input_items: Vec::new(),
                output_items: Vec::new(),
                features: vec!["SegWit".to_string(), "RBF".to_string()],
                lineage: Some(TxLineage {
                    ancestor_count: 2,
                    ..Default::default()
                }),
                rbf: None,
                script_template: None,
            }),
            deep_loading: true,
            deep_error: None,
        };
        let raw = RawTxDetailResponse {
            replaced: Some(true),
            rbf: Some(rbf.clone()),
            ..Default::default()
        };
        apply_deep_details(&mut live_pv, &raw);
        assert!(matches!(
            live_pv.status,
            PinnedTxStatus::Replaced { ref final_txid, .. } if final_txid == &new_id
        ));
        let d = live_pv.deep.as_ref().expect("deep preserved");
        assert_eq!(d.weight, Some(800));
        assert_eq!(d.features, vec!["SegWit".to_string(), "RBF".to_string()]);
        assert!(d.lineage.is_none());

        // On-chain confirmation must never be downgraded to Replaced even if an
        // RBF timeline payload is attached.
        let mut confirmed_pv =
            pinned_from_confirmed(old_id.clone(), txid(0x99), 979_000);
        let raw_confirmed = RawTxDetailResponse {
            confirmed: Some(true),
            confirmations: Some(1),
            replaced: Some(false),
            rbf: Some(rbf),
            ..Default::default()
        };
        apply_deep_details(&mut confirmed_pv, &raw_confirmed);
        assert!(matches!(
            confirmed_pv.status,
            PinnedTxStatus::Confirmed {
                block_height: 979_000,
                ..
            }
        ));

        // Watching a Replaced tx updates its final status live once `final_txid`
        // confirms in a canonical block.
        let mut mirror = HeartbeatMirror::default();
        mirror
            .install_snapshot(base_snapshot(
                10,
                vec![CompactTx::pending(new_id.clone(), 1_700_000_050)],
            ))
            .unwrap();
        let blk_hash = txid(0x88);
        mirror.apply_delta(delta(
            11,
            DeltaKind::BlockObserved {
                hash: blk_hash.clone(),
                observed_at: 1_700_000_120,
            },
        ));
        mirror.apply_delta(delta(
            12,
            DeltaKind::BlockInclusion {
                hash: blk_hash,
                height: 979_123,
                txids: vec![new_id.clone()],
            },
        ));
        update_pinned_from_mirror(&mut live_pv, &mirror);
        assert!(matches!(
            live_pv.status,
            PinnedTxStatus::Replaced {
                ref final_status,
                final_block_height: Some(979_123),
                ..
            } if final_status == "confirmed"
        ));
        assert_eq!(
            live_pv
                .deep
                .as_ref()
                .and_then(|d| d.rbf.as_ref())
                .and_then(|r| r.final_block_height),
            Some(979_123)
        );
    }

    #[test]
    fn parse_search_query_classifies_heights_hashes_txids_and_ambiguous_hex() {
        let hex64 = txid(0xab);
        let blk_hash = format!("00000000{}", "cd".repeat(28));

        // Heights: bare, commas, `#`, `block:`
        assert_eq!(parse_search_query("0"), Some(SearchQuery::BlockHeight(0)));
        assert_eq!(
            parse_search_query("840000"),
            Some(SearchQuery::BlockHeight(840_000))
        );
        assert_eq!(
            parse_search_query("  840,000  "),
            Some(SearchQuery::BlockHeight(840_000))
        );
        assert_eq!(
            parse_search_query("#840000"),
            Some(SearchQuery::BlockHeight(840_000))
        );
        assert_eq!(
            parse_search_query("# 840,000"),
            Some(SearchQuery::BlockHeight(840_000))
        );
        assert_eq!(
            parse_search_query("block:840000"),
            Some(SearchQuery::BlockHeight(840_000))
        );
        assert_eq!(
            parse_search_query("BLOCK: 1,000,000"),
            Some(SearchQuery::BlockHeight(1_000_000))
        );
        assert_eq!(
            parse_search_query("10,000,000"),
            Some(SearchQuery::BlockHeight(10_000_000))
        );

        // Explicit block:<64-hex> and #<64-hex>
        assert_eq!(
            parse_search_query(&format!("block:{}", blk_hash.to_uppercase())),
            Some(SearchQuery::BlockHash(blk_hash.clone()))
        );
        assert_eq!(
            parse_search_query(&format!("#{blk_hash}")),
            Some(SearchQuery::BlockHash(blk_hash.clone()))
        );

        // Explicit tx: prefix (1..=64 hex)
        assert_eq!(
            parse_search_query("tx:AbCd1234"),
            Some(SearchQuery::Tx("abcd1234".to_string()))
        );
        assert_eq!(
            parse_search_query("TX:beef"),
            Some(SearchQuery::Tx("beef".to_string()))
        );
        assert_eq!(
            parse_search_query(&format!("tx:{}", hex64.to_uppercase())),
            Some(SearchQuery::Tx(hex64.clone()))
        );

        // Bare 8..=63 hex -> Tx (including 8 numeric digits > 10_000_000 or leading zeros)
        assert_eq!(
            parse_search_query("deadbeef"),
            Some(SearchQuery::Tx("deadbeef".to_string()))
        );
        assert_eq!(
            parse_search_query("00001234"),
            Some(SearchQuery::Tx("00001234".to_string()))
        );
        assert_eq!(
            parse_search_query("12345678"),
            Some(SearchQuery::Tx("12345678".to_string()))
        );

        // Bare 64-char hex -> AmbiguousHex64
        assert_eq!(
            parse_search_query(&hex64.to_uppercase()),
            Some(SearchQuery::AmbiguousHex64(hex64.clone()))
        );
        assert_eq!(
            parse_search_query(&blk_hash),
            Some(SearchQuery::AmbiguousHex64(blk_hash))
        );

        // Invalid inputs
        assert_eq!(parse_search_query(""), None);
        assert_eq!(parse_search_query("   "), None);
        assert_eq!(parse_search_query("abc"), None);
        assert_eq!(parse_search_query("tx:"), None);
        assert_eq!(parse_search_query("block:"), None);
        assert_eq!(parse_search_query("#"), None);
        assert_eq!(parse_search_query("block:deadbeef"), None);
        assert_eq!(parse_search_query("block:not-a-block"), None);
        assert_eq!(parse_search_query("tx:zzzzzzzz"), None);
        assert_eq!(parse_search_query(&"a".repeat(65)), None);

        // Digit cap (1..=10) and thousands-comma validation.
        assert_eq!(
            parse_search_query("block:1,234,567,890"),
            Some(SearchQuery::BlockHeight(1_234_567_890))
        );
        assert_eq!(parse_search_query("block:12345678901"), None);
        assert_eq!(parse_search_query("#99999999999999999999"), None);
        assert_eq!(parse_search_query("8,4,0000"), None);
        assert_eq!(parse_search_query("block:8,4,0000"), None);
        assert_eq!(parse_search_query("#8,4,0000"), None);
        assert_eq!(parse_search_query(",840,000"), None);
        assert_eq!(parse_search_query("840,000,"), None);
        assert_eq!(parse_search_query("0,000"), None);
        assert_eq!(parse_search_query("1234,567"), None);
    }

    #[test]
    fn ambiguous_hex_not_found_preserves_partial_and_unavailable_hints() {
        let complete = Coverage::Complete;
        let partial = Coverage::Partial {
            reason: "hydrating".to_string(),
        };
        assert_eq!(
            ambiguous_hex_not_found_message(Some(&complete), false),
            "Not found"
        );
        assert!(ambiguous_hex_not_found_message(Some(&partial), false)
            .contains("partial"));
        assert!(ambiguous_hex_not_found_message(Some(&partial), true)
            .contains("partial"));
        assert!(ambiguous_hex_not_found_message(None, false)
            .contains("unavailable"));
        assert!(ambiguous_hex_not_found_message(Some(&complete), true)
            .contains("unavailable"));
    }

    #[test]
    fn parse_search_query_is_utf8_safe() {
        // Multi-byte UTF-8 characters spanning byte offsets 1, 3, and 6 must never panic.
        assert_eq!(parse_search_query("abécd1234"), None);
        assert_eq!(parse_search_query("€12345678"), None);
        assert_eq!(parse_search_query("🔥840000"), None);
        assert_eq!(parse_search_query("txé:abcd1234"), None);
        assert_eq!(parse_search_query("blocké:840000"), None);
        assert_eq!(parse_search_query("#é840000"), None);
        assert_eq!(parse_search_query("ééé"), None);
    }

    #[test]
    fn parse_initial_search_param_handles_block_and_tx_params() {
        let full_tx = txid(0xde);
        let blk_hash = format!("00000000{}", "ef".repeat(28));

        assert_eq!(
            parse_initial_search_param("?block=840000"),
            Some(InitialSearchParam::Block("840000".to_string()))
        );
        assert_eq!(
            parse_initial_search_param("?block=%23840000"),
            Some(InitialSearchParam::Block("840000".to_string()))
        );
        assert_eq!(
            parse_initial_search_param("?block=block%3A840%2C000"),
            Some(InitialSearchParam::Block("840000".to_string()))
        );
        assert_eq!(
            parse_initial_search_param(&format!(
                "?foo=1&block={}&bar=2",
                blk_hash.to_uppercase()
            )),
            Some(InitialSearchParam::Block(blk_hash))
        );
        assert_eq!(
            parse_initial_search_param(&format!("?tx={full_tx}")),
            Some(InitialSearchParam::Tx(full_tx))
        );
        assert_eq!(
            parse_initial_search_param("?tx=tx%3AABCDEF12"),
            Some(InitialSearchParam::Tx("abcdef12".to_string()))
        );
        // Invalid earlier param does not hide a valid later param.
        assert_eq!(
            parse_initial_search_param("?tx=%FF&block=840000"),
            Some(InitialSearchParam::Block("840000".to_string()))
        );
        // Invalid or short params rejected safely, including multi-byte UTF-8.
        assert_eq!(parse_initial_search_param("?tx=abcdef1"), None);
        assert_eq!(parse_initial_search_param("?block=notablock"), None);
        assert_eq!(parse_initial_search_param("?block=🔥840000"), None);
        assert_eq!(parse_initial_search_param("?block=%C3%A9"), None);
        assert_eq!(parse_initial_search_param("?tx=🔥abcd1234"), None);
        assert_eq!(parse_initial_search_param("?other=840000"), None);
    }

    #[test]
    fn tx_anatomy_deep_link_helpers_validate_route_and_query_flag() {
        let full = txid(0x41);
        assert_eq!(
            normalize_tx_route_param(&full.to_uppercase()),
            Some(full.clone())
        );
        assert_eq!(
            normalize_tx_route_param("tx:41537CDF"),
            Some("41537cdf".to_string())
        );
        assert_eq!(normalize_tx_route_param("41537cd"), None);
        assert_eq!(normalize_tx_route_param("not-a-txid"), None);
        assert_eq!(normalize_tx_route_param("🔥41537cdf"), None);

        assert!(wants_anatomy_from_search(&format!("?tx={full}&anatomy=1")));
        assert!(wants_anatomy_from_search("?anatomy=true&tx=41537cdf"));
        assert!(!wants_anatomy_from_search(&format!("?tx={full}")));
        assert!(!wants_anatomy_from_search("?anatomy=0&tx=41537cdf"));
        assert!(!wants_anatomy_from_search("?my_anatomy=1&tx=41537cdf"));
    }

    #[test]
    fn history_mode_info_deserializes_with_extra_fields() {
        let json = r#"{
            "target_height": 840000,
            "target_hash": "0000000000000000000320283a032748cef8bc278972eb12977ed62928c4569f",
            "from_height": 839980,
            "to_height": 840020,
            "blocks": []
        }"#;
        let info: HistoryModeInfo = serde_json::from_str(json).unwrap();
        assert_eq!(info.target_height, 840_000);
        assert_eq!(
            info.target_hash,
            "0000000000000000000320283a032748cef8bc278972eb12977ed62928c4569f"
        );
        assert_eq!(info.from_height, 839_980);
        assert_eq!(info.to_height, 840_020);

        // Also handles `/api/stats/heartbeat/block/{query}` response without explicit from/to.
        let api_json = r#"{
            "target_height": 840000,
            "target_hash": "0000000000000000000320283a032748cef8bc278972eb12977ed62928c4569f",
            "tip_height": 976000,
            "blocks": [
                {"height": 839980},
                {"height": 840000},
                {"height": 840020}
            ]
        }"#;
        let parsed = parse_history_mode_info(api_json).unwrap();
        assert_eq!(parsed, info);
    }

    #[test]
    fn classify_deep_detail_failure_handles_transient_stalls_and_evictions() {
        let unconf = PinnedTxStatus::Unconfirmed;
        let conf = PinnedTxStatus::Confirmed {
            block_hash: "00".repeat(32),
            block_height: 979_676,
        };
        let removed = PinnedTxStatus::Removed;

        // First transient failure (503, 504, 500, 408, 429, or network timeout) schedules
        // one automatic retry and surfaces the Retrying cue.
        for code in
            [None, Some(408), Some(429), Some(500), Some(503), Some(504)]
        {
            assert_eq!(
                classify_deep_detail_failure(code, &unconf, true),
                (true, Some(DeepDetailError::Retrying))
            );
            assert_eq!(
                classify_deep_detail_failure(code, &unconf, false),
                (false, Some(DeepDetailError::NodeBusy))
            );
            assert_eq!(
                classify_deep_detail_failure(code, &conf, false),
                (false, Some(DeepDetailError::NodeBusy))
            );
        }

        // Genuine 404 on a Removed tx settles silently without a false error banner.
        assert_eq!(
            classify_deep_detail_failure(Some(404), &removed, false),
            (false, None)
        );
        // 404 on an Unconfirmed or Confirmed tx surfaces Unavailable (never "Standalone").
        assert_eq!(
            classify_deep_detail_failure(Some(404), &unconf, true),
            (false, Some(DeepDetailError::Unavailable))
        );
        assert_eq!(
            classify_deep_detail_failure(Some(404), &conf, false),
            (false, Some(DeepDetailError::Unavailable))
        );
    }

    #[test]
    fn apply_deep_details_clears_transient_deep_error() {
        let mut pv = pinned_from_compact(
            &CompactTx {
                txid: "aa".repeat(32),
                first_seen: 1_700_000_000,
                fee: Some(1500),
                vsize: Some(250),
                value: Some(50_000),
                flags: TxFlags::NONE,
                op_return_text: None,
                observed_order: 0,
            },
            true,
        );
        pv.deep_loading = true;
        pv.deep_error = Some(DeepDetailError::Retrying);

        let raw = RawTxDetailResponse {
            inputs: Some(1),
            outputs: Some(2),
            size: Some(250),
            weight: Some(1000),
            ..Default::default()
        };
        apply_deep_details(&mut pv, &raw);
        assert!(!pv.deep_loading);
        assert_eq!(pv.deep_error, None);
        assert!(pv.deep.is_some());
    }
}
