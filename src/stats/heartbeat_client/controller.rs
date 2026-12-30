//! Hydrate-only Heartbeat v2 sync controller, SSE transport, and lifecycle.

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

use super::helpers::{
    early_snapshot_is_reusable, should_mark_retry_as_resync,
    snapshot_body_watchdog_ms, SYNC_HEADERS_WATCHDOG_MS,
};
use super::{
    apply_block_disconnected_to_pinned, apply_deep_details,
    build_canvas_effect_json, build_canvas_snapshot_json,
    compute_pinned_queue_position, connection_state_for_mirror,
    hb_v2_apply_effect, hb_v2_install_snapshot, hb_v2_set_connection_state,
    js_bridge, parse_history_mode_info, retry_delay_ms,
    update_pinned_from_mirror, ArrivalRateTracker, HistoryModeInfo,
    InitialSearchParam, PendingBlockBanner, PinnedTxStatus, PinnedTxView,
    RawTxDetailResponse,
};
use crate::stats::block_projection::{
    NextBlockHudSummary, NextBlockProjection,
};
use crate::stats::heartbeat_sync::{
    ApplyEffect, ApplyOutcome, FeeBandSummary, HeartbeatDelta, HeartbeatMirror,
    HeartbeatSnapshot, QueuePosition, XRaySummary,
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
    pub set_next_block: WriteSignal<Option<NextBlockHudSummary>>,
    pub set_spotlight_match_count: WriteSignal<Option<u64>>,
    pub set_arrival_rate: WriteSignal<Option<f64>>,
}

type EventListenerEntry = (&'static str, Closure<dyn FnMut(Event)>);

fn client_now_unix_secs() -> u64 {
    (js_sys::Date::now() / 1000.0).max(0.0) as u64
}

/// Monotonic client clock in milliseconds (`performance.now()` with wall-clock fallback)
/// for throttle intervals and rolling arrival-rate windows so NTP/VM steps cannot stall them.
/// Caches `(performance, performance.now)` in a thread-local to avoid 2× JS string allocs
/// and Reflect lookups on every SSE delta.
pub(super) fn client_now_ms() -> f64 {
    thread_local! {
        static PERF_CLOCK: RefCell<Option<(JsValue, js_sys::Function)>> =
            const { RefCell::new(None) };
    }
    let perf_now = PERF_CLOCK.with(|slot| {
        let mut borrow = slot.borrow_mut();
        if borrow.is_none() {
            *borrow = web_sys::window().and_then(|w| {
                let perf =
                    js_sys::Reflect::get(&w, &JsValue::from_str("performance"))
                        .ok()?;
                let now_fn =
                    js_sys::Reflect::get(&perf, &JsValue::from_str("now"))
                        .ok()?
                        .dyn_into::<js_sys::Function>()
                        .ok()?;
                Some((perf, now_fn))
            });
        }
        borrow.as_ref().and_then(|(perf, now_fn)| {
            now_fn.call0(perf).ok()?.as_f64().filter(|v| v.is_finite())
        })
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
pub(super) struct ClientState {
    pub(super) mirror: HeartbeatMirror,
    event_source: Option<EventSource>,
    es_listeners: Vec<EventListenerEntry>,
    snapshot_abort: Option<AbortController>,
    early_snapshot_abort: Option<js_sys::Function>,
    snapshot_in_flight: bool,
    pub(super) lookup_abort: Option<AbortController>,
    pub(super) block_lookup_abort: Option<AbortController>,
    retry_timer_id: Option<i32>,
    retry_closure: Option<Closure<dyn FnMut()>>,
    sync_watchdog_id: Option<i32>,
    sync_watchdog_closure: Option<Closure<dyn FnMut()>>,
    retry_count: u32,
    pub(super) connected: bool,
    resume_attempted: bool,
    initial_search_param: Option<InitialSearchParam>,
    pub(super) history_mode: Option<HistoryModeInfo>,
    pub(super) pending_block: Option<PendingBlockBanner>,
    visibility_closure: Option<Closure<dyn FnMut(Event)>>,
    select_tx_closure: Option<Closure<dyn FnMut(String)>>,
    clear_pinned_closure: Option<Closure<dyn FnMut()>>,
    history_mode_change_closure: Option<Closure<dyn FnMut(JsValue)>>,
    resync_canvas_closure: Option<Closure<dyn FnMut()>>,
    /// Timestamp (ms) + last emitted value of the O(N) pinned-tx queue scan
    /// so high-rate mempool bursts throttle queue updates to <= once every 2.5s
    /// on their own signal without ever remounting the pinned TX panel.
    pub(super) last_queue_refresh_ms: f64,
    pub(super) last_pinned_queue: Option<QueuePosition>,
    /// Timestamp (ms) + last emitted values of the O(N) fee-band & X-Ray scan
    /// (throttled to <= once every 2.0s during steady-state deltas).
    last_bands_refresh_ms: f64,
    last_fee_bands: FeeBandSummary,
    last_xray_summary: XRaySummary,
    /// Active canvas spotlight filter (multi-select fee-band OR bitmask +
    /// multi-select X-Ray bitmask + 4-bit projected-block bitmask).
    pub(super) spotlight_band_mask: u16,
    pub(super) spotlight_xray: u32,
    pub(super) spotlight_block_mask: u8,
    pub(super) last_spotlight_match: Option<u64>,
    /// Rolling 60s arrival rate tracker fed by live `MembershipAdd` deltas.
    pub(super) arrival_tracker: ArrivalRateTracker,
    /// Last published arrival rate quantized to 0.1 tx/s (`None` = never sent)
    /// so the 1s heartbeat timer skips no-op signal updates.
    pub(super) last_arrival_rate_tenths: Option<Option<u32>>,
    /// Short-lived client cache of `/api/stats/tx/{txid}` responses so walking
    /// back and forth between parent/child pills renders in 0ms without flicker.
    tx_detail_cache: HashMap<String, CachedTxDetail>,
    tx_detail_cache_order: VecDeque<String>,
    pub(super) destroyed: bool,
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

    pub(super) fn insert_cached_tx_detail(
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
                if let Some(evicted) = self.tx_detail_cache_order.pop_front() {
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

    pub(super) fn invalidate_tx_detail(&mut self, txid: &str) {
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
    pub(super) fn hydrate_from_cache_or_mark_loading(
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

pub(super) struct ClientInner {
    /// Incremented on `destroy()` to invalidate every callback from this mount.
    pub(super) generation: Cell<u64>,
    /// Incremented on every snapshot/SSE sync cycle and on `destroy()`.
    pub(super) cycle_gen: Cell<u64>,
    /// Incremented on every tx search/select/clear and on `destroy()`.
    pub(super) lookup_gen: Cell<u64>,
    /// Incremented on every block-window lookup, exit-to-LIVE, and `destroy()`.
    pub(super) block_lookup_gen: Cell<u64>,
    pub(super) signals: HeartbeatClientSignals,
    pub(super) state: RefCell<ClientState>,
}

/// Browser-side Heartbeat v2 sync client with deterministic generation-guarded cleanup.
#[derive(Clone)]
pub struct HeartbeatClient {
    pub(super) inner: Rc<ClientInner>,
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

    pub(super) fn downgrade(&self) -> Weak<ClientInner> {
        Rc::downgrade(&self.inner)
    }

    pub(super) fn is_mount_live(&self, mount_gen: u64) -> bool {
        self.inner.generation.get() == mount_gen
    }

    fn is_cycle_live(&self, mount_gen: u64, cycle_gen: u64) -> bool {
        self.inner.generation.get() == mount_gen
            && self.inner.cycle_gen.get() == cycle_gen
    }

    pub(super) fn is_lookup_live(
        &self,
        mount_gen: u64,
        lookup_gen: u64,
    ) -> bool {
        self.inner.generation.get() == mount_gen
            && self.inner.lookup_gen.get() == lookup_gen
    }

    pub(super) fn is_block_lookup_live(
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
            let Some(doc) = web_sys::window().and_then(|w| w.document()) else {
                return;
            };
            if doc.hidden() {
                return;
            }
            let needs_resync = {
                let st = vis_client.inner.state.borrow();
                if st.destroyed || st.snapshot_in_flight {
                    None
                } else {
                    let disconnected = match &st.event_source {
                        None => true,
                        Some(es) => {
                            es.ready_state() == EventSource::CLOSED
                                || !st.connected
                                    && es.ready_state()
                                        != EventSource::CONNECTING
                        }
                    };
                    disconnected.then_some(should_mark_retry_as_resync(
                        st.mirror.revision().is_some(),
                    ))
                }
            };
            if let Some(is_resync) = needs_resync {
                vis_client.fetch_and_connect(is_resync);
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

    pub(super) fn set_history_mode_if_changed(
        &self,
        next: Option<HistoryModeInfo>,
    ) {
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

    pub(super) fn set_pinned_queue_if_changed(
        &self,
        next: Option<QueuePosition>,
    ) {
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

    fn set_pending_block_if_changed(&self, next: Option<PendingBlockBanner>) {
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
            early_snap_abort,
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
            st.snapshot_in_flight = false;
            st.history_mode = None;
            st.pending_block = None;
            st.mirror = HeartbeatMirror::default();
            (
                st.event_source.take(),
                std::mem::take(&mut st.es_listeners),
                st.snapshot_abort.take(),
                st.early_snapshot_abort.take(),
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
        if let Some(early_abort) = early_snap_abort {
            let _ = early_abort.call0(&JsValue::UNDEFINED);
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
    /// (hung snapshot headers, stalled EventSource CONNECTING, or a missed
    /// `resync_required` during initial boot checkpoint).
    fn arm_sync_watchdog(&self, mount_gen: u64, cycle_gen: u64) {
        self.arm_sync_watchdog_with_ms(
            mount_gen,
            cycle_gen,
            SYNC_HEADERS_WATCHDOG_MS,
        );
    }

    fn arm_sync_watchdog_with_ms(
        &self,
        mount_gen: u64,
        cycle_gen: u64,
        timeout_ms: i32,
    ) {
        self.clear_sync_watchdog();
        let wd_client = self.downgrade();
        let cb = Closure::<dyn FnMut()>::new(move || {
            let Some(wd_client) = upgrade_client(&wd_client) else {
                return;
            };
            if !wd_client.is_cycle_live(mount_gen, cycle_gen) {
                return;
            }
            let is_resync = {
                let mut st = wd_client.inner.state.borrow_mut();
                st.sync_watchdog_id = None;
                should_mark_retry_as_resync(st.mirror.revision().is_some())
            };
            wd_client.fetch_and_connect(is_resync);
        });
        if let Some(win) = web_sys::window() {
            if let Ok(id) = win
                .set_timeout_with_callback_and_timeout_and_arguments_0(
                    cb.as_ref().unchecked_ref(),
                    timeout_ms,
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
        let _ = self.inner.signals.set_conn_state.try_set(state.to_string());
        hb_v2_set_connection_state(state);
    }

    /// Fetch `/api/stats/heartbeat/snapshot`, install it into the mirror, and open `/api/stats/heartbeat/v2`.
    pub(super) fn fetch_and_connect(&self, is_resync: bool) {
        let mount_gen = self.inner.generation.get();
        let cycle_gen = self.inner.cycle_gen.get().wrapping_add(1);
        self.inner.cycle_gen.set(cycle_gen);

        self.close_event_source();
        self.clear_retry_timer();

        let (prev_abort, prev_early_abort) = {
            let mut st = self.inner.state.borrow_mut();
            if st.destroyed {
                return;
            }
            st.resume_attempted = true;
            st.snapshot_in_flight = false;
            (st.snapshot_abort.take(), st.early_snapshot_abort.take())
        };
        if let Some(ac) = prev_abort {
            ac.abort();
        }
        if let Some(early_abort) = prev_early_abort {
            let _ = early_abort.call0(&JsValue::UNDEFINED);
        }

        self.set_conn_state("syncing");
        self.arm_sync_watchdog(mount_gen, cycle_gen);

        let ok_client = self.downgrade();
        let err_client = self.downgrade();
        let on_ok = move |status: u16, raw_js: JsValue| {
            let Some(ok_client) = upgrade_client(&ok_client) else {
                return;
            };
            if !ok_client.is_cycle_live(mount_gen, cycle_gen) {
                return;
            }
            {
                let mut st = ok_client.inner.state.borrow_mut();
                st.snapshot_abort = None;
                st.early_snapshot_abort = None;
                st.snapshot_in_flight = false;
            }
            if status != 200 {
                let _ = ok_client.inner.signals.set_loading.try_set(false);
                ok_client.set_conn_state("disconnected");
                ok_client.schedule_retry(mount_gen, cycle_gen);
                return;
            }
            let snapshot_parsed = {
                let body = raw_js.as_string().unwrap_or_default();
                serde_json::from_str::<HeartbeatSnapshot>(&body)
            };
            let Ok(snapshot) = snapshot_parsed else {
                let _ = ok_client.inner.signals.set_loading.try_set(false);
                ok_client.set_conn_state("disconnected");
                ok_client.schedule_retry(mount_gen, cycle_gen);
                return;
            };
            // `body` is already dropped above before `install_snapshot` grows
            // `self.members`, and `raw_js` passes straight back to JS with zero
            // WASM->JS UTF-8->UTF-16 string copy.
            ok_client.install_snapshot_and_open_stream(
                snapshot,
                Some(raw_js),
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
                let mut st = err_client.inner.state.borrow_mut();
                st.snapshot_abort = None;
                st.early_snapshot_abort = None;
                st.snapshot_in_flight = false;
            }
            let _ = err_client.inner.signals.set_loading.try_set(false);
            err_client.set_conn_state("disconnected");
            err_client.schedule_retry(mount_gen, cycle_gen);
        };

        let hdr_client = self.downgrade();
        let on_headers = move |status: u16| {
            let Some(hdr_client) = upgrade_client(&hdr_client) else {
                return;
            };
            if !hdr_client.is_cycle_live(mount_gen, cycle_gen) {
                return;
            }
            if let Some(body_ms) = snapshot_body_watchdog_ms(status) {
                hdr_client
                    .arm_sync_watchdog_with_ms(mount_gen, cycle_gen, body_ms);
            }
        };

        if !is_resync {
            if let Some((early_promise, early_abort)) =
                take_early_snapshot_promise()
            {
                {
                    let mut st = self.inner.state.borrow_mut();
                    st.early_snapshot_abort = early_abort;
                    st.snapshot_in_flight = true;
                }
                attach_response_promise_js(
                    early_promise,
                    on_headers,
                    on_ok,
                    on_err,
                );
                return;
            }
        }

        let Ok(controller) = AbortController::new() else {
            self.schedule_retry(mount_gen, cycle_gen);
            return;
        };
        let fetch_controller = controller.clone();
        {
            let mut st = self.inner.state.borrow_mut();
            st.snapshot_abort = Some(controller);
            st.snapshot_in_flight = true;
        }

        fetch_text_js_with_abort(
            "/api/stats/heartbeat/snapshot",
            &fetch_controller,
            on_headers,
            on_ok,
            on_err,
        );
    }

    fn install_snapshot_and_open_stream(
        &self,
        snapshot: HeartbeatSnapshot,
        raw_snapshot_js: Option<JsValue>,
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
            // Reuse the browser's original `resp.text()` JsValue directly when
            // available (zero WASM->JS copy + zero 10 MB re-serialization).
            let snapshot_json = if raw_snapshot_js.is_some() {
                None
            } else {
                Some(build_canvas_snapshot_json(&st.mirror))
            };
            let coverage_note =
                st.mirror.coverage().reason().map(str::to_string);
            let newest_block = st
                .mirror
                .recent_blocks()
                .last()
                .map(|b| (b.height, b.timestamp));
            let client_now = client_now_unix_secs();
            let pending_banner = st.mirror.pending_blocks().last().map(|pb| {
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
            let (updated_pinned, updated_queue) = match existing_pinned.as_ref()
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
            let next_block = st
                .mirror
                .next_block_projection()
                .map(NextBlockProjection::to_hud_summary);
            let spotlight_match = if st.spotlight_band_mask != 0
                || st.spotlight_xray != 0
                || st.spotlight_block_mask != 0
            {
                Some(st.mirror.count_matching_spotlight_with_block_mask(
                    st.spotlight_band_mask,
                    st.spotlight_xray,
                    st.spotlight_block_mask,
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
                next_block,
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
            next_block,
            spotlight_match,
        ) = extracted;

        let _ = self.inner.signals.set_coverage_note.try_set(coverage_note);
        let _ = self.inner.signals.set_fee_bands.try_set(fee_bands);
        let _ = self.inner.signals.set_xray_summary.try_set(xray_summary);
        let _ = self.inner.signals.set_next_block.try_set(next_block);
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

        // Snapshot body transfer finished: tighten the watchdog back to the
        // fast header/handshake window for the SSE connect, then open
        // EventSource immediately so the HTTP handshake overlaps with the
        // synchronous canvas snapshot install.
        self.arm_sync_watchdog(mount_gen, cycle_gen);
        self.open_event_source(&epoch, seq, mount_gen, cycle_gen);

        if let Some(raw_js) = raw_snapshot_js {
            js_bridge::hb_v2_install_snapshot_js(&raw_js, is_resync);
        } else if let Some(json) = snapshot_json.as_deref() {
            hb_v2_install_snapshot(json, is_resync);
        }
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
        let encoded_epoch: String = js_sys::encode_uri_component(epoch).into();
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
        let on_open = Closure::<dyn FnMut(Event)>::new(move |_ev: Event| {
            let Some(open_client) = upgrade_client(&open_client) else {
                return;
            };
            if !open_client.is_cycle_live(mount_gen, cycle_gen) {
                return;
            }
            let (cs, note) = {
                let mut st = open_client.inner.state.borrow_mut();
                // Keep retry_count and resume_attempted until an actual healthy
                // delta arrives so a proxy dropping right after HTTP 200 headers
                // still backs off and falls back to full snapshot resync.
                st.connected = true;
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
                let note = st.mirror.coverage().reason().map(str::to_string);
                (cs, note)
            };
            open_client.set_conn_state(cs);
            if cs == "syncing" {
                open_client.arm_sync_watchdog(mount_gen, cycle_gen);
            }
            let _ = open_client.inner.signals.set_arrival_rate.try_set(None);
            let _ = open_client.inner.signals.set_coverage_note.try_set(note);
        });

        // 2. delta
        let delta_client = self.downgrade();
        let on_delta = Closure::<dyn FnMut(Event)>::new(move |ev: Event| {
            let Some(delta_client) = upgrade_client(&delta_client) else {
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
            let Ok(delta) = serde_json::from_str::<HeartbeatDelta>(&raw) else {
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
        let on_resync = Closure::<dyn FnMut(Event)>::new(move |_ev: Event| {
            let Some(resync_client) = upgrade_client(&resync_client) else {
                return;
            };
            if !resync_client.is_cycle_live(mount_gen, cycle_gen) {
                return;
            }
            resync_client.close_event_source();
            resync_client.inner.state.borrow_mut().resume_attempted = true;
            resync_client.set_conn_state("syncing");
            resync_client.schedule_retry(mount_gen, cycle_gen);
        });

        // 4. error: immediately close EventSource and schedule exponential backoff retry.
        let err_client = self.downgrade();
        let on_error = Closure::<dyn FnMut(Event)>::new(move |_ev: Event| {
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
            next_block_update: Option<NextBlockHudSummary>,
            spotlight_match_update: Option<Option<u64>>,
        }

        enum Step {
            Ignore,
            Resync,
            Apply(Box<AppliedStep>),
        }

        let step = {
            let mut st = self.inner.state.borrow_mut();
            let (outcome, effect) = st.mirror.apply_delta_with_effect(&delta);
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
                        ApplyEffect::BlockObserved { hash, observed_at } => {
                            Some(Some(PendingBlockBanner {
                                hash: hash.clone(),
                                observed_at: *observed_at,
                                received_at_client: client_now_unix_secs(),
                            }))
                        }
                        ApplyEffect::BlockDetails(_)
                        | ApplyEffect::BlockDisconnected { .. } => {
                            let client_now = client_now_unix_secs();
                            Some(st.mirror.pending_blocks().last().map(|pb| {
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
                            }))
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
                            Some((cs, coverage.reason().map(str::to_string)))
                        }
                        _ => None,
                    };
                    let disconnected_hash = match &eff {
                        ApplyEffect::BlockDisconnected { hash } => {
                            Some(hash.as_str())
                        }
                        _ => None,
                    };
                    let disconnected_reconcile = if disconnected_hash.is_some()
                    {
                        Some(
                            st.mirror
                                .recent_blocks()
                                .last()
                                .map(|b| (b.height, b.timestamp)),
                        )
                    } else {
                        None
                    };
                    let next_block_update = match &eff {
                        ApplyEffect::NextBlockUpdated { projection } => {
                            Some(projection.to_hud_summary())
                        }
                        _ => None,
                    };
                    let is_next_block_updated =
                        matches!(eff, ApplyEffect::NextBlockUpdated { .. });
                    let force_queue_refresh = matches!(
                        eff,
                        ApplyEffect::BlockInclusion { .. }
                            | ApplyEffect::BlockDisconnected { .. }
                    );
                    match &eff {
                        ApplyEffect::BlockInclusion {
                            confirmed_txids, ..
                        } => {
                            st.handle_block_inclusion_cache(confirmed_txids);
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
                    // Healthy delta applied: reset backoff retry counter and
                    // mark the resumed SSE stream as verified live.
                    st.retry_count = 0;
                    st.resume_attempted = false;
                    let now_ms = client_now_ms();
                    // Only count genuine live arrivals (first_seen > 0) so
                    // checkpoint backfills (first_seen == 0) never spike tx/s.
                    if matches!(
                        eff,
                        ApplyEffect::MembershipAdd { first_seen, .. } if first_seen > 0
                    ) {
                        st.arrival_tracker.record(now_ms);
                    }
                    let bands_elapsed_ok = now_ms < st.last_bands_refresh_ms
                        || (now_ms - st.last_bands_refresh_ms) >= 2_000.0;
                    let (fee_bands_update, xray_update, spotlight_match_update) =
                        if force_queue_refresh || bands_elapsed_ok {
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
                                || st.spotlight_block_mask != 0
                            {
                                Some(
                                    st.mirror
                                        .count_matching_spotlight_with_block_mask(
                                            st.spotlight_band_mask,
                                            st.spotlight_xray,
                                            st.spotlight_block_mask,
                                        ),
                                )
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
                        } else if is_next_block_updated
                            && st.spotlight_block_mask != 0
                        {
                            let next_match = Some(
                                st.mirror
                                    .count_matching_spotlight_with_block_mask(
                                        st.spotlight_band_mask,
                                        st.spotlight_xray,
                                        st.spotlight_block_mask,
                                    ),
                            );
                            let sm = if next_match != st.last_spotlight_match {
                                st.last_spotlight_match = next_match;
                                Some(next_match)
                            } else {
                                None
                            };
                            (None, None, sm)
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
                                ApplyEffect::MembershipAdd { txid, .. } => {
                                    txid == &existing.txid
                                }
                                ApplyEffect::TxDetails { tx } => {
                                    tx.txid == existing.txid
                                }
                                ApplyEffect::MembershipRemove { txids } => {
                                    txids.iter().any(|id| id == &existing.txid)
                                }
                                ApplyEffect::BlockInclusion { .. }
                                | ApplyEffect::BlockDetails(_)
                                | ApplyEffect::BlockDisconnected { .. } => true,
                                _ => false,
                            };
                            let elapsed_ok = now_ms < st.last_queue_refresh_ms
                                || (now_ms - st.last_queue_refresh_ms)
                                    >= 2_500.0;
                            // On `NextBlockUpdated`, membership and fees did not
                            // change: refresh only projection tiers in O(1)
                            // instead of running an O(N) mempool queue scan.
                            if !delta_affects_pinned
                                && is_next_block_updated
                                && !elapsed_ok
                            {
                                if matches!(
                                    existing.status,
                                    PinnedTxStatus::Unconfirmed
                                ) {
                                    if let (
                                        Some(mut prev_q),
                                        Some(fee),
                                        Some(vsize),
                                    ) = (
                                        st.last_pinned_queue,
                                        existing.fee,
                                        existing.vsize,
                                    ) {
                                        prev_q.next_block_status =
                                            st.mirror.classify_next_block_for(
                                                &existing.txid,
                                                Some(fee),
                                                Some(vsize),
                                            );
                                        prev_q.projected_block =
                                            st.mirror.classify_block_for(
                                                &existing.txid,
                                                Some(fee),
                                                Some(vsize),
                                            );
                                        prev_q.projected_horizon = st
                                            .mirror
                                            .next_block_projection()
                                            .map_or(0, |p| {
                                                p.projected_horizon()
                                            });
                                        let next_q = Some(prev_q);
                                        let qu =
                                            if next_q != st.last_pinned_queue {
                                                st.last_pinned_queue = next_q;
                                                Some(next_q)
                                            } else {
                                                None
                                            };
                                        return (None, qu);
                                    }
                                } else {
                                    return (None, None);
                                }
                            }
                            if !delta_affects_pinned
                                && !force_queue_refresh
                                && !is_next_block_updated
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
                            let rate_or_status_changed = pv.fee != existing.fee
                                || pv.vsize != existing.vsize
                                || pv.status != existing.status;
                            let should_refresh_queue = !matches!(
                                pv.status,
                                PinnedTxStatus::Unconfirmed
                            ) || force_queue_refresh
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
                        next_block_update,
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
                    next_block_update,
                    spotlight_match_update,
                } = *applied;
                hb_v2_apply_effect(&effect_json);
                if let Some(bands) = fee_bands_update {
                    let _ = self.inner.signals.set_fee_bands.try_set(bands);
                }
                if let Some(xr) = xray_update {
                    let _ = self.inner.signals.set_xray_summary.try_set(xr);
                }
                if let Some(nb) = next_block_update {
                    let _ = self.inner.signals.set_next_block.try_set(Some(nb));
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
                    let _ = self.inner.signals.set_coverage_note.try_set(note);
                }
                if let Some(mut pv) = updated_pinned {
                    let was_confirmed = self
                        .inner
                        .signals
                        .pinned_tx
                        .try_get_untracked()
                        .flatten()
                        .is_some_and(|p| {
                            matches!(p.status, PinnedTxStatus::Confirmed { .. })
                        });
                    let just_confirmed = !was_confirmed
                        && matches!(
                            pv.status,
                            PinnedTxStatus::Confirmed { .. }
                        );
                    if just_confirmed {
                        // Invalidate any in-flight pre-block deep fetch so stale
                        // unconfirmed lineage cannot race onto the confirmed tx.
                        let _ = self.begin_lookup_generation();
                        if let Some(d) = pv.deep.as_mut() {
                            d.lineage = None;
                        }
                    }
                    let check_rbf_txid =
                        matches!(pv.status, PinnedTxStatus::Removed)
                            .then(|| pv.txid.clone());
                    let _ = self.inner.signals.set_pinned_tx.try_set(Some(pv));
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
                    let _ = self.inner.signals.set_sse_ts.try_set(ts.min(now));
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
        self.clear_sync_watchdog();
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
                if !st.resume_attempted && st.mirror.resync_reason().is_none() {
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
                let is_resync = should_mark_retry_as_resync(
                    retry_client
                        .inner
                        .state
                        .borrow()
                        .mirror
                        .revision()
                        .is_some(),
                );
                retry_client.fetch_and_connect(is_resync);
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
}

pub(super) fn upgrade_client(
    weak: &Weak<ClientInner>,
) -> Option<HeartbeatClient> {
    weak.upgrade().map(|inner| HeartbeatClient { inner })
}

type FetchCallbacks = (Box<dyn FnOnce(u16, String)>, Box<dyn FnOnce(String)>);
type FetchJsCallbacks =
    (Box<dyn FnOnce(u16, JsValue)>, Box<dyn FnOnce(String)>);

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
    fn catch_js(this: &JsPromise, on_rejected: &JsValue) -> js_sys::Promise;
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

/// Cached session-lifetime no-op callback for side-branch `.catch()` rejection
/// suppression (avoids both `new Function("")` under strict CSP and per-visit
/// `Closure::once_into_js` leaks).
fn js_noop_fn() -> JsValue {
    thread_local! {
        static NOOP: Closure<dyn FnMut(JsValue)> =
            Closure::new(|_: JsValue| {});
    }
    NOOP.with(|c| c.as_ref().clone())
}

/// Abort and clear any unconsumed `window.__hbEarlySnapshot` prefetch (e.g. if
/// the user leaves `/observatory/heartbeat` before `/js/heartbeat.js` finishes
/// loading and `HeartbeatClient::start` claims the promise).
pub fn abort_early_snapshot_prefetch() {
    let Some(win) = web_sys::window() else {
        return;
    };
    let key = JsValue::from_str("__hbEarlySnapshot");
    let Ok(existing) = js_sys::Reflect::get(&win, &key) else {
        return;
    };
    let _ = js_sys::Reflect::delete_property(&win, &key);
    if existing.is_undefined() || existing.is_null() {
        return;
    }
    if let Ok(abort_fn) =
        js_sys::Reflect::get(&existing, &JsValue::from_str("abort"))
    {
        if let Ok(f) = abort_fn.dyn_into::<js_sys::Function>() {
            let _ = f.call0(&existing);
        }
    }
}

/// Start prefetching `/api/stats/heartbeat/snapshot` into `window.__hbEarlySnapshot`
/// if a reusable (<90s) prefetch is not already in flight. Covers client-side SPA
/// navigation onto `/observatory/heartbeat` (full page loads already start this
/// fetch inside `<head>` before WASM boots).
pub fn prefetch_heartbeat_snapshot() {
    let Some(win) = web_sys::window() else {
        return;
    };
    let noop = js_noop_fn();
    // Kick off route-scoped `/js/heartbeat.js` module load in parallel with
    // snapshot prefetch during SPA navigations onto `/observatory/heartbeat`.
    if let Ok(ensure_fn) =
        js_sys::Reflect::get(&win, &JsValue::from_str("__hbEnsureLoaded"))
    {
        if let Ok(f) = ensure_fn.dyn_into::<js_sys::Function>() {
            if let Ok(p) = f.call0(&win) {
                let _ = p.unchecked_ref::<JsPromise>().catch_js(&noop);
            }
        }
    }
    let key = JsValue::from_str("__hbEarlySnapshot");
    if let Ok(existing) = js_sys::Reflect::get(&win, &key) {
        if !existing.is_undefined() && !existing.is_null() {
            let ts = js_sys::Reflect::get(&existing, &JsValue::from_str("ts"))
                .ok()
                .and_then(|v| v.as_f64())
                .unwrap_or(0.0);
            if early_snapshot_is_reusable(js_sys::Date::now() - ts) {
                return;
            }
            if let Ok(abort_fn) =
                js_sys::Reflect::get(&existing, &JsValue::from_str("abort"))
            {
                if let Ok(f) = abort_fn.dyn_into::<js_sys::Function>() {
                    let _ = f.call0(&existing);
                }
            }
        }
    }
    let (promise, abort_ctrl) = match AbortController::new() {
        Ok(ctrl) => {
            let init = RequestInit::new();
            init.set_signal(Some(&ctrl.signal()));
            (
                win.fetch_with_str_and_init(
                    "/api/stats/heartbeat/snapshot",
                    &init,
                ),
                Some(ctrl),
            )
        }
        Err(_) => (win.fetch_with_str("/api/stats/heartbeat/snapshot"), None),
    };
    // Attach a side-branch no-op catch handler so offline/unconsumed
    // prefetch rejections never emit `unhandledrejection`, while preserving
    // the original `promise` for `attach_response_promise_js` to observe errors.
    let _ = promise.unchecked_ref::<JsPromise>().catch_js(&noop);
    let obj = js_sys::Object::new();
    let _ = js_sys::Reflect::set(
        &obj,
        &JsValue::from_str("ts"),
        &JsValue::from_f64(js_sys::Date::now()),
    );
    let _ = js_sys::Reflect::set(&obj, &JsValue::from_str("promise"), &promise);
    if let Some(ctrl) = abort_ctrl {
        // Pure-JS bound `ctrl.abort` avoids allocating a wasm-bindgen Closure
        // that would leak whenever the prefetch succeeds un-aborted.
        if let Ok(abort_fn) =
            js_sys::Reflect::get(&ctrl, &JsValue::from_str("abort"))
                .and_then(|v| v.dyn_into::<js_sys::Function>())
        {
            let bound = abort_fn.bind0(&ctrl);
            let _ =
                js_sys::Reflect::set(&obj, &JsValue::from_str("abort"), &bound);
        }
    }
    let _ = js_sys::Reflect::set(&win, &key, &obj);
}

fn take_early_snapshot_promise(
) -> Option<(js_sys::Promise, Option<js_sys::Function>)> {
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
    let abort_fn = js_sys::Reflect::get(&existing, &JsValue::from_str("abort"))
        .ok()
        .and_then(|v| v.dyn_into::<js_sys::Function>().ok());
    if !early_snapshot_is_reusable(js_sys::Date::now() - ts) {
        if let Some(f) = abort_fn {
            let _ = f.call0(&existing);
        }
        return None;
    }
    let promise =
        js_sys::Reflect::get(&existing, &JsValue::from_str("promise"))
            .ok()?
            .dyn_into::<js_sys::Promise>()
            .ok()?;
    Some((promise, abort_fn))
}

fn fetch_text_js_with_abort(
    url: &str,
    controller: &AbortController,
    on_headers: impl FnOnce(u16) + 'static,
    on_ok: impl FnOnce(u16, JsValue) + 'static,
    on_err: impl FnOnce(String) + 'static,
) {
    let Some(win) = web_sys::window() else {
        on_err("window unavailable".to_string());
        return;
    };
    let init = RequestInit::new();
    init.set_signal(Some(&controller.signal()));
    let promise = win.fetch_with_str_and_init(url, &init);
    attach_response_promise_js(promise, on_headers, on_ok, on_err);
}

fn attach_response_promise_js(
    promise: js_sys::Promise,
    on_headers: impl FnOnce(u16) + 'static,
    on_ok: impl FnOnce(u16, JsValue) + 'static,
    on_err: impl FnOnce(String) + 'static,
) {
    let callbacks: Rc<RefCell<Option<FetchJsCallbacks>>> =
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
        on_headers(status);
        match resp.text() {
            Ok(text_promise) => {
                let cbs_text_ok = Rc::clone(&cbs_resp);
                let cbs_text_err = Rc::clone(&cbs_resp);
                let on_text_ok = Closure::once_into_js(move |txt: JsValue| {
                    if let Some((on_ok, _)) = cbs_text_ok.borrow_mut().take() {
                        on_ok(status, txt);
                    }
                });
                let on_text_err = Closure::once_into_js(move |e: JsValue| {
                    if let Some((_, on_err)) = cbs_text_err.borrow_mut().take()
                    {
                        on_err(format!("{e:?}"));
                    }
                });
                let _ = promise_then2(&text_promise, &on_text_ok, &on_text_err);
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

pub(super) fn fetch_text_with_abort(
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
                let on_text_ok = Closure::once_into_js(move |txt: JsValue| {
                    let body = txt.as_string().unwrap_or_default();
                    if let Some((on_ok, _)) = cbs_text_ok.borrow_mut().take() {
                        on_ok(status, body);
                    }
                });
                let on_text_err = Closure::once_into_js(move |e: JsValue| {
                    if let Some((_, on_err)) = cbs_text_err.borrow_mut().take()
                    {
                        on_err(format!("{e:?}"));
                    }
                });
                let _ = promise_then2(&text_promise, &on_text_ok, &on_text_err);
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
