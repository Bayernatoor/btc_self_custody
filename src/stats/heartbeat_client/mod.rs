//! Heartbeat v2 browser client state, pure view helpers, and hydrate sync loop.
//!
//! Pure types and formatting/reconciliation helpers compile on both `ssr` and
//! `hydrate` targets so they are directly unit-tested under `cargo test --features ssr`.
//! The browser network loop (`HeartbeatClient`) compiles only under `hydrate`.

mod helpers;
mod js_bridge;
mod types;

#[cfg(feature = "hydrate")]
mod controller;
#[cfg(feature = "hydrate")]
mod pinned_fetch;

#[cfg(test)]
mod tests;

pub use helpers::{
    apply_block_disconnected_to_pinned, apply_deep_details,
    build_canvas_effect_json, build_canvas_snapshot_json,
    compute_pinned_queue_position, connection_state_for_mirror,
    fee_band_for_rate, format_fee_rate, format_overpay_badge,
    format_u64_commas, normalize_tx_query, normalize_tx_route_param,
    overpay_multiple, parse_initial_search_param, parse_search_query,
    parse_tx_param_from_search, pinned_from_compact, pinned_from_confirmed,
    pinned_from_replaced, primary_notable_label, retry_delay_ms,
    update_pinned_from_mirror, wants_anatomy_from_search,
};
pub use js_bridge::{
    hb_v2_apply_effect, hb_v2_enter_history_mode, hb_v2_exit_history_mode,
    hb_v2_focus_block_height, hb_v2_focus_lineage_chain,
    hb_v2_focus_pending_slot, hb_v2_focus_tx, hb_v2_install_snapshot,
    hb_v2_is_pending_slot_offscreen, hb_v2_set_connection_state,
    hb_v2_set_pinned_lineage, hb_v2_set_pinned_tx, hb_v2_set_spotlight_filter,
    hb_v2_step_spotlight,
};
pub use types::{
    classify_deep_detail_failure, parse_history_mode_info, ArrivalRateTracker,
    DeepDetailError, HistoryModeInfo, InitialSearchParam, LineageNode,
    PackageShape, PendingBlockBanner, PinnedTxStatus, PinnedTxView,
    RawTxDetailResponse, SearchQuery, TxDeepDetails, TxIoEntry, TxLineage,
    TxScriptTemplateBadge,
};

#[cfg(any(feature = "hydrate", test))]
use helpers::ambiguous_hex_not_found_message;

#[cfg(feature = "hydrate")]
pub use controller::{
    abort_early_snapshot_prefetch, prefetch_heartbeat_snapshot,
    HeartbeatClient, HeartbeatClientSignals,
};
