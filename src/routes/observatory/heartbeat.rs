//! Block Heartbeat - live EKG visualization of Bitcoin block arrivals.
//!
//! Each block produces a PQRST waveform spike on a canvas sweep line,
//! like a hospital cardiac monitor. The flatline between beats is the
//! real wait for the next block. Color shifts with network stress.
//!
//! Architecture:
//! - The heavy animation logic lives in `/js/heartbeat.js` (canvas rendering,
//!   waveform generation, sweep line, glow effects).
//! - This Rust module handles: JS interop via `wasm_bindgen`, initial data
//!   loading (last 2016 blocks), live block detection from `cached_live`,
//!   vital signs display (heart rate, blood pressure, temperature, immune
//!   system), organism status, rhythm strip, and all HTML controls.
//! - SSR stubs are provided for all JS functions so the server can render
//!   the page skeleton without WASM.
//! - Constants: `RETARGET_PERIOD` (2016 blocks), `BRADYCARDIA_THRESHOLD`
//!   (0.7x target rate), `TACHYCARDIA_THRESHOLD` (1.3x target rate).

use leptos::portal::Portal;
use leptos::prelude::*;
use leptos_meta::*;

#[cfg(feature = "hydrate")]
use wasm_bindgen::prelude::*;

use crate::stats::hall_of_fame_data::HALL_OF_FAME;
use crate::stats::heartbeat_client::{
    fee_band_for_rate, format_fee_rate, format_overpay_badge,
    hb_v2_exit_history_mode, hb_v2_focus_block_height,
    hb_v2_focus_pending_slot, hb_v2_focus_tx, hb_v2_is_pending_slot_offscreen,
    hb_v2_set_pinned_lineage, hb_v2_set_pinned_tx, hb_v2_set_spotlight_filter,
    hb_v2_step_spotlight, overpay_multiple, primary_notable_label,
    DeepDetailError, HistoryModeInfo, PendingBlockBanner, PinnedTxStatus,
    PinnedTxView,
};
#[cfg(feature = "hydrate")]
use crate::stats::heartbeat_client::{
    parse_initial_search_param, prefetch_heartbeat_snapshot,
    wants_anatomy_from_search, HeartbeatClient, HeartbeatClientSignals,
    InitialSearchParam,
};
use crate::stats::heartbeat_sync::{
    FeeBandStat, FeeBandSummary, QueuePosition, TxFlags, XRaySummary,
    FEE_BAND_COUNT, XRAY_NOTABLE_BIT_ALL, XRAY_NOTABLE_BIT_CONSOLIDATION,
    XRAY_NOTABLE_BIT_DORMANT, XRAY_NOTABLE_BIT_FAN_OUT,
    XRAY_NOTABLE_BIT_FEE_OUTLIER, XRAY_NOTABLE_BIT_LARGE_INSCRIPTION,
    XRAY_NOTABLE_BIT_NOVEL_SCRIPT, XRAY_NOTABLE_BIT_OP_RETURN_MSG,
    XRAY_NOTABLE_BIT_PQ, XRAY_NOTABLE_BIT_TAPSCRIPT_VM, XRAY_NOTABLE_BIT_WHALE,
    XRAY_NOTABLE_SUB_BITS, XRAY_NOTABLE_SUB_COUNT, XRAY_PILL_COUNT,
    XRAY_PKG_BIT_1P1C, XRAY_PKG_BIT_ALL, XRAY_PKG_BIT_CHAIN, XRAY_PKG_BIT_CPFP,
    XRAY_PKG_SUB_BITS,
};
use crate::stats::types::HofCategory;

// ---------------------------------------------------------------------------
// JS interop: heartbeat.js functions
// ---------------------------------------------------------------------------

#[cfg(feature = "hydrate")]
#[wasm_bindgen]
extern "C" {
    #[wasm_bindgen(js_name = initHeartbeat)]
    fn init_heartbeat(canvas_id: &str);

    #[wasm_bindgen(js_name = pushHeartbeatBlocks)]
    fn push_heartbeat_blocks(json: &str, replay: bool);

    #[wasm_bindgen(js_name = updateHeartbeatLive)]
    fn update_heartbeat_live(json: &str);

    #[wasm_bindgen(js_name = setHeartbeatLandmarks)]
    fn set_heartbeat_landmarks(json: &str);

    #[wasm_bindgen(js_name = destroyHeartbeat)]
    fn destroy_heartbeat();

    // Phase 2: Vital signs
    #[wasm_bindgen(js_name = getHeartbeatVitals)]
    fn get_heartbeat_vitals() -> String;

    // Phase 3: Rhythm strip
    #[wasm_bindgen(js_name = renderRhythmStrip)]
    fn render_rhythm_strip(canvas_id: &str, blocks_json: &str);

    // Freshest block on the SSE/ZMQ-driven timeline (JSON {height, timestamp})
    #[wasm_bindgen(js_name = getHeartbeatLatestBlock)]
    fn get_heartbeat_latest_block() -> String;

    // SSE connection state: "live" | "stale" | "disconnected"
    #[wasm_bindgen(js_name = getHeartbeatConnectionState)]
    fn get_heartbeat_connection_state() -> String;

    // Block detail modal defined in stats.js (pass JS Number via f64).
    #[wasm_bindgen(js_name = showBlockDetail, catch)]
    fn js_show_block_detail(height: f64) -> Result<(), JsValue>;
}

#[cfg(feature = "hydrate")]
fn show_block_detail_js(height: u64) {
    let _ = js_show_block_detail(height as f64);
}

/// Open the Transaction Anatomy modal once `#tx-detail-modal` (portaled by
/// `<BlockDetailModal/>`) and `window.showTxDetail` (from deferred `stats.js`)
/// are both present in the DOM. Retries briefly so cold loads of
/// `/observatory/tx/<txid>` or `/observatory/heartbeat?tx=<txid>&anatomy=1`
/// never race hydration or script execution.
#[cfg(feature = "hydrate")]
fn open_tx_anatomy_when_ready(txid: String, attempt: u8) {
    let delay_ms = if attempt == 0 { 20 } else { 60 };
    leptos::prelude::set_timeout(
        move || {
            let win = leptos::prelude::window();
            let modal_ready = win
                .document()
                .and_then(|d| d.get_element_by_id("tx-detail-modal"))
                .is_some();
            let fn_ready = leptos::web_sys::js_sys::Reflect::get(
                &win,
                &wasm_bindgen::JsValue::from_str("showTxDetail"),
            )
            .ok()
            .is_some_and(|v| v.is_function());
            if modal_ready && fn_ready {
                super::components::show_tx_detail(&txid);
                return;
            }
            if attempt < 25 {
                open_tx_anatomy_when_ready(txid, attempt + 1);
            }
        },
        std::time::Duration::from_millis(delay_ms),
    );
}

#[cfg(not(feature = "hydrate"))]
fn show_block_detail_js(_height: u64) {}

#[cfg(not(feature = "hydrate"))]
fn init_heartbeat(_: &str) {}
#[cfg(not(feature = "hydrate"))]
fn push_heartbeat_blocks(_: &str, _: bool) {}
#[cfg(not(feature = "hydrate"))]
fn update_heartbeat_live(_: &str) {}
#[cfg(not(feature = "hydrate"))]
fn set_heartbeat_landmarks(_: &str) {}
#[cfg(not(feature = "hydrate"))]
fn destroy_heartbeat() {}
#[cfg(not(feature = "hydrate"))]
fn get_heartbeat_vitals() -> String {
    "{}".to_string()
}
#[cfg(not(feature = "hydrate"))]
fn render_rhythm_strip(_: &str, _: &str) {}
#[cfg(not(feature = "hydrate"))]
#[allow(dead_code)]
fn get_heartbeat_latest_block() -> String {
    "{}".to_string()
}
#[cfg(not(feature = "hydrate"))]
#[allow(dead_code)]
fn get_heartbeat_connection_state() -> String {
    "live".to_string()
}

const RETARGET_PERIOD: u64 = 2016;
const BRADYCARDIA_THRESHOLD: f64 = 0.7;
const TACHYCARDIA_THRESHOLD: f64 = 1.3;

// ---------------------------------------------------------------------------
// Heartbeat page component
// ---------------------------------------------------------------------------

/// Block Heartbeat page. Initializes the JS canvas animation, feeds it block data,
/// and renders vital signs, organism status, rhythm strip, and controls.
#[component]
pub fn HeartbeatPage() -> impl IntoView {
    let state = expect_context::<super::shared::ObservatoryState>();
    let cached_live = state.cached_live;

    // Track last-seen block height to detect new blocks
    let last_height = std::rc::Rc::new(std::cell::Cell::new(0u64));
    let initialized = std::rc::Rc::new(std::cell::Cell::new(false));
    let (loading, set_loading) = signal(true);

    // On-demand guide & shortcuts overlay opened by the (i) button in the
    // control dock. Starts hidden so first-time visitors see the opening
    // mempool animation unobstructed; rendered directly in SSR HTML (via CSS
    // `hidden` rather than `<Show>`) so its click-to-dismiss handler attaches
    // reliably at hydration.
    let (show_hint, set_show_hint) = signal(false);

    // Heartbeat v2 sync + transaction inspection signals
    #[cfg_attr(not(feature = "hydrate"), allow(unused_variables))]
    let (sse_height, set_sse_height) = signal(0u64);
    #[cfg_attr(not(feature = "hydrate"), allow(unused_variables))]
    let (sse_ts, set_sse_ts) = signal(0u64);
    // SSE connection state for the status badge:
    // "live" | "syncing" | "partial" | "stale" | "disconnected".
    #[cfg_attr(not(feature = "hydrate"), allow(unused_variables))]
    let (conn_state, set_conn_state) = signal("live".to_string());
    #[cfg_attr(not(feature = "hydrate"), allow(unused_variables))]
    let (coverage_note, set_coverage_note) = signal(Option::<String>::None);
    let (pinned_tx, set_pinned_tx) = signal(Option::<PinnedTxView>::None);
    let (lineage_direct_only, set_lineage_direct_only) = signal(false);
    let pkg_modal =
        expect_context::<super::package_inspector::ObservatoryPackageModal>();
    #[cfg_attr(not(feature = "hydrate"), allow(unused_variables))]
    let (auto_open_tree_txid, set_auto_open_tree_txid) =
        signal(Option::<String>::None);
    #[cfg_attr(not(feature = "hydrate"), allow(unused_variables))]
    let (auto_open_anatomy_txid, set_auto_open_anatomy_txid) =
        signal(Option::<String>::None);
    #[cfg_attr(not(feature = "hydrate"), allow(unused_variables))]
    let (expecting_lineage_txid, set_expecting_lineage_txid) =
        signal(Option::<String>::None);
    // Keep the shared Observatory Package Tree modal synchronized with
    // Heartbeat's live pinned transaction (reflecting which tx is pinned and
    // pushing live SWR lineage refreshes — or closing if the pinned tx confirms
    // while the user is inspecting its tree).
    Effect::new(move |_| {
        let cur = pinned_tx.get();
        let pinned_id = cur.as_ref().map(|p| p.txid.clone());
        pkg_modal.pinned_heartbeat_txid.set(pinned_id);
        if !pkg_modal.open.get_untracked() {
            return;
        }
        let Some(active) = pkg_modal.target.get_untracked() else {
            return;
        };
        match cur {
            Some(p) if p.txid.eq_ignore_ascii_case(&active.txid) => {
                if matches!(p.status, PinnedTxStatus::Unconfirmed) {
                    if let Some(d) = p.deep {
                        if let Some(lin) = d.lineage {
                            if lin != active.lineage {
                                pkg_modal.target.set(Some(
                                    super::package_inspector::PackageModalTarget {
                                        txid: p.txid,
                                        lineage: lin,
                                    },
                                ));
                            }
                        } else {
                            pkg_modal.target.set(None);
                        }
                    }
                } else {
                    pkg_modal.target.set(None);
                }
            }
            _ => {}
        }
    });
    // Auto-open the Package Tree Inspector once a TX pinned via ?tx=<id>&tree=1
    // finishes loading its unconfirmed lineage.
    Effect::new(move |_| {
        let Some(target) = auto_open_tree_txid.get() else {
            return;
        };
        let Some(p) = pinned_tx.get() else {
            return;
        };
        if !p.txid.eq_ignore_ascii_case(&target) {
            return;
        }
        if matches!(p.status, PinnedTxStatus::Unconfirmed) {
            if let Some(lin) = p.deep.as_ref().and_then(|d| d.lineage.clone()) {
                set_auto_open_tree_txid.set(None);
                pkg_modal.open_with(p.txid, lin);
            } else if p.deep.is_some() {
                // Deep details loaded without an unconfirmed package (e.g. standalone).
                set_auto_open_tree_txid.set(None);
            }
        } else {
            // Confirmed or removed before tree could open.
            set_auto_open_tree_txid.set(None);
        }
    });
    // Auto-open Transaction Anatomy once a short-prefix TX pinned via
    // `?tx=<prefix>&anatomy=1` resolves to its full 64-hex txid.
    Effect::new(move |_| {
        let Some(target) = auto_open_anatomy_txid.get() else {
            return;
        };
        let Some(p) = pinned_tx.get() else {
            return;
        };
        if p.txid
            .to_ascii_lowercase()
            .starts_with(&target.to_ascii_lowercase())
        {
            set_auto_open_anatomy_txid.set(None);
            #[cfg(feature = "hydrate")]
            open_tx_anatomy_when_ready(p.txid, 0);
        }
    });
    // Sync pinned transaction's unconfirmed parent/child lineage onto the canvas
    // spotlight overlay (clears automatically when unpinned or confirmed).
    Effect::new(move |_| {
        let direct_only = lineage_direct_only.get();
        match pinned_tx.get() {
            Some(ref p) if matches!(p.status, PinnedTxStatus::Unconfirmed) => {
                if let Some(lin) =
                    p.deep.as_ref().and_then(|d| d.lineage.as_ref())
                {
                    let payload = serde_json::json!({
                        "pinned": p.txid,
                        "parents": lin.parents,
                        "children": lin.children,
                        "ancestors": lin.ancestors,
                        "descendants": lin.descendants,
                        "edges": lin.edges,
                        "directOnly": direct_only,
                    });
                    if let Ok(s) = serde_json::to_string(&payload) {
                        hb_v2_set_pinned_lineage(Some(&s));
                    } else {
                        hb_v2_set_pinned_lineage(None);
                    }
                } else {
                    hb_v2_set_pinned_lineage(None);
                }
            }
            _ => hb_v2_set_pinned_lineage(None),
        }
    });
    #[cfg_attr(not(feature = "hydrate"), allow(unused_variables))]
    let (pinned_queue, set_pinned_queue) =
        signal(Option::<QueuePosition>::None);
    #[cfg_attr(not(feature = "hydrate"), allow(unused_variables))]
    let (pending_block, set_pending_block) =
        signal(Option::<PendingBlockBanner>::None);
    #[cfg_attr(not(feature = "hydrate"), allow(unused_variables))]
    let (history_mode, set_history_mode) =
        signal(Option::<HistoryModeInfo>::None);
    let (recent_block_pairs, set_recent_block_pairs) =
        signal(Vec::<(u64, u64)>::new());
    let (search_query, set_search_query) = signal(String::new());
    let (search_feedback, set_search_feedback) =
        signal(Option::<(bool, String)>::None);
    #[cfg_attr(not(feature = "hydrate"), allow(unused_variables))]
    let (copied_txid, set_copied_txid) = signal(false);
    #[cfg_attr(not(feature = "hydrate"), allow(unused_variables))]
    let (copied_history_link, set_copied_history_link) = signal(false);
    #[cfg_attr(not(feature = "hydrate"), allow(unused_variables))]
    let (copied_tx_link, set_copied_tx_link) = signal(false);
    let (show_landmarks, set_show_landmarks) = signal(false);
    let (landmark_cat, set_landmark_cat) = signal(Option::<HofCategory>::None);
    let (landmark_filter, set_landmark_filter) = signal(String::new());
    #[cfg_attr(not(feature = "hydrate"), allow(unused_variables))]
    let (fee_bands, set_fee_bands) = signal(FeeBandSummary::default());
    #[cfg_attr(not(feature = "hydrate"), allow(unused_variables))]
    let (xray_summary, set_xray_summary) = signal(XRaySummary::default());
    // Mobile HUD tab (0 = Fee Bands, 1 = X-Ray); desktop always shows the slim
    // Fee Bands strip below the canvas and opens the upward tray for X-Ray.
    let (spotlight_tab, set_spotlight_tab) = signal(1u8);
    let (spotlight_drawer_open, set_spotlight_drawer_open) = signal(false);
    // Composable 9-bit fee-band mask (OR union across toggled fee ranges) +
    // 26-bit X-Ray mask (AND intersection across top-level pills).
    let (spotlight_band_mask, set_spotlight_band_mask) = signal(0u16);
    let (spotlight_xray, set_spotlight_xray) = signal(0u32);
    #[cfg_attr(not(feature = "hydrate"), allow(unused_variables))]
    let (spotlight_match_count, set_spotlight_match_count) =
        signal(Option::<u64>::None);
    let (spotlight_step_pos, set_spotlight_step_pos) =
        signal(Option::<(usize, usize)>::None);
    Effect::new(move || {
        let _ = (spotlight_band_mask.get(), spotlight_xray.get());
        set_spotlight_step_pos.set(None);
    });
    #[cfg_attr(not(feature = "hydrate"), allow(unused_variables))]
    let (arrival_rate, set_arrival_rate) = signal(Option::<f64>::None);
    let (io_expanded, set_io_expanded) = signal(false);
    let (tx_panel_collapsed, set_tx_panel_collapsed) = signal(false);
    let (copied_io, set_copied_io) = signal(Option::<String>::None);
    let (last_io_txid, set_last_io_txid) = signal(Option::<String>::None);
    Effect::new(move || {
        let cur = pinned_tx.get().map(|t| t.txid);
        if cur != last_io_txid.get_untracked() {
            set_last_io_txid.set(cur);
            set_io_expanded.set(false);
            set_tx_panel_collapsed.set(false);
            set_copied_io.set(None);
        }
    });
    let landmark_total = heartbeat_landmarks().len();

    #[cfg(feature = "hydrate")]
    let hb_client = StoredValue::new_local(Option::<HeartbeatClient>::None);

    // Handle jumps requested via the global Cmd+K Jump Bar while HeartbeatPage
    // is already mounted (since `client.start` only reads URL params on mount).
    #[cfg(feature = "hydrate")]
    {
        let obs_jump = state.heartbeat_jump;
        let last_handled_nonce = StoredValue::new(
            obs_jump.get_untracked().map(|(n, _)| n).unwrap_or(0),
        );
        Effect::new(move |_| {
            if let Some((nonce, q)) = obs_jump.get() {
                if nonce != last_handled_nonce.get_value() {
                    last_handled_nonce.set_value(nonce);
                    if let Some(client) = hb_client.get_value() {
                        set_search_query.set(q.clone());
                        client.search(&q);
                    }
                }
            }
        });
    }

    // Signals for vital signs display
    let (hr_display, set_hr_display) = signal("--:--".to_string());
    let (hr_label, set_hr_label) = signal("Waiting...".to_string());
    let (hr_color, set_hr_color) = signal("#6eaa8b".to_string());
    let (hr_subtitle, set_hr_subtitle) = signal(String::new());

    let (bp_display, set_bp_display) = signal("-- / --".to_string());
    let (bp_label, set_bp_label) = signal("Waiting...".to_string());
    let (bp_color, set_bp_color) = signal("#6eaa8b".to_string());

    // Single source of truth for node-aggregate mempool totals, shared by the
    // bottom info bar and the Temperature tile so they can never disagree.
    let mempool_summary = Signal::derive(move || {
        format_mempool_summary(cached_live.get().as_ref())
    });
    let mempool_display = Signal::derive(move || mempool_summary.get().bar);
    let temp_display = Signal::derive(move || mempool_summary.get().tile_vmb);
    let temp_label =
        Signal::derive(move || mempool_summary.get().tile_tx_label);
    let (temp_color, set_temp_color) = signal("#6eaa8b".to_string());
    let (temp_subtitle, set_temp_subtitle) = signal(String::new());

    let (immune_display, set_immune_display) = signal("-- EH/s".to_string());
    let (immune_label, set_immune_label) = signal("Waiting...".to_string());
    let (immune_color, set_immune_color) = signal("#6eaa8b".to_string());

    // Period start `(epoch_start_height, timestamp)` for Heart Rate calculation.
    // Tagging with `epoch_start_height` prevents mixing a prior epoch's timestamp
    // across a 2,016-block retarget boundary while SQLite catches up.
    let (period_start_ts, set_period_start_ts) =
        signal(Option::<(u64, u64)>::None);
    // Reactive signal set once `init_heartbeat` creates the JS canvas state, so
    // SPA navigations where `cached_live` is already populated immediately flush
    // vitals + Heart Rate without waiting for the next 6s live poll.
    let (canvas_ready, set_canvas_ready) = signal(false);

    // Blocks until next difficulty adjustment
    let blocks_until_retarget = Signal::derive(move || {
        cached_live
            .get()
            .map(|s| {
                let height = s.blockchain.blocks;
                let blocks_in_epoch = height % RETARGET_PERIOD;
                RETARGET_PERIOD - blocks_in_epoch
            })
            .unwrap_or(0)
    });

    // Kick off the mempool snapshot fetch immediately in parallel with
    // `initial_blocks` on client-side SPA navigations (hard loads already start
    // this prefetch inside `<head>` before WASM finishes booting).
    #[cfg(feature = "hydrate")]
    prefetch_heartbeat_snapshot();

    // Fetch the recent 24h block window (144 blocks + 1 parent block so every
    // block carries an exact parent-derived inter-block interval) instead of a
    // full 2,017-block retarget epoch. That cuts initial DB/JSON/WASM/PQRST
    // work ~14x while still populating the full 24h Rhythm Strip and 25-block
    // cadence; scrolling left seamlessly lazy-loads older blocks on demand.
    const INITIAL_TIMELINE_BLOCKS: u64 = 144;
    let initial_blocks = LocalResource::new(move || async move {
        crate::stats::server_fns::fetch_recent_blocks(
            INITIAL_TIMELINE_BLOCKS + 1,
        )
        .await
        .unwrap_or_default()
    });

    // Fetch the retarget-period start timestamp asynchronously (cached forever
    // in server RAM, 1 row) so Heart Rate stays exact without blocking initial
    // canvas load on 2,017 historical blocks. Uses `Option<u64>` so genesis
    // epoch heights `1..2015` cleanly fetch block `#0`.
    let period_start_height = Signal::derive(move || {
        let h = cached_live
            .get()
            .map(|s| s.blockchain.blocks)
            .filter(|&h| h > 0)
            .or_else(|| {
                initial_blocks
                    .get()
                    .and_then(|bs| bs.last().map(|b| b.height))
            })
            .unwrap_or(0);
        if h == 0 {
            None
        } else {
            Some((h / RETARGET_PERIOD) * RETARGET_PERIOD)
        }
    });
    let period_start_res = LocalResource::new(move || {
        let ps = period_start_height.get();
        async move {
            let ps = ps?;
            let ts = crate::stats::server_fns::fetch_block_timestamp(ps)
                .await
                .ok()
                .flatten()
                .filter(|&t| t > 0)?;
            Some((ps, ts))
        }
    });
    Effect::new(move || {
        if let Some(Some((ps, ts))) = period_start_res.get() {
            set_period_start_ts.set(Some((ps, ts)));
        }
    });

    // Initialize canvas, push initial blocks, and start the v2 mirror client
    let init_initialized = initialized.clone();
    let init_last_height = last_height.clone();
    Effect::new(move || {
        let initialized = &init_initialized;
        let last_height = &init_last_height;
        if initialized.get() {
            return;
        }
        if let Some(blocks) = initial_blocks.get() {
            let blocks = blocks.clone();

            // Always init the canvas and connect the v2 stream once the resource
            // resolves, EVEN IF the DB returned no blocks (empty DB, or a
            // transient DB pool/query error that unwrap_or_default() collapsed to
            // []). The live feed, vitals and STALE indicator must work regardless
            // of DB state, and the historical EKG simply starts empty and fills
            // from the snapshot + delta stream.
            init_heartbeat("heartbeat-canvas");
            set_heartbeat_landmarks(&landmarks_to_json());
            initialized.set(true);
            set_canvas_ready.set(true);
            // Under hydrate, keep the loading overlay up briefly until the
            // first v2 snapshot frames the mempool (with a 2.5s fallback if the
            // node is offline) so refresh never flashes zoomed-in spikes and
            // then snaps out for the brick laydown.
            #[cfg(not(feature = "hydrate"))]
            set_loading.set(false);
            #[cfg(feature = "hydrate")]
            leptos::prelude::set_timeout(
                move || {
                    let _ = set_loading.try_set(false);
                },
                std::time::Duration::from_millis(2500),
            );

            // Seed last height from LiveStats regardless; the replay path below
            // maxes it with the freshest replayed block when history is present.
            let live_height = cached_live
                .get_untracked()
                .map(|s| s.blockchain.blocks)
                .unwrap_or(0);

            if blocks.is_empty() {
                last_height.set(live_height);
            } else {
                // If the retarget boundary happens to sit inside the initial 144-block
                // window, seed period_start_ts immediately (otherwise period_start_res
                // populates it off the critical path).
                {
                    let current_height =
                        blocks.last().map(|b| b.height).unwrap_or(0);
                    let period_start_h =
                        (current_height / RETARGET_PERIOD) * RETARGET_PERIOD;
                    if let Some(pb) =
                        blocks.iter().find(|b| b.height == period_start_h)
                    {
                        set_period_start_ts
                            .set(Some((period_start_h, pb.timestamp)));
                    }
                }

                // Seed recent 25 block timestamps for Rust-computed 20-block average cadence
                let tail_start = blocks.len().saturating_sub(25);
                let seeded_pairs: Vec<(u64, u64)> = blocks[tail_start..]
                    .iter()
                    .map(|b| (b.height, b.timestamp))
                    .collect();
                set_recent_block_pairs.set(seeded_pairs);

                // Build the 24h (144-block) payload once with exact parent-derived
                // intervals and feed both the EKG timeline and Rhythm Strip.
                let json = if blocks.len() > INITIAL_TIMELINE_BLOCKS as usize {
                    let start = blocks.len() - INITIAL_TIMELINE_BLOCKS as usize;
                    blocks_to_json_with_parent(
                        &blocks[start..],
                        Some(&blocks[start - 1]),
                    )
                } else {
                    blocks_to_json(&blocks)
                };
                push_heartbeat_blocks(&json, true);

                // Store last height: use the latest from LiveStats (not the last replayed block)
                // to avoid missing blocks that arrived between fetch and now
                let replay_height =
                    blocks.last().map(|b| b.height).unwrap_or(0);
                last_height.set(std::cmp::max(live_height, replay_height));

                render_rhythm_strip("rhythm-strip-canvas", &json);
            }

            #[cfg(feature = "hydrate")]
            {
                let raw_search = leptos::prelude::window()
                    .location()
                    .search()
                    .unwrap_or_default();
                let wants_tree = raw_search
                    .trim_start_matches('?')
                    .split('&')
                    .any(|pair| pair == "tree=1" || pair == "tree=true");
                let wants_anatomy = wants_anatomy_from_search(&raw_search);
                let initial_search_param =
                    parse_initial_search_param(&raw_search);
                if let Some(ref param) = initial_search_param {
                    match param {
                        InitialSearchParam::Tx(q) => {
                            set_search_query.set(q.clone());
                            if wants_tree {
                                set_auto_open_tree_txid.set(Some(q.clone()));
                            }
                            if wants_anatomy {
                                if q.len() == 64 {
                                    // Full txid: open Transaction Anatomy as soon
                                    // as the modal portal and stats.js are ready,
                                    // without waiting on Heartbeat SSE.
                                    open_tx_anatomy_when_ready(q.clone(), 0);
                                } else {
                                    // Short prefix: wait for Heartbeat lookup to
                                    // resolve the full 64-hex txid first.
                                    set_auto_open_anatomy_txid
                                        .set(Some(q.clone()));
                                }
                            }
                        }
                        InitialSearchParam::Block(q) => {
                            set_search_query.set(q.clone());
                        }
                    }
                }
                let client = HeartbeatClient::new(HeartbeatClientSignals {
                    set_loading,
                    set_conn_state,
                    set_coverage_note,
                    set_pinned_tx,
                    pinned_tx,
                    set_pinned_queue,
                    set_search_feedback,
                    set_sse_height,
                    sse_height,
                    set_sse_ts,
                    set_pending_block,
                    set_history_mode,
                    set_fee_bands,
                    set_xray_summary,
                    set_spotlight_match_count,
                    set_arrival_rate,
                });
                hb_client.set_value(Some(client.clone()));
                client.start(initial_search_param);
            }
        }
    });

    // Helper: refresh vital signs from LiveStats (Rust) + JS canvas vitals
    let refresh_vitals = move || {
        // Blood Pressure: computed directly in Rust from Bitcoin Core's
        // estimatesmartfee(1) (next block) and estimatesmartfee(6) (~1 hour),
        // with graceful fallback to mempoolminfee when fee history is absent.
        if let Some(live) = cached_live.get_untracked() {
            let (display, label, color) = compute_blood_pressure(
                live.next_block_fee,
                live.hour_fee,
                live.mempool.mempoolminfee,
                live.mempool_available,
            );
            set_bp_display.set(display);
            set_bp_label.set(label);
            set_bp_color.set(color.to_string());
        }

        // Heart Rate: computed purely from Rust state (`cached_live` +
        // `period_start_ts`) outside `parse_vitals_json` so SPA navigations
        // always subscribe to `period_start_ts` even before JS canvas init.
        let period_entry = period_start_ts.get();
        if let Some(live) = cached_live.get_untracked() {
            let current_ts = live.blockchain.time;
            let epoch_start_h =
                (live.blockchain.blocks / RETARGET_PERIOD) * RETARGET_PERIOD;
            let blocks_in = live.blockchain.blocks % RETARGET_PERIOD;
            if let Some((ep_h, period_ts)) = period_entry {
                let span = current_ts.saturating_sub(period_ts) as f64;
                if ep_h == epoch_start_h
                    && period_ts > 0
                    && span > 0.0
                    && blocks_in > 1
                {
                    let avg_secs = span / blocks_in as f64;
                    let avg_u = avg_secs.round() as u64;
                    set_hr_display.set(format!(
                        "{}:{:02}",
                        avg_u / 60,
                        avg_u % 60
                    ));
                    let bpm = 600.0 / avg_secs;
                    set_hr_subtitle
                        .set(format!("{:.0}% of target rate", bpm * 100.0));
                    let (label, color) = if bpm < BRADYCARDIA_THRESHOLD {
                        ("Bradycardia", "#6897b8")
                    } else if bpm <= TACHYCARDIA_THRESHOLD {
                        ("Normal", "#6eaa8b")
                    } else {
                        ("Tachycardia", "#f7931a")
                    };
                    set_hr_label.set(label.to_string());
                    set_hr_color.set(color.to_string());
                }
            }
        }

        let vitals_json = get_heartbeat_vitals();
        // Parse the JSON manually (no serde dependency needed)
        if let Some(v) = parse_vitals_json(&vitals_json) {
            // Temperature: mempool vMB and tx count come reactively from
            // `mempool_summary` (`format_mempool_summary`); only the derived
            // temperature subtitle and colour come from JS vitals, and only
            // when the node reported an actual mempool observation.
            if cached_live
                .get_untracked()
                .is_some_and(|l| l.mempool_available)
            {
                set_temp_subtitle.set(format!(
                    "{:.1}\u{00B0}C \u{00b7} {}",
                    v.temp_c, v.temp_label
                ));
                set_temp_color.set(v.temp_color);
            } else {
                set_temp_subtitle.set(String::new());
            }

            // Immune System: hashrate + retarget context
            set_immune_display.set(format!("{:.1} EH/s", v.immune_eh));
            set_immune_label.set(format!(
                "{} \u{00b7} Retarget in ~{} blocks",
                v.immune_label,
                blocks_until_retarget.get_untracked()
            ));
            set_immune_color.set(v.immune_color);
        }
    };

    // Keep recent block timestamps in sync as new blocks arrive (or reorg).
    Effect::new(move || {
        let h = sse_height.get();
        let t = sse_ts.get();
        if h > 0 && t > 0 {
            set_recent_block_pairs.update(|pairs| {
                record_recent_block_pair(pairs, h, t);
            });
        }
    });

    // Forward live metrics to JS for color + vital signs computation.
    // Block detection is handled entirely by SSE (heartbeat.js connects
    // to /api/stats/heartbeat which streams real block data from ZMQ).
    // LiveStats only updates the vital signs panel and network stress color.
    Effect::new(move || {
        // Subscribe to canvas readiness so SPA navigations (where `cached_live`
        // is already `Some`) push live vitals into JS immediately once mounted.
        let _ = canvas_ready.get();
        let Some(live) = cached_live.get() else {
            return;
        };

        // Retry `period_start_res` on subsequent live polls ONLY after a prior
        // attempt already resolved to `None` (DB lag across a retarget boundary
        // or transient error) so we never double-fetch while the initial load is
        // still in flight.
        if let Some(ps) = period_start_height.get_untracked() {
            let have_epoch = matches!(
                period_start_ts.get_untracked(),
                Some((ep_h, ts)) if ep_h == ps && ts > 0
            );
            if !have_epoch
                && matches!(period_start_res.get_untracked(), Some(None))
            {
                period_start_res.refetch();
            }
        }

        if live.blockchain.blocks > 0 && live.blockchain.time > 0 {
            let live_h = live.blockchain.blocks;
            let live_t = live.blockchain.time;
            set_recent_block_pairs.update(|pairs| {
                if pairs.last().is_none_or(|&(last_h, _)| live_h > last_h) {
                    record_recent_block_pair(pairs, live_h, live_t);
                }
            });
        }

        // Skip when every live RPC call failed (server returns zeroed defaults).
        // Retaining the previous JS state keeps non-mempool vitals showing
        // their last known values instead of 0s, while `mempool_summary`
        // independently transitions to the unavailable placeholder.
        let rpc_failed = !live.mempool_available
            && live.network.hashrate == 0.0
            && live.next_block_fee == 0.0;
        if rpc_failed {
            set_temp_subtitle.set(String::new());
            return;
        }

        // Forward live metrics for color + vital signs computation. Omit
        // mempool fields when `getmempoolinfo` failed so JS does not treat
        // zeroed placeholders as an empty mempool.
        let mempool_fields = if live.mempool_available {
            format!(
                r#""mempool_mb":{:.1},"mempool_min_fee":{},"#,
                live.mempool.bytes as f64 / 1_000_000.0,
                btc_per_kvb_to_sat_per_vb(live.mempool.mempoolminfee),
            )
        } else {
            String::new()
        };
        let live_json = format!(
            r#"{{"next_block_fee":{},{mempool_fields}"block_time":{},"hashrate_eh":{:.1},"difficulty":{},"block_height":{}}}"#,
            live.next_block_fee,
            live.blockchain.time,
            live.network.hashrate / 1e18,
            live.blockchain.difficulty,
            live.blockchain.blocks,
        );
        update_heartbeat_live(&live_json);

        // Refresh vitals display
        refresh_vitals();
    });

    // Register Heartbeat's in-place pin callback on the shared Observatory
    // Package Tree modal so clicking "Pin" pins directly on this canvas rather
    // than re-navigating to /observatory/heartbeat.
    pkg_modal.heartbeat_pin_cb.set(Some(Callback::new(
        move |target: String| {
            #[cfg(feature = "hydrate")]
            {
                set_expecting_lineage_txid.set(Some(target.clone()));
                if let Some(c) =
                    hb_client.try_with_value(|v| v.clone()).flatten()
                {
                    c.search(&target);
                }
            }
            #[cfg(not(feature = "hydrate"))]
            {
                let _ = target;
            }
        },
    )));

    // Cleanup v2 mirror client and canvas animation on navigate away
    on_cleanup(move || {
        let _ = pkg_modal.heartbeat_pin_cb.try_set(None);
        let _ = pkg_modal.pinned_heartbeat_txid.try_set(None);
        #[cfg(feature = "hydrate")]
        {
            let client = hb_client.try_update_value(|c| c.take()).flatten();
            if let Some(c) = client {
                c.destroy();
            }
        }
        destroy_heartbeat();
    });

    // Reactive display values
    let block_height = Signal::derive(move || {
        let live = cached_live.get().map(|s| s.blockchain.blocks).unwrap_or(0);
        let height = live.max(sse_height.get());
        if height == 0 {
            "---".to_string()
        } else {
            format!("#{}", super::helpers::format_number(height))
        }
    });

    // Whether the data behind the page is stale, as opposed to the browser's
    // connection to us.
    //
    // **The same predicate `NodeStatusBanner` uses, deliberately.** That
    // banner renders on every observatory page including this one, and reads
    // `!connected || stale`. This badge read neither, so on 2026-10-23, when
    // the node lost its peers for several hours, the page carried an amber
    // "Home node not currently responding" banner at the top and a green
    // LIVE badge inside the card. Two indicators contradicting each other is
    // worse than one being absent, and the badge is the one inside the thing
    // a reader is watching.
    //
    // Sharing the predicate rather than re-deriving it means they cannot
    // drift apart again: `connected` goes false when the live-stats call
    // itself errors, `stale` when it succeeded but the node did not answer.
    let live_ctx = expect_context::<super::shared::LiveContext>();
    let connected = live_ctx.connected;
    let node_unhealthy = live_ctx.node_unhealthy;
    let live_resource = live_ctx.live;
    let node_stale = Signal::derive(move || {
        // Suppressed until the live resource has resolved once, and gated on
        // the shared debounced `node_unhealthy` signal — identical to
        // `NodeStatusBanner` so neither flashes on single transient hiccups
        // and both stay locked in sync.
        if live_resource.get().is_none() {
            return false;
        }
        node_unhealthy.get()
            && (!connected.get() || cached_live.get().is_some_and(|l| l.stale))
    });

    let status_color = Signal::derive(move || {
        status_for(&conn_state.get(), node_stale.get()).0
    });
    let status_label = Signal::derive(move || {
        status_for(&conn_state.get(), node_stale.get())
            .1
            .to_string()
    });
    let status_tip = Signal::derive(move || {
        let base = status_for(&conn_state.get(), node_stale.get()).2;
        if conn_state.get() == "partial" && !node_stale.get() {
            if let Some(reason) = coverage_note.get() {
                return format!("{base} ({reason})");
            }
        }
        base.to_string()
    });

    // Tick counter that increments every second for the live countdown, and
    // polls the freshest block from the SSE/ZMQ timeline into the sse_* signals.
    // Only runs in hydrate builds; suppress unused warnings for the server build.
    #[cfg_attr(not(feature = "hydrate"), allow(unused_variables))]
    let (tick, set_tick) = signal(0u64);

    #[cfg(feature = "hydrate")]
    {
        let stale_secs: StoredValue<u32> = StoredValue::new(0);
        let handle = leptos::prelude::set_interval_with_handle(
            move || {
                set_tick.update(|t| *t += 1);
                // Poll the freshest block from the SSE/ZMQ timeline while in live
                // mode. Monotonic: only advance, never regress, so a lagging source
                // cannot flicker the header backwards (reorg retraction goes through
                // HeartbeatClient::handle_delta directly).
                if history_mode.get_untracked().is_none() {
                    let latest = get_heartbeat_latest_block();
                    let h = extract_json_f64(&latest, "height") as u64;
                    let t = extract_json_f64(&latest, "timestamp") as u64;
                    if h > sse_height.get_untracked() {
                        set_sse_height.set(h);
                        // Stamp the block's timestamp CLAMPED to our wall clock at
                        // arrival. Block timestamps are the miner's clock and often run
                        // seconds-to-minutes ahead of real time; using the raw value
                        // would freeze the "Ns ago" timer at 0 (saturating_sub) until
                        // wall-clock catches up. Clamping at arrival makes it count from
                        // 0, while a genuinely old tip (loaded from history) keeps its
                        // real age since t < now there. Tied to the height bump so it's
                        // stamped once per block, not re-clamped every tick.
                        let now = chrono::Utc::now().timestamp() as u64;
                        if t > 0 {
                            set_sse_ts.set(t.min(now));
                        }
                    }
                }
                // Promote "live" <-> "stale" from the JS stall detector while
                // keeping v2 states ("syncing", "partial", "disconnected")
                // authoritative. If a half-open SSE socket stays silent for
                // 30s past the 90s stale mark (120s total), force a resync once
                // per 60s cooldown so dead sockets self-heal automatically.
                let js_cs = get_heartbeat_connection_state();
                let cur_cs = conn_state.get_untracked();
                if js_cs == "stale" && cur_cs == "live" {
                    set_conn_state.set("stale".to_string());
                    stale_secs.set_value(1);
                } else if js_cs == "live" && cur_cs == "stale" {
                    set_conn_state.set("live".to_string());
                    stale_secs.set_value(0);
                } else if js_cs == "stale" && cur_cs == "stale" {
                    let next_s = stale_secs.get_value().saturating_add(1);
                    stale_secs.set_value(next_s);
                    if next_s == 30
                        || (next_s > 30 && (next_s - 30).is_multiple_of(60))
                    {
                        if let Some(client) = hb_client.get_value() {
                            client.force_resync();
                        }
                    }
                } else {
                    stale_secs.set_value(0);
                }
                if let Some(client) = hb_client.get_value() {
                    client.refresh_arrival_rate();
                }
            },
            std::time::Duration::from_secs(1),
        );
        on_cleanup(move || {
            if let Ok(h) = handle {
                h.clear();
            }
        });
    }

    // Clamp future-stamped miner header timestamps to our first observation time
    // per height so the "Last block: Ns ago" arrival timer never freezes at 0s
    // when a miner's clock is ahead of wall time (A14).
    let (live_tip_anchor, set_live_tip_anchor) = signal((0u64, 0u64));
    Effect::new(move |_| {
        if let Some(live) = cached_live.get() {
            let h = live.blockchain.blocks;
            let t = live.blockchain.time;
            if h > 0 && t > 0 {
                let (prev_h, _) = live_tip_anchor.get_untracked();
                if h != prev_h {
                    let now = chrono::Utc::now().timestamp().max(0) as u64;
                    set_live_tip_anchor.set((h, t.min(now)));
                }
            }
        }
    });

    let elapsed_since_last_block = Signal::derive(move || {
        let _ = tick.get(); // re-run every tick
                            // Prefer our arrival-clamped SSE timestamp whenever SSE height >= RPC height
                            // (equal RPC/SSE heights must not revert to an unclamped future miner header).
        let live = cached_live.get();
        let live_h = live.as_ref().map(|s| s.blockchain.blocks).unwrap_or(0);
        let live_t = live.as_ref().map(|s| s.blockchain.time).unwrap_or(0);
        let (anchor_h, anchor_t) = live_tip_anchor.get();
        let effective_live_t = if anchor_h == live_h && anchor_t > 0 {
            anchor_t
        } else {
            live_t
        };
        let s_h = sse_height.get();
        let s_t = sse_ts.get();
        let ts = if s_h >= live_h && s_t > 0 {
            s_t
        } else {
            effective_live_t
        };
        if ts == 0 {
            return None;
        }
        let now = chrono::Utc::now().timestamp().max(0) as u64;
        Some(now.saturating_sub(ts))
    });

    let time_since =
        Signal::derive(move || match elapsed_since_last_block.get() {
            None => "waiting...".to_string(),
            Some(elapsed) if elapsed < 60 => format!("{}s ago", elapsed),
            Some(elapsed) => format!("{}m {}s ago", elapsed / 60, elapsed % 60),
        });

    let pending_block_age = Signal::derive(move || {
        let _ = tick.get();
        let pb = pending_block.get()?;
        let now = chrono::Utc::now().timestamp().max(0) as u64;
        Some(now.saturating_sub(pb.received_at_client))
    });

    let avg_block_secs = Signal::derive(move || {
        compute_recent_avg_block_secs(&recent_block_pairs.get())
    });

    let network_pulse = Signal::derive(move || {
        let live = cached_live.get();
        let (
            mempool_available,
            mempool_tx_count,
            mempool_vbytes,
            next_block_fee,
            mempool_min_fee,
        ) = match live.as_ref() {
            Some(l) => (
                l.mempool_available,
                l.mempool.size,
                l.mempool.bytes,
                l.next_block_fee,
                btc_per_kvb_to_sat_per_vb(l.mempool.mempoolminfee),
            ),
            None => (false, 0, 0, 0.0, 0.0),
        };
        compute_network_pulse(
            node_stale.get(),
            mempool_available,
            mempool_tx_count,
            mempool_vbytes,
            next_block_fee,
            mempool_min_fee,
            elapsed_since_last_block.get().unwrap_or(0),
            avg_block_secs.get(),
            pending_block_age.get(),
        )
    });

    let fee_display = Signal::derive(move || {
        cached_live
            .get()
            .filter(|s| s.mempool.size > 0 || s.next_block_fee > 0.0)
            .map(|s| format!("{:.1} sat/vB", s.next_block_fee))
            .unwrap_or_else(|| "-- sat/vB".to_string())
    });

    let apply_spotlight = move |next_bands: u16, next_xray: u32| {
        set_spotlight_band_mask.set(next_bands);
        set_spotlight_xray.set(next_xray);
        #[cfg(feature = "hydrate")]
        if let Some(c) = hb_client.try_with_value(|c| c.clone()).flatten() {
            c.set_spotlight(next_bands, next_xray);
            return;
        }
        hb_v2_set_spotlight_filter(next_bands, next_xray);
    };

    let step_spotlight_action = move |dir: i32| {
        #[cfg(feature = "hydrate")]
        if let Some(c) = hb_client.try_with_value(|c| c.clone()).flatten() {
            set_spotlight_step_pos.set(c.step_spotlight(dir));
            return;
        }
        set_spotlight_step_pos
            .set(hb_v2_step_spotlight(dir).map(|(_, i, t)| (i, t)));
    };

    let clear_spotlight_action = move || {
        set_spotlight_step_pos.set(None);
        apply_spotlight(0, 0);
    };

    let render_stepper_pill = move || {
        let band_mask = spotlight_band_mask.get();
        let mask = spotlight_xray.get();
        if band_mask == 0 && mask == 0 {
            return None;
        }
        let match_count = spotlight_match_count.get();
        let label = format_active_spotlight_label(band_mask, mask, match_count);
        let step_pos = spotlight_step_pos.get();
        let can_step = match_count != Some(0);
        let accent = spotlight_accent_color(band_mask, mask);
        Some(view! {
            <div
                class="inline-flex items-center rounded-full text-xs font-semibold tabular-nums border overflow-hidden shrink-0 max-w-full"
                style=format!("color:{accent};border-color:{accent}99;background:{accent}28")
            >
                {can_step.then(|| view! {
                    <button
                        type="button"
                        aria-label="Previous matching transaction"
                        data-tip="Jump to previous matching brick"
                        class="px-2 py-0.5 text-white/90 hover:text-white hover:bg-white/15 cursor-pointer transition-colors border-r border-white/20 shrink-0"
                        on:click=move |_| step_spotlight_action(-1)
                    >
                        "\u{2039}"
                    </button>
                })}
                <span class="px-2.5 py-0.5 text-white whitespace-nowrap truncate">
                    {label}
                    {step_pos.map(|(idx, total)| format!(" \u{00b7} {idx}/{total}"))}
                </span>
                {can_step.then(|| view! {
                    <button
                        type="button"
                        aria-label="Next matching transaction"
                        data-tip="Jump to next matching brick"
                        class="px-2 py-0.5 text-white/90 hover:text-white hover:bg-white/15 cursor-pointer transition-colors border-l border-white/20 shrink-0"
                        on:click=move |_| step_spotlight_action(1)
                    >
                        "\u{203a}"
                    </button>
                })}
                <button
                    type="button"
                    aria-label="Clear spotlight"
                    data-tip="Clear spotlight filter"
                    class="px-2 py-0.5 text-white/90 hover:text-white hover:bg-white/15 cursor-pointer transition-colors border-l border-white/20 shrink-0"
                    on:click=move |_| clear_spotlight_action()
                >
                    "\u{00d7}"
                </button>
            </div>
        })
    };

    let render_fee_band_chips = move || {
        FEE_BAND_META
            .iter()
            .enumerate()
            .map(|(idx, &(band_label, band_color))| {
                let bit = 1u16 << idx;
                let width_cls = match idx {
                    0 => "min-w-[6.75rem]",
                    1 => "min-w-[12rem]",
                    2..=4 => "min-w-[11rem]",
                    5..=6 => "min-w-[10rem]",
                    _ => "min-w-[7.75rem]",
                };
                view! {
                    <button
                        type="button"
                        aria-pressed=move || {
                            if (spotlight_band_mask.get() & bit) != 0 {
                                "true"
                            } else {
                                "false"
                            }
                        }
                        data-tip=move || {
                            let stat = fee_bands.get().bands[idx];
                            format_band_chip_tooltip(
                                band_label,
                                stat,
                                (spotlight_band_mask.get() & bit) != 0,
                            )
                        }
                        class=move || {
                            let cur = spotlight_band_mask.get();
                            if (cur & bit) != 0 {
                                format!(
                                    "inline-flex items-center justify-between gap-1.5 {width_cls} px-2 py-1 rounded-md bg-white/[0.15] border border-white/60 text-white whitespace-nowrap shrink-0 cursor-pointer transition-all shadow-[0_0_0_1px_rgba(255,255,255,0.12)]"
                                )
                            } else if cur != 0 {
                                format!(
                                    "inline-flex items-center justify-between gap-1.5 {width_cls} px-2 py-1 rounded-md bg-white/[0.03] border border-white/10 whitespace-nowrap shrink-0 cursor-pointer transition-all opacity-55 hover:opacity-90"
                                )
                            } else {
                                format!(
                                    "inline-flex items-center justify-between gap-1.5 {width_cls} px-2 py-1 rounded-md bg-white/[0.05] hover:bg-white/[0.11] border border-white/15 hover:border-white/30 whitespace-nowrap shrink-0 cursor-pointer transition-all"
                                )
                            }
                        }
                        on:click=move |_| {
                            let next_bands =
                                spotlight_band_mask.get_untracked() ^ bit;
                            let mask = spotlight_xray.get_untracked();
                            apply_spotlight(next_bands, mask);
                        }
                    >
                        <span class="inline-flex items-center gap-1.5 shrink-0">
                            <span
                                class="w-2.5 h-2.5 rounded-sm shrink-0"
                                style=format!("background-color:{band_color}")
                            ></span>
                            <span class="font-mono font-semibold text-white tabular-nums">
                                {band_label}
                            </span>
                        </span>
                        {move || {
                            let stat = fee_bands.get().bands[idx];
                            let txt = format_band_chip_metrics(stat);
                            if txt.is_empty() {
                                view! {
                                    <span class="font-mono text-xs text-white/65 tabular-nums text-right">
                                        "0"
                                    </span>
                                }.into_any()
                            } else {
                                view! {
                                    <span class="font-mono text-xs text-white/90 tabular-nums text-right truncate">
                                        {txt}
                                    </span>
                                }.into_any()
                            }
                        }}
                    </button>
                }
            })
            .collect_view()
    };

    view! {
        <Title text="Heartbeat: Live Bitcoin Mempool & Block EKG | We Hodl BTC"/>
        <Meta name="description" content="Watch Bitcoin live from an archival node: falling mempool bricks sized by vsize and colored by fee band, cardiac block spikes, 13-filter Mempool X-Ray spotlight, live transaction queue position, and historical landmark blocks."/>
        <crate::extras::schema::SocialMeta
            title="Heartbeat: Live Bitcoin Mempool & Block EKG | We Hodl BTC"
            description="Watch Bitcoin live from an archival node: falling mempool bricks sized by vsize and colored by fee band, cardiac block spikes, 13-filter Mempool X-Ray spotlight, live transaction queue position, and historical landmark blocks."
            url="https://www.wehodlbtc.com/observatory/heartbeat"
            image="https://www.wehodlbtc.com/img/og_heartbeat_v1.png"
        />
        <Link rel="canonical" href="https://www.wehodlbtc.com/observatory/heartbeat"/>

        // On large screens (>1800px viewport) the whole heartbeat page breaks out
        // of the 1750px observatory container to ~95vw, centered on the viewport,
        // so the banner, EKG, vitals, rhythm strip and feed all align to one
        // impactful wide column. Below 1800px it's unchanged (fills the container).
        <div class="space-y-2.5 sm:space-y-3 relative min-[1800px]:w-[95vw] min-[1800px]:left-1/2 min-[1800px]:-translate-x-1/2">
            // Compact single-line header so the full EKG canvas + bottom controls
            // fit cleanly inside 13-14" laptop viewports without scrolling.
            <header class="flex flex-wrap items-baseline gap-x-3 gap-y-0.5">
                <h1 class="text-xl sm:text-2xl font-title font-semibold tracking-wide text-white leading-tight">
                    "Block Heartbeat"
                </h1>
                <p class="text-xs sm:text-sm text-white/70 leading-relaxed text-balance">
                    "A live EKG of Bitcoin \u{b7} spikes are blocks, bricks are transactions"
                </p>
            </header>

            // EKG Canvas card
            // Sleek 2-bar terminal layout on desktop (single top header + single
            // unified bottom bar) and compact 2-row top + 1-row controls on mobile,
            // maximizing vertical canvas space on both phones and 13-14" laptops.
            <div id="heartbeat-card" class="relative bg-[#0d2137] border border-white/10 rounded-2xl overflow-hidden flex flex-col max-sm:h-[calc(100vh-155px)] max-sm:min-h-[380px] sm:h-[calc(100vh-170px)] lg:h-[calc(100dvh-124px)] xl:h-[calc(100dvh-136px)] sm:min-h-[380px]">
                // Unified top header bar:
                // - lg+: 1 sleek row (LIVE + height | compact search + Landmarks | Last block + fullscreen)
                // - <lg: 2 clean rows (status/timer row + compact search/Landmarks row)
                <div class="flex flex-col lg:flex-row lg:items-center lg:justify-between gap-1.5 lg:gap-3 px-2.5 sm:px-3.5 py-1.5 sm:py-2 border-b border-white/10 bg-[#0a1929]/55">
                    // Status + tip height (left on all viewports; timer shares this row on <lg)
                    <div class="flex items-center justify-between lg:justify-start gap-2 sm:gap-2.5 shrink-0">
                        <div class="flex items-center gap-2">
                            <div
                                class="flex items-center gap-1.5 cursor-help"
                                data-tip=move || status_tip.get()
                                tabindex="0"
                            >
                                <span class="relative flex h-2 w-2">
                                    <span
                                        class="animate-ping absolute inline-flex h-full w-full rounded-full opacity-60"
                                        style=move || format!("background-color: {}", status_color.get())
                                    ></span>
                                    <span
                                        class="relative inline-flex rounded-full h-2 w-2"
                                        style=move || format!("background-color: {}", status_color.get())
                                    ></span>
                                </span>
                                <span class="text-[11px] sm:text-xs font-medium text-white/65">{status_label}</span>
                            </div>
                            <span class="text-xs sm:text-sm text-safe-text font-mono font-semibold tabular-nums">{block_height}</span>
                        </div>
                        // Mobile/tablet timer + fullscreen sits right of status on row 1
                        <div class="flex lg:hidden items-center gap-2 text-[11px] sm:text-xs text-safe-text">
                            <span class="truncate">
                                <span class="hidden sm:inline text-white/55">"Last block: "</span>
                                <span class="font-mono tabular-nums">{time_since}</span>
                            </span>
                            <button
                                id="heartbeat-fullscreen-btn-mobile"
                                class="text-white/40 hover:text-safe-text transition-colors cursor-pointer hidden"
                                title="Toggle fullscreen"
                                on:click=move |_| {
                                    #[cfg(feature = "hydrate")]
                                    {
                                        let doc = leptos::prelude::document();
                                        if doc.fullscreen_element().is_some() {
                                            doc.exit_fullscreen();
                                        } else if let Some(el) = doc.get_element_by_id("heartbeat-card") {
                                            let _ = el.request_fullscreen();
                                        }
                                    }
                                }
                            >
                                <svg class="w-3.5 h-3.5" fill="none" stroke="currentColor" viewBox="0 0 24 24" stroke-width="2">
                                    <path stroke-linecap="round" stroke-linejoin="round" d="M3.75 3.75v4.5m0-4.5h4.5m-4.5 0L9 9M3.75 20.25v-4.5m0 4.5h4.5m-4.5 0L9 15M20.25 3.75h-4.5m4.5 0v4.5m0-4.5L15 9m5.25 11.25h-4.5m4.5 0v-4.5m0 4.5L15 15"/>
                                </svg>
                            </button>
                        </div>
                    </div>

                    // Compact search + 1-click Landmarks modal trigger (center on lg+, row 2 on <lg)
                    <div class="flex items-center gap-1.5 flex-1 lg:max-w-xl min-w-0">
                        <div class="relative flex-1 min-w-0 flex items-center">
                            <input
                                id="heartbeat-tx-search"
                                type="text"
                                autocomplete="off"
                                autocapitalize="off"
                                spellcheck="false"
                                placeholder="Search txid, #height, or block hash..."
                                aria-label="Search transaction ID, block height, or block hash"
                                class="w-full pl-2.5 pr-7 py-1 rounded-lg bg-white/[0.06] border border-white/10 text-xs font-mono text-white/90 placeholder-white/40 placeholder:font-sans focus:border-safe/60 focus:bg-white/[0.09] focus:outline-none transition-colors"
                                prop:value=move || search_query.get()
                                on:input=move |ev| {
                                    set_search_query.set(event_target_value(&ev));
                                    if search_feedback.get_untracked().is_some() {
                                        set_search_feedback.set(None);
                                    }
                                }
                                on:keydown=move |ev: leptos::ev::KeyboardEvent| {
                                    if ev.key() == "Enter" {
                                        ev.prevent_default();
                                        #[cfg(feature = "hydrate")]
                                        {
                                            let q = search_query.get_untracked();
                                            let client = hb_client.try_with_value(|c| c.clone()).flatten();
                                            if let Some(c) = client {
                                                c.search(&q);
                                            }
                                        }
                                    } else if ev.key() == "Escape" {
                                        set_search_query.set(String::new());
                                        set_search_feedback.set(None);
                                    }
                                }
                            />
                            <Show when=move || !search_query.get().is_empty()>
                                <button
                                    type="button"
                                    aria-label="Clear search"
                                    title="Clear search"
                                    class="absolute right-1.5 text-white/45 hover:text-white/85 text-xs px-1 cursor-pointer transition-colors"
                                    on:click=move |_| {
                                        set_search_query.set(String::new());
                                        set_search_feedback.set(None);
                                    }
                                >
                                    "\u{00D7}"
                                </button>
                            </Show>
                        </div>
                        <button
                            type="button"
                            aria-label="Search"
                            title="Search transaction or block"
                            class="inline-flex items-center justify-center gap-1 h-7 px-2 sm:px-2.5 rounded-lg bg-safe-tint/10 hover:bg-safe-tint/20 border border-safe-tint/30 text-xs font-semibold text-safe-text transition-colors cursor-pointer shrink-0"
                            on:click=move |_| {
                                #[cfg(feature = "hydrate")]
                                {
                                    let q = search_query.get_untracked();
                                    let client = hb_client.try_with_value(|c| c.clone()).flatten();
                                    if let Some(c) = client {
                                        c.search(&q);
                                    }
                                }
                            }
                        >
                            <svg class="w-3.5 h-3.5 sm:hidden" fill="none" stroke="currentColor" viewBox="0 0 24 24" stroke-width="2.2">
                                <circle cx="11" cy="11" r="7"/>
                                <path stroke-linecap="round" stroke-linejoin="round" d="M20 20l-3.5-3.5"/>
                            </svg>
                            <span class="hidden sm:inline">"Search"</span>
                        </button>
                        <button
                            type="button"
                            id="heartbeat-landmarks-more-btn"
                            aria-haspopup="dialog"
                            title="Browse curated historic Landmark Blocks"
                            class="inline-flex items-center gap-1 h-7 px-2 sm:px-2.5 rounded-lg bg-[#f7931a]/12 hover:bg-[#f7931a]/22 border border-[#f7931a]/40 hover:border-[#f7931a]/70 text-[11px] sm:text-xs font-semibold text-[#f7931a] whitespace-nowrap shrink-0 cursor-pointer transition-colors"
                            on:click=move |_| {
                                set_landmark_cat.set(None);
                                set_landmark_filter.set(String::new());
                                set_show_landmarks.set(true);
                            }
                        >
                            <span>"\u{2605}"</span>
                            <span class="hidden sm:inline">"Landmarks "<span class="font-mono tabular-nums">{format!("({landmark_total})")}</span></span>
                            <span class="sm:hidden">"Landmarks"</span>
                        </button>
                        <button
                            type="button"
                            id="heartbeat-xray-toggle-btn"
                            aria-expanded=move || if spotlight_drawer_open.get() { "true" } else { "false" }
                            aria-controls="heartbeat-spotlight-hud"
                            data-tip="Toggle 13-filter Mempool X-Ray spotlight (combines with Fee Bands)"
                            class=move || {
                                let open = spotlight_drawer_open.get();
                                let active = spotlight_xray.get() != 0 || spotlight_band_mask.get() != 0;
                                if open {
                                    "inline-flex items-center gap-1.5 h-7 px-2 sm:px-2.5 rounded-lg bg-info-tint/28 border border-info-tint/80 text-[11px] sm:text-xs font-semibold text-white whitespace-nowrap shrink-0 cursor-pointer transition-colors shadow-sm"
                                } else if active {
                                    "inline-flex items-center gap-1.5 h-7 px-2 sm:px-2.5 rounded-lg bg-info-tint/20 hover:bg-info-tint/28 border border-info-tint/65 text-[11px] sm:text-xs font-semibold text-white whitespace-nowrap shrink-0 cursor-pointer transition-colors"
                                } else {
                                    "inline-flex items-center gap-1.5 h-7 px-2 sm:px-2.5 rounded-lg bg-info-tint/12 hover:bg-info-tint/22 border border-info-tint/40 hover:border-info-tint/70 text-[11px] sm:text-xs font-semibold text-info-text whitespace-nowrap shrink-0 cursor-pointer transition-colors"
                                }
                            }
                            on:click=move |_| {
                                let next = !spotlight_drawer_open.get_untracked();
                                if next {
                                    set_spotlight_tab.set(1);
                                }
                                set_spotlight_drawer_open.set(next);
                            }
                        >
                            <svg class="w-3.5 h-3.5 shrink-0" fill="none" stroke="currentColor" viewBox="0 0 24 24" stroke-width="2.1">
                                <circle cx="12" cy="12" r="8"/>
                                <circle cx="12" cy="12" r="3"/>
                                <path stroke-linecap="round" d="M12 2v2.5M12 19.5V22M2 12h2.5M19.5 12H22"/>
                            </svg>
                            <span>"X-Ray"</span>
                            {move || (spotlight_xray.get() != 0).then(|| view! {
                                <span class="w-1.5 h-1.5 rounded-full bg-info shrink-0"></span>
                            })}
                        </button>
                    </div>

                    // Desktop-only timer + fullscreen (right on lg+)
                    <div class="hidden lg:flex items-center gap-2.5 text-xs lg:text-sm text-safe-text shrink-0">
                        <span class="truncate">
                            <span class="text-white/75">"Last block: "</span>
                            <span class="font-mono tabular-nums">{time_since}</span>
                        </span>
                        // Fullscreen toggle: hidden on iOS where the API isn't supported
                        <button
                            id="heartbeat-fullscreen-btn"
                            class="text-white/40 hover:text-safe-text transition-colors cursor-pointer hidden"
                            title="Toggle fullscreen"
                            on:click=move |_| {
                                #[cfg(feature = "hydrate")]
                                {
                                    let doc = leptos::prelude::document();
                                    if doc.fullscreen_element().is_some() {
                                        doc.exit_fullscreen();
                                    } else if let Some(el) = doc.get_element_by_id("heartbeat-card") {
                                        let _ = el.request_fullscreen();
                                    }
                                }
                            }
                        >
                            <svg class="w-4 h-4" fill="none" stroke="currentColor" viewBox="0 0 24 24" stroke-width="2">
                                <path stroke-linecap="round" stroke-linejoin="round" d="M3.75 3.75v4.5m0-4.5h4.5m-4.5 0L9 9M3.75 20.25v-4.5m0 4.5h4.5m-4.5 0L9 15M20.25 3.75h-4.5m4.5 0v4.5m0-4.5L15 9m5.25 11.25h-4.5m4.5 0v-4.5m0 4.5L15 15"/>
                            </svg>
                        </button>
                    </div>
                </div>

                // Optional search feedback banner (only rendered when a search returns a notice/error)
                <Show when=move || search_feedback.get().is_some()>
                    {move || {
                        search_feedback.get().map(|(is_err, msg)| {
                            let bar_class = if is_err {
                                "flex items-center justify-between gap-2 px-3 py-1 border-b border-alert-tint/25 bg-alert-tint/10 text-[11px] text-alert-text"
                            } else {
                                "flex items-center justify-between gap-2 px-3 py-1 border-b border-safe-tint/25 bg-safe-tint/10 text-[11px] text-safe-text"
                            };
                            let title_msg = msg.clone();
                            view! {
                                <div class=bar_class>
                                    <span class="truncate" title=title_msg>{msg}</span>
                                    <button
                                        type="button"
                                        aria-label="Dismiss notice"
                                        class="text-white/60 hover:text-white cursor-pointer shrink-0 px-1"
                                        on:click=move |_| set_search_feedback.set(None)
                                    >
                                        "\u{00D7}"
                                    </button>
                                </div>
                            }
                        })
                    }}
                </Show>

                // Canvas with overlays
                // The canvas flexes to fill all card space left over after the
                // status/search/control/info bars: on both mobile and desktop the card
                // is now viewport-height, so flex-1 absorbs the remainder. (Also
                // how it fills during fullscreen when JS sets the card to 100vh.)
                <div id="heartbeat-canvas-wrap" class="relative flex-1 min-h-0 sm:min-h-[250px]">
                    <canvas
                        id="heartbeat-canvas"
                        class="block absolute inset-0 w-full h-full"
                    ></canvas>

                    // Pending-Block Cue Banner (shown only after 2s grace period in live mode)
                    <Show when=move || {
                        history_mode.get().is_none()
                            && pending_block.get().is_some()
                            && pending_block_age.get().is_some_and(|age| age >= 2)
                    }>
                        {move || {
                            let Some(pb) = pending_block.get() else {
                                return view! { <div></div> }.into_any();
                            };
                            let hash_for_check = pb.hash.clone();
                            let hash_for_click = pb.hash.clone();
                            view! {
                                <div
                                    id="heartbeat-pending-block-banner"
                                    class="absolute top-3 left-1/2 -translate-x-1/2 z-20 flex items-center gap-2 px-3 py-1.5 rounded-full bg-[#0a1929]/95 border border-info-tint/35 shadow-lg backdrop-blur-md text-xs text-info-text tabular-nums whitespace-nowrap max-w-[calc(100%-1.5rem)]"
                                >
                                    <span class="relative flex h-2 w-2 shrink-0">
                                        <span class="animate-ping absolute inline-flex h-full w-full rounded-full bg-info opacity-75"></span>
                                        <span class="relative inline-flex rounded-full h-2 w-2 bg-info"></span>
                                    </span>
                                    <span class="truncate">
                                        {move || {
                                            let age = pending_block_age.get().unwrap_or(0);
                                            format!("Block received \u{00b7} fetching details ({age}s)")
                                        }}
                                    </span>
                                    <Show when=move || {
                                        let _ = tick.get();
                                        hb_v2_is_pending_slot_offscreen(&hash_for_check)
                                    }>
                                        {
                                            let focus_hash = hash_for_click.clone();
                                            view! {
                                                <button
                                                    type="button"
                                                    class="px-2 py-0.5 rounded-md bg-info-tint/15 hover:bg-info-tint/25 border border-info-tint/35 text-[11px] font-semibold text-info-text cursor-pointer transition-colors shrink-0"
                                                    on:click=move |_| {
                                                        #[cfg(feature = "hydrate")]
                                                        {
                                                            let client = hb_client.try_with_value(|c| c.clone()).flatten();
                                                            if let Some(c) = client {
                                                                c.focus_pending_slot(&focus_hash);
                                                                return;
                                                            }
                                                        }
                                                        let _ = hb_v2_focus_pending_slot(&focus_hash);
                                                    }
                                                >
                                                    "View slot"
                                                </button>
                                            }
                                        }
                                    </Show>
                                </div>
                            }.into_any()
                        }}
                    </Show>

                    // Historical View Banner (when inspecting a historical block window)
                    <Show when=move || history_mode.get().is_some()>
                        {move || {
                            let Some(hm) = history_mode.get() else {
                                return view! { <div></div> }.into_any();
                            };
                            let target_height = hm.target_height;
                            let landmark_match = heartbeat_landmarks()
                                .into_iter()
                                .find(|lm| lm.height == target_height);
                            let range_label = format!(
                                "Block #{} (#{}\u{2013}#{})",
                                super::helpers::format_number(hm.target_height),
                                super::helpers::format_number(hm.from_height),
                                super::helpers::format_number(hm.to_height),
                            );
                            view! {
                                <div
                                    id="heartbeat-history-mode-banner"
                                    class="absolute top-2 left-2 right-2 sm:top-3 sm:left-3 sm:right-auto z-20 flex flex-col gap-1.5 px-2.5 sm:px-3 py-1.5 rounded-xl bg-[#0a1929]/95 border border-[#f7931a]/45 shadow-xl backdrop-blur-md text-[11px] sm:text-xs text-white/90 sm:max-w-[min(38rem,calc(100%-1.5rem))]"
                                >
                                    <div class="flex flex-wrap items-center gap-1.5 sm:gap-2">
                                        <span class="inline-flex items-center px-2 py-0.5 rounded-full text-[10px] font-bold tracking-wider bg-[#f7931a]/20 border border-[#f7931a]/50 text-[#f7931a]">
                                            "HISTORICAL VIEW"
                                        </span>
                                        <span class="font-mono text-white/85 font-semibold tabular-nums">
                                            {range_label}
                                        </span>
                                        <button
                                            type="button"
                                            class="px-2 py-0.5 rounded-md bg-white/10 hover:bg-white/20 border border-white/15 text-[11px] text-white/85 cursor-pointer transition-colors"
                                            on:click=move |_| show_block_detail_js(target_height)
                                        >
                                            "Block details"
                                        </button>
                                        <button
                                            type="button"
                                            class="px-2 py-0.5 rounded-md bg-white/5 hover:bg-white/15 border border-white/15 text-[11px] text-white/75 cursor-pointer transition-colors"
                                            on:click=move |_| {
                                                #[cfg(feature = "hydrate")]
                                                {
                                                    if let Some(win) = leptos::web_sys::window() {
                                                        let origin = win
                                                            .location()
                                                            .origin()
                                                            .unwrap_or_else(|_| "https://www.wehodlbtc.com".to_string());
                                                        let url = format!("{origin}/observatory/heartbeat?block={target_height}");
                                                        if crate::routes::observatory::helpers::copy_to_clipboard(&url) {
                                                            set_copied_history_link.set(true);
                                                            leptos::prelude::set_timeout(
                                                                move || {
                                                                    let _ = set_copied_history_link.try_set(false);
                                                                },
                                                                std::time::Duration::from_millis(1500),
                                                            );
                                                        }
                                                    }
                                                }
                                            }
                                        >
                                            {move || if copied_history_link.get() { "Link copied" } else { "Copy link" }}
                                        </button>
                                        <button
                                            type="button"
                                            class="px-2.5 py-0.5 rounded-md bg-safe-tint/15 hover:bg-safe-tint/25 border border-safe-tint/35 text-[11px] font-semibold text-safe-text cursor-pointer transition-colors"
                                            on:click=move |_| {
                                                #[cfg(feature = "hydrate")]
                                                {
                                                    let client = hb_client.try_with_value(|c| c.clone()).flatten();
                                                    if let Some(c) = client {
                                                        c.exit_history_mode();
                                                        return;
                                                    }
                                                }
                                                hb_v2_exit_history_mode();
                                            }
                                        >
                                            "Return to LIVE"
                                        </button>
                                    </div>
                                    {landmark_match.map(|lm| {
                                        let lm_color = lm.category.color();
                                        view! {
                                            <div class="flex flex-col sm:flex-row sm:items-baseline gap-1 sm:gap-2 pt-1 border-t border-white/10 text-[11px] sm:text-xs">
                                                <span
                                                    class="font-semibold shrink-0"
                                                    style=format!("color: {lm_color}")
                                                >
                                                    {format!("\u{2605} {} ({})", lm.title, lm.date)}
                                                </span>
                                                <span class="text-white/75 line-clamp-2 sm:line-clamp-1">
                                                    {lm.description}
                                                </span>
                                            </div>
                                        }
                                    })}
                                </div>
                            }.into_any()
                        }}
                    </Show>

                    // Loading overlay (initial page load)
                    <Show when=move || loading.get()>
                        <div class="absolute inset-0 flex flex-col items-center justify-center bg-[#0d2137]/95 z-10">
                            <svg
                                class="w-16 h-10 text-safe animate-pulse drop-shadow-[0_0_10px_rgba(110,170,139,0.45)]"
                                viewBox="0 0 64 36"
                                fill="none"
                                stroke="currentColor"
                                stroke-width="2.5"
                                stroke-linecap="round"
                                stroke-linejoin="round"
                                aria-hidden="true"
                            >
                                <path d="M2 20h14l4-7 5 18 6-26 5 22 4-7h22"/>
                            </svg>
                            <p class="mt-3 text-sm text-white/60 animate-pulse">
                                "Syncing live mempool..."
                            </p>
                        </div>
                    </Show>
                    // Mining overlay (block being processed, controlled by JS)
                    <div id="heartbeat-mining-overlay" class="absolute inset-0 flex flex-col items-center justify-center bg-[#0d2137]/80 z-10 hidden pointer-events-none">
                        <div class="text-4xl animate-bounce" style="animation-duration: 0.8s">
                            "\u{26CF}\u{FE0F}"
                        </div>
                        <p class="mt-3 text-sm text-white/50 animate-pulse">
                            "New block found..."
                        </p>
                    </div>
                    // On-demand guide & shortcuts overlay (opened by the (i) button
                    // in the control dock; always in SSR HTML with `hidden` toggled
                    // so click-to-dismiss hydrates cleanly without blocking first visit).
                    <div
                        id="heartbeat-hint-overlay"
                        class=move || {
                            if show_hint.get() {
                                "absolute inset-0 z-40 flex items-center justify-center bg-[#0d2137]/90 cursor-pointer"
                            } else {
                                "hidden"
                            }
                        }
                        on:click=move |_| set_show_hint.set(false)
                    >
                            <div class="max-w-md w-full mx-4 bg-[#0a1a2e] border border-white/15 rounded-xl p-5 sm:p-6 shadow-2xl space-y-4 text-center">
                                <p class="text-white/90 text-sm sm:text-base leading-relaxed">
                                    "Each "
                                    <span class="text-[#f7931a] font-semibold">"spike"</span>
                                    " is a block. Each "
                                    <span class="text-[#f7931a] font-semibold">"brick"</span>
                                    " is a transaction."
                                </p>
                                <div class="text-white/55 text-xs sm:text-sm space-y-1.5">
                                    <p>"Drag or two-finger swipe to scroll history"</p>
                                    <p>"Scroll, trackpad pinch, or double-click to zoom"</p>
                                    <p>"Hold - / + or click the zoom readout for slider & presets"</p>
                                    <p>"Click a spike for block details, or a brick for transaction info"</p>
                                </div>
                                <div class="hidden sm:block pt-3 border-t border-white/10 text-left space-y-2">
                                    <div class="text-[10px] font-semibold uppercase tracking-wider text-white/45 text-center">"Keyboard shortcuts"</div>
                                    <div class="grid grid-cols-2 gap-x-6 gap-y-2 text-[11px] text-white/65">
                                        <div class="flex items-center justify-between gap-2 whitespace-nowrap">
                                            <span>"Pause / play"</span>
                                            <kbd class="font-mono px-1.5 py-0.5 rounded bg-white/10 border border-white/10 text-[10px] text-white/85">"Space"</kbd>
                                        </div>
                                        <div class="flex items-center justify-between gap-2 whitespace-nowrap">
                                            <span>"Follow LIVE"</span>
                                            <kbd class="font-mono px-1.5 py-0.5 rounded bg-white/10 border border-white/10 text-[10px] text-white/85">"L"</kbd>
                                        </div>
                                        <div class="flex items-center justify-between gap-2 whitespace-nowrap">
                                            <span>"Step blocks"</span>
                                            <span class="inline-flex items-center gap-1">
                                                <kbd class="font-mono px-1.5 py-0.5 rounded bg-white/10 border border-white/10 text-[10px] text-white/85">"\u{2190}"</kbd>
                                                <kbd class="font-mono px-1.5 py-0.5 rounded bg-white/10 border border-white/10 text-[10px] text-white/85">"\u{2192}"</kbd>
                                            </span>
                                        </div>
                                        <div class="flex items-center justify-between gap-2 whitespace-nowrap">
                                            <span>"Fit view"</span>
                                            <kbd class="font-mono px-1.5 py-0.5 rounded bg-white/10 border border-white/10 text-[10px] text-white/85">"F"</kbd>
                                        </div>
                                        <div class="flex items-center justify-between gap-2 whitespace-nowrap">
                                            <span>"Search"</span>
                                            <kbd class="font-mono px-1.5 py-0.5 rounded bg-white/10 border border-white/10 text-[10px] text-white/85">"/"</kbd>
                                        </div>
                                        <div class="flex items-center justify-between gap-2 whitespace-nowrap">
                                            <span>"Dismiss"</span>
                                            <kbd class="font-mono px-1.5 py-0.5 rounded bg-white/10 border border-white/10 text-[10px] text-white/85">"Esc"</kbd>
                                        </div>
                                    </div>
                                </div>
                                <p class="text-white/30 text-[10px] sm:text-xs pt-2 border-t border-white/10">"Tap anywhere to dismiss"</p>
                            </div>
                        </div>

                    // Bottom-anchored overlay stack (Pinned TX Drawer + Mobile Active Pill + Spotlight HUD)
                    // keeps the Pinned TX Drawer cleanly above the Spotlight/X-Ray tray at every width and sub-filter height.
                    <div class="absolute inset-0 z-20 flex flex-col justify-end pointer-events-none">
                    // Floating bottom-docked Pinned Transaction Detail Drawer (visible in fullscreen too).
                    // Anchored with dedicated bottom clearance (`bottom-10 sm:bottom-12`) so users can still
                    // grab and swipe/scroll along the bottom edge of the timeline canvas unobstructed.
                    <Show when=move || pinned_tx.get().is_some()>
                        {
                            move || {
                                let Some(tx) = pinned_tx.get() else {
                                    return view! { <div></div> }.into_any();
                                };
                                let txid_full = tx.txid.clone();
                                let txid_short = short_txid(&txid_full);
                                #[cfg_attr(not(feature = "hydrate"), allow(unused_variables))]
                                let txid_copy = txid_full.clone();
                                #[cfg_attr(not(feature = "hydrate"), allow(unused_variables))]
                                let txid_share = txid_full.clone();
                                let txid_locate = txid_full.clone();

                                let fee_rate = tx.fee_rate_sat_per_vb();
                                let (band_label, band_color) = fee_band_for_rate(fee_rate);
                                let next_block_fee = cached_live
                                    .get_untracked()
                                    .map(|l| l.next_block_fee)
                                    .unwrap_or(0.0);
                                let overpay_badge = if matches!(tx.status, PinnedTxStatus::Unconfirmed) {
                                    overpay_multiple(fee_rate, next_block_fee)
                                        .map(|m| (format_overpay_badge(m), format!("Overpaying {m:.1}\u{00d7} current next-block fee (~{})", format_fee_rate(Some(next_block_fee)))))
                                } else {
                                    None
                                };
                                let fee_rate_short = if fee_rate.is_some() {
                                    format_fee_rate(fee_rate)
                                } else {
                                    band_label.to_string()
                                };
                                let fee_rate_short_bar = fee_rate_short.clone();
                                let fee_rate_tip = if let Some((_, ref tip)) = overpay_badge {
                                    format!("Fee band: {band_label} \u{b7} {tip}")
                                } else {
                                    format!("Fee band: {band_label}")
                                };
                                let fee_paid_text = tx
                                    .fee
                                    .map(|f| format!("{} sats", super::helpers::format_number(f)))
                                    .unwrap_or_else(|| {
                                        if matches!(tx.status, PinnedTxStatus::Replaced { .. }) {
                                            "--".to_string()
                                        } else {
                                            "Pending...".to_string()
                                        }
                                    });
                                let size_text = tx
                                    .vsize
                                    .map(|v| format!("{} vB", super::helpers::format_number(u64::from(v))))
                                    .unwrap_or_else(|| {
                                        if matches!(tx.status, PinnedTxStatus::Replaced { .. }) {
                                            "--".to_string()
                                        } else {
                                            "Pending...".to_string()
                                        }
                                    });
                                let weight_text = tx
                                    .deep
                                    .as_ref()
                                    .and_then(|d| d.weight)
                                    .map(|w| format!("{} WU", super::helpers::format_number(w)))
                                    .unwrap_or_else(|| {
                                        tx.vsize
                                            .map(|v| format!("~{} WU", super::helpers::format_number(u64::from(v) * 4)))
                                            .unwrap_or_else(|| "--".to_string())
                                    });
                                let value_text = tx
                                    .value
                                    .map(|sats| format!("{:.8} BTC", sats as f64 / 1e8))
                                    .unwrap_or_else(|| {
                                        if matches!(tx.status, PinnedTxStatus::Replaced { .. }) {
                                            "--".to_string()
                                        } else {
                                            "Pending...".to_string()
                                        }
                                    });
                                let (time_label, time_value, time_title) =
                                    pinned_timestamp_display(
                                        &tx.status,
                                        tx.first_seen,
                                        tx.deep.as_ref().and_then(|d| d.block_time),
                                        tx.deep_loading,
                                    );
                                let current_txid_for_rbf = tx.txid.clone();
                                let notable = primary_notable_label(tx.flags);
                                let is_novel_script = TxFlags::contains(tx.flags, TxFlags::NOVEL_SCRIPT);
                                let script_tpl_badge = tx
                                    .deep
                                    .as_ref()
                                    .and_then(|d| d.script_template.clone());
                                let header_features: Vec<String> = tx
                                    .deep
                                    .as_ref()
                                    .map(|d| d.features.clone())
                                    .unwrap_or_default();
                                let op_return = tx
                                    .op_return_text
                                    .as_deref()
                                    .filter(|s| !s.is_empty())
                                    .map(str::to_string);
                                let status_for_badge = tx.status.clone();
                                let status_for_actions = tx.status.clone();
                                let status_for_col1 = tx.status.clone();
                                let is_unconfirmed = matches!(tx.status, PinnedTxStatus::Unconfirmed);
                                let deep = tx.deep.clone();
                                let deep_loading = tx.deep_loading;
                                let deep_error = tx.deep_error.clone();
                                let deep_error_for_io = deep_error.clone();
                                let deep_error_for_col3 = deep_error.clone();

                                let has_lineage = deep
                                    .as_ref()
                                    .and_then(|d| d.lineage.as_ref())
                                    .is_some();
                                let has_rbf = deep
                                    .as_ref()
                                    .and_then(|d| d.rbf.as_ref())
                                    .is_some_and(|r| r.timeline.len() > 1);
                                let has_op_return = op_return.is_some();
                                let has_context_section = has_lineage || has_rbf || has_op_return;

                                let io_counts = deep.as_ref().map(|d| {
                                    let tin = d.inputs.unwrap_or(d.input_items.len() as u64);
                                    let tout = d.outputs.unwrap_or(d.output_items.len() as u64);
                                    let has_items = !d.input_items.is_empty() || !d.output_items.is_empty();
                                    (tin, tout, has_items)
                                });
                                let deep_for_col3 = deep.clone();
                                let deep_for_io = deep.clone();

                                view! {
                                    <div
                                        id="heartbeat-pinned-tx-panel"
                                        class=move || {
                                            let height_cls = if tx_panel_collapsed.get() {
                                                "max-h-40"
                                            } else if io_expanded.get() {
                                                "max-h-[72%] sm:max-h-[66%] xl:max-h-[74%] 2xl:max-h-[78%]"
                                            } else {
                                                "max-h-[54%] sm:max-h-[50%] xl:max-h-[58%] 2xl:max-h-[62%]"
                                            };
                                            let clearance_cls = if spotlight_drawer_open.get() {
                                                "mb-2.5 sm:mb-3"
                                            } else if spotlight_band_mask.get() != 0
                                                || spotlight_xray.get() != 0
                                            {
                                                "mb-2 md:mb-12"
                                            } else {
                                                "mb-10 sm:mb-12"
                                            };
                                            format!(
                                                "pointer-events-auto relative mx-auto w-[calc(100%-1rem)] sm:w-[calc(100%-2rem)] lg:w-[calc(100%-3rem)] max-w-6xl min-h-0 bg-[#071320]/94 border border-white/15 rounded-xl shadow-[0_14px_40px_rgba(0,0,0,0.58)] backdrop-blur-md text-xs text-white/85 overflow-hidden flex flex-col transition-all duration-200 {clearance_cls} {height_cls}"
                                            )
                                        }
                                    >
                                        // Slim Top Bar: status + inline TXID + quiet flags + actions + collapse/close
                                        <div class=move || {
                                            let border_cls = if tx_panel_collapsed.get() {
                                                ""
                                            } else {
                                                " border-b border-white/[0.08]"
                                            };
                                            format!(
                                                "hb-pinned-header shrink-0 flex flex-wrap items-center justify-between gap-x-3 gap-y-1.5 px-3.5 sm:px-4 py-2.5 bg-white/[0.025]{border_cls}"
                                            )
                                        }>
                                            <div class="flex flex-wrap items-center gap-x-2 gap-y-1 min-w-0">
                                                {match status_for_badge {
                                                    PinnedTxStatus::Unconfirmed => view! {
                                                        <span class="inline-flex items-center gap-1.5 px-2 py-0.5 rounded-full text-[10px] font-bold tracking-wider bg-caution-tint/10 border border-caution-tint/25 text-caution-text shrink-0">
                                                            <span class="w-1.5 h-1.5 rounded-full bg-caution"></span>
                                                            "IN MEMPOOL"
                                                        </span>
                                                    }.into_any(),
                                                    PinnedTxStatus::Confirmed { block_height, .. } => {
                                                        let badge_text = if block_height > 0 {
                                                            format!(
                                                                "CONFIRMED #{}",
                                                                super::helpers::format_number(block_height)
                                                            )
                                                        } else {
                                                            "CONFIRMED".to_string()
                                                        };
                                                        view! {
                                                            <span class="inline-flex items-center gap-1.5 px-2 py-0.5 rounded-full text-[10px] font-bold tracking-wider bg-safe-tint/10 border border-safe-tint/25 text-safe-text shrink-0">
                                                                <span class="w-1.5 h-1.5 rounded-full bg-safe"></span>
                                                                {badge_text}
                                                            </span>
                                                        }.into_any()
                                                    }
                                                    PinnedTxStatus::Replaced { .. } => view! {
                                                        <span class="inline-flex items-center gap-1.5 px-2 py-0.5 rounded-full text-[10px] font-bold tracking-wider bg-[#f7931a]/12 border border-[#f7931a]/40 text-[#f7931a] shrink-0">
                                                            <span class="w-1.5 h-1.5 rounded-full bg-[#f7931a]"></span>
                                                            "RBF REPLACED"
                                                        </span>
                                                    }.into_any(),
                                                    PinnedTxStatus::Removed => view! {
                                                        <span class="inline-flex items-center gap-1.5 px-2 py-0.5 rounded-full text-[10px] font-bold tracking-wider bg-alert-tint/10 border border-alert-tint/25 text-alert-text shrink-0">
                                                            "REMOVED"
                                                        </span>
                                                    }.into_any(),
                                                }}

                                                // Click-to-copy TXID inline
                                                <button
                                                    type="button"
                                                    data-tip=format!("Click to copy TXID: {txid_full}")
                                                    class="group inline-flex items-center gap-1.5 text-white/95 hover:text-white cursor-pointer transition-colors min-w-0"
                                                    on:click=move |_| {
                                                        #[cfg(feature = "hydrate")]
                                                        {
                                                            if crate::routes::observatory::helpers::copy_to_clipboard(&txid_copy) {
                                                                set_copied_txid.set(true);
                                                                leptos::prelude::set_timeout(
                                                                    move || {
                                                                        let _ = set_copied_txid.try_set(false);
                                                                    },
                                                                    std::time::Duration::from_millis(1500),
                                                                );
                                                            }
                                                        }
                                                    }
                                                >
                                                    <span class="font-mono text-[11px] sm:text-xs xl:text-[13px] 2xl:text-sm font-semibold truncate">{txid_short}</span>
                                                    {move || if copied_txid.get() {
                                                        view! {
                                                            <span class="text-[10px] text-safe-text font-semibold shrink-0">"Copied"</span>
                                                        }.into_any()
                                                    } else {
                                                        view! {
                                                            <svg class="w-3.5 h-3.5 shrink-0 text-white/80 group-hover:text-white transition-colors" fill="none" stroke="currentColor" viewBox="0 0 24 24" stroke-width="2.25" stroke-linecap="round" stroke-linejoin="round">
                                                                <rect x="9" y="9" width="13" height="13" rx="2" ry="2"/>
                                                                <path d="M5 15H4a2 2 0 0 1-2-2V4a2 2 0 0 1 2-2h9a2 2 0 0 1 2 2v1"/>
                                                            </svg>
                                                        }.into_any()
                                                    }}
                                                </button>

                                                // Quiet inline script/protocol flags (no competing neon chips)
                                                {(!header_features.is_empty()).then(|| view! {
                                                    <span class="hidden sm:inline-flex items-center gap-1 text-[11px] text-white/90">
                                                        <span class="text-white/55">"\u{b7}"</span>
                                                        {header_features.into_iter().enumerate().map(|(i, feat)| {
                                                            let tip = match feat.as_str() {
                                                                "RBF" => "Replace-By-Fee (BIP-125): sender can bump the fee before confirmation",
                                                                "Taproot" => "Uses Taproot (SegWit v1 / P2TR) outputs",
                                                                "SegWit" => "Uses Segregated Witness (BIP-141) witness data",
                                                                "Coinbase" => "Block reward coinbase transaction",
                                                                _ => "Transaction script/protocol feature",
                                                            };
                                                            view! {
                                                                {(i > 0).then(|| view! { <span class="text-white/55">"\u{b7}"</span> })}
                                                                <span data-tip=tip class="text-white/90 hover:text-white transition-colors">{feat}</span>
                                                            }
                                                        }).collect_view()}
                                                    </span>
                                                })}

                                                // Notable category link (only when flagged)
                                                {notable.map(|(label, color)| {
                                                    let slug = match label {
                                                        "PQ Script" => "quantum_safe",
                                                        "BitVM / Tapscript" => "tapscript_vm",
                                                        "Dormant Coin" => "dormant_coin",
                                                        "Non-Standard" => "non_standard",
                                                        "Whale" => "whale",
                                                        "Large Inscription" => "large_inscription",
                                                        "Consolidation" => "consolidation",
                                                        "Fan-out" => "fan_out",
                                                        "Fee Outlier" => "fee_outlier",
                                                        "OP_RETURN Msg" => "op_return_msg",
                                                        _ => "all",
                                                    };
                                                    let href = format!("/observatory/lookout?type={slug}");
                                                    view! {
                                                        <a
                                                            href=href
                                                            title="Browse this category in The Lookout"
                                                            class="inline-flex items-center px-1.5 py-0.5 rounded-full text-[10px] font-semibold tracking-wide border hover:brightness-125 transition-all"
                                                            style=format!("color: {color}; border-color: {color}55; background-color: {color}16")
                                                        >
                                                            {label}
                                                        </a>
                                                    }
                                                })}

                                                // Structural script template badge + Lookout filter link
                                                {match script_tpl_badge {
                                                    Some(tpl) => {
                                                        let short = format!(
                                                            "#{}",
                                                            &tpl.template_hash[..8.min(tpl.template_hash.len())]
                                                        );
                                                        let href = format!(
                                                            "/observatory/lookout?template={}",
                                                            tpl.template_hash
                                                        );
                                                        let (badge_txt, badge_cls) = if tpl.seen_count <= 1 {
                                                            (
                                                                format!("{short} \u{00b7} 1\u{00d7} NEW"),
                                                                "inline-flex items-center px-1.5 py-0.5 rounded-full text-[10px] font-mono font-semibold bg-safe-tint/10 text-safe-text border border-safe-tint/25 hover:brightness-125 transition-all",
                                                            )
                                                        } else if tpl.seen_count <= 5 {
                                                            (
                                                                format!("{short} \u{00b7} {}\u{00d7} RARE", super::helpers::format_number(tpl.seen_count)),
                                                                "inline-flex items-center px-1.5 py-0.5 rounded-full text-[10px] font-mono font-semibold bg-caution-tint/10 text-caution-text border border-caution-tint/25 hover:brightness-125 transition-all",
                                                            )
                                                        } else {
                                                            (
                                                                format!("{short} \u{00b7} {}\u{00d7}", super::helpers::format_number(tpl.seen_count)),
                                                                "inline-flex items-center px-2 py-0.5 rounded-full text-[11px] font-mono bg-white/[0.08] text-white/90 border border-white/20 hover:border-info-tint/60 hover:text-white transition-all",
                                                            )
                                                        };
                                                        let tip = match tpl.first_seen_height {
                                                            Some(h) => format!(
                                                                "{} ({}) template, {} sighting{}, first seen in block #{}. Click to view all in The Lookout.",
                                                                tpl.family_label,
                                                                tpl.context_label,
                                                                super::helpers::format_number(tpl.seen_count),
                                                                if tpl.seen_count == 1 { "" } else { "s" },
                                                                super::helpers::format_number(h),
                                                            ),
                                                            None => format!(
                                                                "{} ({}) template, {} sighting{}. Click to view all in The Lookout.",
                                                                tpl.family_label,
                                                                tpl.context_label,
                                                                super::helpers::format_number(tpl.seen_count),
                                                                if tpl.seen_count == 1 { "" } else { "s" },
                                                            ),
                                                        };
                                                        Some(view! {
                                                            <a href=href data-tip=tip class=badge_cls>
                                                                {badge_txt}
                                                            </a>
                                                        }.into_any())
                                                    }
                                                    None if is_novel_script => Some(view! {
                                                        <span
                                                            data-tip="Rare or first-seen structural script template"
                                                            class="inline-flex items-center px-1.5 py-0.5 rounded-full text-[10px] font-bold tracking-wide bg-safe-tint/10 text-safe-text border border-safe-tint/25"
                                                        >
                                                            "NEW SCRIPT"
                                                        </span>
                                                    }.into_any()),
                                                    None => None,
                                                }}

                                                // Inline fee rate when collapsed to 1-line ticker
                                                {move || tx_panel_collapsed.get().then(|| view! {
                                                    <span class="hidden sm:inline-flex items-center gap-1.5 font-mono text-[11px] text-white/85 tabular-nums pl-1">
                                                        <span class="text-white/25">"\u{b7}"</span>
                                                        <span class="w-1.5 h-1.5 rounded-full shrink-0" style=format!("background-color: {band_color}")></span>
                                                        <span>{fee_rate_short_bar.clone()}</span>
                                                    </span>
                                                })}
                                            </div>

                                            // Right action cluster
                                            <div class="flex items-center gap-1.5 shrink-0">
                                                {match status_for_actions {
                                                    PinnedTxStatus::Unconfirmed => view! {
                                                        <button
                                                            type="button"
                                                            class="px-2 py-0.5 rounded-md bg-safe-tint/10 hover:bg-safe-tint/20 border border-safe-tint/30 text-[10px] sm:text-[11px] font-semibold text-safe-text cursor-pointer transition-colors"
                                                            on:click=move |_| {
                                                                let focused = hb_v2_focus_tx(&txid_locate);
                                                                if !focused {
                                                                    set_search_feedback.set(Some((
                                                                        false,
                                                                        "In node mempool (outside rendered window)".to_string(),
                                                                    )));
                                                                }
                                                            }
                                                        >
                                                            "Locate"
                                                        </button>
                                                    }.into_any(),
                                                    PinnedTxStatus::Confirmed { block_height, .. } if block_height > 0 => view! {
                                                        <button
                                                            type="button"
                                                            class="px-2 py-0.5 rounded-md bg-[#f7931a]/15 hover:bg-[#f7931a]/25 border border-[#f7931a]/40 text-[10px] sm:text-[11px] font-semibold text-[#f7931a] cursor-pointer transition-colors"
                                                            on:click=move |_| {
                                                                #[cfg(feature = "hydrate")]
                                                                {
                                                                    let client = hb_client.try_with_value(|c| c.clone()).flatten();
                                                                    if let Some(c) = client {
                                                                        c.view_block_height(block_height);
                                                                        return;
                                                                    }
                                                                }
                                                                let _ = hb_v2_focus_block_height(block_height);
                                                            }
                                                        >
                                                            "View block"
                                                        </button>
                                                        <button
                                                            type="button"
                                                            class="hidden sm:inline-flex px-2 py-0.5 rounded-md bg-white/[0.05] hover:bg-white/15 border border-white/12 text-[10px] sm:text-[11px] font-medium text-white/75 hover:text-white cursor-pointer transition-colors"
                                                            on:click=move |_| show_block_detail_js(block_height)
                                                        >
                                                            "Block details"
                                                        </button>
                                                    }.into_any(),
                                                    PinnedTxStatus::Replaced { final_txid, .. } if !final_txid.is_empty() => {
                                                        let jump_id = final_txid.clone();
                                                        view! {
                                                            <button
                                                                type="button"
                                                                class="inline-flex items-center gap-1 px-2 py-0.5 rounded-md bg-[#f7931a]/15 hover:bg-[#f7931a]/28 border border-[#f7931a]/45 text-[10px] sm:text-[11px] font-semibold text-[#f7931a] cursor-pointer transition-colors"
                                                                on:click=move |_| {
                                                                    #[cfg(feature = "hydrate")]
                                                                    {
                                                                        let client = hb_client.try_with_value(|c| c.clone()).flatten();
                                                                        if let Some(c) = client {
                                                                            c.search(&format!("tx:{jump_id}"));
                                                                        }
                                                                    }
                                                                    #[cfg(not(feature = "hydrate"))]
                                                                    let _ = &jump_id;
                                                                }
                                                            >
                                                                <span>"View replacement"</span>
                                                                <svg class="w-3 h-3 shrink-0" fill="none" stroke="currentColor" viewBox="0 0 24 24" stroke-width="2.5" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
                                                                    <path d="M5 12h14m-6-6 6 6-6 6"/>
                                                                </svg>
                                                            </button>
                                                        }.into_any()
                                                    }
                                                    _ => view! { <span></span> }.into_any(),
                                                }}
                                                {
                                                    let txid_inspect = txid_share.clone();
                                                    let txid_prefetch = txid_share.clone();
                                                    view! {
                                                        <button
                                                            type="button"
                                                            title="Open full Transaction Anatomy inspector (scripts, witness, Raw Hex, audit)"
                                                            class="inline-flex items-center gap-1 px-2 py-0.5 rounded-md bg-[#f7931a]/15 hover:bg-[#f7931a]/25 border border-[#f7931a]/45 text-[10px] sm:text-[11px] font-medium text-[#f7931a] hover:text-[#f4a949] cursor-pointer transition-colors"
                                                            on:mouseenter=move |_| {
                                                                super::components::schedule_tx_prefetch(&txid_prefetch);
                                                            }
                                                            on:mouseleave=move |_| {
                                                                super::components::cancel_tx_prefetch();
                                                            }
                                                            on:click=move |_| {
                                                                super::components::show_tx_detail(&txid_inspect);
                                                            }
                                                        >
                                                            <span>"Inspect"</span>
                                                        </button>
                                                    }
                                                }
                                                <button
                                                    type="button"
                                                    class="hidden sm:inline-flex px-2 py-0.5 rounded-md bg-white/[0.06] hover:bg-white/15 border border-white/15 text-[10px] sm:text-[11px] text-white/85 hover:text-white cursor-pointer transition-colors"
                                                    on:click=move |_| {
                                                        #[cfg(feature = "hydrate")]
                                                        {
                                                            if let Some(win) = leptos::web_sys::window() {
                                                                let origin = win
                                                                    .location()
                                                                    .origin()
                                                                    .unwrap_or_else(|_| "https://www.wehodlbtc.com".to_string());
                                                                let url = format!("{origin}/observatory/heartbeat?tx={txid_share}");
                                                                if crate::routes::observatory::helpers::copy_to_clipboard(&url) {
                                                                    set_copied_tx_link.set(true);
                                                                    leptos::prelude::set_timeout(
                                                                        move || {
                                                                            let _ = set_copied_tx_link.try_set(false);
                                                                        },
                                                                        std::time::Duration::from_millis(1500),
                                                                    );
                                                                }
                                                            }
                                                        }
                                                    }
                                                >
                                                    {move || if copied_tx_link.get() { "Copied" } else { "Link" }}
                                                </button>
                                                <button
                                                    type="button"
                                                    aria-label=move || if tx_panel_collapsed.get() { "Expand transaction drawer" } else { "Collapse transaction drawer" }
                                                    title=move || if tx_panel_collapsed.get() { "Expand drawer" } else { "Collapse to ticker" }
                                                    class="w-6 h-6 shrink-0 rounded-md bg-white/[0.06] hover:bg-white/15 border border-white/15 text-white/90 hover:text-white flex items-center justify-center cursor-pointer transition-colors"
                                                    on:click=move |_| set_tx_panel_collapsed.update(|v| *v = !*v)
                                                >
                                                    {move || if tx_panel_collapsed.get() {
                                                        view! {
                                                            <svg class="w-3.5 h-3.5" fill="none" stroke="currentColor" viewBox="0 0 24 24" stroke-width="2.5" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
                                                                <path d="m18 15-6-6-6 6"/>
                                                            </svg>
                                                        }.into_any()
                                                    } else {
                                                        view! {
                                                            <svg class="w-3.5 h-3.5" fill="none" stroke="currentColor" viewBox="0 0 24 24" stroke-width="2.5" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
                                                                <path d="m6 9 6 6 6-6"/>
                                                            </svg>
                                                        }.into_any()
                                                    }}
                                                </button>
                                                <button
                                                    type="button"
                                                    aria-label="Close transaction panel"
                                                    title="Close"
                                                    class="w-6 h-6 shrink-0 rounded-md bg-white/[0.06] hover:bg-white/15 border border-white/15 text-white/90 hover:text-white flex items-center justify-center cursor-pointer transition-colors"
                                                    on:click=move |_| {
                                                        set_copied_txid.set(false);
                                                        #[cfg(feature = "hydrate")]
                                                        {
                                                            let client = hb_client.try_with_value(|c| c.clone()).flatten();
                                                            if let Some(c) = client {
                                                                c.clear_pinned_tx();
                                                                return;
                                                            }
                                                        }
                                                        set_pinned_tx.set(None);
                                                        hb_v2_set_pinned_tx(None);
                                                    }
                                                >
                                                    <svg class="w-3.5 h-3.5" fill="none" stroke="currentColor" viewBox="0 0 24 24" stroke-width="2.5" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
                                                        <path d="M18 6 6 18M6 6l12 12"/>
                                                    </svg>
                                                </button>
                                            </div>
                                        </div>

                                        // Scrollable Drawer Body (hidden when collapsed to ticker)
                                        <div class=move || if tx_panel_collapsed.get() { "hidden" } else { "bd-modal-scroll flex-1 min-h-0 overflow-y-auto overscroll-contain" }>
                                            // Calm 3-column hairline grid (wider Col 3 for Package/RBF breathing room)
                                            <div class="hb-pinned-grid grid grid-cols-1 md:grid-cols-[minmax(0,1fr)_minmax(0,0.95fr)_minmax(0,1.25fr)] divide-y md:divide-y-0 md:divide-x divide-white/[0.08]">
                                                // Column 1: Queue Position / Status + Fee
                                                <div class="hb-pinned-col px-4 py-3.5 flex flex-col justify-between gap-3 min-w-0">
                                                    {if is_unconfirmed {
                                                        // Reads `pinned_queue` inside its own reactive scope so 2.5s
                                                        // refreshes update only these nodes without remounting the drawer.
                                                        let q_view = Signal::derive(move || {
                                                            match pinned_queue.get() {
                                                                Some(q) => format_queue_position(q),
                                                                None => (
                                                                    "Awaiting fee details".to_string(),
                                                                    String::new(),
                                                                    "#e2e8f0",
                                                                ),
                                                            }
                                                        });
                                                        view! {
                                                            <div
                                                                class="border-l-2 pl-2.5 py-0.5"
                                                                style=move || format!("border-left-color: {}", q_view.get().2)
                                                                data-tip="Estimated from solo fee rate (sat/vB) across observed mempool transactions.\nCPFP packages and miner policy can move a transaction ahead or behind."
                                                            >
                                                                <div class="flex items-baseline justify-between gap-2">
                                                                    <span class="text-[11px] text-white/90 font-semibold uppercase tracking-wider">"Queue (est.)"</span>
                                                                    <span
                                                                        class="font-mono text-xs sm:text-sm xl:text-base font-bold tabular-nums"
                                                                        style=move || format!("color: {}", q_view.get().2)
                                                                    >
                                                                        {move || q_view.get().0}
                                                                    </span>
                                                                </div>
                                                                <div
                                                                    class=move || if q_view.get().1.is_empty() {
                                                                        "hidden"
                                                                    } else {
                                                                        "text-xs text-white/90 tabular-nums mt-0.5 truncate"
                                                                    }
                                                                >
                                                                    {move || q_view.get().1}
                                                                </div>
                                                            </div>
                                                        }.into_any()
                                                    } else {
                                                        let status_note = match status_for_col1 {
                                                            PinnedTxStatus::Confirmed { block_height, .. } if block_height > 0 => format!(
                                                                "Confirmed in block #{}",
                                                                super::helpers::format_number(block_height)
                                                            ),
                                                            PinnedTxStatus::Confirmed { .. } => "Confirmed on chain".to_string(),
                                                            PinnedTxStatus::Replaced { final_status, final_block_height, .. } => {
                                                                if final_status == "confirmed" {
                                                                    match final_block_height {
                                                                        Some(h) if h > 0 => format!(
                                                                            "Replacement confirmed #{}",
                                                                            super::helpers::format_number(h)
                                                                        ),
                                                                        _ => "Replacement confirmed".to_string(),
                                                                    }
                                                                } else if final_status == "unconfirmed" {
                                                                    "Replacement active in mempool".to_string()
                                                                } else {
                                                                    "Superseded via Replace-By-Fee".to_string()
                                                                }
                                                            }
                                                            PinnedTxStatus::Removed => "Replaced or evicted from mempool".to_string(),
                                                            PinnedTxStatus::Unconfirmed => String::new(),
                                                        };
                                                        view! {
                                                            <div class="border-l-2 border-white/25 pl-2.5 py-0.5 text-xs text-white/90">
                                                                {status_note}
                                                            </div>
                                                        }.into_any()
                                                    }}

                                                    <div class="grid grid-cols-2 gap-3 pt-1">
                                                        <div data-tip=fee_rate_tip>
                                                            <div class="text-[11px] text-white/90 font-semibold uppercase tracking-wider">"Fee Rate"</div>
                                                            <div class="flex items-center gap-1.5 font-mono text-white font-semibold tabular-nums mt-0.5">
                                                                <span
                                                                    class="w-1.5 h-1.5 rounded-full shrink-0"
                                                                    style=format!("background-color: {band_color}")
                                                                ></span>
                                                                <span class="truncate">{fee_rate_short}</span>
                                                                {overpay_badge.map(|(badge, tip)| view! {
                                                                    <span
                                                                        data-tip=tip
                                                                        class="inline-flex items-center px-1.5 py-0.5 rounded text-[10px] font-bold bg-caution-tint/15 border border-caution-tint/40 text-caution-text shrink-0 leading-none"
                                                                    >
                                                                        {badge}
                                                                    </span>
                                                                })}
                                                            </div>
                                                        </div>
                                                        <div>
                                                            <div class="text-[11px] text-white/90 font-semibold uppercase tracking-wider">"Fee Paid"</div>
                                                            <div class="font-mono text-white font-semibold tabular-nums mt-0.5 truncate">{fee_paid_text}</div>
                                                        </div>
                                                    </div>
                                                </div>

                                                // Column 2: Vitals & Upward I/O Toggle
                                                <div class="hb-pinned-col px-4 py-3.5 flex flex-col justify-between gap-3 min-w-0">
                                                    <div class="hb-pinned-vitals-grid grid grid-cols-2 gap-x-4 gap-y-3">
                                                        <div>
                                                            <div class="text-[11px] text-white/90 font-semibold uppercase tracking-wider">"Output Value"</div>
                                                            <div class="font-mono text-white font-semibold tabular-nums mt-0.5 truncate">{value_text}</div>
                                                        </div>
                                                        <div>
                                                            <div class="text-[11px] text-white/90 font-semibold uppercase tracking-wider">"Size / Weight"</div>
                                                            <div class="font-mono text-white font-semibold tabular-nums mt-0.5 truncate">
                                                                <span>{size_text}</span>
                                                                <span class="text-[11px] text-white/85 font-normal ml-1.5">{weight_text}</span>
                                                            </div>
                                                        </div>
                                                        <div>
                                                            <div class="text-[11px] text-white/90 font-semibold uppercase tracking-wider">{time_label}</div>
                                                            <div
                                                                class="font-mono text-white tabular-nums mt-0.5 truncate"
                                                                title=time_title
                                                            >
                                                                {time_value}
                                                            </div>
                                                        </div>
                                                        <div>
                                                            <div class="inline-flex items-center gap-1 text-[11px] text-white/90 font-semibold uppercase tracking-wider">
                                                                <span>"Inputs"</span>
                                                                <svg class="w-3 h-3 text-white/85 shrink-0" fill="none" stroke="currentColor" viewBox="0 0 24 24" stroke-width="2.5" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
                                                                    <path d="M5 12h14m-6-6 6 6-6 6"/>
                                                                </svg>
                                                                <span>"Outputs"</span>
                                                            </div>
                                                            <div class="mt-0.5">
                                                                {match io_counts {
                                                                    Some((tin, tout, true)) => {
                                                                        let tin_txt = super::helpers::format_number(tin);
                                                                        let tout_txt = super::helpers::format_number(tout);
                                                                        view! {
                                                                            <button
                                                                                type="button"
                                                                                aria-expanded=move || if io_expanded.get() { "true" } else { "false" }
                                                                                class=move || if io_expanded.get() {
                                                                                    "inline-flex items-center gap-1.5 px-2 py-0.5 -ml-1 rounded bg-white/12 border border-white/25 font-mono text-white font-semibold tabular-nums cursor-pointer transition-colors"
                                                                                } else {
                                                                                    "inline-flex items-center gap-1.5 px-2 py-0.5 -ml-1 rounded bg-white/[0.05] hover:bg-white/12 border border-white/15 font-mono text-white/95 hover:text-white font-semibold tabular-nums cursor-pointer transition-colors"
                                                                                }
                                                                                on:click=move |_| set_io_expanded.update(|v| *v = !*v)
                                                                            >
                                                                                <span>{tin_txt}</span>
                                                                                <svg class="w-3 h-3 text-white/80 shrink-0" fill="none" stroke="currentColor" viewBox="0 0 24 24" stroke-width="2.5" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
                                                                                    <path d="M5 12h14m-6-6 6 6-6 6"/>
                                                                                </svg>
                                                                                <span>{tout_txt}</span>
                                                                                <svg
                                                                                    class=move || if io_expanded.get() {
                                                                                        "w-3.5 h-3.5 text-white/90 shrink-0 rotate-90 transition-transform"
                                                                                    } else {
                                                                                        "w-3.5 h-3.5 text-white/85 shrink-0 transition-transform"
                                                                                    }
                                                                                    fill="none"
                                                                                    stroke="currentColor"
                                                                                    viewBox="0 0 24 24"
                                                                                    stroke-width="2.5"
                                                                                    stroke-linecap="round"
                                                                                    stroke-linejoin="round"
                                                                                    aria-hidden="true"
                                                                                >
                                                                                    <path d="m9 6 6 6-6 6"/>
                                                                                </svg>
                                                                            </button>
                                                                        }.into_any()
                                                                    }
                                                                    Some((tin, tout, false)) => view! {
                                                                        <span class="inline-flex items-center gap-1.5 font-mono text-white/90 font-semibold tabular-nums">
                                                                            <span>{super::helpers::format_number(tin)}</span>
                                                                            <svg class="w-3 h-3 text-white/80 shrink-0" fill="none" stroke="currentColor" viewBox="0 0 24 24" stroke-width="2.5" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
                                                                                <path d="M5 12h14m-6-6 6 6-6 6"/>
                                                                            </svg>
                                                                            <span>{super::helpers::format_number(tout)}</span>
                                                                        </span>
                                                                    }.into_any(),
                                                                    None if matches!(deep_error_for_io, Some(DeepDetailError::Retrying)) => view! {
                                                                        <span class="text-[11px] text-caution-text animate-pulse">"Node busy..."</span>
                                                                    }.into_any(),
                                                                    None if deep_loading => view! {
                                                                        <span class="text-[11px] text-white/45 animate-pulse">"Loading..."</span>
                                                                    }.into_any(),
                                                                    None if matches!(deep_error_for_io, Some(DeepDetailError::NodeBusy)) => view! {
                                                                        <span class="text-[11px] text-caution-text">"Node busy"</span>
                                                                    }.into_any(),
                                                                    None => view! {
                                                                        <span class="text-white/50">"--"</span>
                                                                    }.into_any(),
                                                                }}
                                                            </div>
                                                        </div>
                                                    </div>
                                                </div>

                                                // Column 3: Contextual Details (Package / RBF / OP_RETURN / Quick Flow Preview)
                                                <div class="hb-pinned-col px-4 py-3.5 space-y-2.5 min-w-0">
                                                    // 3a. Mempool Package & Lineage
                                                    {deep_for_col3.as_ref().and_then(|d| d.lineage.clone()).map(|lin| {
                                                        let parents_list = lin.parents.clone();
                                                        let children_list = lin.children.clone();
                                                        let cpfp_boosted = lin.cpfp_boosted;
                                                        let paying_for_parent = lin.paying_for_parent;
                                                        let has_deep_tree = lin.ancestors.len() > parents_list.len()
                                                            || lin.descendants.len() > children_list.len();
                                                        let eff_rate_str = if lin.effective_fee_rate < 1.0 {
                                                            format!("{:.2} sat/vB", lin.effective_fee_rate)
                                                        } else {
                                                            format!("{:.1} sat/vB", lin.effective_fee_rate)
                                                        };
                                                        let shape_cls = super::package_inspector::shape_badge_classes(lin.shape);
                                                        let shape_text = if lin.shape_label.is_empty() {
                                                            lin.shape.badge_label().to_string()
                                                        } else {
                                                            lin.shape_label.clone()
                                                        };
                                                        let shape_tip = lin.shape_detail.clone();
                                                        let total_pkg_txs = lin.total_reported_txs();
                                                        let near_limit = lin.near_core_limit();
                                                        let peak_count = lin.ancestor_count.max(lin.descendant_count);
                                                        view! {
                                                            <div class="space-y-2.5 text-[11px] sm:text-xs">
                                                                <div class="flex flex-wrap items-center justify-between gap-1.5">
                                                                    <div class="inline-flex flex-wrap items-center gap-1.5 min-w-0">
                                                                        <span class="text-white/90 font-semibold uppercase tracking-wider text-[11px]">"Package"</span>
                                                                        <span
                                                                            data-tip=shape_tip
                                                                            tabindex="0"
                                                                            class=format!("px-1.5 py-0.5 rounded border text-[11px] font-medium {}", shape_cls)
                                                                        >
                                                                            {shape_text}
                                                                        </span>
                                                                        <span
                                                                            tabindex="0"
                                                                            role="img"
                                                                            aria-label="How mempool packages and lineage work"
                                                                            data-tip="Miners must confirm all unconfirmed parents before a child can confirm. A higher-fee child can lift a low-fee parent at their combined package rate (CPFP).\n\nClick any parent or child pill below to walk the chain.\n\nCyan arcs: parents (-1)\nEmerald arcs: children (+1)"
                                                                            class="inline-flex items-center justify-center w-[18px] h-[18px] rounded-full bg-white/[0.10] hover:bg-white/20 text-white/95 hover:text-white border-[1.5px] border-white/35 hover:border-white/55 transition-colors"
                                                                        >
                                                                            <svg class="w-3 h-3" fill="none" stroke="currentColor" viewBox="0 0 24 24" stroke-width="2.75" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
                                                                                <path d="M12 16v-5"/>
                                                                                <path d="M12 7.5h.01"/>
                                                                            </svg>
                                                                        </span>
                                                                    </div>
                                                                    <button
                                                                        type="button"
                                                                        class="inline-flex items-center gap-1.5 px-2.5 py-0.5 rounded bg-[#f7931a]/15 hover:bg-[#f7931a]/30 border border-[#f7931a]/50 text-xs font-semibold text-[#f4a949] hover:text-white cursor-pointer transition-colors shrink-0"
                                                                        title="Open topological package DAG, sortable hop table, and JSON/CSV/DOT/Mermaid export"
                                                                        on:click=move |_| {
                                                                            if let Some(p) = pinned_tx.get_untracked() {
                                                                                if let Some(lin) = p.deep.and_then(|d| d.lineage) {
                                                                                    pkg_modal.open_with(p.txid, lin);
                                                                                }
                                                                            }
                                                                        }
                                                                    >
                                                                        <span>{format!("Inspect Tree ({total_pkg_txs})")}</span>
                                                                        <svg class="w-3.5 h-3.5 shrink-0" fill="none" stroke="currentColor" viewBox="0 0 24 24" stroke-width="2.5" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
                                                                            <path d="M5 12h14m-6-6 6 6-6 6"/>
                                                                        </svg>
                                                                    </button>
                                                                </div>

                                                                <div class="flex flex-wrap items-center justify-between gap-1.5 text-xs text-white/90">
                                                                    <span class="inline-flex flex-wrap items-center gap-1.5">
                                                                        <span
                                                                            tabindex="0"
                                                                            data-tip="Fee rate miners see for this transaction after accounting for unconfirmed parents and any higher-fee child boosting it (CPFP)."
                                                                        >
                                                                            "Eff. "<strong class="font-mono text-white tabular-nums">{eff_rate_str}</strong>
                                                                        </span>
                                                                        {cpfp_boosted.then(|| view! {
                                                                            <span
                                                                                tabindex="0"
                                                                                data-tip="Child-Pays-For-Parent: a higher-fee descendant is lifting this transaction's effective fee rate."
                                                                                class="text-safe-text font-semibold"
                                                                            >
                                                                                "\u{b7} CPFP boost"
                                                                            </span>
                                                                        })}
                                                                        {(!cpfp_boosted && paying_for_parent).then(|| view! {
                                                                            <span
                                                                                tabindex="0"
                                                                                data-tip="This transaction spends a lower-fee unconfirmed parent, pulling its combined ancestor fee rate down."
                                                                                class="text-caution-text font-semibold"
                                                                            >
                                                                                "\u{b7} Paying for parent"
                                                                            </span>
                                                                        })}
                                                                        {near_limit.then(|| view! {
                                                                            <span
                                                                                tabindex="0"
                                                                                class="font-mono text-[11px] text-caution-text tabular-nums"
                                                                                data-tip="Bitcoin Core's default mempool relay limit is 25 transactions or 101 kvB per ancestor/descendant package."
                                                                            >
                                                                                {format!("\u{b7} {peak_count}/25 limit")}
                                                                            </span>
                                                                        })}
                                                                    </span>
                                                                    {has_deep_tree.then(|| view! {
                                                                        <button
                                                                            type="button"
                                                                            aria-pressed=move || if lineage_direct_only.get() { "true" } else { "false" }
                                                                            on:click=move |_| set_lineage_direct_only.update(|v| *v = !*v)
                                                                            class="px-2 py-0.5 rounded text-[11px] font-medium bg-white/[0.08] hover:bg-white/15 text-white/90 hover:text-white border border-white/20 cursor-pointer transition-colors"
                                                                            title="Toggle between direct parents/children only and full ancestor/descendant tree on canvas"
                                                                        >
                                                                            {move || if lineage_direct_only.get() { "Direct only" } else { "Full tree" }}
                                                                        </button>
                                                                    })}
                                                                </div>

                                                                {(!parents_list.is_empty() || !children_list.is_empty()).then(|| view! {
                                                                    <div class="flex flex-wrap gap-1.5 max-h-20 xl:max-h-32 2xl:max-h-40 overflow-y-auto pt-0.5">
                                                                        {parents_list.into_iter().map(|ptx| {
                                                                            let short = short_io_label(&ptx);
                                                                            let target = ptx.clone();
                                                                            view! {
                                                                                <button
                                                                                    type="button"
                                                                                    title=format!("Pin parent transaction {ptx}")
                                                                                    class="inline-flex items-center gap-1 px-2 py-0.5 rounded bg-info-tint/12 hover:bg-info-tint/24 border border-info-tint/35 font-mono text-[11px] text-info-text hover:text-white cursor-pointer transition-colors"
                                                                                    on:click=move |_| {
                                                                                        #[cfg(feature = "hydrate")]
                                                                                        {
                                                                                            set_expecting_lineage_txid.set(Some(target.clone()));
                                                                                            if let Some(c) = hb_client.try_with_value(|v| v.clone()).flatten() {
                                                                                                c.search(&target);
                                                                                            }
                                                                                        }
                                                                                        #[cfg(not(feature = "hydrate"))]
                                                                                        let _ = &target;
                                                                                    }
                                                                                >
                                                                                    <svg class="w-3 h-3 text-info-text shrink-0" fill="none" stroke="currentColor" viewBox="0 0 24 24" stroke-width="2.5" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
                                                                                        <path d="M12 19V5m-6 6 6-6 6 6"/>
                                                                                    </svg>
                                                                                    <span>{short}</span>
                                                                                </button>
                                                                            }
                                                                        }).collect_view()}
                                                                        {children_list.into_iter().map(|ctx| {
                                                                            let short = short_io_label(&ctx);
                                                                            let target = ctx.clone();
                                                                            view! {
                                                                                <button
                                                                                    type="button"
                                                                                    title=format!("Pin child transaction {ctx}")
                                                                                    class="inline-flex items-center gap-1 px-2 py-0.5 rounded bg-safe-tint/12 hover:bg-safe-tint/24 border border-safe-tint/35 font-mono text-[11px] text-safe-text hover:text-white cursor-pointer transition-colors"
                                                                                    on:click=move |_| {
                                                                                        #[cfg(feature = "hydrate")]
                                                                                        {
                                                                                            set_expecting_lineage_txid.set(Some(target.clone()));
                                                                                            if let Some(c) = hb_client.try_with_value(|v| v.clone()).flatten() {
                                                                                                c.search(&target);
                                                                                            }
                                                                                        }
                                                                                        #[cfg(not(feature = "hydrate"))]
                                                                                        let _ = &target;
                                                                                    }
                                                                                >
                                                                                    <svg class="w-3 h-3 text-safe-text shrink-0" fill="none" stroke="currentColor" viewBox="0 0 24 24" stroke-width="2.5" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
                                                                                        <path d="M12 5v14m-6-6 6 6 6-6"/>
                                                                                    </svg>
                                                                                    <span>{short}</span>
                                                                                </button>
                                                                            }
                                                                        }).collect_view()}
                                                                    </div>
                                                                })}
                                                            </div>
                                                        }
                                                    })}

                                                    // 3b. RBF Replacement Timeline
                                                    {deep_for_col3.as_ref().and_then(|d| d.rbf.clone()).filter(|r| r.timeline.len() > 1).map(|rbf| {
                                                        let total_hops = rbf.timeline.len();
                                                        let bump_badge = rbf
                                                            .timeline
                                                            .first()
                                                            .and_then(|h| h.fee_rate_sat_per_vb())
                                                            .zip(rbf.timeline.last().and_then(|h| h.fee_rate_sat_per_vb()))
                                                            .filter(|(first_r, _)| *first_r > 0.0)
                                                            .map(|(first_r, last_r)| {
                                                                let pct = ((last_r - first_r) / first_r * 100.0).round() as i64;
                                                                if pct >= 0 {
                                                                    format!("+{pct}% fee")
                                                                } else {
                                                                    format!("{pct}% fee")
                                                                }
                                                            });
                                                        let final_status_for_rows = rbf.final_status.clone();
                                                        let final_height_for_rows = rbf.final_block_height;
                                                        let viewing_id = current_txid_for_rbf.clone();
                                                        let hops = rbf.timeline.clone();
                                                        let top_div = if has_lineage { "pt-2 border-t border-white/[0.07] space-y-1.5" } else { "space-y-1.5" };
                                                        view! {
                                                            <div class=top_div>
                                                                <div class="flex items-center justify-between gap-2 text-[10px]">
                                                                    <span class="text-[#f7931a] uppercase tracking-wider font-semibold">
                                                                        {format!("RBF ({total_hops} versions)")}
                                                                    </span>
                                                                    {bump_badge.map(|b| view! {
                                                                        <span class="font-mono text-[#f4a949] font-semibold tabular-nums">{b}</span>
                                                                    })}
                                                                </div>
                                                                <div class="space-y-1 max-h-20 xl:max-h-36 2xl:max-h-44 overflow-y-auto">
                                                                    {hops.into_iter().enumerate().map(|(idx, hop)| {
                                                                        let is_viewing = hop.txid.eq_ignore_ascii_case(&viewing_id);
                                                                        let is_last = idx + 1 == total_hops;
                                                                        let short = format!(
                                                                            "{}\u{2026}{}",
                                                                            hop.txid.get(..6).unwrap_or(&hop.txid),
                                                                            hop.txid.get(hop.txid.len().saturating_sub(4)..).unwrap_or(""),
                                                                        );
                                                                        let rate_label = match hop.fee_rate_sat_per_vb() {
                                                                            Some(r) if r < 1.0 => format!("{r:.2} sat/vB"),
                                                                            Some(r) => format!("{r:.1} sat/vB"),
                                                                            None => "--".to_string(),
                                                                        };
                                                                        let status_chip = if !is_last {
                                                                            "Replaced".to_string()
                                                                        } else if final_status_for_rows == "confirmed" {
                                                                            match final_height_for_rows {
                                                                                Some(h) if h > 0 => format!("#{}", super::helpers::format_number(h)),
                                                                                _ => "Confirmed".to_string(),
                                                                            }
                                                                        } else if final_status_for_rows == "unconfirmed" {
                                                                            "Active".to_string()
                                                                        } else {
                                                                            "Latest".to_string()
                                                                        };
                                                                        let hop_txid = hop.txid.clone();
                                                                        let row_cls = if is_viewing {
                                                                            "w-full flex items-center justify-between gap-2 px-2 py-0.5 xl:py-1 rounded bg-[#f7931a]/15 border border-[#f7931a]/40 text-[10px] xl:text-[11px] text-white text-left"
                                                                        } else {
                                                                            "w-full flex items-center justify-between gap-2 px-2 py-0.5 xl:py-1 rounded bg-white/[0.03] hover:bg-white/[0.08] border border-white/[0.08] text-[10px] xl:text-[11px] text-white/80 hover:text-white cursor-pointer transition-colors text-left"
                                                                        };
                                                                        let chip_cls = if !is_last {
                                                                            "text-[9px] text-white/45"
                                                                        } else if final_status_for_rows == "confirmed" || final_status_for_rows == "unconfirmed" {
                                                                            "text-[9px] text-safe-text font-semibold"
                                                                        } else {
                                                                            "text-[9px] text-[#f7931a]"
                                                                        };
                                                                        view! {
                                                                            <button
                                                                                type="button"
                                                                                class=row_cls
                                                                                title=format!("Inspect v{} ({})", idx + 1, hop_txid)
                                                                                on:click=move |_| {
                                                                                    if is_viewing {
                                                                                        return;
                                                                                    }
                                                                                    #[cfg(feature = "hydrate")]
                                                                                    {
                                                                                        let client = hb_client.try_with_value(|c| c.clone()).flatten();
                                                                                        if let Some(c) = client {
                                                                                            c.search(&format!("tx:{hop_txid}"));
                                                                                        }
                                                                                    }
                                                                                    #[cfg(not(feature = "hydrate"))]
                                                                                    let _ = &hop_txid;
                                                                                }
                                                                            >
                                                                                <span class="inline-flex items-center gap-1.5 font-mono min-w-0">
                                                                                    <span class="text-[#f7931a] font-bold">{format!("v{}", idx + 1)}</span>
                                                                                    <span class="truncate">{short}</span>
                                                                                </span>
                                                                                <span class="inline-flex items-center gap-1.5 shrink-0">
                                                                                    <span class="font-mono text-white/90 font-semibold tabular-nums">{rate_label}</span>
                                                                                    <span class=chip_cls>{status_chip}</span>
                                                                                </span>
                                                                            </button>
                                                                        }
                                                                    }).collect_view()}
                                                                </div>
                                                            </div>
                                                        }
                                                    })}

                                                    // 3c. OP_RETURN message
                                                    {op_return.map(|msg| {
                                                        let top_div = if has_lineage || has_rbf { "pt-2 border-t border-white/[0.07] space-y-1" } else { "space-y-1" };
                                                        view! {
                                                            <div class=top_div>
                                                                <div class="text-[10px] text-caution-text uppercase tracking-wider font-semibold">"OP_RETURN"</div>
                                                                <p class="font-mono text-[11px] text-white/85 break-words line-clamp-3 xl:line-clamp-4 2xl:line-clamp-5 whitespace-pre-wrap">{msg}</p>
                                                            </div>
                                                        }
                                                    })}

                                                    // 3d. Transient node-stall / retry cue (shown whenever deep fetch stalled,
                                                    // even if OP_RETURN is already visible above)
                                                    {(deep_for_col3.is_none() && deep_error_for_col3.is_some()).then(|| {
                                                        let err_kind = deep_error_for_col3.clone().unwrap();
                                                        let (cue_text, btn_label, is_retrying) = match err_kind {
                                                            DeepDetailError::Retrying => (
                                                                "Node busy \u{b7} retrying automatically...",
                                                                "Retry now",
                                                                true,
                                                            ),
                                                            DeepDetailError::NodeBusy => (
                                                                "Node busy while syncing a block.",
                                                                "Retry",
                                                                false,
                                                            ),
                                                            DeepDetailError::Unavailable => (
                                                                "Details temporarily unavailable.",
                                                                "Retry",
                                                                false,
                                                            ),
                                                        };
                                                        let top_div = if has_op_return {
                                                            "pt-2 border-t border-white/[0.06] flex flex-wrap items-center justify-between gap-2"
                                                        } else {
                                                            "flex flex-wrap items-center justify-between gap-2"
                                                        };
                                                        let cue_cls = if is_retrying {
                                                            "text-[11px] text-caution-text animate-pulse"
                                                        } else {
                                                            "text-[11px] text-caution-text"
                                                        };
                                                        view! {
                                                            <div class=top_div>
                                                                <span class=cue_cls>{cue_text}</span>
                                                                <button
                                                                    type="button"
                                                                    class="inline-flex items-center gap-1 px-2 py-0.5 rounded bg-caution-tint/10 hover:bg-caution-tint/20 border border-caution-tint/25 text-[10px] font-semibold text-caution-text hover:text-white cursor-pointer transition-colors shrink-0"
                                                                    on:click=move |_| {
                                                                        #[cfg(feature = "hydrate")]
                                                                        {
                                                                            if let Some(c) = hb_client.try_with_value(|v| v.clone()).flatten() {
                                                                                c.retry_pinned_deep_details();
                                                                            }
                                                                        }
                                                                    }
                                                                >
                                                                    {btn_label}
                                                                </button>
                                                            </div>
                                                        }
                                                    })}

                                                    // 3e. Standalone transaction fallback: compact output preview or loading skeleton
                                                    {(!has_context_section && !(deep_for_col3.is_none() && deep_error_for_col3.is_some())).then(|| {
                                                        if let Some(d) = deep_for_col3.as_ref() {
                                                            let preview_outs: Vec<_> = d.output_items.iter().take(4).cloned().collect();
                                                            let total_out = d.outputs.unwrap_or(d.output_items.len() as u64);
                                                            let more_io = total_out > 2 || !d.input_items.is_empty();
                                                            if !preview_outs.is_empty() {
                                                                view! {
                                                                    <div class="space-y-1.5 xl:space-y-2">
                                                                        <div class="flex items-center justify-between gap-2 text-[11px]">
                                                                            <span class="text-white/90 font-semibold uppercase tracking-wider">"Top Outputs"</span>
                                                                            {more_io.then(|| view! {
                                                                                <button
                                                                                    type="button"
                                                                                    class="inline-flex items-center gap-1 text-white/90 hover:text-white font-medium cursor-pointer transition-colors"
                                                                                    on:click=move |_| set_io_expanded.update(|v| *v = !*v)
                                                                                >
                                                                                    <span>{move || if io_expanded.get() { "Hide I/O" } else { "All I/O" }}</span>
                                                                                    <svg
                                                                                        class=move || if io_expanded.get() {
                                                                                            "w-3 h-3 shrink-0 rotate-180 transition-transform"
                                                                                        } else {
                                                                                            "w-3 h-3 shrink-0 transition-transform"
                                                                                        }
                                                                                        fill="none"
                                                                                        stroke="currentColor"
                                                                                        viewBox="0 0 24 24"
                                                                                        stroke-width="2.5"
                                                                                        stroke-linecap="round"
                                                                                        stroke-linejoin="round"
                                                                                        aria-hidden="true"
                                                                                    >
                                                                                        <path d="m6 9 6 6 6-6"/>
                                                                                    </svg>
                                                                                </button>
                                                                            })}
                                                                        </div>
                                                                        <div class="space-y-1 xl:space-y-1.5 font-mono text-[11px] xl:text-xs">
                                                                            {preview_outs.into_iter().enumerate().map(|(idx, entry)| {
                                                                                let st_badge = entry.script_type.clone();
                                                                                let short_lbl = short_io_label(&entry.label);
                                                                                let amt = entry
                                                                                    .value
                                                                                    .map(|s| format!("{:.8} BTC", s as f64 / 1e8))
                                                                                    .unwrap_or_else(|| "--".to_string());
                                                                                let row_cls = if idx >= 2 {
                                                                                    "hb-pinned-extra-out hidden items-center justify-between gap-2"
                                                                                } else {
                                                                                    "flex items-center justify-between gap-2"
                                                                                };
                                                                                view! {
                                                                                    <div class=row_cls>
                                                                                        <span class="inline-flex items-center gap-1.5 min-w-0">
                                                                                            {st_badge.map(|st| view! {
                                                                                                <span class="px-1.5 py-[1px] rounded bg-white/[0.10] border border-white/20 text-[10px] text-white/95 shrink-0">{st}</span>
                                                                                            })}
                                                                                            <span class="text-white/90 truncate">{short_lbl}</span>
                                                                                        </span>
                                                                                        <span class="text-white font-medium tabular-nums shrink-0">{amt}</span>
                                                                                    </div>
                                                                                }
                                                                            }).collect_view()}
                                                                        </div>
                                                                    </div>
                                                                }.into_any()
                                                            } else {
                                                                view! {
                                                                    <div class="text-xs text-white/85 leading-relaxed">
                                                                        "Standalone transaction \u{b7} no unconfirmed package or RBF history."
                                                                    </div>
                                                                }.into_any()
                                                            }
                                                        } else if deep_loading {
                                                            let show_lineage_skeleton = is_unconfirmed
                                                                && expecting_lineage_txid
                                                                    .get_untracked()
                                                                    .as_deref()
                                                                    == Some(tx.txid.as_str());
                                                            view! {
                                                                <div class="space-y-1.5 animate-pulse">
                                                                    {show_lineage_skeleton.then(|| view! {
                                                                        <div class="space-y-1.5">
                                                                            <div class="h-3 w-32 rounded bg-white/10"></div>
                                                                            <div class="h-4 w-48 rounded bg-white/[0.06]"></div>
                                                                        </div>
                                                                    })}
                                                                    <div class="text-[11px] text-white/85">
                                                                        "Loading package, scripts & I/O..."
                                                                    </div>
                                                                </div>
                                                            }.into_any()
                                                        } else {
                                                            view! {
                                                                <div class="text-xs text-white/85 leading-relaxed">
                                                                    "No longer in my mempool."
                                                                </div>
                                                            }.into_any()
                                                        }
                                                    })}
                                                </div>
                                            </div>

                                            // Upward-expanding side-by-side Inputs & Outputs Drawer
                                            {deep_for_io.and_then(|d| {
                                                let total_in = d.inputs.unwrap_or(d.input_items.len() as u64);
                                                let total_out = d.outputs.unwrap_or(d.output_items.len() as u64);
                                                let has_io_items = !d.input_items.is_empty() || !d.output_items.is_empty();
                                                if !has_io_items {
                                                    return None;
                                                }
                                                let in_items = d.input_items.clone();
                                                let out_items = d.output_items.clone();
                                                let extra_in = total_in.saturating_sub(in_items.len() as u64);
                                                let extra_out = total_out.saturating_sub(out_items.len() as u64);
                                                Some(view! {
                                                    <div
                                                        class=move || if io_expanded.get() {
                                                            "bd-modal-scroll border-t border-white/[0.08] bg-[#040c16]/85 px-3.5 py-2.5 max-h-48 xl:max-h-60 2xl:max-h-72 overflow-y-auto overscroll-contain"
                                                        } else {
                                                            "hidden"
                                                        }
                                                    >
                                                        <div class="grid grid-cols-1 sm:grid-cols-2 gap-4 text-[11px] sm:text-xs">
                                                            // Inputs column
                                                            <div class="space-y-1 min-w-0">
                                                                <div class="text-[11px] text-white/90 font-semibold uppercase tracking-wider pb-0.5">
                                                                    {format!("Inputs ({})", super::helpers::format_number(total_in))}
                                                                </div>
                                                                {in_items.iter().enumerate().map(|(idx, entry)| {
                                                                    let st_badge = entry.script_type.clone();
                                                                    let show_label = st_badge.as_deref() != Some(entry.label.as_str());
                                                                    let short_lbl = short_io_label(&entry.label);
                                                                    let amt = entry
                                                                        .value
                                                                        .map(|s| format!("{:.8} BTC", s as f64 / 1e8))
                                                                        .unwrap_or_else(|| "--".to_string());
                                                                    let row_key = format!("in:{idx}");
                                                                    let copy_val = entry.copy.clone();
                                                                    let full_lbl = copy_val.clone().unwrap_or_else(|| entry.label.clone());
                                                                    view! {
                                                                        <div class="flex items-center justify-between gap-2 py-0.5 border-b border-white/[0.05] last:border-b-0 font-mono">
                                                                            <div class="flex items-center gap-1.5 min-w-0">
                                                                                {st_badge.map(|st| view! {
                                                                                    <span class="px-1.5 py-[1px] rounded bg-white/[0.08] border border-white/20 text-[10px] font-medium text-white/90 tracking-tight shrink-0">{st}</span>
                                                                                })}
                                                                                {if let Some(copy_str) = copy_val {
                                                                                    let row_key_click = row_key.clone();
                                                                                    let row_key_view = row_key.clone();
                                                                                    let tip = format!("Click to copy: {full_lbl}");
                                                                                    view! {
                                                                                        <button
                                                                                            type="button"
                                                                                            data-tip=tip
                                                                                            class="group inline-flex items-center gap-1.5 text-left text-white/80 hover:text-white truncate min-w-0 cursor-pointer transition-colors"
                                                                                            on:click=move |_| {
                                                                                                #[cfg(feature = "hydrate")]
                                                                                                {
                                                                                                    if crate::routes::observatory::helpers::copy_to_clipboard(&copy_str) {
                                                                                                        let k = row_key_click.clone();
                                                                                                        set_copied_io.set(Some(k.clone()));
                                                                                                        set_timeout(
                                                                                                            move || {
                                                                                                                let _ = set_copied_io.try_update(|cur| {
                                                                                                                    if cur.as_deref() == Some(k.as_str()) {
                                                                                                                        *cur = None;
                                                                                                                    }
                                                                                                                });
                                                                                                            },
                                                                                                            std::time::Duration::from_millis(1500),
                                                                                                        );
                                                                                                    }
                                                                                                }
                                                                                                #[cfg(not(feature = "hydrate"))]
                                                                                                {
                                                                                                    let _ = (&copy_str, &row_key_click);
                                                                                                }
                                                                                            }
                                                                                        >
                                                                                            <span class="truncate">{short_lbl}</span>
                                                                                            {move || {
                                                                                                if copied_io.get().as_deref() == Some(row_key_view.as_str()) {
                                                                                                    view! {
                                                                                                        <span class="font-sans text-[9px] font-semibold text-safe-text shrink-0">"Copied"</span>
                                                                                                    }.into_any()
                                                                                                } else {
                                                                                                    view! {
                                                                                                        <svg class="w-3.5 h-3.5 shrink-0 text-white/80 group-hover:text-white transition-colors" fill="none" stroke="currentColor" viewBox="0 0 24 24" stroke-width="2.25" stroke-linecap="round" stroke-linejoin="round">
                                                                                                            <rect x="9" y="9" width="13" height="13" rx="2" ry="2"/>
                                                                                                            <path d="M5 15H4a2 2 0 0 1-2-2V4a2 2 0 0 1 2-2h9a2 2 0 0 1 2 2v1"/>
                                                                                                        </svg>
                                                                                                    }.into_any()
                                                                                                }
                                                                                            }}
                                                                                        </button>
                                                                                    }.into_any()
                                                                                } else if show_label {
                                                                                    view! {
                                                                                        <span class="text-white/90 truncate min-w-0" title=full_lbl>{short_lbl}</span>
                                                                                    }.into_any()
                                                                                } else {
                                                                                    view! { <span></span> }.into_any()
                                                                                }}
                                                                            </div>
                                                                            <span class="text-white/90 font-medium tabular-nums shrink-0">{amt}</span>
                                                                        </div>
                                                                    }
                                                                }).collect_view()}
                                                                {(extra_in > 0).then(|| {
                                                                    let tid = txid_full.clone();
                                                                    view! {
                                                                        <button
                                                                            type="button"
                                                                            class="text-[10px] text-[#f7931a] hover:text-[#f4a949] pt-0.5 cursor-pointer text-left transition-colors"
                                                                            on:click=move |_| super::components::show_tx_detail(&tid)
                                                                        >
                                                                            {format!("+ {} more inputs (Inspect \u{2192})", super::helpers::format_number(extra_in))}
                                                                        </button>
                                                                    }
                                                                })}
                                                            </div>

                                                            // Outputs column
                                                            <div class="space-y-1 min-w-0">
                                                                <div class="text-[11px] text-white/90 font-semibold uppercase tracking-wider pb-0.5">
                                                                    {format!("Outputs ({})", super::helpers::format_number(total_out))}
                                                                </div>
                                                                {out_items.iter().enumerate().map(|(idx, entry)| {
                                                                    let st_badge = entry.script_type.clone();
                                                                    let show_label = st_badge.as_deref() != Some(entry.label.as_str());
                                                                    let short_lbl = short_io_label(&entry.label);
                                                                    let amt = entry
                                                                        .value
                                                                        .map(|s| format!("{:.8} BTC", s as f64 / 1e8))
                                                                        .unwrap_or_else(|| "--".to_string());
                                                                    let row_key = format!("out:{idx}");
                                                                    let copy_val = entry.copy.clone();
                                                                    let full_lbl = copy_val.clone().unwrap_or_else(|| entry.label.clone());
                                                                    view! {
                                                                        <div class="flex items-center justify-between gap-2 py-0.5 border-b border-white/[0.05] last:border-b-0 font-mono">
                                                                            <div class="flex items-center gap-1.5 min-w-0">
                                                                                {st_badge.map(|st| view! {
                                                                                    <span class="px-1.5 py-[1px] rounded bg-white/[0.08] border border-white/20 text-[10px] font-medium text-white/90 tracking-tight shrink-0">{st}</span>
                                                                                })}
                                                                                {if let Some(copy_str) = copy_val {
                                                                                    let row_key_click = row_key.clone();
                                                                                    let row_key_view = row_key.clone();
                                                                                    let tip = format!("Click to copy: {full_lbl}");
                                                                                    view! {
                                                                                        <button
                                                                                            type="button"
                                                                                            data-tip=tip
                                                                                            class="group inline-flex items-center gap-1.5 text-left text-white/80 hover:text-white truncate min-w-0 cursor-pointer transition-colors"
                                                                                            on:click=move |_| {
                                                                                                #[cfg(feature = "hydrate")]
                                                                                                {
                                                                                                    if crate::routes::observatory::helpers::copy_to_clipboard(&copy_str) {
                                                                                                        let k = row_key_click.clone();
                                                                                                        set_copied_io.set(Some(k.clone()));
                                                                                                        set_timeout(
                                                                                                            move || {
                                                                                                                let _ = set_copied_io.try_update(|cur| {
                                                                                                                    if cur.as_deref() == Some(k.as_str()) {
                                                                                                                        *cur = None;
                                                                                                                    }
                                                                                                                });
                                                                                                            },
                                                                                                            std::time::Duration::from_millis(1500),
                                                                                                        );
                                                                                                    }
                                                                                                }
                                                                                                #[cfg(not(feature = "hydrate"))]
                                                                                                {
                                                                                                    let _ = (&copy_str, &row_key_click);
                                                                                                }
                                                                                            }
                                                                                        >
                                                                                            <span class="truncate">{short_lbl}</span>
                                                                                            {move || {
                                                                                                if copied_io.get().as_deref() == Some(row_key_view.as_str()) {
                                                                                                    view! {
                                                                                                        <span class="font-sans text-[9px] font-semibold text-safe-text shrink-0">"Copied"</span>
                                                                                                    }.into_any()
                                                                                                } else {
                                                                                                    view! {
                                                                                                        <svg class="w-3.5 h-3.5 shrink-0 text-white/80 group-hover:text-white transition-colors" fill="none" stroke="currentColor" viewBox="0 0 24 24" stroke-width="2.25" stroke-linecap="round" stroke-linejoin="round">
                                                                                                            <rect x="9" y="9" width="13" height="13" rx="2" ry="2"/>
                                                                                                            <path d="M5 15H4a2 2 0 0 1-2-2V4a2 2 0 0 1 2-2h9a2 2 0 0 1 2 2v1"/>
                                                                                                        </svg>
                                                                                                    }.into_any()
                                                                                                }
                                                                                            }}
                                                                                        </button>
                                                                                    }.into_any()
                                                                                } else if show_label {
                                                                                    view! {
                                                                                        <span class="text-white/90 truncate min-w-0" title=full_lbl>{short_lbl}</span>
                                                                                    }.into_any()
                                                                                } else {
                                                                                    view! { <span></span> }.into_any()
                                                                                }}
                                                                            </div>
                                                                            <span class="text-white/90 font-medium tabular-nums shrink-0">{amt}</span>
                                                                        </div>
                                                                    }
                                                                }).collect_view()}
                                                                {(extra_out > 0).then(|| {
                                                                    let tid = txid_full.clone();
                                                                    view! {
                                                                        <button
                                                                            type="button"
                                                                            class="text-[10px] text-[#f7931a] hover:text-[#f4a949] pt-0.5 cursor-pointer text-left transition-colors"
                                                                            on:click=move |_| super::components::show_tx_detail(&tid)
                                                                        >
                                                                            {format!("+ {} more outputs (Inspect \u{2192})", super::helpers::format_number(extra_out))}
                                                                        </button>
                                                                    }
                                                                })}
                                                            </div>
                                                        </div>
                                                    </div>
                                                })
                                            })}
                                        </div>
                                    </div>
                                }.into_any()
                            }
                        }
                    </Show>

                    // ── Mobile Floating Active Spotlight Pill (<md when HUD is collapsed) ──
                    <Show when=move || {
                        !spotlight_drawer_open.get()
                            && (spotlight_band_mask.get() != 0 || spotlight_xray.get() != 0)
                    }>
                        <div class="md:hidden shrink-0 mx-2 mb-2 flex items-center gap-1.5 pointer-events-none">
                            <div class="pointer-events-auto min-w-0 max-w-[calc(100%-3.75rem)]">
                                {render_stepper_pill}
                            </div>
                            <button
                                type="button"
                                aria-label="Edit spotlight filters"
                                class="pointer-events-auto inline-flex items-center h-7 px-2.5 rounded-full bg-[#071320]/95 border border-info-tint/60 text-xs font-semibold text-white hover:border-info-tint cursor-pointer shrink-0 shadow-md backdrop-blur-md transition-colors"
                                on:click=move |_| set_spotlight_drawer_open.set(true)
                            >
                                "Edit"
                            </button>
                        </div>
                    </Show>

                    // ── Unified Upward Frosted Spotlight HUD (Option 2 floating card on <md, Option 1 dock-attached tray on md+) ──
                    <div
                        id="heartbeat-spotlight-hud"
                        role="region"
                        aria-label="Mempool Spotlight and X-Ray filters"
                        class=move || {
                            if spotlight_drawer_open.get() {
                                "pointer-events-auto shrink-0 mx-2 mb-2 rounded-xl border border-info-tint/45 bg-[#071320]/95 backdrop-blur-md shadow-[0_14px_36px_rgba(0,0,0,0.68)] px-3 py-2.5 space-y-2 md:mx-0 md:mb-0 md:rounded-none md:rounded-t-xl md:border-x-0 md:border-b-0 md:px-3.5 md:py-2.5"
                            } else {
                                "hidden"
                            }
                        }
                    >
                        // HUD Header: mobile Fee Bands/X-Ray tabs; desktop X-Ray heading + coverage note; right stepper + close
                        <div class="flex flex-wrap items-center justify-between gap-2">
                            <div class="flex flex-wrap items-center gap-2 min-w-0">
                                // Mobile-only tab switch (desktop always shows Fee Bands in the slim strip below)
                                <div class="inline-flex md:hidden items-center rounded-lg bg-white/[0.06] border border-white/20 p-0.5 text-xs">
                                    <button
                                        type="button"
                                        class=move || {
                                            if spotlight_tab.get() == 0 {
                                                "inline-flex items-center gap-1.5 px-2.5 py-0.5 rounded-md bg-white/16 text-white font-semibold cursor-pointer transition-colors"
                                            } else {
                                                "inline-flex items-center gap-1.5 px-2.5 py-0.5 rounded-md text-white/85 hover:text-white cursor-pointer transition-colors"
                                            }
                                        }
                                        on:click=move |_| set_spotlight_tab.set(0)
                                    >
                                        <span>"Fee Bands"</span>
                                        {move || {
                                            let bm = spotlight_band_mask.get();
                                            (bm != 0).then(|| {
                                                let dot_color = spotlight_band_dot_color(bm);
                                                view! {
                                                    <span
                                                        class="w-1.5 h-1.5 rounded-full shrink-0"
                                                        style=format!("background-color:{dot_color}")
                                                    ></span>
                                                }
                                            })
                                        }}
                                    </button>
                                    <button
                                        type="button"
                                        class=move || {
                                            if spotlight_tab.get() == 1 {
                                                "inline-flex items-center gap-1.5 px-2.5 py-0.5 rounded-md bg-info-tint/30 text-white font-semibold cursor-pointer transition-colors"
                                            } else {
                                                "inline-flex items-center gap-1.5 px-2.5 py-0.5 rounded-md text-white/85 hover:text-white cursor-pointer transition-colors"
                                            }
                                        }
                                        on:click=move |_| set_spotlight_tab.set(1)
                                    >
                                        <span>"X-Ray"</span>
                                        {move || (spotlight_xray.get() != 0).then(|| view! {
                                            <span class="w-1.5 h-1.5 rounded-full bg-info shrink-0"></span>
                                        })}
                                    </button>
                                </div>

                                // Desktop-only tray title
                                <div class="hidden md:flex items-center gap-2">
                                    <span class="text-xs uppercase tracking-wider font-semibold text-info-text">
                                        "Mempool X-Ray"
                                    </span>
                                    <span class="text-xs text-white/85">
                                        "Tap 1+ features (AND) \u{00b7} combines with Fee Bands below"
                                    </span>
                                </div>

                                // Honest script-inspection coverage note when < 99% of mempool is script-parsed
                                {move || {
                                    let xr = xray_summary.get();
                                    format_xray_coverage_note(xr).map(|(badge, tip)| {
                                        let show_cls = if spotlight_tab.get() == 1 {
                                            "text-xs text-white/90 font-medium tabular-nums px-2 py-0.5 rounded-md bg-white/[0.08] border border-white/15"
                                        } else {
                                            "hidden md:inline text-xs text-white/90 font-medium tabular-nums px-2 py-0.5 rounded-md bg-white/[0.08] border border-white/15"
                                        };
                                        view! {
                                            <span class=show_cls data-tip=tip>
                                                {badge}
                                            </span>
                                        }
                                    })
                                }}
                            </div>

                            <div class="flex items-center gap-1.5 ml-auto max-w-full min-w-0">
                                {render_stepper_pill}
                                <button
                                    type="button"
                                    aria-label="Collapse spotlight drawer"
                                    data-tip="Collapse X-Ray drawer"
                                    class="w-7 h-7 inline-flex items-center justify-center rounded-md text-white/85 hover:text-white hover:bg-white/12 cursor-pointer transition-colors shrink-0"
                                    on:click=move |_| set_spotlight_drawer_open.set(false)
                                >
                                    <svg class="w-4 h-4" fill="none" stroke="currentColor" viewBox="0 0 24 24" stroke-width="2.4" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
                                        <path d="m6 9 6 6 6-6"/>
                                    </svg>
                                </button>
                            </div>
                        </div>

                        // Mobile-only multi-select Fee Bands horizontal carousel (tab 0 on <md)
                        <div
                            class=move || {
                                if spotlight_tab.get() == 0 {
                                    "flex md:hidden flex-nowrap items-center gap-1.5 overflow-x-auto [scrollbar-width:none] pb-0.5 pr-3 text-xs text-white"
                                } else {
                                    "hidden"
                                }
                            }
                        >
                            {render_fee_band_chips()}
                        </div>

                        // Mempool X-Ray 13-pill row: horizontal carousel on <lg (never wraps on smaller screens), tidy wrap on lg+
                        <div
                            class=move || {
                                if spotlight_tab.get() == 1 {
                                    "flex flex-nowrap lg:flex-wrap items-center gap-1.5 overflow-x-auto lg:overflow-visible [scrollbar-width:none] pb-0.5 lg:pb-0 pr-3 lg:pr-0 text-xs text-white"
                                } else {
                                    "hidden md:flex flex-nowrap lg:flex-wrap items-center gap-1.5 overflow-x-auto lg:overflow-visible [scrollbar-width:none] pb-0.5 lg:pb-0 pr-3 lg:pr-0 text-xs text-white"
                                }
                            }
                        >
                            {XRAY_PILL_META.iter().enumerate().map(|(idx, meta)| {
                                let bit = 1u32 << idx;
                                let pill_color = meta.color;
                                view! {
                                    <button
                                        type="button"
                                        aria-pressed=move || if (spotlight_xray.get() & bit) != 0 { "true" } else { "false" }
                                        data-tip=move || {
                                            let xr = xray_summary.get();
                                            let is_on = (spotlight_xray.get() & bit) != 0;
                                            format_xray_chip_tooltip(idx, xr, is_on)
                                        }
                                        class=move || {
                                            let cur = spotlight_xray.get();
                                            if (cur & bit) != 0 {
                                                "inline-flex items-center gap-1.5 px-2.5 py-1 rounded-md bg-white/[0.15] border border-white/60 text-white whitespace-nowrap shrink-0 cursor-pointer transition-all shadow-[0_0_0_1px_rgba(255,255,255,0.12)]"
                                            } else if cur != 0 {
                                                "inline-flex items-center gap-1.5 px-2.5 py-1 rounded-md bg-white/[0.03] border border-white/10 whitespace-nowrap shrink-0 cursor-pointer transition-all opacity-55 hover:opacity-90"
                                            } else {
                                                "inline-flex items-center gap-1.5 px-2.5 py-1 rounded-md bg-white/[0.05] hover:bg-white/[0.11] border border-white/15 hover:border-white/30 whitespace-nowrap shrink-0 cursor-pointer transition-all"
                                            }
                                        }
                                        on:click=move |_| {
                                            let cur = spotlight_xray.get_untracked();
                                            let next_mask = if bit == XRAY_PKG_BIT_ALL
                                                && (cur & XRAY_PKG_BIT_ALL) != 0
                                            {
                                                cur & !(XRAY_PKG_BIT_ALL | XRAY_PKG_SUB_BITS)
                                            } else if bit == XRAY_NOTABLE_BIT_ALL
                                                && (cur & XRAY_NOTABLE_BIT_ALL) != 0
                                            {
                                                cur & !(XRAY_NOTABLE_BIT_ALL | XRAY_NOTABLE_SUB_BITS)
                                            } else {
                                                cur ^ bit
                                            };
                                            let band_mask = spotlight_band_mask.get_untracked();
                                            apply_spotlight(band_mask, next_mask);
                                        }
                                    >
                                        <span
                                            class="w-2 h-2 rounded-full shrink-0"
                                            style=format!("background-color:{pill_color}")
                                        ></span>
                                        <span class="font-semibold text-white">{meta.label}</span>
                                        {move || {
                                            let xr = xray_summary.get();
                                            let txt = format_xray_chip_metrics(idx, xr);
                                            (!txt.is_empty()).then(|| view! {
                                                <span class="font-mono text-xs text-white/90 tabular-nums">{txt}</span>
                                            })
                                        }}
                                    </button>
                                }
                            }).collect_view()}
                        </div>

                        // Contextual Packages sub-filter row (horizontal carousel on <lg)
                        <div
                            class=move || {
                                let pkg_on = (spotlight_xray.get() & XRAY_PKG_BIT_ALL) != 0;
                                if !pkg_on {
                                    "hidden"
                                } else if spotlight_tab.get() == 1 {
                                    "flex flex-nowrap lg:flex-wrap items-center gap-1.5 overflow-x-auto lg:overflow-visible [scrollbar-width:none] pt-1.5 pr-3 lg:pr-0 border-t border-white/12 text-xs"
                                } else {
                                    "hidden md:flex flex-nowrap lg:flex-wrap items-center gap-1.5 overflow-x-auto lg:overflow-visible [scrollbar-width:none] pt-1.5 pr-3 lg:pr-0 border-t border-white/12 text-xs"
                                }
                            }
                        >
                            <span class="text-xs uppercase tracking-wider text-white/85 font-semibold mr-1 whitespace-nowrap shrink-0">
                                "Package type"
                            </span>
                            {[
                                (
                                    0u32,
                                    "All",
                                    "#7aa8c8",
                                    "All unconfirmed parent/child packages (ancestorcount > 1 or descendantcount > 1).",
                                ),
                                (
                                    XRAY_PKG_BIT_1P1C,
                                    "1P1C (0-fee)",
                                    "#6897b8",
                                    "BIP-331 0-fee 1-parent-1-child rescues: a 0-sat parent sponsored by a paying child (both v3/TRUC and v2).",
                                ),
                                (
                                    XRAY_PKG_BIT_CPFP,
                                    "CPFP Boost",
                                    "#6eaa8b",
                                    "Non-zero-fee CPFP fee-bump rescues where a child lifts the effective package fee rate by at least 1.5x and +1 sat/vB.",
                                ),
                                (
                                    XRAY_PKG_BIT_CHAIN,
                                    "Chains (3+)",
                                    "#94a3b8",
                                    "Multi-hop unconfirmed chains or clusters of 3+ transactions (such as Runes minting or batched payout chains).",
                                ),
                            ].into_iter().map(|(sub_bit, lbl, accent, tip)| {
                                view! {
                                    <button
                                        type="button"
                                        aria-pressed=move || {
                                            if (spotlight_xray.get() & XRAY_PKG_SUB_BITS) == sub_bit {
                                                "true"
                                            } else {
                                                "false"
                                            }
                                        }
                                        data-tip=tip
                                        class=move || {
                                            if (spotlight_xray.get() & XRAY_PKG_SUB_BITS) == sub_bit {
                                                "inline-flex items-center gap-1.5 px-2.5 py-1 rounded-md bg-white/[0.15] border border-white/60 whitespace-nowrap shrink-0 cursor-pointer transition-all shadow-[0_0_0_1px_rgba(255,255,255,0.12)] font-semibold text-white"
                                            } else {
                                                "inline-flex items-center gap-1.5 px-2.5 py-1 rounded-md bg-white/[0.05] hover:bg-white/[0.11] border border-white/15 hover:border-white/30 whitespace-nowrap shrink-0 cursor-pointer transition-all font-medium text-white/90 hover:text-white"
                                            }
                                        }
                                        on:click=move |_| {
                                            let base = spotlight_xray.get_untracked()
                                                & !XRAY_PKG_SUB_BITS;
                                            let next_mask = base | XRAY_PKG_BIT_ALL | sub_bit;
                                            let band_mask = spotlight_band_mask.get_untracked();
                                            apply_spotlight(band_mask, next_mask);
                                        }
                                    >
                                        <span
                                            class="w-2 h-2 rounded-full shrink-0"
                                            style=format!("background-color:{accent}")
                                        ></span>
                                        <span>{lbl}</span>
                                        <span class="font-mono text-xs text-white/90 tabular-nums">
                                            {move || {
                                                let xr = xray_summary.get();
                                                let count = match sub_bit {
                                                    XRAY_PKG_BIT_1P1C => xr.pkg_1p1c_count,
                                                    XRAY_PKG_BIT_CPFP => xr.pkg_cpfp_count,
                                                    XRAY_PKG_BIT_CHAIN => xr.pkg_chain_count,
                                                    _ => xr.counts[11],
                                                };
                                                format_compact_count(count)
                                            }}
                                        </span>
                                    </button>
                                }
                            }).collect_view()}
                        </div>

                        // Contextual Notables sub-filter row (horizontal carousel on <lg)
                        <div
                            class=move || {
                                let notable_on = (spotlight_xray.get() & XRAY_NOTABLE_BIT_ALL) != 0;
                                if !notable_on {
                                    "hidden"
                                } else if spotlight_tab.get() == 1 {
                                    "flex flex-nowrap lg:flex-wrap items-center gap-1.5 overflow-x-auto lg:overflow-visible [scrollbar-width:none] pt-1.5 pr-3 lg:pr-0 border-t border-white/12 text-xs"
                                } else {
                                    "hidden md:flex flex-nowrap lg:flex-wrap items-center gap-1.5 overflow-x-auto lg:overflow-visible [scrollbar-width:none] pt-1.5 pr-3 lg:pr-0 border-t border-white/12 text-xs"
                                }
                            }
                        >
                            <span class="text-xs uppercase tracking-wider text-white/85 font-semibold mr-1 whitespace-nowrap shrink-0">
                                "Notable type"
                            </span>
                            <button
                                type="button"
                                aria-pressed=move || {
                                    if (spotlight_xray.get() & XRAY_NOTABLE_SUB_BITS) == 0 {
                                        "true"
                                    } else {
                                        "false"
                                    }
                                }
                                data-tip="Show all live notable transactions across every category."
                                class=move || {
                                    if (spotlight_xray.get() & XRAY_NOTABLE_SUB_BITS) == 0 {
                                        "inline-flex items-center gap-1.5 px-2.5 py-1 rounded-md bg-white/[0.15] border border-white/60 whitespace-nowrap shrink-0 cursor-pointer transition-all shadow-[0_0_0_1px_rgba(255,255,255,0.12)] font-semibold text-white"
                                    } else {
                                        "inline-flex items-center gap-1.5 px-2.5 py-1 rounded-md bg-white/[0.05] hover:bg-white/[0.11] border border-white/15 hover:border-white/30 whitespace-nowrap shrink-0 cursor-pointer transition-all font-medium text-white/90 hover:text-white"
                                    }
                                }
                                on:click=move |_| {
                                    let next_mask = (spotlight_xray.get_untracked()
                                        & !XRAY_NOTABLE_SUB_BITS)
                                        | XRAY_NOTABLE_BIT_ALL;
                                    let band_mask = spotlight_band_mask.get_untracked();
                                    apply_spotlight(band_mask, next_mask);
                                }
                            >
                                <span
                                    class="w-2 h-2 rounded-full shrink-0"
                                    style="background-color:#e8be7d"
                                ></span>
                                <span>"All"</span>
                                <span class="font-mono text-xs text-white/90 tabular-nums">
                                    {move || format_compact_count(xray_summary.get().counts[10])}
                                </span>
                            </button>
                            {XRAY_NOTABLE_SUB_META.iter().enumerate().map(|(sub_idx, meta)| {
                                let sub_bit = meta.bit;
                                let accent = meta.color;
                                view! {
                                    <button
                                        type="button"
                                        aria-pressed=move || {
                                            if (spotlight_xray.get() & sub_bit) != 0 {
                                                "true"
                                            } else {
                                                "false"
                                            }
                                        }
                                        data-tip=meta.description
                                        class=move || {
                                            let is_on = (spotlight_xray.get() & sub_bit) != 0;
                                            let count = xray_summary.get().notable_counts[sub_idx];
                                            if is_on {
                                                "inline-flex items-center gap-1.5 px-2.5 py-1 rounded-md bg-white/[0.15] border border-white/60 whitespace-nowrap shrink-0 cursor-pointer transition-all shadow-[0_0_0_1px_rgba(255,255,255,0.12)] font-semibold text-white"
                                            } else if count == 0 {
                                                "inline-flex items-center gap-1.5 px-2.5 py-1 rounded-md bg-white/[0.03] hover:bg-white/[0.09] border border-white/12 hover:border-white/25 whitespace-nowrap shrink-0 cursor-pointer transition-all font-medium text-white/65 hover:text-white"
                                            } else {
                                                "inline-flex items-center gap-1.5 px-2.5 py-1 rounded-md bg-white/[0.05] hover:bg-white/[0.11] border border-white/15 hover:border-white/30 whitespace-nowrap shrink-0 cursor-pointer transition-all font-medium text-white/90 hover:text-white"
                                            }
                                        }
                                        on:click=move |_| {
                                            let cur = spotlight_xray.get_untracked();
                                            let next_mask = (cur ^ sub_bit) | XRAY_NOTABLE_BIT_ALL;
                                            let band_mask = spotlight_band_mask.get_untracked();
                                            apply_spotlight(band_mask, next_mask);
                                        }
                                    >
                                        <span
                                            class="w-2 h-2 rounded-full shrink-0"
                                            style=format!("background-color:{accent}")
                                        ></span>
                                        <span>{meta.label}</span>
                                        <span class="font-mono text-xs text-white/90 tabular-nums">
                                            {move || format_compact_count(xray_summary.get().notable_counts[sub_idx])}
                                        </span>
                                    </button>
                                }
                            }).collect_view()}
                        </div>
                    </div>
                    </div>

                </div>

                // ── Desktop Integrated Slim Spotlight Strip (Option 1: md+, always above the fold & fullscreen-ready) ──
                <div class="hidden md:flex items-center gap-2 px-3 py-1.5 border-t border-white/10 bg-[#081726]/95">
                    <div class="inline-flex items-center rounded-lg bg-[#071320]/95 border border-white/20 p-0.5 text-xs shrink-0">
                        <button
                            type="button"
                            class=move || {
                                if !spotlight_drawer_open.get() {
                                    "inline-flex items-center gap-1.5 px-2.5 py-1 rounded-md bg-white/16 text-white font-semibold cursor-pointer transition-colors"
                                } else {
                                    "inline-flex items-center gap-1.5 px-2.5 py-1 rounded-md text-white/85 hover:text-white cursor-pointer transition-colors"
                                }
                            }
                            on:click=move |_| {
                                set_spotlight_tab.set(0);
                                set_spotlight_drawer_open.set(false);
                            }
                        >
                            <span>"Fees"</span>
                            {move || {
                                let bm = spotlight_band_mask.get();
                                (bm != 0).then(|| {
                                    let dot_color = spotlight_band_dot_color(bm);
                                    view! {
                                        <span
                                            class="w-1.5 h-1.5 rounded-full shrink-0"
                                            style=format!("background-color:{dot_color}")
                                        ></span>
                                    }
                                })
                            }}
                        </button>
                        <button
                            type="button"
                            aria-expanded=move || if spotlight_drawer_open.get() { "true" } else { "false" }
                            aria-controls="heartbeat-spotlight-hud"
                            class=move || {
                                if spotlight_drawer_open.get() {
                                    "inline-flex items-center gap-1.5 px-2.5 py-1 rounded-md bg-info-tint/30 text-white font-semibold cursor-pointer transition-colors"
                                } else {
                                    "inline-flex items-center gap-1.5 px-2.5 py-1 rounded-md text-white/85 hover:text-white cursor-pointer transition-colors"
                                }
                            }
                            on:click=move |_| {
                                let next = !spotlight_drawer_open.get_untracked();
                                if next {
                                    set_spotlight_tab.set(1);
                                }
                                set_spotlight_drawer_open.set(next);
                            }
                        >
                            <svg class="w-3.5 h-3.5 shrink-0" fill="none" stroke="currentColor" viewBox="0 0 24 24" stroke-width="2.2">
                                <circle cx="12" cy="12" r="8"/>
                                <circle cx="12" cy="12" r="3"/>
                            </svg>
                            <span>"X-Ray"</span>
                            {move || (spotlight_xray.get() != 0).then(|| view! {
                                <span class="w-1.5 h-1.5 rounded-full bg-info shrink-0"></span>
                            })}
                        </button>
                    </div>

                    // Single-line horizontal carousel of multi-select Fee Band chips (never wraps onto 2 rows)
                    <div class="flex flex-nowrap items-center gap-1.5 overflow-x-auto [scrollbar-width:none] flex-1 min-w-0 pr-2 text-xs text-white">
                        {render_fee_band_chips()}
                    </div>

                    // Right status: stepper pill when X-Ray drawer is closed & filter active, else crisp sat/vB cue on xl+
                    <div class="shrink-0">
                        {move || {
                            if spotlight_drawer_open.get() {
                                return None;
                            }
                            if let Some(pill) = render_stepper_pill() {
                                Some(pill.into_any())
                            } else {
                                Some(view! {
                                    <span class="hidden xl:inline text-xs text-white/85 whitespace-nowrap">
                                        "Multi-select (sat/vB)"
                                    </span>
                                }.into_any())
                            }
                        }}
                    </div>
                </div>

                // Unified bottom bar:
                // - lg+: 1 sleek row (mempool + tx/s | compact control dock | Next block fee)
                // - <lg: 1 clean single-row control strip + slim mempool/fee strip below
                <div class="relative z-30 flex flex-col lg:flex-row lg:items-center lg:justify-between gap-1.5 lg:gap-3 px-2.5 sm:px-3.5 py-1.5 border-t border-white/10 bg-[#0a1929]/65">
                    // Mempool total + prominent live 60s tx/s badge (left on lg+, wraps cleanly on narrow phones)
                    <div class="order-2 lg:order-1 flex flex-wrap items-center justify-between lg:justify-start gap-x-2 gap-y-1 text-[11px] sm:text-xs lg:text-sm text-safe-text min-w-0">
                        <span class="whitespace-nowrap inline-flex items-center gap-1.5 sm:gap-2">
                            <span class="font-mono tabular-nums">{mempool_display}</span>
                            {move || format_arrival_rate(arrival_rate.get()).map(|rate_str| view! {
                                <span
                                    class="inline-flex items-center gap-1 sm:gap-1.5 px-1.5 sm:px-2 py-0.5 rounded-md bg-info-tint/10 border border-info-tint/30 text-[11px] sm:text-xs lg:text-sm font-mono font-bold tabular-nums text-info-text shadow-sm"
                                    data-tip="Rolling 60-second live mempool admission rate observed by my node."
                                >
                                    <span class="w-1.5 h-1.5 rounded-full bg-info animate-pulse shrink-0"></span>
                                    <span>{rate_str}</span>
                                </span>
                            })}
                        </span>
                        <span class="lg:hidden whitespace-nowrap">
                            <span class="text-white/75">"Next: "</span>
                            <span class="font-mono tabular-nums">{fee_display}</span>
                        </span>
                    </div>

                    // Single-row compact control dock (fits cleanly on 360px+ phones with zero orphan wrap)
                    <div class="order-1 lg:order-2 flex items-center justify-center">
                        <div class="flex items-center justify-center gap-1.5 sm:gap-2 max-w-full overflow-x-auto [scrollbar-width:none] sm:overflow-visible rounded-xl bg-[#0f263e] border border-white/25 px-2 sm:px-2.5 py-1 shadow-[0_4px_16px_rgba(0,0,0,0.45),inset_0_1px_0_rgba(255,255,255,0.10)]">
                            // Zoom cluster (click for 1.5x step, press-and-hold for smooth continuous zoom,
                            // click readout for logarithmic slider + presets popover)
                            <div id="heartbeat-zoom-cluster" class="relative flex items-center gap-0.5 rounded-lg bg-[#081726]/80 border border-white/12 p-0.5">
                                <button id="heartbeat-btn-zoom-out" type="button" aria-label="Zoom out (hold to glide)"
                                    class="group relative w-6 h-6 sm:w-7 sm:h-7 shrink-0 rounded text-white/90 hover:bg-white/12 hover:text-white active:bg-white/20 transition-all cursor-pointer flex items-center justify-center select-none touch-none">
                                    <svg class="w-3.5 h-3.5" fill="none" stroke="currentColor" viewBox="0 0 24 24" stroke-width="2.3">
                                        <path stroke-linecap="round" stroke-linejoin="round" d="M5 12h14"/>
                                    </svg>
                                    <span class="hidden sm:block pointer-events-none absolute bottom-full left-1/2 -translate-x-1/2 mb-2 px-2 py-1 rounded-md bg-[#071320] border border-white/15 text-[10px] text-white/90 whitespace-nowrap shadow-lg opacity-0 group-hover:opacity-100 transition-opacity duration-75 z-20">"Zoom out (- \u{b7} hold)"</span>
                                </button>
                                <button
                                    id="heartbeat-zoom-label"
                                    type="button"
                                    aria-haspopup="true"
                                    aria-expanded="false"
                                    aria-controls="heartbeat-zoom-popover"
                                    title="Click for zoom slider and presets"
                                    class="hidden sm:inline-flex items-center justify-center h-6 sm:h-7 px-1.5 min-w-[2.75rem] rounded text-xs font-semibold text-white/95 hover:text-white hover:bg-white/12 font-mono tabular-nums text-center select-none cursor-pointer transition-colors"
                                >
                                    "1.6x"
                                </button>
                                <button id="heartbeat-btn-zoom-in" type="button" aria-label="Zoom in (hold to glide)"
                                    class="group relative w-6 h-6 sm:w-7 sm:h-7 shrink-0 rounded text-white/90 hover:bg-white/12 hover:text-white active:bg-white/20 transition-all cursor-pointer flex items-center justify-center select-none touch-none">
                                    <svg class="w-3.5 h-3.5" fill="none" stroke="currentColor" viewBox="0 0 24 24" stroke-width="2.3">
                                        <path stroke-linecap="round" stroke-linejoin="round" d="M12 5v14M5 12h14"/>
                                    </svg>
                                    <span class="hidden sm:block pointer-events-none absolute bottom-full left-1/2 -translate-x-1/2 mb-2 px-2 py-1 rounded-md bg-[#071320] border border-white/15 text-[10px] text-white/90 whitespace-nowrap shadow-lg opacity-0 group-hover:opacity-100 transition-opacity duration-75 z-20">"Zoom in (+ \u{b7} hold)"</span>
                                </button>

                                // Compact floating zoom popover (logarithmic slider + 4 one-click presets)
                                <div
                                    id="heartbeat-zoom-popover"
                                    role="region"
                                    aria-label="Zoom controls"
                                    class="hidden absolute bottom-full left-1/2 -translate-x-1/2 mb-2.5 z-40 w-56 rounded-xl bg-[#071320]/96 border border-white/15 shadow-[0_14px_36px_rgba(0,0,0,0.68)] backdrop-blur-md p-3 space-y-2.5 text-left"
                                >
                                    <div class="flex items-center justify-between gap-2 text-[10px]">
                                        <span class="uppercase tracking-wider font-semibold text-white/75">"Zoom"</span>
                                        <span id="heartbeat-zoom-popover-val" class="font-mono font-semibold text-white tabular-nums">"1.6x"</span>
                                    </div>
                                    <input
                                        id="heartbeat-zoom-slider"
                                        type="range"
                                        min="0"
                                        max="1000"
                                        step="1"
                                        value="587"
                                        aria-label="Zoom level"
                                        class="hb-zoom-slider w-full cursor-pointer"
                                    />
                                    <div class="grid grid-cols-4 gap-1">
                                        <button type="button" data-hb-zoom-preset="fit"
                                            class="px-1.5 py-1 rounded text-[10px] font-medium bg-white/[0.05] hover:bg-white/15 text-white/80 hover:text-white border border-white/10 cursor-pointer transition-colors">
                                            "Fit"
                                        </button>
                                        <button type="button" data-hb-zoom-preset="1.6"
                                            class="px-1.5 py-1 rounded text-[10px] font-mono font-medium bg-white/[0.05] hover:bg-white/15 text-white/80 hover:text-white border border-white/10 cursor-pointer transition-colors">
                                            "1.6x"
                                        </button>
                                        <button type="button" data-hb-zoom-preset="6"
                                            class="px-1.5 py-1 rounded text-[10px] font-mono font-medium bg-white/[0.05] hover:bg-white/15 text-white/80 hover:text-white border border-white/10 cursor-pointer transition-colors">
                                            "6x"
                                        </button>
                                        <button type="button" data-hb-zoom-preset="20"
                                            class="px-1.5 py-1 rounded text-[10px] font-mono font-medium bg-white/[0.05] hover:bg-white/15 text-white/80 hover:text-white border border-white/10 cursor-pointer transition-colors">
                                            "20x"
                                        </button>
                                    </div>
                                </div>
                            </div>

                            // Playback & block step cluster
                            <div class="flex items-center gap-0.5 rounded-lg bg-[#081726]/80 border border-white/12 p-0.5">
                                <button aria-label="Previous block" onclick="handleControlClick('prev')"
                                    class="group relative w-6 h-6 sm:w-7 sm:h-7 shrink-0 rounded text-white/90 hover:bg-white/12 hover:text-white transition-all cursor-pointer flex items-center justify-center">
                                    <svg class="w-3.5 h-3.5" fill="currentColor" viewBox="0 0 24 24">
                                        <path d="M6 6h2v12H6V6zm3.5 6l8.5 6V6l-8.5 6z"/>
                                    </svg>
                                    <span class="hidden sm:block pointer-events-none absolute bottom-full left-1/2 -translate-x-1/2 mb-2 px-2 py-1 rounded-md bg-[#071320] border border-white/15 text-[10px] text-white/90 whitespace-nowrap shadow-lg opacity-0 group-hover:opacity-100 transition-opacity duration-75 z-20">"Previous block (\u{2190})"</span>
                                </button>
                                <button id="heartbeat-btn-pause" aria-label="Pause or play" aria-pressed="false" onclick="handleControlClick('pause')"
                                    class="group relative w-6 h-6 sm:w-7 sm:h-7 shrink-0 rounded bg-[#f7931a]/20 border border-[#f7931a]/50 text-[#f7931a] hover:bg-[#f7931a]/30 transition-all cursor-pointer flex items-center justify-center">
                                    <svg id="heartbeat-pause-svg" class="w-3.5 h-3.5" fill="currentColor" viewBox="0 0 24 24">
                                        <path d="M7 5h3.5v14H7V5zm6.5 0H17v14h-3.5V5z"/>
                                    </svg>
                                    <svg id="heartbeat-play-svg" class="w-3.5 h-3.5 hidden" fill="currentColor" viewBox="0 0 24 24">
                                        <path d="M8 5.14v13.72L19 12 8 5.14z"/>
                                    </svg>
                                    <span class="hidden sm:block pointer-events-none absolute bottom-full left-1/2 -translate-x-1/2 mb-2 px-2 py-1 rounded-md bg-[#071320] border border-white/15 text-[10px] text-white/90 whitespace-nowrap shadow-lg opacity-0 group-hover:opacity-100 transition-opacity duration-75 z-20">"Pause / play (Space)"</span>
                                </button>
                                <button aria-label="Next block" onclick="handleControlClick('next')"
                                    class="group relative w-6 h-6 sm:w-7 sm:h-7 shrink-0 rounded text-white/90 hover:bg-white/12 hover:text-white transition-all cursor-pointer flex items-center justify-center">
                                    <svg class="w-3.5 h-3.5" fill="currentColor" viewBox="0 0 24 24">
                                        <path d="M16 6h2v12h-2V6zM6 18l8.5-6L6 6v12z"/>
                                    </svg>
                                    <span class="hidden sm:block pointer-events-none absolute bottom-full left-1/2 -translate-x-1/2 mb-2 px-2 py-1 rounded-md bg-[#071320] border border-white/15 text-[10px] text-white/90 whitespace-nowrap shadow-lg opacity-0 group-hover:opacity-100 transition-opacity duration-75 z-20">"Next block (\u{2192})"</span>
                                </button>
                            </div>

                            // Primary LIVE pill + Fit
                            <div class="flex items-center gap-1">
                                <button id="heartbeat-btn-live" aria-label="Follow the live head" onclick="handleControlClick('live')"
                                    class="group relative flex items-center gap-1 h-7 px-2.5 shrink-0 rounded-lg border text-[11px] font-bold tracking-wider cursor-pointer transition-all"
                                    style="color:#9fd0b6;background:rgba(140,196,166,0.16);border-color:rgba(140,196,166,0.45)">
                                    <span id="heartbeat-live-dot" class="w-1.5 h-1.5 rounded-full" style="background:#6eaa8b"></span>
                                    "LIVE"
                                    <span class="hidden sm:block pointer-events-none absolute bottom-full left-1/2 -translate-x-1/2 mb-2 px-2 py-1 rounded-md bg-[#071320] border border-white/15 text-[10px] font-normal tracking-normal text-white/90 whitespace-nowrap shadow-lg opacity-0 group-hover:opacity-100 transition-opacity duration-75 z-20">"Follow live head (L)"</span>
                                </button>
                                <button aria-label="Fit whole mempool" onclick="handleControlClick('fit')"
                                    class="group relative w-7 h-7 shrink-0 rounded-lg bg-[#081726]/80 border border-white/15 text-white/90 hover:bg-white/12 hover:text-white transition-all cursor-pointer flex items-center justify-center">
                                    <svg class="w-3.5 h-3.5" fill="none" stroke="currentColor" viewBox="0 0 24 24" stroke-width="2.1">
                                        <path stroke-linecap="round" stroke-linejoin="round" d="M4 8V5a1 1 0 0 1 1-1h3m8 0h3a1 1 0 0 1 1 1v3m0 8v3a1 1 0 0 1-1 1h-3M8 20H5a1 1 0 0 1-1-1v-3"/>
                                    </svg>
                                    <span class="hidden sm:block pointer-events-none absolute bottom-full left-1/2 -translate-x-1/2 mb-2 px-2 py-1 rounded-md bg-[#071320] border border-white/15 text-[10px] text-white/90 whitespace-nowrap shadow-lg opacity-0 group-hover:opacity-100 transition-opacity duration-75 z-20">"Fit view (F)"</span>
                                </button>
                                <button
                                    type="button"
                                    aria-label="Toggle X-Ray and Fee Band spotlight"
                                    aria-expanded=move || if spotlight_drawer_open.get() { "true" } else { "false" }
                                    aria-controls="heartbeat-spotlight-hud"
                                    class=move || {
                                        let open = spotlight_drawer_open.get();
                                        let active = spotlight_band_mask.get() != 0 || spotlight_xray.get() != 0;
                                        if open || active {
                                            "md:hidden relative w-7 h-7 shrink-0 rounded-md bg-info-tint/25 border border-info-tint/75 text-white transition-all cursor-pointer flex items-center justify-center"
                                        } else {
                                            "md:hidden relative w-7 h-7 shrink-0 rounded-md bg-info-tint/12 border border-info-tint/40 text-info-text hover:bg-info-tint/22 transition-all cursor-pointer flex items-center justify-center"
                                        }
                                    }
                                    on:click=move |_| {
                                        set_spotlight_drawer_open.set(!spotlight_drawer_open.get_untracked());
                                    }
                                >
                                    <svg class="w-3.5 h-3.5" fill="none" stroke="currentColor" viewBox="0 0 24 24" stroke-width="2.1">
                                        <circle cx="12" cy="12" r="8"/>
                                        <circle cx="12" cy="12" r="3"/>
                                        <path stroke-linecap="round" d="M12 2v2.5M12 19.5V22M2 12h2.5M19.5 12H22"/>
                                    </svg>
                                </button>
                            </div>

                            // Utility cluster: Sound & Help
                            <div class="flex items-center gap-0.5 rounded-lg bg-[#081726]/80 border border-white/12 p-0.5">
                                <button
                                    id="heartbeat-btn-sound"
                                    aria-label="Sound on a new block"
                                    aria-pressed="true"
                                    title="Block sound on (M)"
                                    onclick="handleControlClick('sound')"
                                    class="group relative w-6 h-6 sm:w-7 sm:h-7 shrink-0 rounded text-white/90 hover:bg-white/12 hover:text-white transition-all cursor-pointer flex items-center justify-center"
                                    style="color:#9fd0b6;background:rgba(140,196,166,0.16)"
                                >
                                    <svg id="heartbeat-sound-off-svg" class="w-3.5 h-3.5 hidden" fill="none" stroke="currentColor" viewBox="0 0 24 24" stroke-width="2.1">
                                        <path stroke-linecap="round" stroke-linejoin="round" d="M11 5L6 9H3v6h3l5 4V5zM22 9l-6 6m0-6l6 6"/>
                                    </svg>
                                    <svg id="heartbeat-sound-on-svg" class="w-3.5 h-3.5" fill="none" stroke="currentColor" viewBox="0 0 24 24" stroke-width="2.1">
                                        <path stroke-linecap="round" stroke-linejoin="round" d="M11 5L6 9H3v6h3l5 4V5zm4.5 3.5a5 5 0 0 1 0 7m2.8-9.8a9 9 0 0 1 0 12.6"/>
                                    </svg>
                                    <span class="hidden sm:block pointer-events-none absolute bottom-full left-1/2 -translate-x-1/2 mb-2 px-2 py-1 rounded-md bg-[#071320] border border-white/15 text-[10px] text-white/90 whitespace-nowrap shadow-lg opacity-0 group-hover:opacity-100 transition-opacity duration-75 z-20">"Block sound (M)"</span>
                                </button>
                                <button
                                    id="heartbeat-btn-sound-notable"
                                    aria-label="Sound only on notable transactions"
                                    aria-pressed="false"
                                    data-tip="Switch to sound only on notable txs"
                                    onclick="handleControlClick('sound_notable')"
                                    class="group relative w-6 h-6 sm:w-7 sm:h-7 shrink-0 rounded text-white/90 hover:bg-white/12 hover:text-white transition-all cursor-pointer flex items-center justify-center"
                                >
                                    <svg class="w-3.5 h-3.5" fill="none" stroke="currentColor" viewBox="0 0 24 24" stroke-width="2.1">
                                        <path stroke-linecap="round" stroke-linejoin="round" d="M12 3l2.4 5.2L20 9l-4.1 3.8 1.1 5.7L12 15.8 7 18.5l1.1-5.7L4 9l5.6-.8L12 3z"/>
                                    </svg>
                                    <span class="hidden sm:block pointer-events-none absolute bottom-full left-1/2 -translate-x-1/2 mb-2 px-2 py-1 rounded-md bg-[#071320] border border-white/15 text-[10px] text-white/90 whitespace-nowrap shadow-lg opacity-0 group-hover:opacity-100 transition-opacity duration-75 z-20">"Notable-only sound"</span>
                                </button>
                                <button aria-label="How to read this and keyboard shortcuts"
                                    on:click=move |_| set_show_hint.set(true)
                                    class="group relative w-6 h-6 sm:w-7 sm:h-7 shrink-0 rounded text-white/90 hover:bg-white/12 hover:text-white transition-all cursor-pointer flex items-center justify-center">
                                    <svg class="w-3.5 h-3.5" fill="none" stroke="currentColor" viewBox="0 0 24 24" stroke-width="2.1">
                                        <circle cx="12" cy="12" r="9"/>
                                        <path stroke-linecap="round" stroke-linejoin="round" d="M12 11v5m0-8h.01"/>
                                    </svg>
                                    <span class="hidden sm:block pointer-events-none absolute bottom-full left-1/2 -translate-x-1/2 mb-2 px-2 py-1 rounded-md bg-[#071320] border border-white/15 text-[10px] text-white/90 whitespace-nowrap shadow-lg opacity-0 group-hover:opacity-100 transition-opacity duration-75 z-20">"Guide & shortcuts"</span>
                                </button>
                            </div>
                        </div>
                    </div>

                    // Desktop next-block fee (right on lg+)
                    <span class="hidden lg:inline order-3 whitespace-nowrap text-xs lg:text-sm text-safe-text">
                        <span class="text-white/75">"Next block: "</span>
                        <span class="font-mono tabular-nums">{fee_display}</span>
                    </span>
                </div>
            </div>

            // ── Phase 2: Vital Signs Panel ────────────────────
            <div class="grid grid-cols-2 lg:grid-cols-4 gap-3">
                // Heart Rate
                <VitalTile
                    label="Heart Rate"
                    value=hr_display
                    unit=" avg"
                    status=hr_label
                    color=hr_color
                    subtitle=Signal::derive(move || hr_subtitle.get())
                    tip="Average time between blocks this difficulty period (target: 10:00).\nBelow 10:00 (Tachycardia): faster than target.\nAbove 10:00 (Bradycardia): slower than target.\nDifficulty adjusts every 2,016 blocks."
                />

                // Blood Pressure
                <VitalTile
                    label="Blood Pressure"
                    value=bp_display
                    unit=" sat/vB"
                    status=bp_label
                    color=bp_color
                    tip="Fee pressure from Bitcoin Core estimatesmartfee.\nSystolic (left): next-block target (~10 min).\nDiastolic (right): 6-block target (~1 hour)."
                />

                // Temperature (mempool + node RAM meter)
                <VitalTile
                    label="Temperature"
                    value=temp_display
                    unit=" vMB"
                    status=temp_label
                    color=temp_color
                    subtitle=Signal::derive(move || temp_subtitle.get())
                    meter=Signal::derive(move || format_mempool_ram(cached_live.get().as_ref()))
                    tip="Mempool backlog in virtual megabytes plus my node's RAM usage vs. its maxmempool ceiling.\nWhen RAM fills, nodes evict the lowest-fee transactions and raise their minimum relay fee."
                />

                // Immune System
                <VitalTile
                    label="Immune System"
                    value=immune_display
                    unit=""
                    status=immune_label
                    color=immune_color
                    tip="Estimated network hashrate in exahashes per second (EH/s).\nHigher hashrate increases the physical energy and hardware cost required to attack the chain."
                />
            </div>

            // ── Phase 3: Last 144 Blocks Rhythm Strip ─────────────────
            <div class="bg-[#0d2137] border border-white/10 rounded-2xl overflow-hidden">
                <div class="flex flex-col sm:flex-row sm:items-baseline sm:justify-between px-3 sm:px-4 py-2 gap-0.5 sm:gap-0 border-b border-white/5">
                    <span class="text-xs text-white/80 font-semibold uppercase tracking-wider">"Last 144 Blocks"</span>
                    <span id="rhythm-strip-elapsed" class="text-[11px] sm:text-xs text-white/70 font-mono tabular-nums">"Rhythm strip \u{00b7} loading window..."</span>
                </div>
                <canvas
                    id="rhythm-strip-canvas"
                    class="w-full"
                    style="height: 100px"
                ></canvas>
                // Block scrubber + detail panel
                <div class="px-3 sm:px-4 py-2 border-t border-white/5">
                    <input
                        type="range"
                        id="rhythm-strip-slider"
                        min="0" max="143" value="143"
                        class="w-full h-1 accent-safe cursor-pointer"
                        style="opacity: 0.75"
                    />
                    <div id="rhythm-strip-detail" class="flex flex-wrap items-baseline gap-x-4 gap-y-0.5 mt-1.5 min-h-[20px] text-xs font-mono text-white/85 tabular-nums">
                    </div>
                </div>
            </div>

            // ── Phase 4: Network Pulse (Rust-computed live telemetry) ──
            <div class="relative overflow-hidden bg-[#0d2137]/80 border border-white/10 rounded-xl flex">
                // Live-colored left diagnostic rail
                <div
                    class="w-1 shrink-0"
                    style=move || format!("background-color: {}", network_pulse.get().color)
                ></div>
                <div class="flex-1 min-w-0 px-3.5 sm:px-5 py-3.5 sm:py-4 flex flex-col lg:flex-row lg:items-center lg:justify-between gap-3 lg:gap-6">
                    <div class="min-w-0 space-y-1.5">
                        <div class="flex flex-wrap items-center gap-2">
                            <span
                                class="w-2 h-2 rounded-full shrink-0"
                                style=move || {
                                    let c = network_pulse.get().color;
                                    format!("background-color: {c}; box-shadow: 0 0 8px {c}88;")
                                }
                            ></span>
                            <span class="text-xs text-white/80 font-semibold uppercase tracking-wider shrink-0">
                                "Network Pulse"
                            </span>
                            <span
                                class="inline-flex items-center px-2.5 py-0.5 rounded-full text-xs sm:text-[13px] font-semibold border leading-tight"
                                style=move || {
                                    let c = network_pulse.get().color;
                                    format!("color: {c}; background-color: {c}1a; border-color: {c}55;")
                                }
                            >
                                {move || network_pulse.get().headline}
                            </span>
                        </div>
                        <p class="text-xs sm:text-sm text-white/85 leading-relaxed">
                            {move || network_pulse.get().summary}
                        </p>
                    </div>
                    <div class="grid grid-cols-3 gap-2 lg:shrink-0 lg:w-[390px]">
                        <div class="rounded-lg bg-[#071320]/70 border border-white/10 px-2.5 sm:px-3 py-2 flex flex-col gap-0.5 text-center sm:text-left min-w-0">
                            <span class="text-[10px] sm:text-[11px] font-medium uppercase tracking-wider text-white/70 truncate">
                                "Depth"
                            </span>
                            <span class="text-xs sm:text-sm font-mono font-semibold text-white tabular-nums truncate">
                                {move || network_pulse.get().depth_pill}
                            </span>
                        </div>
                        <div class="rounded-lg bg-[#071320]/70 border border-white/10 px-2.5 sm:px-3 py-2 flex flex-col gap-0.5 text-center sm:text-left min-w-0">
                            <span class="text-[10px] sm:text-[11px] font-medium uppercase tracking-wider text-white/70 truncate">
                                "20-Blk Avg"
                            </span>
                            <span class="text-xs sm:text-sm font-mono font-semibold text-white tabular-nums truncate">
                                {move || network_pulse.get().cadence_pill}
                            </span>
                        </div>
                        <div class="rounded-lg bg-[#071320]/70 border border-white/10 px-2.5 sm:px-3 py-2 flex flex-col gap-0.5 text-center sm:text-left min-w-0">
                            <span class="text-[10px] sm:text-[11px] font-medium uppercase tracking-wider text-white/70 truncate">
                                "Next Block"
                            </span>
                            <span class="text-xs sm:text-sm font-mono font-semibold text-white tabular-nums truncate">
                                {move || network_pulse.get().fee_pill}
                            </span>
                        </div>
                    </div>
                </div>
            </div>

            // EKG Wait Interval Legend (continuous 7-stop progressive wait ramp)
            <div class="bg-[#0d2137]/60 border border-white/10 rounded-xl p-4 sm:p-5 space-y-2.5">
                <div class="flex flex-wrap items-center justify-between gap-2">
                    <span class="text-xs text-white/80 font-semibold uppercase tracking-wider">"EKG Wait Interval"</span>
                    <span class="text-[11px] sm:text-xs text-white/70">"Brick height reflects vsize \u{00b7} white-framed bricks highlight notables"</span>
                </div>
                <div class="space-y-1.5">
                    <div
                        class="h-2.5 w-full rounded-full border border-white/10"
                        style="background: linear-gradient(to right, #34b37a 0%, #7ec259 17%, #e5b83b 33%, #f7931a 50%, #e8643a 67%, #d94f6b 83%, #9b6de0 100%)"
                    ></div>
                    <div class="grid grid-cols-7 gap-0.5 text-center text-[10px] sm:text-xs font-mono text-white/90 tabular-nums">
                        <span class="text-safe-text">"0\u{2013}5m"</span>
                        <span class="text-[#9ad47b]">"10m"</span>
                        <span class="text-caution-text">"20m"</span>
                        <span class="text-[#f7931a]">"30m"</span>
                        <span class="text-[#e8643a]">"45m"</span>
                        <span class="text-alert-text">"60m"</span>
                        <span class="text-[#b794f4]">"90m+"</span>
                    </div>
                </div>
                <p class="text-xs text-white/80 leading-relaxed">
                    "Flatline and spike color shifts continuously along this 7-stop wait ramp as minutes pass between blocks, keeping long droughts visually distinct."
                </p>
            </div>

            // Historic Landmarks browser modal (portaled to <body> so ObservatoryPage's
            // forwards-filled fade animation stacking context cannot trap it under the navbar)
            <Portal>
                <div id="heartbeat-landmarks-portal-root">
                <Show when=move || show_landmarks.get()>
                    <div
                        id="heartbeat-landmarks-modal"
                        role="dialog"
                        aria-modal="true"
                        aria-label="Landmark Blocks"
                        class="fixed inset-0 flex items-end sm:items-center justify-center sm:p-4"
                        style="z-index: 10004"
                    >
                        // Backdrop
                        <div
                            class="absolute inset-0 bg-black/70 backdrop-blur-sm"
                            on:click=move |_| set_show_landmarks.set(false)
                        ></div>

                        // Modal surface
                        <div class="relative w-full sm:max-w-2xl max-h-[85vh] sm:max-h-[80vh] flex flex-col bg-[#0a1929] border border-white/15 rounded-t-2xl sm:rounded-2xl shadow-2xl overflow-hidden">
                            // Header + filter + category tabs
                            <div class="px-4 sm:px-5 pt-4 pb-3 border-b border-white/10 bg-[#071320]/90 space-y-3 shrink-0">
                                <div class="flex items-start justify-between gap-3">
                                    <div class="min-w-0">
                                        <h2 class="text-sm sm:text-base font-semibold text-white">
                                            "Landmark Blocks"
                                        </h2>
                                        <p class="text-xs text-white/80 mt-0.5">
                                            "Jump the Heartbeat EKG to any curated block from The Archives."
                                        </p>
                                    </div>
                                    <button
                                        id="heartbeat-landmarks-close"
                                        type="button"
                                        aria-label="Close landmark blocks browser"
                                        class="w-7 h-7 rounded-lg bg-white/10 hover:bg-white/20 border border-white/15 text-white/80 hover:text-white flex items-center justify-center cursor-pointer transition-colors shrink-0"
                                        on:click=move |_| set_show_landmarks.set(false)
                                    >
                                        "\u{2715}"
                                    </button>
                                </div>

                                // Featured quick-jump highlights inside the modal
                                <div class="flex items-center gap-1.5 overflow-x-auto [scrollbar-width:none] pb-0.5">
                                    <span class="text-[11px] font-semibold text-white/75 uppercase tracking-wider shrink-0">"Featured:"</span>
                                    {[
                                        ("Genesis", 0u64, "#0", "Genesis block (Jan 3, 2009)"),
                                        ("Pizza", 57_043, "#57,043", "Bitcoin Pizza Day block (May 22, 2010)"),
                                        ("Highest Fee", 409_008, "#409,008", "All-time highest fee block (291.53 BTC, Apr 26, 2016)"),
                                        ("SegWit", 481_824, "#481,824", "SegWit activation block (Aug 24, 2017)"),
                                        ("Taproot", 709_632, "#709,632", "Taproot activation block (Nov 14, 2021)"),
                                        ("Largest", 836_964, "#836,964", "Largest block by raw size (3.99 MB, Mar 30, 2024)"),
                                        ("4th Halving", 840_000, "#840,000", "4th Halving & Runes launch (37.63 BTC fees, Apr 20, 2024)"),
                                        ("20M BTC", 940_000, "#940,000", "20 millionth Bitcoin mined (Mar 9, 2026)"),
                                        ("Grind-PQ", 978_456, "#978,456", "First mainnet Grind-PQ P2WSH post-quantum spend (Dec 2, 2026)"),
                                    ]
                                    .into_iter()
                                    .map(|(name, height, tag, tip)| {
                                        let q_str = format!("#{height}");
                                        view! {
                                            <button
                                                type="button"
                                                data-tip=tip
                                                class="inline-flex items-center gap-1 px-2 py-0.5 rounded-full bg-white/[0.06] hover:bg-[#f7931a]/20 border border-white/15 hover:border-[#f7931a]/60 text-[10px] text-white/90 hover:text-white whitespace-nowrap shrink-0 cursor-pointer transition-colors"
                                                on:click=move |_| {
                                                    set_show_landmarks.set(false);
                                                    set_search_query.set(q_str.clone());
                                                    set_search_feedback.set(None);
                                                    #[cfg(feature = "hydrate")]
                                                    {
                                                        let client = hb_client.try_with_value(|c| c.clone()).flatten();
                                                        if let Some(c) = client {
                                                            c.search(&q_str);
                                                        }
                                                    }
                                                }
                                            >
                                                <span>{name}</span>
                                                <span class="font-mono tabular-nums text-[#f7931a]/85">{tag}</span>
                                            </button>
                                        }
                                    })
                                    .collect_view()}
                                </div>

                                // Instant text filter
                                <div class="relative">
                                    <input
                                        type="text"
                                        id="heartbeat-landmarks-filter"
                                        placeholder="Filter by event, year, category, or block height..."
                                        class="w-full pl-3 pr-8 py-1.5 rounded-lg bg-[#0d2137] border border-white/20 text-xs sm:text-sm text-white placeholder-white/60 focus:outline-none focus:border-[#f7931a]/60"
                                        prop:value=move || landmark_filter.get()
                                        on:input=move |ev| set_landmark_filter.set(event_target_value(&ev))
                                        on:keydown=move |ev| {
                                            if ev.key() == "Escape" {
                                                set_show_landmarks.set(false);
                                            }
                                        }
                                    />
                                    <Show when=move || !landmark_filter.get().is_empty()>
                                        <button
                                            type="button"
                                            aria-label="Clear filter"
                                            class="absolute right-2 top-1/2 -translate-y-1/2 text-white/45 hover:text-white text-xs cursor-pointer px-1"
                                            on:click=move |_| set_landmark_filter.set(String::new())
                                        >
                                            "\u{2715}"
                                        </button>
                                    </Show>
                                </div>

                                // Category filter pills
                                <div class="flex flex-wrap items-center gap-1.5">
                                    {move || {
                                        let all = heartbeat_landmarks();
                                        let active_cat = landmark_cat.get();
                                        let cats: [(Option<HofCategory>, &str, &str); 6] = [
                                            (None, "All", "#f7931a"),
                                            (Some(HofCategory::Milestones), HofCategory::Milestones.label(), HofCategory::Milestones.color()),
                                            (Some(HofCategory::Records), HofCategory::Records.label(), HofCategory::Records.color()),
                                            (Some(HofCategory::Protocol), HofCategory::Protocol.label(), HofCategory::Protocol.color()),
                                            (Some(HofCategory::Attacks), HofCategory::Attacks.label(), HofCategory::Attacks.color()),
                                            (Some(HofCategory::Oddities), HofCategory::Oddities.label(), HofCategory::Oddities.color()),
                                        ];
                                        cats.into_iter().map(|(cat_opt, label, color)| {
                                            let count = all.iter().filter(|item| cat_opt.is_none_or(|c| item.category == c)).count();
                                            let is_active = active_cat == cat_opt;
                                            let style_str = if is_active {
                                                format!("color: {color}; background-color: {color}22; border-color: {color}66;")
                                            } else {
                                                String::new()
                                            };
                                            let cls = if is_active {
                                                "inline-flex items-center gap-1 px-2.5 py-1 rounded-full text-[11px] font-semibold border cursor-pointer transition-colors"
                                            } else {
                                                "inline-flex items-center gap-1 px-2.5 py-1 rounded-full text-[11px] text-white/85 hover:text-white bg-white/[0.05] hover:bg-white/10 border border-white/15 cursor-pointer transition-colors"
                                            };
                                            view! {
                                                <button
                                                    type="button"
                                                    class=cls
                                                    style=style_str
                                                    on:click=move |_| set_landmark_cat.set(cat_opt)
                                                >
                                                    <span>{label}</span>
                                                    <span class="font-mono opacity-85 tabular-nums">{format!("({count})")}</span>
                                                </button>
                                            }
                                        }).collect_view()
                                    }}
                                </div>
                            </div>

                            // Scrollable landmark cards
                            <div class="flex-1 overflow-y-auto p-3.5 sm:p-4">
                                {move || {
                                    let cat = landmark_cat.get();
                                    let q = landmark_filter.get();
                                    let items: Vec<HeartbeatLandmark> = heartbeat_landmarks()
                                        .into_iter()
                                        .filter(|item| landmark_matches(item, cat, &q))
                                        .collect();

                                    if items.is_empty() {
                                        view! {
                                            <div class="py-10 text-center space-y-2">
                                                <p class="text-xs sm:text-sm text-white/80">
                                                    "No landmark blocks match that filter."
                                                </p>
                                                <button
                                                    type="button"
                                                    class="px-3 py-1 rounded-lg bg-white/10 hover:bg-white/15 border border-white/15 text-xs text-white/80 cursor-pointer transition-colors"
                                                    on:click=move |_| {
                                                        set_landmark_cat.set(None);
                                                        set_landmark_filter.set(String::new());
                                                    }
                                                >
                                                    "Reset filter"
                                                </button>
                                            </div>
                                        }.into_any()
                                    } else {
                                        view! {
                                            <div class="grid grid-cols-1 sm:grid-cols-2 gap-2.5">
                                                {items.into_iter().map(|item| {
                                                    let height = item.height;
                                                    let q_str = format!("#{height}");
                                                    let height_tag = format!("#{}", super::helpers::format_number(height));
                                                    let cat_color = item.category.color();
                                                    let cat_label = item.category.label();
                                                    view! {
                                                        <button
                                                            type="button"
                                                            class="group text-left p-3 rounded-xl bg-white/[0.04] hover:bg-[#f7931a]/12 border border-white/10 hover:border-[#f7931a]/50 transition-all cursor-pointer flex flex-col gap-1.5"
                                                            on:click=move |_| {
                                                                set_show_landmarks.set(false);
                                                                set_search_query.set(q_str.clone());
                                                                set_search_feedback.set(None);
                                                                #[cfg(feature = "hydrate")]
                                                                {
                                                                    let client = hb_client.try_with_value(|c| c.clone()).flatten();
                                                                    if let Some(c) = client {
                                                                        c.search(&q_str);
                                                                    }
                                                                }
                                                            }
                                                        >
                                                            <div class="flex items-center justify-between gap-2 text-[10px]">
                                                                <span
                                                                    class="inline-flex items-center gap-1.5 uppercase tracking-wider font-semibold"
                                                                    style=format!("color: {cat_color}")
                                                                >
                                                                    <span
                                                                        class="w-1.5 h-1.5 rounded-full shrink-0"
                                                                        style=format!("background-color: {cat_color}")
                                                                    ></span>
                                                                    {cat_label}
                                                                </span>
                                                                <span class="font-mono text-white/80 tabular-nums">{item.date}</span>
                                                            </div>
                                                            <div class="flex items-start justify-between gap-2">
                                                                <span class="text-xs sm:text-[13px] font-semibold text-white leading-snug">
                                                                    {item.title}
                                                                </span>
                                                                <span class="px-1.5 py-0.5 rounded bg-[#f7931a]/15 border border-[#f7931a]/35 text-[10px] sm:text-[11px] font-mono font-semibold text-[#f7931a] tabular-nums shrink-0">
                                                                    {height_tag}
                                                                </span>
                                                            </div>
                                                            <p class="text-xs text-white/80 leading-relaxed line-clamp-2">
                                                                {item.description}
                                                            </p>
                                                        </button>
                                                    }
                                                }).collect_view()}
                                            </div>
                                        }.into_any()
                                    }
                                }}
                            </div>

                            // Footer
                            <div class="px-4 sm:px-5 py-2.5 border-t border-white/10 bg-[#071320]/90 flex flex-wrap items-center justify-between gap-2 text-xs shrink-0">
                                <span class="text-white/80 tabular-nums">
                                    {move || {
                                        let cat = landmark_cat.get();
                                        let q = landmark_filter.get();
                                        let all = heartbeat_landmarks();
                                        let shown = all.iter().filter(|i| landmark_matches(i, cat, &q)).count();
                                        format!("Showing {shown} of {} curated blocks", all.len())
                                    }}
                                </span>
                                <a
                                    href="/observatory/archives"
                                    class="text-[#f7931a] hover:text-[#f4a949] font-medium transition-colors"
                                >
                                    "Browse full stories in The Archives \u{2192}"
                                </a>
                            </div>
                        </div>
                    </div>
                </Show>
                </div>
            </Portal>
        </div>
    }
}

// ---------------------------------------------------------------------------
// Vital Signs Tile component
// ---------------------------------------------------------------------------

/// Optional thin progress meter rendered at the bottom of a `VitalTile`
/// (used by the Temperature tile for node mempool RAM usage).
#[derive(Clone, Debug, PartialEq)]
struct TileMeter {
    pct: f64,
    color: &'static str,
    caption: String,
}

#[component]
fn VitalTile(
    label: &'static str,
    #[prop(into)] value: Signal<String>,
    unit: &'static str,
    #[prop(into)] status: Signal<String>,
    color: ReadSignal<String>,
    #[prop(optional, into)] subtitle: Option<Signal<String>>,
    #[prop(optional, into)] meter: Option<Signal<Option<TileMeter>>>,
    #[prop(optional)] tip: Option<&'static str>,
) -> impl IntoView {
    view! {
        <div
            class="bg-[#0d2137] border border-white/10 rounded-xl px-3 sm:px-4 py-2.5 sm:py-3 flex flex-col gap-1 min-w-0"
            data-tip=tip.unwrap_or("")
            tabindex=if tip.is_some() { "0" } else { "-1" }
        >
            <span class="text-[11px] xl:text-xs text-white/75 font-semibold uppercase tracking-wider">{label}</span>
            <div class="flex flex-wrap items-baseline gap-x-1 gap-y-0">
                <span
                    class="text-lg sm:text-xl xl:text-3xl font-mono font-bold tabular-nums"
                    style=move || format!("color: {}", color.get())
                >
                    {value}
                </span>
                <span
                    class="text-[11px] xl:text-xs font-medium"
                    style=move || format!("color: {}cc", color.get())
                >
                    {unit}
                </span>
            </div>
            <span
                class="text-[11px] xl:text-xs font-medium truncate"
                style=move || format!("color: {}", color.get())
            >
                {status}
            </span>
            {subtitle.map(|sub| view! {
                <span class="text-[11px] xl:text-xs text-white/75 tabular-nums">{sub}</span>
            })}
            {meter.map(|m| view! {
                {move || m.get().map(|tm| {
                    let clamped = tm.pct.clamp(0.0, 100.0);
                    let cap_title = tm.caption.clone();
                    view! {
                        <div class="mt-1 space-y-1">
                            <div class="h-1.5 w-full rounded-full bg-white/15 overflow-hidden">
                                <div
                                    class="h-full rounded-full transition-all duration-300"
                                    style=format!("width:{clamped:.1}%;background:{}", tm.color)
                                ></div>
                            </div>
                            <span class="block text-[11px] xl:text-xs text-white/80 font-mono tabular-nums truncate" title=cap_title>
                                {tm.caption}
                            </span>
                        </div>
                    }
                })}
            })}
        </div>
    }
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

/// Fixed fee-band labels and canvas colors ordered identically to
/// `heartbeat_sync::fee_band_index` (`0..=8`).
const FEE_BAND_META: [(&str, &str); FEE_BAND_COUNT] = [
    ("Pending", "#64748b"),
    ("< 1", "#2864a8"),
    ("1\u{2013}2", "#3b96c8"),
    ("2\u{2013}5", "#34b37a"),
    ("5\u{2013}15", "#e5b83b"),
    ("15\u{2013}50", "#f7931a"),
    ("50\u{2013}100", "#e8643a"),
    ("100\u{2013}300", "#d94f6b"),
    ("300+", "#9b6de0"),
];

#[derive(Clone, Copy)]
enum XRayDenominator {
    MetaKnown,
    ScriptParsed,
    Total,
}

#[derive(Clone, Copy)]
struct XRayPillMeta {
    label: &'static str,
    color: &'static str,
    denom: XRayDenominator,
    description: &'static str,
}

/// Fixed Mempool X-Ray pill definitions ordered identically to
/// `heartbeat_sync::xray_matches` and JS `txMatchesXRayMask` (`0..12`).
const XRAY_PILL_META: [XRayPillMeta; XRAY_PILL_COUNT] = [
    XRayPillMeta {
        label: "RBF",
        color: "#f7931a",
        denom: XRayDenominator::MetaKnown,
        description: "BIP-125 Replace-By-Fee signaling (100% mempool coverage from Core).",
    },
    XRayPillMeta {
        label: "SegWit",
        color: "#3b96c8",
        denom: XRayDenominator::MetaKnown,
        description: "Segregated Witness transactions with witness data (wtxid != txid; 100% mempool coverage).",
    },
    XRayPillMeta {
        label: "Legacy",
        color: "#94a3b8",
        denom: XRayDenominator::MetaKnown,
        description: "Non-SegWit transactions without witness data (wtxid == txid; excludes fee-pending placeholders).",
    },
    XRayPillMeta {
        label: "Taproot",
        color: "#9b6de0",
        denom: XRayDenominator::ScriptParsed,
        description: "Contains a Taproot P2TR output (OP_1 <32-byte key>), detected from live raw transactions.",
    },
    XRayPillMeta {
        label: "P2A",
        color: "#2daea8",
        denom: XRayDenominator::ScriptParsed,
        description: "Pay-to-Anchor output (OP_1 0x4e73), Core 28 ephemeral anchor for fee-bumping.",
    },
    XRayPillMeta {
        label: "v3 / TRUC",
        color: "#788fd4",
        denom: XRayDenominator::ScriptParsed,
        description: "Version 3 topologically restricted transactions (BIP-431).",
    },
    XRayPillMeta {
        label: "OP_RETURN",
        color: "#e8643a",
        denom: XRayDenominator::ScriptParsed,
        description: "Contains an OP_RETURN (0x6a) provably unspendable data output.",
    },
    XRayPillMeta {
        label: "Runes",
        color: "#d96363",
        denom: XRayDenominator::ScriptParsed,
        description: "Contains a Runes runestone (OP_RETURN OP_13 / 0x6a5d).",
    },
    XRayPillMeta {
        label: "Inscriptions",
        color: "#d16b9c",
        denom: XRayDenominator::ScriptParsed,
        description: "Contains an Ordinals inscription envelope inside witness data.",
    },
    XRayPillMeta {
        label: "Multisig",
        color: "#e5b83b",
        denom: XRayDenominator::ScriptParsed,
        description: "Revealed multisig (P2WSH/P2SH spends, Tapscript CHECKSIGADD, or bare outputs).\n\nExcludes unspent P2SH/P2WSH outputs and Taproot MuSig2 keypath spends.",
    },
    XRayPillMeta {
        label: "Notables",
        color: "#edc474",
        denom: XRayDenominator::Total,
        description: "Whales, PQ scripts, Tapscript VM verifiers, novel script templates, dormant coins, fee outliers, consolidations, fan-outs, OP_RETURN messages, and large inscriptions.\n\nTap to reveal individual notable type toggles.",
    },
    XRayPillMeta {
        label: "Packages",
        color: "#5ba0cf",
        denom: XRayDenominator::MetaKnown,
        description: "Unconfirmed transactions in a multi-tx parent/child package or CPFP chain (100% mempool coverage from Core).\n\nZero-fee 1P1C package-relayed rescues show a steel ring; click any brick to inspect its full lineage tree.",
    },
    XRayPillMeta {
        label: "CoinJoin",
        color: "#34b37a",
        denom: XRayDenominator::ScriptParsed,
        description: "Equal-output CoinJoin transactions (5+ inputs, balanced I/O ratio, no OP_RETURN or inscriptions, zero address reuse, and 5+ equal spendable outputs of at least 10,000 sats).",
    },
];

struct XRayNotableSubMeta {
    bit: u32,
    label: &'static str,
    color: &'static str,
    description: &'static str,
}

/// Contextual `Notable type` sub-filters ordered identically to
/// `heartbeat_sync::XRAY_NOTABLE_SUB_FLAGS` and `XRaySummary::notable_counts`.
const XRAY_NOTABLE_SUB_META: [XRayNotableSubMeta; XRAY_NOTABLE_SUB_COUNT] = [
    XRayNotableSubMeta {
        bit: XRAY_NOTABLE_BIT_PQ,
        label: "PQ Script",
        color: "#3b96c8",
        description: "Script-level post-quantum constructions (Grind-PQ P2WSH, PQB, and hash-based signatures).",
    },
    XRayNotableSubMeta {
        bit: XRAY_NOTABLE_BIT_TAPSCRIPT_VM,
        label: "Tapscript VM",
        color: "#9b6de0",
        description: "Tapscript hash-ladder, BitVM2, and Winternitz ZK verifier spends.",
    },
    XRayNotableSubMeta {
        bit: XRAY_NOTABLE_BIT_NOVEL_SCRIPT,
        label: "New Script",
        color: "#2daea8",
        description: "Rare or first-ever structural script templates with fewer than 5 prior sightings on chain.",
    },
    XRayNotableSubMeta {
        bit: XRAY_NOTABLE_BIT_WHALE,
        label: "Whale",
        color: "#f7931a",
        description: "High-value transactions exceeding the whale USD output threshold.",
    },
    XRayNotableSubMeta {
        bit: XRAY_NOTABLE_BIT_DORMANT,
        label: "Dormant",
        color: "#e5b83b",
        description: "Ancient coins unmoved for 10+ years waking up in the mempool.",
    },
    XRayNotableSubMeta {
        bit: XRAY_NOTABLE_BIT_FEE_OUTLIER,
        label: "Fee Outlier",
        color: "#d96363",
        description: "Unusually high fee rate or absolute fee paid.",
    },
    XRayNotableSubMeta {
        bit: XRAY_NOTABLE_BIT_CONSOLIDATION,
        label: "Consolidation",
        color: "#788fd4",
        description: "Many inputs (>50) swept into few outputs.",
    },
    XRayNotableSubMeta {
        bit: XRAY_NOTABLE_BIT_FAN_OUT,
        label: "Fan-out",
        color: "#5ba0cf",
        description: "Few inputs batched out to many outputs (>50).",
    },
    XRayNotableSubMeta {
        bit: XRAY_NOTABLE_BIT_OP_RETURN_MSG,
        label: "OP_RETURN Msg",
        color: "#e8643a",
        description: "OP_RETURN payload containing readable ASCII text.",
    },
    XRayNotableSubMeta {
        bit: XRAY_NOTABLE_BIT_LARGE_INSCRIPTION,
        label: "Large Inscription",
        color: "#d16b9c",
        description: "Ordinals inscription with over 100 KB of witness data.",
    },
];

fn xray_denominator(denom: XRayDenominator, xr: XRaySummary) -> u64 {
    match denom {
        XRayDenominator::MetaKnown => xr.meta_known_txs,
        XRayDenominator::ScriptParsed => xr.script_parsed_txs,
        XRayDenominator::Total => xr.total_txs,
    }
}

/// Compact inline metrics for an X-Ray chip (e.g. `12.4k · 18%`, `42`).
fn format_xray_chip_metrics(idx: usize, xr: XRaySummary) -> String {
    let count = xr.counts[idx];
    if count == 0 {
        return String::new();
    }
    let count_str = if count >= 1_000 {
        format!("{:.1}k", count as f64 / 1_000.0)
    } else {
        count.to_string()
    };
    let denom = xray_denominator(XRAY_PILL_META[idx].denom, xr);
    if denom > 0 {
        let pct = ((count as f64 / denom as f64) * 100.0).min(100.0);
        if count >= denom {
            format!("{count_str} \u{00b7} 100%")
        } else if pct >= 99.5 {
            format!("{count_str} \u{00b7} 99.9%")
        } else if pct >= 1.0 {
            format!("{count_str} \u{00b7} {pct:.0}%")
        } else if pct >= 0.1 {
            format!("{count_str} \u{00b7} {pct:.1}%")
        } else {
            count_str
        }
    } else {
        count_str
    }
}

/// Detailed hover tooltip for an X-Ray chip with honest denominator accounting.
fn format_xray_chip_tooltip(
    idx: usize,
    xr: XRaySummary,
    is_active: bool,
) -> String {
    let meta = XRAY_PILL_META[idx];
    let count = xr.counts[idx];
    let denom = xray_denominator(meta.denom, xr);
    let stat_line = if denom > 0 {
        let pct = ((count as f64 / denom as f64) * 100.0).min(100.0);
        let scope = match meta.denom {
            XRayDenominator::MetaKnown => "known txs",
            XRayDenominator::ScriptParsed => "script-inspected txs",
            XRayDenominator::Total => "mempool txs",
        };
        let suffix = if is_active { " \u{00b7} Active" } else { "" };
        format!(
            "{} of {} {scope} ({pct:.1}%){suffix}",
            super::helpers::format_number(count),
            super::helpers::format_number(denom),
        )
    } else {
        format!("{} txs", super::helpers::format_number(count))
    };
    format!("{}\n\n{stat_line}", meta.description)
}

/// Format a count concisely for compact sub-filter badges (`0`, `42`, `12.4k`).
fn format_compact_count(count: u64) -> String {
    if count >= 1_000 {
        format!("{:.1}k", count as f64 / 1_000.0)
    } else {
        count.to_string()
    }
}

/// Honest coverage indicator shown in the X-Ray header whenever fewer than 99%
/// of the mempool has had raw scripts inspected (e.g. shortly after a restart).
fn format_xray_coverage_note(xr: XRaySummary) -> Option<(String, String)> {
    if xr.total_txs == 0 {
        return None;
    }
    let pct = (xr.script_parsed_txs as f64 / xr.total_txs as f64) * 100.0;
    if pct >= 99.0 {
        return None;
    }
    let badge = format!("{pct:.0}% scripts inspected");
    let tip = format!(
        "RBF, SegWit, Legacy, and Packages cover all {} mempool txs from Core.\n\nScript features (Taproot, P2A, v3, OP_RETURN, Runes, Inscriptions, Multisig, CoinJoin) are parsed from live rawtx since restart; uninspected older backlog txs are excluded from script %.\n\n{} of {} txs script-inspected ({pct:.1}%)",
        super::helpers::format_number(xr.meta_known_txs),
        super::helpers::format_number(xr.script_parsed_txs),
        super::helpers::format_number(xr.total_txs),
    );
    Some((badge, tip))
}

/// Indicator dot color for the Fee Bands tab: exact band color when a single
/// band is active, or info-cyan when multiple fee ranges are composed together.
fn spotlight_band_dot_color(band_mask: u16) -> &'static str {
    if band_mask != 0 && (band_mask & (band_mask - 1)) == 0 {
        let idx = band_mask.trailing_zeros() as usize;
        if let Some((_, color)) = FEE_BAND_META.get(idx) {
            return color;
        }
    }
    "#6897b8"
}

/// Accent hex color for the active spotlight stepper pill.
fn spotlight_accent_color(band_mask: u16, xray_mask: u32) -> &'static str {
    if band_mask != 0 && (band_mask & (band_mask - 1)) == 0 && xray_mask == 0 {
        let idx = band_mask.trailing_zeros() as usize;
        if let Some((_, color)) = FEE_BAND_META.get(idx) {
            return color;
        }
    }
    let top = xray_mask & ((1u32 << XRAY_PILL_COUNT) - 1);
    if top == XRAY_NOTABLE_BIT_ALL {
        let sub = xray_mask & XRAY_NOTABLE_SUB_BITS;
        if sub != 0 && (sub & (sub - 1)) == 0 {
            if let Some(m) = XRAY_NOTABLE_SUB_META.iter().find(|m| m.bit == sub)
            {
                return m.color;
            }
        }
        return XRAY_PILL_META[10].color;
    } else if top != 0 && (top & (top - 1)) == 0 {
        let idx = top.trailing_zeros() as usize;
        if let Some(m) = XRAY_PILL_META.get(idx) {
            return m.color;
        }
    }
    if band_mask != 0 && (band_mask & (band_mask - 1)) == 0 {
        let idx = band_mask.trailing_zeros() as usize;
        if let Some((_, color)) = FEE_BAND_META.get(idx) {
            return color;
        }
    }
    "#6897b8"
}

/// Unified active spotlight pill label combining optional multi-select Fee Bands
/// (OR union) + 1..N X-Ray pills (including contextual Packages and Notables
/// sub-filters) + exact matched tx count.
fn format_active_spotlight_label(
    band_mask: u16,
    xray_mask: u32,
    match_count: Option<u64>,
) -> String {
    let mut parts: Vec<String> = Vec::new();
    let selected_bands: Vec<&str> = FEE_BAND_META
        .iter()
        .enumerate()
        .filter(|(idx, _)| (band_mask & (1u16 << idx)) != 0)
        .map(|(_, (lbl, _))| *lbl)
        .collect();
    if selected_bands.len() == 1 {
        parts.push(selected_bands[0].to_string());
    } else if selected_bands.len() == 2 {
        parts.push(selected_bands.join(", "));
    } else if selected_bands.len() > 2 {
        parts.push(format!("{} fee bands", selected_bands.len()));
    }
    for (idx, meta) in XRAY_PILL_META.iter().enumerate() {
        let bit = 1u32 << idx;
        if (xray_mask & bit) != 0 {
            if bit == XRAY_NOTABLE_BIT_ALL {
                let sub = xray_mask & XRAY_NOTABLE_SUB_BITS;
                if sub == 0 {
                    parts.push(meta.label.to_string());
                } else {
                    let selected: Vec<&str> = XRAY_NOTABLE_SUB_META
                        .iter()
                        .filter(|m| (sub & m.bit) != 0)
                        .map(|m| m.label)
                        .collect();
                    if selected.len() <= 2 {
                        parts
                            .push(format!("Notables: {}", selected.join(", ")));
                    } else {
                        parts.push(format!(
                            "Notables ({} types)",
                            selected.len()
                        ));
                    }
                }
            } else if bit == XRAY_PKG_BIT_ALL {
                let pkg_label = if (xray_mask & XRAY_PKG_BIT_1P1C) != 0 {
                    "Packages: 1P1C"
                } else if (xray_mask & XRAY_PKG_BIT_CPFP) != 0 {
                    "Packages: CPFP"
                } else if (xray_mask & XRAY_PKG_BIT_CHAIN) != 0 {
                    "Packages: Chains"
                } else {
                    meta.label
                };
                parts.push(pkg_label.to_string());
            } else {
                parts.push(meta.label.to_string());
            }
        }
    }
    let joined = parts.join(" + ");
    match match_count {
        Some(n) => {
            let word = if n == 1 { "tx" } else { "txs" };
            format!(
                "Spotlight: {joined} ({} {word})",
                super::helpers::format_number(n)
            )
        }
        None => format!("Spotlight: {joined}"),
    }
}

/// Compact inline metrics for a Fee Bands legend chip (e.g. `12.4k · 4.2 vMB`).
/// Returns empty when zero so empty bands stay tidy.
fn format_band_chip_metrics(stat: FeeBandStat) -> String {
    if stat.tx_count == 0 {
        return String::new();
    }
    let count_str = if stat.tx_count >= 1_000 {
        format!("{:.1}k", stat.tx_count as f64 / 1_000.0)
    } else {
        stat.tx_count.to_string()
    };
    if stat.vbytes >= 100_000 {
        format!(
            "{count_str} \u{00b7} {:.1} vMB",
            stat.vbytes as f64 / 1_000_000.0
        )
    } else if stat.vbytes >= 1_000 {
        format!("{count_str} \u{00b7} {} kvB", (stat.vbytes + 500) / 1_000)
    } else {
        count_str
    }
}

/// Detailed hover tooltip for a Fee Bands legend chip.
fn format_band_chip_tooltip(
    label: &str,
    stat: FeeBandStat,
    is_active: bool,
) -> String {
    let action = if is_active {
        "Click to remove from spotlight"
    } else {
        "Click to toggle in spotlight (multi-select)"
    };
    let count = super::helpers::format_number(stat.tx_count);
    let tx_word = if stat.tx_count == 1 { "tx" } else { "txs" };
    if stat.vbytes > 0 {
        let vmb = stat.vbytes as f64 / 1_000_000.0;
        format!("{label} sat/vB: {count} {tx_word} ({vmb:.2} vMB) \u{00b7} {action}")
    } else {
        format!("{label}: {count} {tx_word} \u{00b7} {action}")
    }
}

/// Format the rolling 60s mempool arrival rate (`tx/s`) for the canvas footer.
fn format_arrival_rate(rate: Option<f64>) -> Option<String> {
    let r = rate.filter(|v| v.is_finite() && *v >= 0.0)?;
    if r >= 100.0 {
        Some(format!("{r:.0} tx/s"))
    } else {
        Some(format!("{r:.1} tx/s"))
    }
}

/// Format node mempool RAM usage (`usage / maxmempool`) plus elevated eviction
/// minimum fee (`mempoolminfee`) for the Temperature vital tile.
fn format_mempool_ram(
    live: Option<&crate::stats::types::LiveStats>,
) -> Option<TileMeter> {
    let live = live.filter(|l| l.mempool_available)?;
    let max = live.mempool.maxmempool;
    if max == 0 {
        return None;
    }
    let usage = live.mempool.usage;
    let pct = (usage as f64 / max as f64 * 100.0).clamp(0.0, 100.0);
    let usage_mb = (usage as f64 / 1_000_000.0).round() as u64;
    let max_mb = (max as f64 / 1_000_000.0).round() as u64;
    let color = if pct >= 90.0 {
        "#d47878"
    } else if pct >= 75.0 {
        "#f7931a"
    } else {
        "#6897b8"
    };
    // Bitcoin Core reports `mempoolminfee` in BTC/kvB (`* 1e5` -> sat/vB).
    let min_sat_vb = live.mempool.mempoolminfee * 100_000.0;
    let caption = if min_sat_vb > 1.05 {
        format!(
            "RAM {usage_mb} / {max_mb} MB ({pct:.0}%) \u{00b7} Min {min_sat_vb:.1} sat/vB"
        )
    } else {
        format!("RAM {usage_mb} / {max_mb} MB ({pct:.0}%)")
    };
    Some(TileMeter {
        pct,
        color,
        caption,
    })
}

/// Formatted node-aggregate mempool figures shared by the bottom info bar and
/// the Temperature vital tile so the two displays can never disagree.
#[derive(Clone, Debug, PartialEq, Eq)]
struct MempoolDisplay {
    bar: String,
    tile_vmb: String,
    tile_tx_label: String,
}

/// Format node-aggregate mempool totals from `LiveStats`.
///
/// Distinguishes a verified empty mempool (`mempool_available == true`,
/// `size == 0`) from an unavailable RPC (`None` or `!mempool_available`) so
/// the UI clears prior positive counts on an empty mempool and never renders
/// a fabricated `0` when `getmempoolinfo` fails.
fn format_mempool_summary(
    live: Option<&crate::stats::types::LiveStats>,
) -> MempoolDisplay {
    match live {
        Some(live) if live.mempool_available => {
            let count = super::helpers::format_number(live.mempool.size);
            let vmb = format!("{:.1}", live.mempool.bytes as f64 / 1_000_000.0);
            MempoolDisplay {
                bar: format!("{count} tx ({vmb} vMB)"),
                tile_vmb: vmb,
                tile_tx_label: format!("{count} tx in mempool"),
            }
        }
        _ => MempoolDisplay {
            bar: "-- tx (-- vMB)".to_string(),
            tile_vmb: "--.-".to_string(),
            tile_tx_label: "-- tx in mempool".to_string(),
        },
    }
}

/// Serialize blocks to JSON for the JS animation engine.
/// Computes exact signed inter-block intervals from consecutive parent timestamps,
/// emitting `null` when no immediate parent block is available (never fabricating 600s).
fn blocks_to_json(blocks: &[crate::stats::types::BlockSummary]) -> String {
    blocks_to_json_with_parent(blocks, None)
}

/// Serialize blocks to JSON, optionally using an immediately preceding `parent` block
/// to compute the exact signed `inter_block_seconds` for `blocks[0]`.
fn blocks_to_json_with_parent(
    blocks: &[crate::stats::types::BlockSummary],
    parent: Option<&crate::stats::types::BlockSummary>,
) -> String {
    use std::fmt::Write;
    let mut buf = String::from("[");
    for (i, b) in blocks.iter().enumerate() {
        let prev = if i > 0 { Some(&blocks[i - 1]) } else { parent };
        let inter: Option<i64> = prev.and_then(|p| {
            (p.height.checked_add(1) == Some(b.height))
                .then(|| b.timestamp as i64 - p.timestamp as i64)
        });
        if i > 0 {
            buf.push(',');
        }
        let hash_json =
            serde_json::to_string(&b.hash).unwrap_or_else(|_| "\"\"".into());
        let miner_json =
            serde_json::to_string(&b.miner).unwrap_or_else(|_| "\"\"".into());
        let _ = write!(
            buf,
            r#"{{"height":{},"hash":{},"timestamp":{},"tx_count":{},"total_fees":{},"size":{},"weight":{},"miner":{},"inter_block_seconds":"#,
            b.height,
            hash_json,
            b.timestamp,
            b.tx_count,
            b.total_fees,
            b.size,
            b.weight,
            miner_json,
        );
        match inter {
            Some(secs) => {
                let _ = write!(buf, "{secs}}}");
            }
            None => {
                buf.push_str("null}");
            }
        }
    }
    buf.push(']');
    buf
}

/// Record a `(height, timestamp)` pair in ascending height order (retracting any
/// orphaned entries at or above `height` on reorg) and keep the newest 25 entries.
fn record_recent_block_pair(
    pairs: &mut Vec<(u64, u64)>,
    height: u64,
    timestamp: u64,
) {
    pairs.retain(|&(h, _)| h < height);
    pairs.push((height, timestamp));
    if pairs.len() > 25 {
        let drop_n = pairs.len() - 25;
        pairs.drain(..drop_n);
    }
}

/// Compute average inter-block interval in seconds over the most recent up to 20
/// consecutive block pairs `(height, timestamp)`.
fn compute_recent_avg_block_secs(pairs: &[(u64, u64)]) -> Option<f64> {
    if pairs.len() < 2 {
        return None;
    }
    let mut total_secs: i64 = 0;
    let mut count: u64 = 0;
    for win in pairs.windows(2).rev() {
        let (h0, t0) = win[0];
        let (h1, t1) = win[1];
        if h0.checked_add(1) == Some(h1) {
            total_secs += t1 as i64 - t0 as i64;
            count += 1;
            if count == 20 {
                break;
            }
        }
    }
    if count == 0 || total_secs <= 0 {
        None
    } else {
        Some(total_secs as f64 / count as f64)
    }
}

/// Rust-computed live Network Pulse diagnostic card view model.
#[derive(Clone, Debug, PartialEq, Eq)]
struct HeartbeatLandmark {
    title: &'static str,
    description: &'static str,
    category: HofCategory,
    date: &'static str,
    height: u64,
}

/// Curated historic blocks derived directly from `HALL_OF_FAME` (the single
/// source of truth shared with The Archives and The Almanac), deduplicated by
/// block height so each famous block appears once under its primary entry.
fn heartbeat_landmarks() -> Vec<HeartbeatLandmark> {
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    for entry in HALL_OF_FAME {
        if let Some(height) = entry.block {
            if seen.insert(height) {
                out.push(HeartbeatLandmark {
                    title: entry.title,
                    description: entry.description,
                    category: entry.category,
                    date: entry.date,
                    height,
                });
            }
        }
    }
    out
}

fn landmarks_to_json() -> String {
    let mut map = serde_json::Map::new();
    for item in heartbeat_landmarks() {
        map.insert(
            item.height.to_string(),
            serde_json::json!({
                "title": item.title,
                "description": item.description,
                "category": item.category.label(),
                "color": item.category.color(),
                "date": item.date,
            }),
        );
    }
    serde_json::Value::Object(map).to_string()
}

/// Case-insensitive filter across category, title, description, date, and block
/// height (matching both `409008` and `#409,008`).
fn landmark_matches(
    item: &HeartbeatLandmark,
    category: Option<HofCategory>,
    query: &str,
) -> bool {
    if let Some(cat) = category {
        if item.category != cat {
            return false;
        }
    }
    let q = query.trim().to_ascii_lowercase();
    if q.is_empty() {
        return true;
    }
    let digits_q = q.trim_start_matches('#').replace(',', "");
    let height_raw = item.height.to_string();
    let height_fmt = super::helpers::format_number(item.height);
    item.title.to_ascii_lowercase().contains(&q)
        || item.description.to_ascii_lowercase().contains(&q)
        || item.date.to_ascii_lowercase().contains(&q)
        || item.category.label().to_ascii_lowercase().contains(&q)
        || (!digits_q.is_empty() && height_raw.contains(&digits_q))
        || height_fmt.contains(&q)
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct NetworkPulse {
    headline: &'static str,
    color: &'static str,
    summary: String,
    depth_pill: String,
    cadence_pill: String,
    fee_pill: String,
}

/// Convert Bitcoin Core's `mempoolminfee` (BTC/kvB) into sat/vB, rounded to
/// 0.1 sat/vB with a 0.1 sat/vB floor for any positive non-zero reading.
fn btc_per_kvb_to_sat_per_vb(raw: f64) -> f64 {
    if !raw.is_finite() || raw <= 0.0 {
        return 0.0;
    }
    let rounded = ((raw * 1e8 / 1000.0) * 10.0).round() / 10.0;
    if rounded < 0.1 {
        0.1
    } else {
        rounded
    }
}

/// Compute a factual, authoritative Network Pulse diagnosis directly in Rust
/// from live node, mempool, fee, block-wait, and recent-cadence telemetry.
#[allow(clippy::too_many_arguments)]
fn compute_network_pulse(
    node_stale: bool,
    mempool_available: bool,
    mempool_tx_count: u64,
    mempool_vbytes: u64,
    next_block_fee: f64,
    mempool_min_fee: f64,
    elapsed_secs: u64,
    avg_block_secs: Option<f64>,
    pending_block_age: Option<u64>,
) -> NetworkPulse {
    let mempool_vmb = mempool_vbytes as f64 / 1_000_000.0;
    let clean_next_fee = if next_block_fee.is_finite() && next_block_fee > 0.0 {
        next_block_fee
    } else {
        0.0
    };
    let clean_min_fee = if mempool_min_fee.is_finite() && mempool_min_fee > 0.0
    {
        mempool_min_fee
    } else {
        0.0
    };
    let clean_avg = avg_block_secs.filter(|a| a.is_finite() && *a > 0.0);

    let depth_pill = if !mempool_available {
        "--".to_string()
    } else if mempool_vbytes == 0 {
        "0 blks".to_string()
    } else if mempool_vmb < 1.0 {
        "<1 blk".to_string()
    } else {
        let blks = mempool_vmb.round() as u64;
        if blks == 1 {
            "~1 blk".to_string()
        } else {
            format!("~{} blks", super::helpers::format_number(blks))
        }
    };

    let cadence_pill = match clean_avg {
        Some(avg) => format!("{:.1}m / blk", avg / 60.0),
        None => "--.-m / blk".to_string(),
    };

    let fee_pill = if clean_next_fee > 0.0 {
        if clean_next_fee < 1.0 {
            format!("~{clean_next_fee:.2} sat/vB")
        } else {
            format!("~{clean_next_fee:.1} sat/vB")
        }
    } else if mempool_available && mempool_tx_count == 0 {
        "~0.0 sat/vB".to_string()
    } else {
        "-- sat/vB".to_string()
    };

    let (headline, color) = if node_stale {
        ("Node Stale", "#f7931a")
    } else if pending_block_age.is_some_and(|age| age >= 2) {
        ("Block Received", "#6897b8")
    } else if !mempool_available {
        if elapsed_secs >= 2700 {
            ("Extended Drought", "#d47878")
        } else if elapsed_secs >= 1500 {
            ("Long Wait", "#df7e48")
        } else {
            ("Awaiting telemetry", "#94a3b8")
        }
    } else if clean_next_fee >= 30.0 {
        ("High Fees", "#d47878")
    } else if mempool_vmb >= 100.0 || clean_next_fee >= 15.0 {
        ("Congested", "#df7e48")
    } else if elapsed_secs >= 2700 {
        ("Extended Drought", "#9d8ec4")
    } else if elapsed_secs >= 1500 {
        ("Long Wait", "#df7e48")
    } else if mempool_vmb >= 20.0 && clean_next_fee < 5.0 {
        ("Backlog Building", "#6897b8")
    } else if clean_avg.is_some_and(|avg| avg < 420.0) {
        ("Rapid Blocks", "#6eaa8b")
    } else if clean_avg.is_some_and(|avg| avg > 840.0) {
        ("Slow Cadence", "#f7931a")
    } else if mempool_vmb < 5.0 && clean_next_fee <= 2.0 {
        ("Quiet", "#6eaa8b")
    } else {
        ("Steady", "#6eaa8b")
    };

    let tx_str = super::helpers::format_number(mempool_tx_count);
    let wait_mins = elapsed_secs / 60;

    let summary = if node_stale {
        "Node telemetry is delayed; showing the last confirmed readings until the node responds."
            .to_string()
    } else if let Some(age) = pending_block_age.filter(|&a| a >= 2) {
        format!(
            "New block observed {age}s ago; fetching full block measurements and transaction list from the node."
        )
    } else if !mempool_available && elapsed_secs == 0 && clean_avg.is_none() {
        "Awaiting live node telemetry.".to_string()
    } else {
        match headline {
            "Awaiting telemetry" => {
                "Mempool telemetry is temporarily unavailable; displaying the latest confirmed chain state."
                    .to_string()
            }
            "High Fees" => {
                if clean_min_fee >= 2.0 {
                    format!(
                        "Heavy fee competition for next-block space ({clean_next_fee:.1} sat/vB) with {tx_str} transactions queued across {mempool_vmb:.1} vMB and an eviction floor at {clean_min_fee:.1} sat/vB."
                    )
                } else {
                    format!(
                        "Heavy fee competition for next-block space ({clean_next_fee:.1} sat/vB) with {tx_str} transactions queued across {mempool_vmb:.1} vMB."
                    )
                }
            }
            "Congested" => {
                if clean_min_fee >= 2.0 {
                    format!(
                        "Sustained demand is filling the mempool ({mempool_vmb:.1} vMB across {tx_str} transactions), pushing the eviction floor to {clean_min_fee:.1} sat/vB."
                    )
                } else {
                    format!(
                        "Sustained demand is filling the mempool ({mempool_vmb:.1} vMB across {tx_str} transactions), keeping confirmation fees elevated."
                    )
                }
            }
            "Extended Drought" => format!(
                "No block mined in {wait_mins} minutes; transactions continue to queue while miners search for the next valid hash."
            ),
            "Long Wait" => format!(
                "{wait_mins} minutes since the last block, within normal Poisson variance as pending transactions accumulate."
            ),
            "Backlog Building" => format!(
                "Low-fee transactions ({tx_str} across {mempool_vmb:.1} vMB) are queuing behind the tip, while priority fee rates stay calm."
            ),
            "Rapid Blocks" => {
                "Blocks are arriving faster than the 10-minute target, clearing fee-paying demand quickly."
                    .to_string()
            }
            "Slow Cadence" => {
                "Recent block intervals are running slower than the 10-minute target, giving the mempool more time to build between blocks."
                    .to_string()
            }
            "Quiet" => format!(
                "Light mempool activity ({tx_str} transactions across {mempool_vmb:.1} vMB) with minimal fee competition for upcoming blocks."
            ),
            _ => format!(
                "Block cadence and mempool demand are balanced, with {tx_str} unconfirmed transactions queued across {mempool_vmb:.1} vMB."
            ),
        }
    };

    NetworkPulse {
        headline,
        color,
        summary,
        depth_pill,
        cadence_pill,
        fee_pill,
    }
}

/// Format a single fee rate (sat/vB) for the Blood Pressure tile.
fn format_bp_fee(rate: f64) -> String {
    if !rate.is_finite() || rate <= 0.0 {
        "--".to_string()
    } else if rate < 0.1 {
        format!("{rate:.2}")
    } else {
        format!("{rate:.1}")
    }
}

/// Compute the Blood Pressure vital tile purely in Rust from Bitcoin Core's
/// `estimatesmartfee(1)` (next block, systolic) and `estimatesmartfee(6)`
/// (~1 hour, diastolic), falling back to `mempoolminfee` only when `hour_fee`
/// is unavailable (for example on regtest or a freshly-started node).
fn compute_blood_pressure(
    next_block_fee: f64,
    hour_fee: f64,
    mempool_min_fee_btc_kvb: f64,
    mempool_available: bool,
) -> (String, String, &'static str) {
    let systolic = if next_block_fee.is_finite() && next_block_fee > 0.0 {
        next_block_fee
    } else {
        0.0
    };
    let diastolic = if hour_fee.is_finite() && hour_fee > 0.0 {
        hour_fee
    } else if mempool_available {
        btc_per_kvb_to_sat_per_vb(mempool_min_fee_btc_kvb)
    } else {
        0.0
    };

    if systolic == 0.0 && diastolic == 0.0 {
        return (
            "-- / --".to_string(),
            "Awaiting fees".to_string(),
            "#94a3b8",
        );
    }

    let display =
        format!("{} / {}", format_bp_fee(systolic), format_bp_fee(diastolic));
    let bp_avg = if systolic > 0.0 && diastolic > 0.0 {
        (systolic + diastolic) / 2.0
    } else {
        systolic.max(diastolic)
    };
    let (label, color) = if bp_avg < 10.0 {
        ("Normal \u{00b7} Low fee pressure", "#6eaa8b")
    } else if bp_avg < 30.0 {
        ("Elevated \u{00b7} Moderate fee pressure", "#f7931a")
    } else if bp_avg < 80.0 {
        ("High \u{00b7} High fee pressure", "#df7e48")
    } else {
        ("Critical \u{00b7} Extreme fee pressure", "#d47878")
    };
    (display, label.to_string(), color)
}

/// Minimal JSON parsing for vital signs (avoids serde dependency).
struct Vitals {
    temp_c: f64,
    temp_label: String,
    temp_color: String,
    immune_eh: f64,
    immune_label: String,
    immune_color: String,
}

fn extract_json_f64(json: &str, key: &str) -> f64 {
    let needle = format!("\"{}\":", key);
    if let Some(pos) = json.find(&needle) {
        let start = pos + needle.len();
        let rest = &json[start..];
        let end = rest.find([',', '}']).unwrap_or(rest.len());
        rest[..end].trim().parse().unwrap_or(0.0)
    } else {
        0.0
    }
}

fn extract_json_str(json: &str, key: &str) -> String {
    let needle = format!("\"{}\":\"", key);
    if let Some(pos) = json.find(&needle) {
        let start = pos + needle.len();
        let rest = &json[start..];
        let end = rest.find('"').unwrap_or(rest.len());
        rest[..end].to_string()
    } else {
        String::new()
    }
}

fn parse_vitals_json(json: &str) -> Option<Vitals> {
    if json.len() < 3 {
        return None;
    }
    Some(Vitals {
        temp_c: extract_json_f64(json, "temp_c"),
        temp_label: extract_json_str(json, "temp_label"),
        temp_color: extract_json_str(json, "temp_color"),
        immune_eh: extract_json_f64(json, "immune_eh"),
        immune_label: extract_json_str(json, "immune_label"),
        immune_color: extract_json_str(json, "immune_color"),
    })
}

/// Format a [`crate::stats::heartbeat_sync::QueuePosition`] into `(primary, detail, color)`
/// for the Pinned TX Panel. Pure Rust so both SSR and WASM agree and unit tests cover it.
fn format_queue_position(
    q: crate::stats::heartbeat_sync::QueuePosition,
) -> (String, String, &'static str) {
    let primary = if q.est_blocks <= 1 {
        "~Next block".to_string()
    } else {
        format!("~{} blocks", super::helpers::format_number(q.est_blocks))
    };

    let base_detail = if q.txs_ahead == 0 || q.vbytes_ahead == 0 {
        "Top of mempool \u{00b7} no higher-fee txs ahead".to_string()
    } else {
        let vmb_str = if q.vbytes_ahead < 10_000 {
            "<0.01 vMB".to_string()
        } else {
            format!("{:.2} vMB", q.vbytes_ahead as f64 / 1_000_000.0)
        };
        let tx_word = if q.txs_ahead == 1 { "tx" } else { "txs" };
        format!(
            "{vmb_str} of higher-fee txs ahead ({} {tx_word})",
            super::helpers::format_number(q.txs_ahead)
        )
    };

    // Only surface the unenriched caveat when enough transactions lack fee
    // metadata (>= 100) to potentially shift the estimate; 1-2 brand-new ZMQ
    // arrivals awaiting RPC enrichment are routine noise.
    let detail = if q.unenriched_count >= 100 {
        format!(
            "{base_detail} \u{00b7} {} fee-pending excluded",
            super::helpers::format_number(q.unenriched_count)
        )
    } else {
        base_detail
    };

    let color = if q.est_blocks <= 1 {
        "#9fd0b6"
    } else if q.est_blocks <= 6 {
        "#a0c4de"
    } else if q.est_blocks <= 24 {
        "#f7931a"
    } else {
        "#cbd5e1"
    };
    (primary, detail, color)
}

fn short_txid(txid: &str) -> String {
    if txid.len() > 24 {
        if let (Some(prefix), Some(suffix)) =
            (txid.get(..12), txid.get(txid.len() - 8..))
        {
            return format!("{prefix}...{suffix}");
        }
    }
    txid.to_string()
}

/// UTF-8 safe shortening for long Bitcoin addresses inside the collapsible
/// Inputs & Outputs preview; leaves short script labels (`OP_RETURN`,
/// `Coinbase`, `Taproot`) intact.
fn short_io_label(label: &str) -> String {
    if label.len() > 22 {
        if let (Some(prefix), Some(suffix)) =
            (label.get(..10), label.get(label.len() - 6..))
        {
            return format!("{prefix}\u{2026}{suffix}");
        }
    }
    label.to_string()
}

fn pinned_timestamp_display(
    status: &PinnedTxStatus,
    first_seen: u64,
    block_time: Option<u64>,
    deep_loading: bool,
) -> (&'static str, String, &'static str) {
    if first_seen > 0 {
        return (
            "First Observed",
            format_first_seen(first_seen),
            "Time this node first saw the transaction enter the mempool",
        );
    }
    match status {
        PinnedTxStatus::Confirmed { .. } => {
            let value = match block_time.filter(|&ts| ts > 0) {
                Some(ts) => format_first_seen(ts),
                None if deep_loading => "Loading...".to_string(),
                None => "--".to_string(),
            };
            (
                "Confirmed At",
                value,
                "Block timestamp of the confirming block",
            )
        }
        PinnedTxStatus::Replaced { replaced_at, .. } => {
            let value = match replaced_at.filter(|&ts| ts > 0) {
                Some(ts) => format_first_seen(ts),
                None => "--".to_string(),
            };
            (
                "Replaced At",
                value,
                "Time this transaction was replaced by a higher-fee RBF spend",
            )
        }
        PinnedTxStatus::Unconfirmed | PinnedTxStatus::Removed => (
            "First Observed",
            "Pre-session".to_string(),
            "Already in mempool before this session (arrival time unknown)",
        ),
    }
}

fn format_first_seen(ts: u64) -> String {
    if ts == 0 {
        return "Pre-session".to_string();
    }
    #[cfg(feature = "hydrate")]
    {
        const MONTHS: [&str; 12] = [
            "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep",
            "Oct", "Nov", "Dec",
        ];
        let now = leptos::web_sys::js_sys::Date::new_0();
        let now_secs = (now.get_time() / 1000.0).max(0.0) as u64;
        let date = leptos::web_sys::js_sys::Date::new(&JsValue::from_f64(
            (ts as f64) * 1000.0,
        ));
        let same_local_year = date.get_full_year() == now.get_full_year();
        let same_local_day = same_local_year
            && date.get_month() == now.get_month()
            && date.get_date() == now.get_date();
        let older_than_18h = now_secs.saturating_sub(ts) > 18 * 3600;
        let month = MONTHS
            .get(date.get_month() as usize)
            .copied()
            .unwrap_or("???");
        if !same_local_year {
            format!("{month} {}, {}", date.get_date(), date.get_full_year())
        } else if !same_local_day || older_than_18h {
            format!(
                "{month} {}, {:02}:{:02}:{:02}",
                date.get_date(),
                date.get_hours(),
                date.get_minutes(),
                date.get_seconds()
            )
        } else {
            format!(
                "{:02}:{:02}:{:02}",
                date.get_hours(),
                date.get_minutes(),
                date.get_seconds()
            )
        }
    }
    #[cfg(not(feature = "hydrate"))]
    {
        let now_ts = chrono::Utc::now().timestamp().max(0) as u64;
        format_first_seen_utc(ts, now_ts)
    }
}

#[cfg(not(feature = "hydrate"))]
fn format_first_seen_utc(ts: u64, now_ts: u64) -> String {
    if ts == 0 {
        return "Pre-session".to_string();
    }
    let Some(dt) = chrono::DateTime::from_timestamp(ts as i64, 0) else {
        return "Pre-session".to_string();
    };
    let now_dt = chrono::DateTime::from_timestamp(now_ts as i64, 0);
    let same_year = now_dt.is_some_and(|n| {
        chrono::Datelike::year(&dt) == chrono::Datelike::year(&n)
    });
    let same_day = now_dt.is_some_and(|n| dt.date_naive() == n.date_naive());
    let older_than_18h = now_ts.saturating_sub(ts) > 18 * 3600;
    if !same_year {
        dt.format("%b %-d, %Y").to_string()
    } else if !same_day || older_than_18h {
        dt.format("%b %-d, %H:%M:%S UTC").to_string()
    } else {
        dt.format("%H:%M:%S UTC").to_string()
    }
}

/// Colour, label and explanation for the liveness badge.
///
/// **Worst-known state wins**, because a reader needs the most severe reason
/// the numbers might be wrong, not the first one that happens to match.
///
/// Pure, and separate from the signals that call it, so the precedence can be
/// tested without a reactive runtime. The two inputs are independent
/// failures: `conn` is the browser's SSE stream, `node_stale` is whether the
/// server fell back to a cached RPC value. On 2026-10-23 the node lost its
/// peers for hours while the stream stayed healthy, and the badge read LIVE
/// over data that had stopped moving, because only the first input was
/// consulted.
fn status_for(
    conn: &str,
    node_stale: bool,
) -> (&'static str, &'static str, &'static str) {
    match conn {
        "disconnected" => (
            "#d47878",
            "RECONNECTING",
            "The live connection to this site dropped and is retrying. The chart holds its last known state until it comes back.",
        ),
        "stale" => (
            "#f7931a",
            "STALE",
            "The live connection is open but has gone quiet. Nothing new has arrived for a while.",
        ),
        // Named apart from the stream's own staleness: the stream is fine
        // here, and knowing which link broke is the difference between
        // waiting and going to look at the node.
        _ if node_stale => (
            "#f7931a",
            "NODE STALE",
            "The connection is fine, but the Bitcoin node behind it did not answer, so these figures are the last values it gave and may be out of date.",
        ),
        "syncing" => (
            "#6897b8",
            "SYNCING",
            "Syncing mempool snapshot from this site's Bitcoin node.",
        ),
        "partial" => (
            "#f7931a",
            "PARTIAL",
            "Live stream connected, but mempool coverage is currently partial while syncing with the node.",
        ),
        _ => ("#6eaa8b", "LIVE", "Live from this site's own Bitcoin node."),
    }
}

#[cfg(test)]
mod tests {
    use super::{
        blocks_to_json, blocks_to_json_with_parent, compute_network_pulse,
        compute_recent_avg_block_secs, format_mempool_summary,
        record_recent_block_pair, status_for, MempoolDisplay,
    };
    use crate::stats::types::{
        BlockSummary, LiveBlockchain, LiveMempool, LiveNetwork, LiveStats,
    };

    fn sample_live_stats(
        mempool_size: u64,
        mempool_bytes: u64,
        mempool_available: bool,
        stale: bool,
        hashrate: f64,
    ) -> LiveStats {
        LiveStats {
            blockchain: LiveBlockchain {
                blocks: 900_000,
                chain: "main".to_string(),
                difficulty: 100.0,
                verification_progress: 1.0,
                size_on_disk: 0,
                bestblockhash: String::new(),
                time: 1_700_000_000,
            },
            mempool: LiveMempool {
                size: mempool_size,
                bytes: mempool_bytes,
                usage: 0,
                total_fee: 0.0,
                maxmempool: 300_000_000,
                mempoolminfee: 0.00001,
                tx_per_sec: None,
            },
            next_block_fee: 2.0,
            hour_fee: 1.5,
            network: LiveNetwork {
                price_usd: 100_000.0,
                sats_per_dollar: 1_000,
                market_cap_usd: 0.0,
                total_supply: 19_000_000.0,
                max_supply: 21_000_000.0,
                percent_issued: 90.0,
                utxo_count: 0,
                chain_size_gb: 0.0,
                hashrate,
            },
            stale,
            mempool_available,
        }
    }

    /// The source of this file, for the wiring guard below.
    const SELF: &str = include_str!("heartbeat.rs");

    /// `node_stale` must actually come from `LiveStats.stale`.
    ///
    /// The tests above prove `status_for` decides correctly once told the
    /// node is behind. They cannot prove anything tells it: replacing the
    /// signal's body with `false` leaves every one of them passing, which is
    /// precisely the shape of a guard that watches the wrong half.
    ///
    /// Source-read because the alternative is a reactive runtime and a
    /// server-function round trip to assert one field reaches one closure.
    /// Scoped above `mod tests` so this test's own prose cannot satisfy it.
    #[test]
    fn the_badge_reads_the_servers_own_staleness_flag() {
        let code = &SELF[..SELF.find("\n#[cfg(test)]").unwrap_or(SELF.len())];
        let site = code
            .find("let node_stale =")
            .expect("the node_stale binding is gone");
        // Bounded by the binding's own closing brace rather than a fixed
        // width, which went stale the moment the body grew a comment.
        //
        // **Comments stripped.** The body explains why `connected` is part
        // of the predicate, so asserting on the raw text passed even with
        // `connected` deleted from the code: the guard was reading its own
        // justification.
        let body: String = {
            let end = code[site..]
                .find("});")
                .map(|e| site + e + 3)
                .unwrap_or(code.len());
            code[site..end]
                .lines()
                .map(|l| l.split("//").next().unwrap_or(""))
                .collect::<Vec<_>>()
                .join(" ")
        };
        assert!(
            body.contains("cached_live") && body.contains("stale"),
            "node_stale no longer reads LiveStats.stale, so the badge cannot \
             know the node is behind however well it decides: {body}"
        );
        // The banner above this page already renders on `!connected ||
        // stale`. The badge must use both halves or the two can disagree,
        // which is the state this change exists to end.
        // Without the first-paint guard, `connected` starts false and every
        // initial render accuses the node of being down. The banner carries
        // the same suppression; this badge rendered NODE STALE in SSR until
        // it did too.
        assert!(
            body.contains("is_none()"),
            "the first-paint suppression is gone, so every page load will \
             open by claiming the node is not responding: {body}"
        );
        assert!(
            body.contains("connected"),
            "the badge dropped the `connected` half of the predicate, so it \
             can now read LIVE under the banner that says otherwise: {body}"
        );
        assert!(
            code.contains("status_for(&conn_state.get(), node_stale.get())"),
            "the badge signals no longer pass node_stale to status_for, so \
             the second input is ignored"
        );
    }

    /// A healthy stream over a silent node must not read LIVE.
    ///
    /// This is the case that shipped: `conn` is "live" because the browser's
    /// SSE stream is open and the server is answering it, while the node
    /// behind the server has stopped returning fresh data. Both inputs have
    /// to be consulted, and the node's state has to win.
    #[test]
    fn a_healthy_stream_over_a_stale_node_says_so() {
        let (colour, label, tip) = status_for("live", true);
        assert_eq!(
            label, "NODE STALE",
            "a live stream over a stale node read {label:?}, which tells a \
             reader the figures are current when they are not"
        );
        assert_ne!(colour, "#6eaa8b", "sage is the all-clear colour");
        assert!(
            tip.contains("node"),
            "the explanation must name the node, or a reader cannot tell \
             this from a dropped connection: {tip}"
        );
    }

    /// The all-clear requires both halves to be healthy.
    #[test]
    fn live_means_both_the_stream_and_the_node_are_fine() {
        assert_eq!(status_for("live", false).1, "LIVE");
        assert_eq!(status_for("live", false).0, "#6eaa8b");
    }

    /// A dropped stream outranks a stale node: with nothing arriving, the
    /// node's state is unknowable and the reader's action is different.
    #[test]
    fn the_worst_known_state_wins() {
        assert_eq!(status_for("disconnected", true).1, "RECONNECTING");
        assert_eq!(status_for("disconnected", false).1, "RECONNECTING");
        assert_eq!(status_for("stale", true).1, "STALE");
    }

    /// Every state explains itself, and no two share wording.
    #[test]
    fn each_state_carries_its_own_explanation() {
        let tips: Vec<&str> = [
            ("live", false),
            ("live", true),
            ("syncing", false),
            ("partial", false),
            ("stale", false),
            ("disconnected", false),
        ]
        .iter()
        .map(|(c, n)| status_for(c, *n).2)
        .collect();
        for t in &tips {
            assert!(t.len() > 30, "a badge with no usable explanation: {t}");
        }
        let mut uniq = tips.clone();
        uniq.sort_unstable();
        uniq.dedup();
        assert_eq!(uniq.len(), tips.len(), "two states share an explanation");
    }

    #[test]
    fn syncing_and_partial_status_precedence() {
        let (sync_col, sync_lbl, sync_tip) = status_for("syncing", false);
        assert_eq!(sync_col, "#6897b8");
        assert_eq!(sync_lbl, "SYNCING");
        assert!(sync_tip.contains("snapshot"));
        // Stale node outranks syncing and partial coverage.
        assert_eq!(status_for("syncing", true).1, "NODE STALE");

        let (part_col, part_lbl, part_tip) = status_for("partial", false);
        assert_eq!(part_col, "#f7931a");
        assert_eq!(part_lbl, "PARTIAL");
        assert!(part_tip.contains("partial"));
        assert_eq!(status_for("partial", true).1, "NODE STALE");
    }

    #[cfg(not(feature = "hydrate"))]
    #[test]
    fn format_first_seen_includes_short_date_when_older_than_today_or_18h() {
        use super::{format_first_seen_utc, pinned_timestamp_display};
        use crate::stats::heartbeat_client::PinnedTxStatus;
        // 2026-11-20 20:00:00 UTC
        let now = chrono::NaiveDate::from_ymd_opt(2026, 11, 20)
            .unwrap()
            .and_hms_opt(20, 0, 0)
            .unwrap()
            .and_utc()
            .timestamp() as u64;
        assert_eq!(format_first_seen_utc(0, now), "Pre-session");
        // Same day, 2 hours earlier -> bare time.
        let recent = now - 2 * 3600;
        assert_eq!(format_first_seen_utc(recent, now), "18:00:00 UTC");
        // Same day, 19 hours earlier (> 18h) -> includes short date.
        let older_same_day = now - 19 * 3600;
        assert_eq!(
            format_first_seen_utc(older_same_day, now),
            "Nov 20, 01:00:00 UTC"
        );
        // Previous day, 16:04:12 UTC -> includes short date.
        let prev_day = chrono::NaiveDate::from_ymd_opt(2026, 11, 19)
            .unwrap()
            .and_hms_opt(16, 4, 12)
            .unwrap()
            .and_utc()
            .timestamp() as u64;
        assert_eq!(
            format_first_seen_utc(prev_day, now),
            "Nov 19, 16:04:12 UTC"
        );
        // Different year -> includes 4-digit year.
        let genesis = 1_231_006_505;
        assert_eq!(format_first_seen_utc(genesis, now), "Jan 3, 2009");

        // Confirmed tx without mempool first_seen displays "Confirmed At"
        // with the block timestamp instead of "Already waiting (time unknown)".
        let confirmed = PinnedTxStatus::Confirmed {
            block_hash: "00".repeat(32),
            block_height: 979_426,
        };
        let (lbl, val, _) =
            pinned_timestamp_display(&confirmed, 0, Some(genesis), false);
        assert_eq!(lbl, "Confirmed At");
        assert_eq!(val, "Jan 3, 2009");

        let (lbl_loading, val_loading, _) =
            pinned_timestamp_display(&confirmed, 0, None, true);
        assert_eq!(lbl_loading, "Confirmed At");
        assert_eq!(val_loading, "Loading...");

        let (lbl_unconf, val_unconf, _) = pinned_timestamp_display(
            &PinnedTxStatus::Unconfirmed,
            0,
            None,
            false,
        );
        assert_eq!(lbl_unconf, "First Observed");
        assert_eq!(val_unconf, "Pre-session");
    }

    #[test]
    fn mempool_summary_none_renders_unavailable() {
        assert_eq!(
            format_mempool_summary(None),
            MempoolDisplay {
                bar: "-- tx (-- vMB)".to_string(),
                tile_vmb: "--.-".to_string(),
                tile_tx_label: "-- tx in mempool".to_string(),
            }
        );
    }

    #[test]
    fn mempool_summary_positive_formats_count_and_vmb() {
        let live = sample_live_stats(12_345, 4_260_000, true, false, 600e18);
        assert_eq!(
            format_mempool_summary(Some(&live)),
            MempoolDisplay {
                bar: "12,345 tx (4.3 vMB)".to_string(),
                tile_vmb: "4.3".to_string(),
                tile_tx_label: "12,345 tx in mempool".to_string(),
            }
        );
    }

    #[test]
    fn mempool_summary_verified_zero_clears_prior_positive() {
        let positive = sample_live_stats(5_432, 2_100_000, true, false, 600e18);
        let before = format_mempool_summary(Some(&positive));
        assert_eq!(before.bar, "5,432 tx (2.1 vMB)");
        assert_eq!(before.tile_vmb, "2.1");
        assert_eq!(before.tile_tx_label, "5,432 tx in mempool");

        let empty = sample_live_stats(0, 0, true, false, 0.0);
        assert_eq!(
            format_mempool_summary(Some(&empty)),
            MempoolDisplay {
                bar: "0 tx (0.0 vMB)".to_string(),
                tile_vmb: "0.0".to_string(),
                tile_tx_label: "0 tx in mempool".to_string(),
            }
        );
    }

    #[test]
    fn mempool_summary_rpc_failure_never_renders_fake_zero() {
        // Even when other RPCs succeeded (hashrate > 0), a failed
        // getmempoolinfo must render unavailable rather than 0.
        let failed = sample_live_stats(0, 0, false, true, 650e18);
        assert_eq!(
            format_mempool_summary(Some(&failed)),
            MempoolDisplay {
                bar: "-- tx (-- vMB)".to_string(),
                tile_vmb: "--.-".to_string(),
                tile_tx_label: "-- tx in mempool".to_string(),
            }
        );
    }

    #[test]
    fn mempool_summary_stale_cached_observation_retains_last_valid_totals() {
        let stale_cached =
            sample_live_stats(8_500, 3_400_000, true, true, 620e18);
        assert_eq!(
            format_mempool_summary(Some(&stale_cached)),
            MempoolDisplay {
                bar: "8,500 tx (3.4 vMB)".to_string(),
                tile_vmb: "3.4".to_string(),
                tile_tx_label: "8,500 tx in mempool".to_string(),
            }
        );
    }

    #[test]
    fn bar_and_temperature_tile_share_format_mempool_summary_without_sse_override(
    ) {
        let code = &SELF[..SELF.find("\n#[cfg(test)]").unwrap_or(SELF.len())];
        assert!(
            !code.contains("get_heartbeat_mempool_stats"),
            "SSE timeline mempool count override must stay removed"
        );
        assert!(
            code.contains("format_mempool_summary(cached_live.get().as_ref())"),
            "mempool summary must derive from LiveStats via format_mempool_summary"
        );
        assert!(
            code.contains("mempool_summary.get().bar")
                && code.contains("mempool_summary.get().tile_vmb")
                && code.contains("mempool_summary.get().tile_tx_label"),
            "both bottom bar and Temperature tile must derive from the shared mempool_summary"
        );
    }

    fn sample_block(height: u64, hash: &str, timestamp: u64) -> BlockSummary {
        BlockSummary {
            height,
            hash: hash.to_string(),
            timestamp,
            tx_count: 2_500,
            size: 1_500_000,
            weight: 3_990_000,
            total_fees: 25_000_000,
            ..BlockSummary::default()
        }
    }

    #[test]
    fn blocks_to_json_includes_hash_and_exact_signed_inter_block_seconds() {
        let b0 = sample_block(100, "0000aaaa", 1_700_000_600);
        let b1 = sample_block(101, "0000bbbb", 1_700_000_900); // +300s
        let b2 = sample_block(102, "0000cccc", 1_700_000_900); // 0s
        let b3 = sample_block(103, "0000dddd", 1_700_000_850); // -50s (MTP-valid negative delta)
        let b4 = sample_block(105, "0000eeee", 1_700_001_500); // non-consecutive gap -> null

        let json = blocks_to_json(&[b0.clone(), b1, b2, b3, b4]);
        let parsed: Vec<serde_json::Value> =
            serde_json::from_str(&json).unwrap();
        assert_eq!(parsed.len(), 5);

        assert_eq!(parsed[0]["hash"].as_str(), Some("0000aaaa"));
        assert!(
            parsed[0]["inter_block_seconds"].is_null(),
            "first block with no parent must emit null, never fabricated 600"
        );
        assert_eq!(parsed[1]["hash"].as_str(), Some("0000bbbb"));
        assert_eq!(parsed[1]["inter_block_seconds"].as_i64(), Some(300));
        assert_eq!(parsed[2]["inter_block_seconds"].as_i64(), Some(0));
        assert_eq!(parsed[3]["inter_block_seconds"].as_i64(), Some(-50));
        assert!(parsed[4]["inter_block_seconds"].is_null());

        // Passing an immediate parent populates index 0 accurately.
        let parent = sample_block(99, "00009999", 1_700_000_180);
        let with_parent = blocks_to_json_with_parent(&[b0], Some(&parent));
        let parsed_parent: Vec<serde_json::Value> =
            serde_json::from_str(&with_parent).unwrap();
        assert_eq!(parsed_parent[0]["inter_block_seconds"].as_i64(), Some(420));
    }

    #[test]
    fn recent_block_pairs_and_average_handle_cadence_and_reorg() {
        let mut pairs = Vec::new();
        for i in 0..25u64 {
            record_recent_block_pair(
                &mut pairs,
                840_000 + i,
                1_700_000_000 + i * 600,
            );
        }
        assert_eq!(pairs.len(), 25);
        assert_eq!(compute_recent_avg_block_secs(&pairs), Some(600.0));

        // Reorg drops heights >= retracted height cleanly.
        record_recent_block_pair(
            &mut pairs,
            840_023,
            1_700_000_000 + 23 * 600 + 120,
        );
        assert_eq!(
            pairs.last(),
            Some(&(840_023, 1_700_000_000 + 23 * 600 + 120))
        );

        assert_eq!(compute_recent_avg_block_secs(&[]), None);
        assert_eq!(
            compute_recent_avg_block_secs(&[(840_000, 1_700_000_000)]),
            None
        );
    }

    #[test]
    fn network_pulse_diagnoses_stale_pending_drought_fees_backlog_quiet_and_unavailable(
    ) {
        // 1. Node Stale outranks everything.
        let stale = compute_network_pulse(
            true,
            true,
            50_000,
            150_000_000,
            80.0,
            10.0,
            3_600,
            Some(600.0),
            Some(10),
        );
        assert_eq!(stale.headline, "Node Stale");
        assert_eq!(stale.color, "#f7931a");

        // 2. Pending block >= 2s grace period triggers Block Received; < 2s does not.
        let pending = compute_network_pulse(
            false,
            true,
            12_000,
            8_000_000,
            2.0,
            1.0,
            5,
            Some(600.0),
            Some(4),
        );
        assert_eq!(pending.headline, "Block Received");
        assert_eq!(pending.color, "#6897b8");
        assert!(pending.summary.contains("4s ago"));

        let sub_grace = compute_network_pulse(
            false,
            true,
            12_000,
            8_000_000,
            2.0,
            1.0,
            1,
            Some(600.0),
            Some(1),
        );
        assert_ne!(sub_grace.headline, "Block Received");

        // 3. 50-minute drought with low fees -> Extended Drought.
        let drought = compute_network_pulse(
            false,
            true,
            15_000,
            12_000_000,
            2.0,
            1.0,
            3_000,
            Some(612.0),
            None,
        );
        assert_eq!(drought.headline, "Extended Drought");
        assert!(drought.summary.contains("50 minutes"));
        assert_eq!(drought.depth_pill, "~12 blks");
        assert_eq!(drought.cadence_pill, "10.2m / blk");
        assert_eq!(drought.fee_pill, "~2.0 sat/vB");

        // 4. High fees (>= 30 sat/vB).
        let high_fees = compute_network_pulse(
            false,
            true,
            40_000,
            45_000_000,
            42.5,
            5.0,
            300,
            Some(600.0),
            None,
        );
        assert_eq!(high_fees.headline, "High Fees");
        assert!(high_fees.summary.contains("42.5 sat/vB"));

        // 5. Large low-fee backlog (>= 20 vMB, next fee < 5).
        let backlog = compute_network_pulse(
            false,
            true,
            65_000,
            35_000_000,
            2.5,
            1.0,
            400,
            Some(600.0),
            None,
        );
        assert_eq!(backlog.headline, "Backlog Building");
        assert_eq!(backlog.depth_pill, "~35 blks");

        // 6. Quiet mempool (< 5 vMB, next fee <= 2).
        let quiet = compute_network_pulse(
            false,
            true,
            2_100,
            1_800_000,
            1.5,
            1.0,
            240,
            Some(580.0),
            None,
        );
        assert_eq!(quiet.headline, "Quiet");
        assert_eq!(quiet.depth_pill, "~2 blks");

        // 7. Unavailable mempool must NEVER show green Steady or Quiet.
        let unavail = compute_network_pulse(
            false,
            false,
            0,
            0,
            0.0,
            0.0,
            180,
            Some(600.0),
            None,
        );
        assert_eq!(unavail.headline, "Awaiting telemetry");
        assert_eq!(unavail.color, "#94a3b8");
        assert_eq!(unavail.depth_pill, "--");
        assert_eq!(unavail.fee_pill, "-- sat/vB");
        assert!(unavail
            .summary
            .contains("Mempool telemetry is temporarily unavailable"));
        assert!(!unavail.summary.contains("0 unconfirmed"));

        // 8. SSR / first-paint (no live stats yet) -> neutral Awaiting telemetry.
        let first_paint =
            compute_network_pulse(false, false, 0, 0, 0.0, 0.0, 0, None, None);
        assert_eq!(first_paint.headline, "Awaiting telemetry");
        assert_eq!(first_paint.color, "#94a3b8");
        assert_eq!(first_paint.summary, "Awaiting live node telemetry.");

        // 9. Block-timestamp drought/long-wait still surface while mempool is unavailable.
        let unavail_drought = compute_network_pulse(
            false,
            false,
            0,
            0,
            0.0,
            0.0,
            2_700,
            Some(600.0),
            None,
        );
        assert_eq!(unavail_drought.headline, "Extended Drought");
        assert_eq!(unavail_drought.color, "#d47878");

        let unavail_wait = compute_network_pulse(
            false,
            false,
            0,
            0,
            0.0,
            0.0,
            1_500,
            Some(600.0),
            None,
        );
        assert_eq!(unavail_wait.headline, "Long Wait");
        assert_eq!(unavail_wait.color, "#df7e48");
    }

    #[test]
    fn btc_per_kvb_to_sat_per_vb_converts_and_floors_consistently() {
        assert_eq!(super::btc_per_kvb_to_sat_per_vb(0.0), 0.0);
        assert_eq!(super::btc_per_kvb_to_sat_per_vb(-0.00001), 0.0);
        assert_eq!(super::btc_per_kvb_to_sat_per_vb(f64::NAN), 0.0);
        assert_eq!(super::btc_per_kvb_to_sat_per_vb(0.0000001), 0.1);
        assert_eq!(super::btc_per_kvb_to_sat_per_vb(0.000001), 0.1);
        assert_eq!(super::btc_per_kvb_to_sat_per_vb(0.00001), 1.0);
        assert_eq!(super::btc_per_kvb_to_sat_per_vb(0.0000256), 2.6);
    }

    #[test]
    fn blood_pressure_uses_next_block_and_one_hour_targets_with_fallbacks() {
        // Calm mainnet: 1.01 sat/vB next block & 1.01 sat/vB ~1h
        let (disp, label, color) =
            super::compute_blood_pressure(1.01, 1.01, 0.000001, true);
        assert_eq!(disp, "1.0 / 1.0");
        assert_eq!(label, "Normal \u{00b7} Low fee pressure");
        assert_eq!(color, "#6eaa8b");

        // Elevated fee market: next block spikes while 6-block sits lower
        let (disp, label, color) =
            super::compute_blood_pressure(28.4, 12.6, 0.000001, true);
        assert_eq!(disp, "28.4 / 12.6");
        assert_eq!(label, "Elevated \u{00b7} Moderate fee pressure");
        assert_eq!(color, "#f7931a");

        // High fee pressure
        let (disp, label, color) =
            super::compute_blood_pressure(75.0, 45.0, 0.00002, true);
        assert_eq!(disp, "75.0 / 45.0");
        assert_eq!(label, "High \u{00b7} High fee pressure");
        assert_eq!(color, "#df7e48");

        // Critical fee pressure
        let (disp, label, color) =
            super::compute_blood_pressure(140.0, 95.0, 0.00015, true);
        assert_eq!(disp, "140.0 / 95.0");
        assert_eq!(label, "Critical \u{00b7} Extreme fee pressure");
        assert_eq!(color, "#d47878");

        // Regtest / fresh node with no estimatesmartfee(6): falls back to mempoolminfee
        let (disp, label, color) =
            super::compute_blood_pressure(0.0, 0.0, 0.000001, true);
        assert_eq!(disp, "-- / 0.1");
        assert_eq!(label, "Normal \u{00b7} Low fee pressure");
        assert_eq!(color, "#6eaa8b");

        // Both fee estimates & mempool unavailable
        let (disp, label, color) =
            super::compute_blood_pressure(0.0, 0.0, 0.0, false);
        assert_eq!(disp, "-- / --");
        assert_eq!(label, "Awaiting fees");
        assert_eq!(color, "#94a3b8");
    }

    #[test]
    fn heartbeat_landmarks_dedupes_hall_of_fame_and_filters_cleanly() {
        let all = super::heartbeat_landmarks();
        assert!(all.len() >= 30, "expected >= 30 curated block landmarks");

        // Block heights are strictly unique (no duplicate #0 / #840,000 rows).
        let unique_heights: std::collections::HashSet<u64> =
            all.iter().map(|i| i.height).collect();
        assert_eq!(unique_heights.len(), all.len());

        // Covers every Hall of Fame category.
        for cat in [
            super::HofCategory::Milestones,
            super::HofCategory::Records,
            super::HofCategory::Protocol,
            super::HofCategory::Attacks,
            super::HofCategory::Oddities,
        ] {
            assert!(
                all.iter().any(|i| i.category == cat),
                "missing category {cat:?}"
            );
        }

        // Matches by height (with or without #/commas), year, title, and category.
        let highest_fee = all
            .iter()
            .find(|i| i.height == 409_008)
            .expect("highest fee block present");
        assert!(super::landmark_matches(highest_fee, None, "#409,008"));
        assert!(super::landmark_matches(highest_fee, None, "409008"));
        assert!(super::landmark_matches(highest_fee, None, "2016"));
        assert!(super::landmark_matches(
            highest_fee,
            Some(super::HofCategory::Records),
            "highest fee"
        ));
        assert!(!super::landmark_matches(
            highest_fee,
            Some(super::HofCategory::Attacks),
            ""
        ));
    }

    #[test]
    fn format_queue_position_formats_top_next_multi_block_and_unenriched() {
        use crate::stats::heartbeat_sync::QueuePosition;

        let (p, d, c) = super::format_queue_position(QueuePosition {
            txs_ahead: 0,
            vbytes_ahead: 0,
            est_blocks: 1,
            unenriched_count: 0,
        });
        assert_eq!(p, "~Next block");
        assert_eq!(d, "Top of mempool \u{00b7} no higher-fee txs ahead");
        assert_eq!(c, "#9fd0b6");

        let (p, d, c) = super::format_queue_position(QueuePosition {
            txs_ahead: 1,
            vbytes_ahead: 2_500,
            est_blocks: 1,
            unenriched_count: 2,
        });
        assert_eq!(p, "~Next block");
        assert_eq!(d, "<0.01 vMB of higher-fee txs ahead (1 tx)");
        assert_eq!(c, "#9fd0b6");

        let (_, d_many_un, _) = super::format_queue_position(QueuePosition {
            txs_ahead: 1,
            vbytes_ahead: 2_500,
            est_blocks: 1,
            unenriched_count: 250,
        });
        assert_eq!(
            d_many_un,
            "<0.01 vMB of higher-fee txs ahead (1 tx) \u{00b7} 250 fee-pending excluded"
        );

        let (p, d, c) = super::format_queue_position(QueuePosition {
            txs_ahead: 4_200,
            vbytes_ahead: 3_420_000,
            est_blocks: 4,
            unenriched_count: 0,
        });
        assert_eq!(p, "~4 blocks");
        assert_eq!(d, "3.42 vMB of higher-fee txs ahead (4,200 txs)");
        assert_eq!(c, "#a0c4de");

        let (p, d, c) = super::format_queue_position(QueuePosition {
            txs_ahead: 22_000,
            vbytes_ahead: 14_800_000,
            est_blocks: 15,
            unenriched_count: 0,
        });
        assert_eq!(p, "~15 blocks");
        assert_eq!(d, "14.80 vMB of higher-fee txs ahead (22,000 txs)");
        assert_eq!(c, "#f7931a");

        assert_eq!(super::short_io_label("OP_RETURN"), "OP_RETURN");
        assert_eq!(
            super::short_io_label("bc1qxy2kgdygjrsqtzq2n0yrf2493p83kkfjhx0wlh"),
            "bc1qxy2kgd\u{2026}hx0wlh"
        );

        let (_, _, c) = super::format_queue_position(QueuePosition {
            txs_ahead: 65_000,
            vbytes_ahead: 31_000_000,
            est_blocks: 32,
            unenriched_count: 0,
        });
        assert_eq!(c, "#cbd5e1");
    }

    #[test]
    fn v2_1_helpers_format_fee_bands_arrival_rate_and_mempool_ram() {
        use crate::stats::heartbeat_sync::FeeBandStat;

        assert_eq!(
            super::format_band_chip_metrics(FeeBandStat {
                tx_count: 0,
                vbytes: 0,
            }),
            ""
        );
        assert_eq!(
            super::format_band_chip_metrics(FeeBandStat {
                tx_count: 42,
                vbytes: 0,
            }),
            "42"
        );
        assert_eq!(
            super::format_band_chip_metrics(FeeBandStat {
                tx_count: 150,
                vbytes: 34_200,
            }),
            "150 \u{00b7} 34 kvB"
        );
        assert_eq!(
            super::format_band_chip_metrics(FeeBandStat {
                tx_count: 12_450,
                vbytes: 4_250_000,
            }),
            "12.4k \u{00b7} 4.2 vMB"
        );

        assert_eq!(super::format_arrival_rate(None), None);
        assert_eq!(super::format_arrival_rate(Some(f64::NAN)), None);
        assert_eq!(
            super::format_arrival_rate(Some(6.42)),
            Some("6.4 tx/s".to_string())
        );
        assert_eq!(
            super::format_arrival_rate(Some(124.7)),
            Some("125 tx/s".to_string())
        );

        assert_eq!(super::format_mempool_ram(None), None);
        let mut live = sample_live_stats(1_000, 1_000_000, true, false, 600.0);
        live.mempool.usage = 166_000_000;
        live.mempool.maxmempool = 300_000_000;
        live.mempool.mempoolminfee = 0.00001;
        let m1 = super::format_mempool_ram(Some(&live)).unwrap();
        assert!((m1.pct - 55.333).abs() < 0.1);
        assert_eq!(m1.color, "#6897b8");
        assert_eq!(m1.caption, "RAM 166 / 300 MB (55%)");

        // Elevated RAM (>= 75%) and raised min fee (> 1.05 sat/vB)
        live.mempool.usage = 240_000_000;
        live.mempool.mempoolminfee = 0.000024;
        let m2 = super::format_mempool_ram(Some(&live)).unwrap();
        assert_eq!(m2.color, "#f7931a");
        assert_eq!(
            m2.caption,
            "RAM 240 / 300 MB (80%) \u{00b7} Min 2.4 sat/vB"
        );

        // Critical RAM (>= 90%)
        live.mempool.usage = 285_000_000;
        let m3 = super::format_mempool_ram(Some(&live)).unwrap();
        assert_eq!(m3.color, "#d47878");

        // X-Ray honest coverage note, pill formatting & combined spotlight label
        let mut xr = crate::stats::heartbeat_sync::XRaySummary {
            total_txs: 10_000,
            meta_known_txs: 10_000,
            script_parsed_txs: 4_200,
            counts: [0; crate::stats::heartbeat_sync::XRAY_PILL_COUNT],
            notable_counts: [0;
                crate::stats::heartbeat_sync::XRAY_NOTABLE_SUB_COUNT],
            pkg_1p1c_count: 14,
            pkg_cpfp_count: 85,
            pkg_chain_count: 1_100,
        };
        xr.counts[0] = 6_500; // RBF: 65% of 10k meta_known
        xr.counts[7] = 420; // Runes: 10% of 4.2k script_parsed (NOT 4.2% of 10k!)
        xr.counts[11] = 1_200; // Packages: 12% of 10k meta_known
        assert_eq!(super::format_xray_chip_metrics(0, xr), "6.5k \u{00b7} 65%");
        assert_eq!(super::format_xray_chip_metrics(7, xr), "420 \u{00b7} 10%");
        assert_eq!(
            super::format_xray_chip_metrics(11, xr),
            "1.2k \u{00b7} 12%"
        );
        let (cov_badge, _) = super::format_xray_coverage_note(xr).unwrap();
        assert_eq!(cov_badge, "42% scripts inspected");
        xr.script_parsed_txs = 9_950;
        assert!(super::format_xray_coverage_note(xr).is_none());

        assert_eq!(
            super::format_active_spotlight_label(
                1 << 1,
                (1 << 5) | (1 << 4),
                Some(142),
            ),
            "Spotlight: < 1 + P2A + v3 / TRUC (142 txs)"
        );
        assert_eq!(
            super::format_active_spotlight_label(
                (1 << 2) | (1 << 3),
                0,
                Some(88),
            ),
            "Spotlight: 1\u{2013}2, 2\u{2013}5 (88 txs)"
        );
        assert_eq!(
            super::format_active_spotlight_label(
                (1 << 1) | (1 << 2) | (1 << 3),
                1 << 3,
                Some(19),
            ),
            "Spotlight: 3 fee bands + Taproot (19 txs)"
        );
        assert_eq!(
            super::format_active_spotlight_label(
                0,
                (1 << 5)
                    | crate::stats::heartbeat_sync::XRAY_PKG_BIT_ALL
                    | crate::stats::heartbeat_sync::XRAY_PKG_BIT_1P1C,
                Some(4),
            ),
            "Spotlight: v3 / TRUC + Packages: 1P1C (4 txs)"
        );
        assert_eq!(
            super::format_active_spotlight_label(
                0,
                crate::stats::heartbeat_sync::XRAY_PKG_BIT_ALL
                    | crate::stats::heartbeat_sync::XRAY_PKG_BIT_CPFP,
                Some(85),
            ),
            "Spotlight: Packages: CPFP (85 txs)"
        );
        assert_eq!(
            super::format_active_spotlight_label(
                0,
                crate::stats::heartbeat_sync::XRAY_NOTABLE_BIT_ALL
                    | crate::stats::heartbeat_sync::XRAY_NOTABLE_BIT_PQ,
                Some(3),
            ),
            "Spotlight: Notables: PQ Script (3 txs)"
        );
        assert_eq!(
            super::format_active_spotlight_label(
                1 << 2,
                crate::stats::heartbeat_sync::XRAY_NOTABLE_BIT_ALL
                    | crate::stats::heartbeat_sync::XRAY_NOTABLE_BIT_PQ
                    | crate::stats::heartbeat_sync::XRAY_NOTABLE_BIT_TAPSCRIPT_VM,
                Some(5),
            ),
            "Spotlight: 1\u{2013}2 + Notables: PQ Script, Tapscript VM (5 txs)"
        );
        assert_eq!(
            super::format_active_spotlight_label(
                0,
                crate::stats::heartbeat_sync::XRAY_NOTABLE_BIT_ALL
                    | crate::stats::heartbeat_sync::XRAY_NOTABLE_BIT_PQ
                    | crate::stats::heartbeat_sync::XRAY_NOTABLE_BIT_WHALE
                    | crate::stats::heartbeat_sync::XRAY_NOTABLE_BIT_DORMANT,
                Some(9),
            ),
            "Spotlight: Notables (3 types) (9 txs)"
        );
    }
}
