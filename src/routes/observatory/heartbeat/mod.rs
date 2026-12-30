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

mod js_interop;
mod landmarks_modal;
mod pinned_panel;
mod vitals;
mod xray_bar;

#[cfg(test)]
mod tests;

use leptos::prelude::*;
use leptos_meta::*;

use crate::routes::observatory::metric_tips::{self, MetricTip};
use js_interop::{
    destroy_heartbeat, get_heartbeat_recent_blocks, get_heartbeat_vitals,
    push_heartbeat_blocks, render_rhythm_strip, show_block_detail_js,
    update_heartbeat_live,
};
#[cfg(feature = "hydrate")]
use js_interop::{
    destroy_heartbeat_canvas, ensure_heartbeat_module_ready,
    get_heartbeat_connection_state, get_heartbeat_latest_block, init_heartbeat,
    open_tx_anatomy_when_ready, set_heartbeat_landmarks,
};
use landmarks_modal::{render_landmarks_modal, LandmarksModalProps};
#[cfg(all(test, not(feature = "hydrate")))]
use pinned_panel::format_first_seen_utc;
#[cfg(test)]
use pinned_panel::{
    format_queue_position, pinned_timestamp_display, short_io_label,
};
use pinned_panel::{render_pinned_tx_drawer, PinnedDrawerProps};
use vitals::{
    blocks_to_json, blocks_to_json_with_parent, btc_per_kvb_to_sat_per_vb,
    compute_blood_pressure, compute_network_pulse,
    compute_recent_avg_block_secs, format_arrival_rate, format_mempool_ram,
    format_mempool_summary, heartbeat_landmarks, parse_vitals_json,
    record_recent_block_pair, status_for, VitalTile, BRADYCARDIA_THRESHOLD,
    RETARGET_PERIOD, TACHYCARDIA_THRESHOLD,
};
#[cfg(feature = "hydrate")]
use vitals::{extract_json_f64, landmarks_to_json};
#[cfg(test)]
use vitals::{landmark_matches, MempoolDisplay};
#[cfg(test)]
use xray_bar::{
    any_selected_block_contested, format_active_spotlight_label,
    format_band_chip_parts, format_block_mask_label,
    format_next_block_chip_metrics, format_next_block_tooltip,
    format_upcoming_block_tooltip, format_xray_chip_metrics,
    format_xray_coverage_note,
};
use xray_bar::{
    available_block_mask, format_projection_rate, render_desktop_fee_strip,
    render_spotlight_hud, SpotlightHudProps,
};

use crate::stats::block_projection::NextBlockHudSummary;
#[cfg(feature = "hydrate")]
use crate::stats::heartbeat_client::{
    abort_early_snapshot_prefetch, parse_initial_search_param,
    prefetch_heartbeat_snapshot, wants_anatomy_from_search, HeartbeatClient,
    HeartbeatClientSignals, InitialSearchParam,
};
use crate::stats::heartbeat_client::{
    hb_v2_exit_history_mode, hb_v2_focus_pending_slot,
    hb_v2_is_pending_slot_offscreen, hb_v2_set_pinned_lineage,
    hb_v2_set_spotlight_filter, HistoryModeInfo, PendingBlockBanner,
    PinnedTxStatus, PinnedTxView,
};
use crate::stats::heartbeat_sync::{
    FeeBandSummary, QueuePosition, XRaySummary,
};
use crate::stats::types::{HofCategory, LiveStats};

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
    #[cfg_attr(not(feature = "hydrate"), allow(unused_variables))]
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
    let (lineage_focus, set_lineage_focus) = signal(false);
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
    // Mount liveness guard so async module loads & anatomy modal retries
    // cancel cleanly if the user navigates away mid-flight.
    let mount_alive = StoredValue::new(true);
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
            open_tx_anatomy_when_ready(p.txid, 0, mount_alive);
        }
    });
    // Sync pinned transaction's unconfirmed parent/child lineage onto the canvas
    // spotlight overlay (clears automatically when unpinned or confirmed, while
    // keeping Focus Chain intact across sibling-hop clicks during deep fetch).
    let last_lineage_family: StoredValue<std::collections::HashSet<String>> =
        StoredValue::new(std::collections::HashSet::new());
    Effect::new(move |_| {
        let direct_only = lineage_direct_only.get();
        let focus_mode = lineage_focus.get();
        match pinned_tx.get() {
            Some(ref p) if matches!(p.status, PinnedTxStatus::Unconfirmed) => {
                let in_prev_family =
                    last_lineage_family.with_value(|f| f.contains(&p.txid));
                if let Some(lin) =
                    p.deep.as_ref().and_then(|d| d.lineage.as_ref())
                {
                    let effective_focus = if focus_mode && !in_prev_family {
                        set_lineage_focus.set(false);
                        false
                    } else {
                        focus_mode
                    };
                    last_lineage_family.update_value(|f| {
                        f.clear();
                        f.insert(p.txid.clone());
                        f.extend(lin.parents.iter().cloned());
                        f.extend(lin.children.iter().cloned());
                        f.extend(lin.ancestors.iter().cloned());
                        f.extend(lin.descendants.iter().cloned());
                    });
                    let payload = serde_json::json!({
                        "pinned": p.txid,
                        "parents": lin.parents,
                        "children": lin.children,
                        "ancestors": lin.ancestors,
                        "descendants": lin.descendants,
                        "edges": lin.edges,
                        "directOnly": direct_only,
                        "focusMode": effective_focus,
                    });
                    if let Ok(s) = serde_json::to_string(&payload) {
                        hb_v2_set_pinned_lineage(Some(&s));
                    } else {
                        hb_v2_set_pinned_lineage(None);
                    }
                } else if p.deep_loading && in_prev_family {
                    // Walking a sibling hop inside the same package: keep the
                    // re-rooted canvas constellation visible until fresh deep
                    // details arrive so Focus Chain never flickers out.
                } else {
                    if focus_mode {
                        set_lineage_focus.set(false);
                    }
                    last_lineage_family.update_value(|f| f.clear());
                    hb_v2_set_pinned_lineage(None);
                }
            }
            _ => {
                if focus_mode {
                    set_lineage_focus.set(false);
                }
                last_lineage_family.update_value(|f| f.clear());
                hb_v2_set_pinned_lineage(None);
            }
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
    #[cfg_attr(not(feature = "hydrate"), allow(unused_variables))]
    let (next_block_proj, set_next_block_proj) =
        signal(Option::<NextBlockHudSummary>::None);
    // Mobile HUD tab (0 = Fee Bands, 1 = X-Ray); desktop always shows the slim
    // Fee Bands strip below the canvas and opens the upward tray for X-Ray.
    // Mobile spotlight HUD tab: `2` = Projected Blocks, `0` = Fee Bands, `1` = X-Ray.
    let (spotlight_tab, set_spotlight_tab) = signal(2u8);
    let (spotlight_drawer_open, set_spotlight_drawer_open) = signal(false);
    // Composable 9-bit fee-band mask (OR union across toggled fee ranges) +
    // 26-bit X-Ray mask (AND intersection across top-level pills) + 4-bit
    // projected-block mask (`+1..=+4`, OR union across blocks, AND with bands/X-Ray).
    let (spotlight_band_mask, set_spotlight_band_mask) = signal(0u16);
    let (spotlight_xray, set_spotlight_xray) = signal(0u32);
    let (spotlight_block_mask, set_spotlight_block_mask) = signal(0u8);
    #[cfg_attr(not(feature = "hydrate"), allow(unused_variables))]
    let (spotlight_match_count, set_spotlight_match_count) =
        signal(Option::<u64>::None);
    let (spotlight_step_pos, set_spotlight_step_pos) =
        signal(Option::<(String, usize, usize)>::None);
    Effect::new(move || {
        let _ = (
            spotlight_band_mask.get(),
            spotlight_xray.get(),
            spotlight_block_mask.get(),
        );
        set_spotlight_step_pos.set(None);
    });
    Effect::new(move || {
        if spotlight_match_count.get() == Some(0)
            && spotlight_step_pos.get_untracked().is_some()
        {
            set_spotlight_step_pos.set(None);
        }
    });
    #[cfg_attr(not(feature = "hydrate"), allow(unused_variables))]
    let (arrival_rate, set_arrival_rate) = signal(Option::<f64>::None);
    let (io_expanded, set_io_expanded) = signal(false);
    let (tx_panel_collapsed, set_tx_panel_collapsed) = signal(false);
    let (copied_io, set_copied_io) = signal(Option::<String>::None);
    let (last_io_txid, set_last_io_txid) = signal(Option::<String>::None);
    Effect::new(move || {
        let pinned = pinned_tx.get();
        let cur = pinned.as_ref().map(|t| t.txid.clone());
        let is_unconfirmed = pinned
            .as_ref()
            .is_some_and(|t| matches!(t.status, PinnedTxStatus::Unconfirmed));
        if let Some((step_txid, _, _)) = spotlight_step_pos.get_untracked() {
            if !is_unconfirmed || cur.as_deref() != Some(step_txid.as_str()) {
                set_spotlight_step_pos.set(None);
            }
        }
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

    // Prune any selected upcoming block bit (+2..+4) that disappears when the
    // mempool drains below that block horizon or during a server-restart resync
    // where `next_block_proj` temporarily resets to `None` (keeping bit 0 for
    // the always-visible Next Block button). Uses `.with(...)` for zero clones.
    Effect::new(move || {
        let allowed = next_block_proj
            .with(|proj| proj.as_ref().map_or(0b0001, available_block_mask));
        let cur = spotlight_block_mask.get_untracked();
        let pruned = cur & allowed;
        if pruned != cur {
            set_spotlight_block_mask.set(pruned);
            let bands = spotlight_band_mask.get_untracked();
            let xray = spotlight_xray.get_untracked();
            #[cfg(feature = "hydrate")]
            if let Some(c) = hb_client.try_with_value(|c| c.clone()).flatten() {
                c.set_spotlight(bands, xray, pruned);
                return;
            }
            hb_v2_set_spotlight_filter(bands, xray, pruned);
        }
    });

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
    #[cfg_attr(not(feature = "hydrate"), allow(unused_variables))]
    let (canvas_ready, set_canvas_ready) = signal(false);
    let canvas_ref = NodeRef::<leptos::html::Canvas>::new();
    #[cfg(feature = "hydrate")]
    let (canvas_mount_tick, set_canvas_mount_tick) = signal(0u32);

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
    let period_start_height = Memo::new(move |_| {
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
            if period_start_ts.get_untracked() != Some((ps, ts)) {
                set_period_start_ts.set(Some((ps, ts)));
            }
        }
    });

    let (hb_module_ready, set_hb_module_ready) = signal(false);
    #[cfg(feature = "hydrate")]
    ensure_heartbeat_module_ready(
        mount_alive,
        move || {
            if mount_alive.try_with_value(|a| *a).unwrap_or(false) {
                let _ = set_hb_module_ready.try_set(true);
            }
        },
        move || {
            abort_early_snapshot_prefetch();
            if mount_alive.try_with_value(|a| *a).unwrap_or(false) {
                let _ = set_loading.try_set(false);
                let _ = set_conn_state.try_set("disconnected".to_string());
            }
        },
    );
    #[cfg(not(feature = "hydrate"))]
    let _ = (hb_module_ready, set_hb_module_ready);

    // Initialize canvas and start the v2 mirror client immediately once the
    // route-scoped `/js/heartbeat.js` module is ready — without blocking on
    // `initial_blocks` (144-block DB fetch), cutting ~300-600ms off cold TTI.
    let init_initialized = initialized.clone();
    Effect::new(move || {
        if init_initialized.get() {
            return;
        }
        #[cfg(feature = "hydrate")]
        if !hb_module_ready.get() {
            return;
        }
        #[cfg(not(feature = "hydrate"))]
        return;

        #[cfg(feature = "hydrate")]
        {
            let _ = canvas_mount_tick.get();
            let Some(canvas_el) = canvas_ref.get() else {
                return;
            };
            // On SPA navigations back to `/observatory/heartbeat` once
            // `/js/heartbeat.js` is already loaded, `hb_module_ready` flips
            // synchronously before `<Outlet/>` finishes attaching our new
            // `<canvas>` to `document` (or detaching a prior mount's canvas).
            // Defer one animation frame until this exact `<canvas>` owns
            // `#heartbeat-canvas` in the live DOM so `initHeartbeat` never
            // exits silently leaving a blank canvas.
            let canvas_dom: &leptos::web_sys::Element = canvas_el.as_ref();
            let attached_in_doc = canvas_el.is_connected()
                && leptos::prelude::document()
                    .get_element_by_id("heartbeat-canvas")
                    .is_some_and(|el| el == *canvas_dom);
            if !attached_in_doc || !init_heartbeat("heartbeat-canvas") {
                leptos::prelude::request_animation_frame(move || {
                    if mount_alive.try_with_value(|a| *a).unwrap_or(false) {
                        let _ = set_canvas_mount_tick
                            .try_update(|n| *n = n.wrapping_add(1));
                    }
                });
                return;
            }
            set_heartbeat_landmarks(&landmarks_to_json());
            init_initialized.set(true);
            set_canvas_ready.set(true);
            // Keep the loading overlay up briefly until the first v2 snapshot
            // frames the mempool (with a 2.5s fallback if the node is offline).
            leptos::prelude::set_timeout(
                move || {
                    let _ = set_loading.try_set(false);
                },
                std::time::Duration::from_millis(2500),
            );

            let raw_search = leptos::prelude::window()
                .location()
                .search()
                .unwrap_or_default();
            let wants_tree = raw_search
                .trim_start_matches('?')
                .split('&')
                .any(|pair| pair == "tree=1" || pair == "tree=true");
            let wants_anatomy = wants_anatomy_from_search(&raw_search);
            let initial_search_param = parse_initial_search_param(&raw_search);
            if let Some(ref param) = initial_search_param {
                match param {
                    InitialSearchParam::Tx(q) => {
                        set_search_query.set(q.clone());
                        if wants_tree {
                            set_auto_open_tree_txid.set(Some(q.clone()));
                        }
                        if wants_anatomy {
                            if q.len() == 64 {
                                open_tx_anatomy_when_ready(
                                    q.clone(),
                                    0,
                                    mount_alive,
                                );
                            } else {
                                set_auto_open_anatomy_txid.set(Some(q.clone()));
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
                set_next_block: set_next_block_proj,
                set_spotlight_match_count,
                set_arrival_rate,
            });
            hb_client.set_value(Some(client.clone()));
            client.start(initial_search_param);
            let early_bands = spotlight_band_mask.get_untracked();
            let early_xray = spotlight_xray.get_untracked();
            let early_blocks = spotlight_block_mask.get_untracked();
            if early_bands != 0 || early_xray != 0 || early_blocks != 0 {
                client.set_spotlight(early_bands, early_xray, early_blocks);
            }
        }
    });

    // Replay the 24h (144-block) SQLite history into the EKG timeline and
    // Rhythm Strip as soon as both `canvas_ready` and `initial_blocks` resolve
    // (prepends seamlessly to the left if the live snapshot landed first).
    let blocks_pushed = StoredValue::new(false);
    let init_last_height = last_height.clone();
    Effect::new(move || {
        if blocks_pushed.get_value() || !canvas_ready.get() {
            return;
        }
        let Some(blocks) = initial_blocks.get() else {
            return;
        };
        blocks_pushed.set_value(true);
        let blocks = blocks.clone();
        let live_height = cached_live
            .get_untracked()
            .map(|s| s.blockchain.blocks)
            .unwrap_or(0);

        if blocks.is_empty() {
            init_last_height.set(live_height);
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

            // Seed recent 25 block timestamps for Rust-computed 20-block average
            // cadence, preserving any newer live blocks that landed first.
            let tail_start = blocks.len().saturating_sub(25);
            let seeded_pairs: Vec<(u64, u64)> = blocks[tail_start..]
                .iter()
                .map(|b| (b.height, b.timestamp))
                .collect();
            set_recent_block_pairs.update(|pairs| {
                let mut merged = seeded_pairs;
                for &(h, t) in pairs.iter() {
                    if merged.last().is_none_or(|&(last_h, _)| h >= last_h) {
                        record_recent_block_pair(&mut merged, h, t);
                    }
                }
                *pairs = merged;
            });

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

            let replay_height = blocks.last().map(|b| b.height).unwrap_or(0);
            init_last_height.set(std::cmp::max(live_height, replay_height));

            // Prefer the merged JS recentBlocks list when live blocks already
            // arrived ahead of `initial_blocks`, so the Rhythm Strip never
            // regresses by dropping the newest live block.
            let merged_strip = get_heartbeat_recent_blocks();
            let strip_payload = if merged_strip.len() > 2 {
                merged_strip.as_str()
            } else {
                json.as_str()
            };
            render_rhythm_strip("rhythm-strip-canvas", strip_payload);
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

        if !canvas_ready.get_untracked() {
            return;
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
        // is already `Some`) push live vitals into JS immediately once mounted,
        // without invoking unloaded JS externs while `/js/heartbeat.js` loads
        // or after module load failure.
        let is_canvas_ready = canvas_ready.get();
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
        if is_canvas_ready {
            update_heartbeat_live(&live_json);
        }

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
        mount_alive.set_value(false);
        let _ = pkg_modal.heartbeat_pin_cb.try_set(None);
        let _ = pkg_modal.pinned_heartbeat_txid.try_set(None);
        #[cfg(feature = "hydrate")]
        {
            abort_early_snapshot_prefetch();
            let client = hb_client.try_update_value(|c| c.take()).flatten();
            if let Some(c) = client {
                c.destroy();
            }
        }
        if canvas_ready.get_untracked() {
            #[cfg(feature = "hydrate")]
            if let Some(canvas_el) = canvas_ref.get_untracked() {
                destroy_heartbeat_canvas(&canvas_el);
            } else {
                destroy_heartbeat();
            }
            #[cfg(not(feature = "hydrate"))]
            destroy_heartbeat();
        }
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

    // Immediately refetch LiveStats when SSE delivers a newer block than the
    // cached poll, so the bottom-left mempool count and Temperature tile drop
    // in lockstep with the block banner instead of waiting up to 6s + cache TTL.
    {
        let last_refetched_h = StoredValue::new(0u64);
        Effect::new(move || {
            let h = sse_height.get();
            if h == 0 {
                return;
            }
            let prev = last_refetched_h.get_value();
            if prev == 0 {
                last_refetched_h.set_value(h);
                return;
            }
            if h > prev {
                last_refetched_h.set_value(h);
                let live_behind = cached_live
                    .get_untracked()
                    .is_none_or(|l| l.blockchain.blocks < h);
                if live_behind {
                    live_resource.refetch();
                }
            }
        });
    }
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
                if !canvas_ready.get_untracked() {
                    return;
                }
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
                if js_cs == "stale" && (cur_cs == "live" || cur_cs == "partial")
                {
                    set_conn_state.set("stale".to_string());
                    stale_secs.set_value(1);
                } else if (js_cs == "live" || js_cs == "partial")
                    && cur_cs == "stale"
                {
                    set_conn_state.set(js_cs);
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

    // Check `pending_block` before reading `tick` so this derivation does not
    // subscribe to the 1s timer when no pending block banner is active.
    let pending_block_age = Signal::derive(move || {
        let pb = pending_block.get()?;
        let _ = tick.get();
        let now = chrono::Utc::now().timestamp().max(0) as u64;
        Some(now.saturating_sub(pb.received_at_client))
    });

    // Quantize elapsed block time to whole minutes for `network_pulse` (which
    // only displays whole minutes) so it doesn't clone `LiveStats` every 1s.
    let elapsed_block_mins = Memo::new(move |_| {
        elapsed_since_last_block.get().map(|s| s / 60).unwrap_or(0)
    });

    let avg_block_secs = Signal::derive(move || {
        compute_recent_avg_block_secs(&recent_block_pairs.get())
    });

    let network_pulse = Memo::new(move |_| {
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
            elapsed_block_mins.get().saturating_mul(60),
            avg_block_secs.get(),
            pending_block_age.get(),
        )
    });

    let fee_footer = Signal::derive(move || {
        let live = cached_live.get();
        next_block_proj
            .with(|p| format_next_block_footer_fee(p.as_ref(), live.as_ref()))
    });

    let pinned_drawer_props = PinnedDrawerProps {
        cached_live,
        pinned_tx,
        set_pinned_tx,
        pinned_queue,
        lineage_direct_only,
        set_lineage_direct_only,
        lineage_focus,
        set_lineage_focus,
        pkg_modal,
        expecting_lineage_txid,
        set_expecting_lineage_txid,
        set_search_feedback,
        copied_txid,
        set_copied_txid,
        copied_tx_link,
        set_copied_tx_link,
        spotlight_drawer_open,
        io_expanded,
        set_io_expanded,
        tx_panel_collapsed,
        set_tx_panel_collapsed,
        copied_io,
        set_copied_io,
        #[cfg(feature = "hydrate")]
        hb_client,
    };

    let spotlight_hud_props = SpotlightHudProps {
        fee_bands,
        xray_summary,
        next_block_proj,
        spotlight_tab,
        set_spotlight_tab,
        spotlight_drawer_open,
        set_spotlight_drawer_open,
        spotlight_band_mask,
        set_spotlight_band_mask,
        spotlight_xray,
        set_spotlight_xray,
        spotlight_block_mask,
        set_spotlight_block_mask,
        spotlight_match_count,
        spotlight_step_pos,
        set_spotlight_step_pos,
        #[cfg(feature = "hydrate")]
        hb_client,
    };

    let landmarks_modal_props = LandmarksModalProps {
        set_search_query,
        set_search_feedback,
        show_landmarks,
        set_show_landmarks,
        landmark_cat,
        set_landmark_cat,
        landmark_filter,
        set_landmark_filter,
        #[cfg(feature = "hydrate")]
        hb_client,
    };

    let requested_block = leptos_router::hooks::use_query_map()
        .get_untracked()
        .get("block")
        .and_then(|raw| raw.trim().parse::<u64>().ok())
        .filter(|&h| h <= i64::MAX as u64);

    let (
        page_title,
        meta_desc,
        social_title,
        social_desc,
        social_url,
        social_img,
    ) = if let Some(h) = requested_block {
        let pretty = crate::routes::observatory::helpers::format_number(h);
        (
                format!("Block #{pretty} | Heartbeat | We Hodl BTC"),
                format!("Bitcoin Block #{pretty} metrics: transactions, fees, median fee rate, and block weight verified from an archival node."),
                format!("Bitcoin Block #{pretty} | We Hodl BTC"),
                format!("Bitcoin Block #{pretty}: transactions, total fees, median fee rate, and weight utilization from an archival node."),
                format!("https://www.wehodlbtc.com/observatory/heartbeat?block={h}"),
                format!("https://www.wehodlbtc.com/api/stats/og/block/{h}.png"),
            )
    } else {
        (
                "Heartbeat: Live Bitcoin Mempool & Block EKG | We Hodl BTC".to_string(),
                "Live Bitcoin mempool and block EKG from an archival node: fee-banded mempool bricks, 13-filter X-Ray, and landmark blocks.".to_string(),
                "Heartbeat: Live Bitcoin Mempool & Block EKG | We Hodl BTC".to_string(),
                "Live Bitcoin mempool and block EKG from an archival node: fee-banded mempool bricks, 13-filter X-Ray, and landmark blocks.".to_string(),
                "https://www.wehodlbtc.com/observatory/heartbeat".to_string(),
                "https://www.wehodlbtc.com/img/og_heartbeat_v1.png".to_string(),
            )
    };

    view! {
        <Title text=page_title/>
        <Meta name="description" content=meta_desc/>
        <crate::extras::schema::SocialMeta
            title=social_title
            description=social_desc
            url=social_url
            image=social_img
        />
        <Link rel="canonical" href="https://www.wehodlbtc.com/observatory/heartbeat"/>
        <crate::extras::schema::StaticJsonLd doc=crate::extras::schema::static_docs::HEARTBEAT/>
        <crate::extras::schema::JsonLd data=crate::extras::schema::observatory_breadcrumbs(&[("Block Heartbeat", "")])/>
        <p class="sr-only">"Block Heartbeat is a real-time Bitcoin mempool and confirmed block EKG streamed from an archival Bitcoin Core node via ZMQ and Server-Sent Events. Features include a live 4-block (+1 through +4) package-aware upcoming-block projection spotlight, 13-filter Mempool X-Ray, composable fee-band layers, pinned transaction queue tracking, RBF replacement timelines, an interactive CPFP Package Tree Inspector, and a Landmark Blocks browser."</p>

        // On large screens (>1800px viewport) the whole heartbeat page breaks out
        // of the 1750px observatory container to ~95vw, centered on the viewport,
        // so the banner, EKG, vitals, rhythm strip and feed all align to one
        // impactful wide column. Below 1800px it's unchanged (fills the container).
        <div class="space-y-2.5 sm:space-y-3 relative min-[1800px]:w-[95vw] min-[1800px]:left-1/2 min-[1800px]:-translate-x-1/2">
            // Compact single-line header so the full EKG canvas + bottom controls
            // fit cleanly inside 13-14" laptop viewports without scrolling.
            <header class="hb-page-header flex flex-wrap items-baseline gap-x-3 gap-y-0.5">
                <div class="inline-flex items-center gap-2">
                    <h1 class="text-xl sm:text-2xl font-title font-semibold tracking-wide text-white leading-tight">
                        "Block Heartbeat"
                    </h1>
                    <MetricTip tip=metric_tips::HEARTBEAT_PAGE label="Block Heartbeat"/>
                </div>
                <p class="text-xs sm:text-sm text-white/70 leading-relaxed text-balance">
                    "A live EKG of Bitcoin \u{b7} spikes are blocks, bricks are transactions"
                </p>
            </header>

            // EKG Canvas card
            // Sleek 2-bar terminal layout on desktop (single top header + single
            // unified bottom bar) and compact 2-row top + 1-row controls on mobile,
            // maximizing vertical canvas space on both phones and 13-14" laptops.
            <div id="heartbeat-card" class="relative bg-[#0d2137] border border-white/10 rounded-2xl overflow-hidden flex flex-col max-sm:h-[calc(100dvh-134px)] max-sm:min-h-[400px] sm:h-[calc(100dvh-146px)] lg:h-[calc(100dvh-124px)] xl:h-[calc(100dvh-136px)] sm:min-h-[420px]">
                // Unified top header bar:
                // - lg+: 1 sleek row (LIVE + height | compact search + Landmarks | Last block + fullscreen)
                // - <lg: 2 clean rows (status/timer row + compact search/Landmarks row)
                <div class="hb-card-topbar flex flex-col lg:flex-row lg:items-center lg:justify-between gap-1.5 lg:gap-3 px-2.5 sm:px-3.5 py-1.5 sm:py-2 border-b border-white/10 bg-[#0a1929]/55 shrink-0">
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
                            <span
                                class="text-xs sm:text-sm text-safe-text font-mono font-semibold tabular-nums"
                                data-tip=metric_tips::BLOCK_HEIGHT.tip_text()
                                data-tip-href=metric_tips::BLOCK_HEIGHT.href.unwrap_or("")
                                data-tip-link=metric_tips::BLOCK_HEIGHT.link_label.unwrap_or("")
                            >
                                {block_height}
                            </span>
                        </div>
                        // Mobile/tablet timer + fullscreen sits right of status on row 1
                        <div class="flex lg:hidden items-center gap-2 text-[11px] sm:text-xs text-safe-text">
                            <span
                                class="truncate"
                                data-tip=metric_tips::HB_LAST_BLOCK_WAIT.tip_text()
                                data-tip-href=metric_tips::HB_LAST_BLOCK_WAIT.href.unwrap_or("")
                                data-tip-link=metric_tips::HB_LAST_BLOCK_WAIT.link_label.unwrap_or("")
                            >
                                <span class="hidden sm:inline text-white/55">"Last block: "</span>
                                <span class="font-mono tabular-nums">{time_since}</span>
                            </span>
                            <button
                                id="heartbeat-fullscreen-btn-mobile"
                                class="text-white/40 hover:text-safe-text transition-colors cursor-pointer hidden"
                                data-tip="Toggle fullscreen"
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
                                    data-tip="Clear search"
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
                            data-tip="Search by txid, #block height, or block hash"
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
                            data-tip="Browse curated historic Landmark Blocks (halvings, SegWit, Taproot, pizza, and more)"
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
                            data-tip="Toggle 13-filter Mempool X-Ray spotlight (combines with Projected Blocks & Fee Bands)"
                            class=move || {
                                let open = spotlight_drawer_open.get();
                                let active = spotlight_xray.get() != 0
                                    || spotlight_band_mask.get() != 0
                                    || spotlight_block_mask.get() != 0;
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
                        <span
                            class="truncate"
                            data-tip=metric_tips::HB_LAST_BLOCK_WAIT.tip_text()
                            data-tip-href=metric_tips::HB_LAST_BLOCK_WAIT.href.unwrap_or("")
                            data-tip-link=metric_tips::HB_LAST_BLOCK_WAIT.link_label.unwrap_or("")
                        >
                            <span class="text-white/75">"Last block: "</span>
                            <span class="font-mono tabular-nums">{time_since}</span>
                        </span>
                        // Fullscreen toggle: hidden on iOS where the API isn't supported
                        <button
                            id="heartbeat-fullscreen-btn"
                            class="text-white/40 hover:text-safe-text transition-colors cursor-pointer hidden"
                            data-tip="Toggle fullscreen"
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

                // Stage: pairs the flex canvas with the adaptive bottom tray.
                // Below 1280x920 (phones, tablets, 13-14" laptops), the tray docks
                // in flex flow beneath the canvas so the Pinned TX panel and X-Ray
                // HUD never obscure the EKG baseline, bricks, or tooltips. On tall
                // desktop monitors (>= 1280x920), CSS promotes the tray to an
                // absolute bottom overlay over the open space below the baseline.
                <div id="heartbeat-stage" class="relative flex-1 min-h-0 flex flex-col overflow-hidden">
                <div id="heartbeat-canvas-wrap" class="relative flex-1 min-h-0 touch-pan-y">
                    <canvas
                        id="heartbeat-canvas"
                        node_ref=canvas_ref
                        class="block absolute inset-0 w-full h-full touch-pan-y"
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

                </div>

                    // Adaptive bottom tray (Pinned TX Drawer + Mobile Active Pill + Spotlight HUD):
                    // docked in normal flex flow below the canvas on laptops/mobile, promoted to
                    // an absolute bottom overlay on tall desktop displays (>= 1280x920).
                    <div
                        id="heartbeat-bottom-tray"
                        class=move || {
                            if io_expanded.get()
                                && !tx_panel_collapsed.get()
                                && pinned_tx.with(|opt| opt.is_some())
                            {
                                "hb-bottom-tray hb-tray-io-open"
                            } else {
                                "hb-bottom-tray"
                            }
                        }
                    >
                        {render_pinned_tx_drawer(pinned_drawer_props)}
                        {render_spotlight_hud(spotlight_hud_props)}
                    </div>

                    // On-demand guide & shortcuts overlay (opened by the (i) button
                    // in the control dock; mounted on #heartbeat-stage so it covers
                    // both the canvas and any open docked drawer cleanly, and kept
                    // in SSR HTML with `hidden` toggled so click-to-dismiss hydrates).
                    <div
                        id="heartbeat-hint-overlay"
                        class=move || {
                            if show_hint.get() {
                                "absolute inset-0 z-40 flex items-center justify-center p-3 overflow-y-auto bg-[#0d2137]/90 cursor-pointer"
                            } else {
                                "hidden"
                            }
                        }
                        on:click=move |_| set_show_hint.set(false)
                    >
                            <div class="my-auto max-w-md w-full mx-4 bg-[#0a1a2e] border border-white/15 rounded-xl p-5 sm:p-6 shadow-2xl space-y-4 text-center">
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
                </div>

                {render_desktop_fee_strip(spotlight_hud_props)}

                // Unified bottom bar:
                // - lg+: 1 sleek row (mempool + tx/s | compact control dock | Next block fee)
                // - <lg: 1 clean single-row control strip + slim mempool/fee strip below
                <div class="hb-card-bottombar relative z-30 flex flex-col lg:flex-row lg:items-center lg:justify-between gap-1.5 lg:gap-3 px-2.5 sm:px-3.5 py-1.5 border-t border-white/10 bg-[#0a1929]/65 shrink-0">
                    // Mempool total + prominent live 60s tx/s badge (left on lg+, wraps cleanly on narrow phones)
                    <div class="order-2 lg:order-1 flex flex-wrap items-center justify-between lg:justify-start gap-x-2 gap-y-1 text-[11px] sm:text-xs lg:text-sm text-safe-text min-w-0">
                        <span class="whitespace-nowrap inline-flex items-center gap-1.5 sm:gap-2">
                            <span
                                class="font-mono tabular-nums"
                                data-tip=metric_tips::HB_MEMPOOL_SUMMARY.tip_text()
                                data-tip-href=metric_tips::HB_MEMPOOL_SUMMARY.href.unwrap_or("")
                                data-tip-link=metric_tips::HB_MEMPOOL_SUMMARY.link_label.unwrap_or("")
                            >
                                {mempool_display}
                            </span>
                            {move || format_arrival_rate(arrival_rate.get()).map(|rate_str| view! {
                                <span
                                    class="inline-flex items-center gap-1 sm:gap-1.5 px-1.5 sm:px-2 py-0.5 rounded-md bg-info-tint/10 border border-info-tint/30 text-[11px] sm:text-xs lg:text-sm font-mono font-bold tabular-nums text-info-text shadow-sm"
                                    data-tip=metric_tips::HB_ARRIVAL_RATE.tip_text()
                                    data-tip-href=metric_tips::HB_ARRIVAL_RATE.href.unwrap_or("")
                                    data-tip-link=metric_tips::HB_ARRIVAL_RATE.link_label.unwrap_or("")
                                >
                                    <span class="w-1.5 h-1.5 rounded-full bg-info animate-pulse shrink-0"></span>
                                    <span>{rate_str}</span>
                                </span>
                            })}
                        </span>
                        <span
                            class="lg:hidden whitespace-nowrap"
                            data-tip=move || fee_footer.get().1
                            data-tip-href="/faq#what-are-transaction-fees"
                            data-tip-link="Transaction fees in FAQ \u{2192}"
                        >
                            <span class="text-white/75">"Next: "</span>
                            <span class="font-mono tabular-nums">{move || fee_footer.get().0}</span>
                        </span>
                    </div>

                    // Single-row compact control dock (fits cleanly on 360px+ phones with zero orphan wrap)
                    <div class="order-1 lg:order-2 flex items-center justify-center">
                        <div class="flex items-center justify-center gap-1.5 sm:gap-2 max-w-full overflow-x-auto [scrollbar-width:none] sm:overflow-visible rounded-xl bg-[#0f263e] border border-white/25 px-2 sm:px-2.5 py-1 shadow-[0_4px_16px_rgba(0,0,0,0.45),inset_0_1px_0_rgba(255,255,255,0.10)]">
                            // Zoom cluster (click for 1.5x step, press-and-hold for smooth continuous zoom,
                            // click readout for logarithmic slider + presets popover)
                            <div id="heartbeat-zoom-cluster" class="relative flex items-center gap-0.5 rounded-lg bg-[#081726]/80 border border-white/12 p-0.5">
                                <button id="heartbeat-btn-zoom-out" type="button" aria-label="Zoom out (hold to glide)"
                                    data-tip="Zoom out (- · hold to glide)"
                                    data-tip-no-longpress=""
                                    class="relative w-6 h-6 sm:w-7 sm:h-7 shrink-0 rounded text-white/90 hover:bg-white/12 hover:text-white active:bg-white/20 transition-all cursor-pointer flex items-center justify-center select-none touch-none">
                                    <svg class="w-3.5 h-3.5" fill="none" stroke="currentColor" viewBox="0 0 24 24" stroke-width="2.3">
                                        <path stroke-linecap="round" stroke-linejoin="round" d="M5 12h14"/>
                                    </svg>
                                </button>
                                <button
                                    id="heartbeat-zoom-label"
                                    type="button"
                                    aria-haspopup="true"
                                    aria-expanded="false"
                                    aria-controls="heartbeat-zoom-popover"
                                    data-tip="Open zoom slider and quick presets"
                                    class="hidden sm:inline-flex items-center justify-center h-6 sm:h-7 px-1.5 min-w-[3.35rem] rounded text-xs font-semibold text-white/95 hover:text-white hover:bg-white/12 font-mono tabular-nums text-center select-none cursor-pointer transition-colors"
                                >
                                    "1.6x"
                                </button>
                                <button id="heartbeat-btn-zoom-in" type="button" aria-label="Zoom in (hold to glide)"
                                    data-tip="Zoom in (+ · hold to glide)"
                                    data-tip-no-longpress=""
                                    class="relative w-6 h-6 sm:w-7 sm:h-7 shrink-0 rounded text-white/90 hover:bg-white/12 hover:text-white active:bg-white/20 transition-all cursor-pointer flex items-center justify-center select-none touch-none">
                                    <svg class="w-3.5 h-3.5" fill="none" stroke="currentColor" viewBox="0 0 24 24" stroke-width="2.3">
                                        <path stroke-linecap="round" stroke-linejoin="round" d="M12 5v14M5 12h14"/>
                                    </svg>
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
                                <button aria-label="Previous block" data-tip="Jump to previous block (←)" onclick="handleControlClick('prev')"
                                    class="relative w-6 h-6 sm:w-7 sm:h-7 shrink-0 rounded text-white/90 hover:bg-white/12 hover:text-white transition-all cursor-pointer flex items-center justify-center">
                                    <svg class="w-3.5 h-3.5" fill="currentColor" viewBox="0 0 24 24">
                                        <path d="M6 6h2v12H6V6zm3.5 6l8.5 6V6l-8.5 6z"/>
                                    </svg>
                                </button>
                                <button id="heartbeat-btn-pause" aria-label="Pause or play" aria-pressed="false" data-tip="Pause or resume timeline (Space)" onclick="handleControlClick('pause')"
                                    class="relative w-6 h-6 sm:w-7 sm:h-7 shrink-0 rounded bg-[#f7931a]/20 border border-[#f7931a]/50 text-[#f7931a] hover:bg-[#f7931a]/30 transition-all cursor-pointer flex items-center justify-center">
                                    <svg id="heartbeat-pause-svg" class="w-3.5 h-3.5" fill="currentColor" viewBox="0 0 24 24">
                                        <path d="M7 5h3.5v14H7V5zm6.5 0H17v14h-3.5V5z"/>
                                    </svg>
                                    <svg id="heartbeat-play-svg" class="w-3.5 h-3.5 hidden" fill="currentColor" viewBox="0 0 24 24">
                                        <path d="M8 5.14v13.72L19 12 8 5.14z"/>
                                    </svg>
                                </button>
                                <button aria-label="Next block" data-tip="Jump to next block (→)" onclick="handleControlClick('next')"
                                    class="relative w-6 h-6 sm:w-7 sm:h-7 shrink-0 rounded text-white/90 hover:bg-white/12 hover:text-white transition-all cursor-pointer flex items-center justify-center">
                                    <svg class="w-3.5 h-3.5" fill="currentColor" viewBox="0 0 24 24">
                                        <path d="M16 6h2v12h-2V6zM6 18l8.5-6L6 6v12z"/>
                                    </svg>
                                </button>
                            </div>

                            // Primary LIVE pill + Fit
                            <div class="flex items-center gap-1">
                                <button id="heartbeat-btn-live" aria-label="Follow the live head" data-tip="Follow the live mempool head (L)" onclick="handleControlClick('live')"
                                    class="relative flex items-center gap-1 h-7 px-2.5 shrink-0 rounded-lg border text-[11px] font-bold tracking-wider cursor-pointer transition-all"
                                    style="color:#9fd0b6;background:rgba(140,196,166,0.16);border-color:rgba(140,196,166,0.45)">
                                    <span id="heartbeat-live-dot" class="w-1.5 h-1.5 rounded-full" style="background:#6eaa8b"></span>
                                    "LIVE"
                                </button>
                                <button aria-label="Fit whole mempool" data-tip="Fit the whole mempool window in view (F)" onclick="handleControlClick('fit')"
                                    class="relative w-7 h-7 shrink-0 rounded-lg bg-[#081726]/80 border border-white/15 text-white/90 hover:bg-white/12 hover:text-white transition-all cursor-pointer flex items-center justify-center">
                                    <svg class="w-3.5 h-3.5" fill="none" stroke="currentColor" viewBox="0 0 24 24" stroke-width="2.1">
                                        <path stroke-linecap="round" stroke-linejoin="round" d="M4 8V5a1 1 0 0 1 1-1h3m8 0h3a1 1 0 0 1 1 1v3m0 8v3a1 1 0 0 1-1 1h-3M8 20H5a1 1 0 0 1-1-1v-3"/>
                                    </svg>
                                </button>
                                <button
                                    type="button"
                                    aria-label="Toggle X-Ray and Fee Band spotlight"
                                    data-tip="Open X-Ray, Projected Blocks, and Fee Band spotlight"
                                    aria-expanded=move || if spotlight_drawer_open.get() { "true" } else { "false" }
                                    aria-controls="heartbeat-spotlight-hud"
                                    class=move || {
                                        let open = spotlight_drawer_open.get();
                                        let active = spotlight_band_mask.get() != 0
                                            || spotlight_xray.get() != 0
                                            || spotlight_block_mask.get() != 0;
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
                                    data-tip="Block sound on (M)"
                                    onclick="handleControlClick('sound')"
                                    class="relative w-6 h-6 sm:w-7 sm:h-7 shrink-0 rounded text-white/90 hover:bg-white/12 hover:text-white transition-all cursor-pointer flex items-center justify-center"
                                    style="color:#9fd0b6;background:rgba(140,196,166,0.16)"
                                >
                                    <svg id="heartbeat-sound-off-svg" class="w-3.5 h-3.5 hidden" fill="none" stroke="currentColor" viewBox="0 0 24 24" stroke-width="2.1">
                                        <path stroke-linecap="round" stroke-linejoin="round" d="M11 5L6 9H3v6h3l5 4V5zM22 9l-6 6m0-6l6 6"/>
                                    </svg>
                                    <svg id="heartbeat-sound-on-svg" class="w-3.5 h-3.5" fill="none" stroke="currentColor" viewBox="0 0 24 24" stroke-width="2.1">
                                        <path stroke-linecap="round" stroke-linejoin="round" d="M11 5L6 9H3v6h3l5 4V5zm4.5 3.5a5 5 0 0 1 0 7m2.8-9.8a9 9 0 0 1 0 12.6"/>
                                    </svg>
                                </button>
                                <button
                                    id="heartbeat-btn-sound-notable"
                                    aria-label="Sound only on notable transactions"
                                    aria-pressed="false"
                                    data-tip="Switch to sound only on notable txs"
                                    onclick="handleControlClick('sound_notable')"
                                    class="relative w-6 h-6 sm:w-7 sm:h-7 shrink-0 rounded text-white/90 hover:bg-white/12 hover:text-white transition-all cursor-pointer flex items-center justify-center"
                                >
                                    <svg class="w-3.5 h-3.5" fill="none" stroke="currentColor" viewBox="0 0 24 24" stroke-width="2.1">
                                        <path stroke-linecap="round" stroke-linejoin="round" d="M12 3l2.4 5.2L20 9l-4.1 3.8 1.1 5.7L12 15.8 7 18.5l1.1-5.7L4 9l5.6-.8L12 3z"/>
                                    </svg>
                                </button>
                                <button aria-label="How to read this and keyboard shortcuts"
                                    data-tip="How to read Block Heartbeat & keyboard shortcuts"
                                    on:click=move |_| set_show_hint.set(true)
                                    class="relative w-6 h-6 sm:w-7 sm:h-7 shrink-0 rounded text-white/90 hover:bg-white/12 hover:text-white transition-all cursor-pointer flex items-center justify-center">
                                    <svg class="w-3.5 h-3.5" fill="none" stroke="currentColor" viewBox="0 0 24 24" stroke-width="2.1">
                                        <circle cx="12" cy="12" r="9"/>
                                        <path stroke-linecap="round" stroke-linejoin="round" d="M12 11v5m0-8h.01"/>
                                    </svg>
                                </button>
                            </div>
                        </div>
                    </div>

                    // Desktop next-block fee (right on lg+)
                    <span
                        class="hidden lg:inline order-3 whitespace-nowrap text-xs lg:text-sm text-safe-text"
                        data-tip=move || fee_footer.get().1
                        data-tip-href="/faq#what-are-transaction-fees"
                        data-tip-link="Transaction fees in FAQ \u{2192}"
                    >
                        <span class="text-white/75">"Next block: "</span>
                        <span class="font-mono tabular-nums">{move || fee_footer.get().0}</span>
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
                    tip=metric_tips::HB_HEART_RATE
                />

                // Blood Pressure
                <VitalTile
                    label="Blood Pressure"
                    value=bp_display
                    unit=" sat/vB"
                    status=bp_label
                    color=bp_color
                    tip=metric_tips::HB_BLOOD_PRESSURE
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
                    tip=metric_tips::HB_TEMPERATURE
                />

                // Immune System
                <VitalTile
                    label="Immune System"
                    value=immune_display
                    unit=""
                    status=immune_label
                    color=immune_color
                    tip=metric_tips::HB_IMMUNE_SYSTEM
                />
            </div>

            // ── Phase 3: Last 144 Blocks Rhythm Strip ─────────────────
            <div class="bg-[#0d2137] border border-white/10 rounded-2xl overflow-hidden">
                <div class="flex flex-col sm:flex-row sm:items-baseline sm:justify-between px-3 sm:px-4 py-2 gap-0.5 sm:gap-0 border-b border-white/5">
                    <span class="inline-flex items-center gap-1.5">
                        <span class="text-xs text-white/80 font-semibold uppercase tracking-wider">"Last 144 Blocks"</span>
                        <MetricTip tip=metric_tips::HB_RHYTHM_STRIP label="Last 144 Blocks"/>
                    </span>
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
                            <span class="inline-flex items-center gap-1.5 shrink-0">
                                <span class="text-xs text-white/80 font-semibold uppercase tracking-wider">
                                    "Network Pulse"
                                </span>
                                <MetricTip tip=metric_tips::HB_NETWORK_PULSE label="Network Pulse"/>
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
                    <div class="grid grid-cols-3 gap-2 lg:shrink-0 lg:w-auto">
                        <div class="rounded-lg bg-[#071320]/70 border border-white/10 px-2.5 sm:px-3 py-2 flex flex-col gap-0.5 text-center sm:text-left min-w-0 lg:min-w-[8.75rem]">
                            <span class="inline-flex items-center justify-center sm:justify-start gap-1 min-w-0">
                                <span class="text-[10px] sm:text-[11px] font-medium uppercase tracking-wider text-white/70 max-sm:truncate sm:whitespace-nowrap">
                                    "Depth"
                                </span>
                                <MetricTip tip=metric_tips::HB_PULSE_DEPTH label="Mempool Depth"/>
                            </span>
                            <span class="text-xs sm:text-sm font-mono font-semibold text-white tabular-nums max-sm:truncate sm:whitespace-nowrap">
                                {move || network_pulse.get().depth_pill}
                            </span>
                        </div>
                        <div class="rounded-lg bg-[#071320]/70 border border-white/10 px-2.5 sm:px-3 py-2 flex flex-col gap-0.5 text-center sm:text-left min-w-0 lg:min-w-[8.75rem]">
                            <span class="inline-flex items-center justify-center sm:justify-start gap-1 min-w-0">
                                <span class="text-[10px] sm:text-[11px] font-medium uppercase tracking-wider text-white/70 max-sm:truncate sm:whitespace-nowrap">
                                    "20-Blk Avg"
                                </span>
                                <MetricTip tip=metric_tips::HB_PULSE_CADENCE label="20-Block Average Cadence"/>
                            </span>
                            <span class="text-xs sm:text-sm font-mono font-semibold text-white tabular-nums max-sm:truncate sm:whitespace-nowrap">
                                {move || network_pulse.get().cadence_pill}
                            </span>
                        </div>
                        <div class="rounded-lg bg-[#071320]/70 border border-white/10 px-2.5 sm:px-3 py-2 flex flex-col gap-0.5 text-center sm:text-left min-w-0 lg:min-w-[8.75rem]">
                            <span class="inline-flex items-center justify-center sm:justify-start gap-1 min-w-0">
                                <span class="text-[10px] sm:text-[11px] font-medium uppercase tracking-wider text-white/70 max-sm:truncate sm:whitespace-nowrap">
                                    "Next Block"
                                </span>
                                <MetricTip tip=metric_tips::HB_PULSE_NEXT_FEE label="Next Block Fee"/>
                            </span>
                            <span class="text-xs sm:text-sm font-mono font-semibold text-white tabular-nums max-sm:truncate sm:whitespace-nowrap">
                                {move || network_pulse.get().fee_pill}
                            </span>
                        </div>
                    </div>
                </div>
            </div>

            // EKG Wait Interval Legend (continuous 7-stop progressive wait ramp)
            <div class="bg-[#0d2137]/60 border border-white/10 rounded-xl p-4 sm:p-5 space-y-2.5">
                <div class="flex flex-wrap items-center justify-between gap-2">
                    <span class="inline-flex items-center gap-1.5">
                        <span class="text-xs text-white/80 font-semibold uppercase tracking-wider">"EKG Wait Interval"</span>
                        <MetricTip tip=metric_tips::HB_WAIT_INTERVAL label="EKG Wait Interval"/>
                    </span>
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

            {render_landmarks_modal(landmarks_modal_props)}
        </div>
    }
}

/// Format the bottom-bar next-block fee readout and hover tooltip.
///
/// Prefers the live package-aware Block 1 template cutoff so the footer agrees
/// with the `Next Block` spotlight chip right above it, falling back to the
/// node's minimum relay fee when the mempool fits in one block and to Bitcoin
/// Core's `estimatesmartfee(1)` only while the initial template warms up.
fn format_next_block_footer_fee(
    proj: Option<&NextBlockHudSummary>,
    live: Option<&LiveStats>,
) -> (String, &'static str) {
    if let Some(p) = proj {
        if p.is_full_block {
            let cmp_prefix = if p.cutoff_contested { "~" } else { "\u{2265}" };
            return (
                format!(
                    "{cmp_prefix}{} sat/vB",
                    format_projection_rate(p.cutoff_sat_per_vb())
                ),
                "Projected Block 1 clearing fee floor from my own node's live package-aware template (3.992 MWU budget).",
            );
        }
        if let Some(min_rate) = live
            .filter(|s| s.mempool_available && s.mempool.mempoolminfee > 0.0)
            .map(|s| btc_per_kvb_to_sat_per_vb(s.mempool.mempoolminfee))
            .filter(|r| r.is_finite() && *r > 0.0)
        {
            return (
                format!("\u{2265}{} sat/vB", format_projection_rate(min_rate)),
                "Mempool fits in one block. Showing my node's minimum relay fee floor.",
            );
        }
        if p.projected_tx_count > 0 && p.median_sat_per_vb() > 0.0 {
            return (
                format!(
                    "~{} sat/vB",
                    format_projection_rate(p.median_sat_per_vb())
                ),
                "Mempool fits in one block. Showing projected Block 1 median fee rate.",
            );
        }
    }
    if let Some(s) =
        live.filter(|s| s.mempool.size > 0 || s.next_block_fee > 0.0)
    {
        return (
            format!("{} sat/vB", format_projection_rate(s.next_block_fee)),
            "Bitcoin Core estimatesmartfee(1) while the live Block 1 template warms up.",
        );
    }
    ("-- sat/vB".to_string(), "Waiting for live node fee data.")
}
