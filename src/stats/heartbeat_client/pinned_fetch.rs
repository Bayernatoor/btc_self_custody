//! Hydrate-only search, block-window, pinned-TX lookup, and deep-detail fetch flows.

use leptos::prelude::*;
use leptos::web_sys::{js_sys, AbortController};

use super::controller::{
    client_now_ms, fetch_text_with_abort, upgrade_client, HeartbeatClient,
};
use super::{
    ambiguous_hex_not_found_message, apply_deep_details,
    classify_deep_detail_failure, compute_pinned_queue_position,
    format_u64_commas, hb_v2_enter_history_mode, hb_v2_exit_history_mode,
    hb_v2_focus_block_height, hb_v2_focus_pending_slot, hb_v2_focus_tx,
    hb_v2_set_pinned_tx, hb_v2_set_spotlight_filter, hb_v2_step_spotlight,
    normalize_tx_query, parse_history_mode_info, parse_search_query,
    pinned_from_compact, pinned_from_confirmed, pinned_from_replaced,
    update_pinned_from_mirror, PinnedTxStatus, PinnedTxView,
    RawTxDetailResponse, SearchQuery,
};
use crate::stats::block_projection::BLOCK_SPOTLIGHT_ALL_MASK;
use crate::stats::heartbeat_sync::{
    Coverage, MirrorTxMatch, TxFlags, TxLookupStatus,
};

impl HeartbeatClient {
    pub(super) fn begin_lookup_generation(&self) -> (u64, u64) {
        let mount_gen = self.inner.generation.get();
        let lookup_gen = self.inner.lookup_gen.get().wrapping_add(1);
        self.inner.lookup_gen.set(lookup_gen);
        let prev = self.inner.state.borrow_mut().lookup_abort.take();
        if let Some(ac) = prev {
            ac.abort();
        }
        (mount_gen, lookup_gen)
    }

    pub(super) fn begin_block_lookup_generation(&self) -> (u64, u64) {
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
                    let _ =
                        self.inner.signals.set_search_feedback.try_set(Some((
                            true,
                            "Enter at least 8 hex characters of a txid"
                                .to_string(),
                        )));
                    return;
                }
                let (mount_gen, lookup_gen) = self.begin_lookup_generation();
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
                let _ = self
                    .inner
                    .signals
                    .set_search_feedback
                    .try_set(Some((false, "Searching node...".to_string())));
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
                    let _ =
                        self.inner.signals.set_search_feedback.try_set(Some((
                            false,
                            format!(
                                "Focused block #{}",
                                format_u64_commas(height)
                            ),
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
                        let _ = self.inner.signals.set_search_feedback.try_set(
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
                        let _ = self.inner.signals.set_search_feedback.try_set(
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
                    let _ =
                        self.inner.signals.set_search_feedback.try_set(Some((
                            false,
                            format!(
                                "Loading block #{}...",
                                format_u64_commas(h)
                            ),
                        )));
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

                let _ = self
                    .inner
                    .signals
                    .set_search_feedback
                    .try_set(Some((false, "Searching node...".to_string())));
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
    /// bitmask + multi-select X-Ray pill mask + 4-bit projected-block bitmask)
    /// and immediately compute the exact matched transaction count.
    pub fn set_spotlight(
        &self,
        band_mask: u16,
        xray_mask: u32,
        block_mask: u8,
    ) {
        let block_mask = block_mask & BLOCK_SPOTLIGHT_ALL_MASK;
        let match_count = {
            let mut st = self.inner.state.borrow_mut();
            if st.destroyed {
                return;
            }
            st.spotlight_band_mask = band_mask;
            st.spotlight_xray = xray_mask;
            st.spotlight_block_mask = block_mask;
            let count = if band_mask != 0 || xray_mask != 0 || block_mask != 0 {
                Some(st.mirror.count_matching_spotlight_with_block_mask(
                    band_mask, xray_mask, block_mask,
                ))
            } else {
                None
            };
            st.last_spotlight_match = count;
            count
        };
        hb_v2_set_spotlight_filter(band_mask, xray_mask, block_mask);
        let _ = self
            .inner
            .signals
            .set_spotlight_match_count
            .try_set(match_count);
    }

    /// Step the canvas camera to the previous (`dir < 0`) or next (`dir > 0`)
    /// matching transaction under the active spotlight filter, opening its
    /// pinned TX inspector card and returning `(txid, 1_based_index, total_on_canvas)`.
    pub fn step_spotlight(&self, dir: i32) -> Option<(String, usize, usize)> {
        let (txid, index, total) = hb_v2_step_spotlight(dir)?;
        self.select_tx_from_canvas(&txid);
        Some((txid, index, total))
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
                    let needs_fetch =
                        st.hydrate_from_cache_or_mark_loading(&mut pv, now_ms);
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
                    self.fetch_deep_tx_details(&txid, mount_gen, lookup_gen);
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
                let _ = self.inner.signals.set_search_feedback.try_set(Some((
                    false,
                    format!(
                        "Confirmed in block #{}",
                        format_u64_commas(block_height)
                    ),
                )));
                if needs_fetch {
                    self.fetch_deep_tx_details(&txid, mount_gen, lookup_gen);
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
            self.inner.state.borrow_mut().block_lookup_abort = Some(controller);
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
                if !ok_client.is_block_lookup_live(mount_gen, block_lookup_gen)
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
                            ok_client.set_history_mode_if_changed(Some(info));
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
                let _ = ok_client.inner.signals.set_search_feedback.try_set(
                    Some((true, "Failed to load block window".to_string())),
                );
            },
            move |_err| {
                let Some(err_client) = upgrade_client(&err_client) else {
                    return;
                };
                if !err_client.is_block_lookup_live(mount_gen, block_lookup_gen)
                {
                    return;
                }
                {
                    err_client.inner.state.borrow_mut().block_lookup_abort =
                        None;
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
                let _ = err_client.inner.signals.set_search_feedback.try_set(
                    Some((true, "Failed to load block window".to_string())),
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
                    let needs_fetch =
                        st.hydrate_from_cache_or_mark_loading(&mut pv, now_ms);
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
                    self.fetch_deep_tx_details(&txid, mount_gen, lookup_gen);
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
                                    st.last_queue_refresh_ms = client_now_ms();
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
                                ok_client.set_pinned_queue_if_changed(queue);
                                if focus_camera {
                                    let _ = ok_client
                                        .inner
                                        .signals
                                        .set_search_feedback
                                        .try_set(Some((
                                            false,
                                            "Found in node mempool".to_string(),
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
                                ok_client.set_pinned_queue_if_changed(None);
                                if focus_camera {
                                    let _ = ok_client
                                        .inner
                                        .signals
                                        .set_search_feedback
                                        .try_set(Some((
                                            false,
                                            format!(
                                                "Confirmed in block #{}",
                                                format_u64_commas(block_height)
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
                                let short_final: String =
                                    rbf.final_txid.chars().take(12).collect();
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
                                        r.replaced_by.clone().unwrap_or_else(
                                            || r.final_txid.clone(),
                                        ),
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
                            // Reconcile against live mirror state in case the
                            // tx arrived or confirmed while HTTP fallback ran.
                            update_pinned_from_mirror(&mut pv, &st.mirror);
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
                    let msg =
                        ambiguous_hex_not_found_message(cov_err.as_ref(), true);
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

    pub(super) fn fetch_deep_tx_details(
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

    pub(super) fn fetch_deep_tx_details_inner(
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
                        let raw_confirmed = raw.confirmed.unwrap_or(false)
                            || raw.confirmations.unwrap_or(0) > 0;
                        let mut refreshed_pv: Option<PinnedTxView> = None;
                        let mut skip_cache = false;
                        let _ =
                            ok_client.inner.signals.set_pinned_tx.try_update(
                                |opt| {
                                    if let Some(p) = opt.as_mut() {
                                        if p.txid == txid_ok {
                                            if matches!(
                                                p.status,
                                                PinnedTxStatus::Confirmed { .. }
                                            ) && !raw_confirmed
                                            {
                                                skip_cache = true;
                                            }
                                            apply_deep_details(p, &raw);
                                            refreshed_pv = Some(p.clone());
                                        }
                                    }
                                },
                            );
                        if !skip_cache {
                            ok_client
                                .inner
                                .state
                                .borrow_mut()
                                .insert_cached_tx_detail(
                                    &txid_ok,
                                    raw,
                                    client_now_ms(),
                                );
                        }
                        // If deep details hydrated a previously fee-pending tx,
                        // compute its queue position immediately instead of waiting.
                        if let Some(pv) = refreshed_pv {
                            let queue = {
                                let mut st = ok_client.inner.state.borrow_mut();
                                st.last_queue_refresh_ms = client_now_ms();
                                compute_pinned_queue_position(&pv, &st.mirror)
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
                            let Some(c) = upgrade_client(&retry_client) else {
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
