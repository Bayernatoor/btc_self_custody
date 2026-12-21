//! JS interop for `/observatory/heartbeat` (hydrate `wasm_bindgen` externs + SSR stubs).

#[cfg(feature = "hydrate")]
use wasm_bindgen::prelude::*;

// ---------------------------------------------------------------------------
// JS interop: heartbeat.js functions
// ---------------------------------------------------------------------------

#[cfg(feature = "hydrate")]
#[wasm_bindgen]
extern "C" {
    #[wasm_bindgen(js_name = initHeartbeat)]
    pub(super) fn init_heartbeat(canvas_id: &str);

    #[wasm_bindgen(js_name = pushHeartbeatBlocks)]
    pub(super) fn push_heartbeat_blocks(json: &str, replay: bool);

    #[wasm_bindgen(js_name = updateHeartbeatLive)]
    pub(super) fn update_heartbeat_live(json: &str);

    #[wasm_bindgen(js_name = setHeartbeatLandmarks)]
    pub(super) fn set_heartbeat_landmarks(json: &str);

    #[wasm_bindgen(js_name = destroyHeartbeat)]
    pub(super) fn destroy_heartbeat();

    // Phase 2: Vital signs
    #[wasm_bindgen(js_name = getHeartbeatVitals)]
    pub(super) fn get_heartbeat_vitals() -> String;

    // Phase 3: Rhythm strip
    #[wasm_bindgen(js_name = renderRhythmStrip)]
    pub(super) fn render_rhythm_strip(canvas_id: &str, blocks_json: &str);

    // Freshest block on the SSE/ZMQ-driven timeline (JSON {height, timestamp})
    #[wasm_bindgen(js_name = getHeartbeatLatestBlock)]
    pub(super) fn get_heartbeat_latest_block() -> String;

    // SSE connection state: "live" | "stale" | "disconnected"
    #[wasm_bindgen(js_name = getHeartbeatConnectionState)]
    pub(super) fn get_heartbeat_connection_state() -> String;

    // Block detail modal defined in stats.js (pass JS Number via f64).
    #[wasm_bindgen(js_name = showBlockDetail, catch)]
    fn js_show_block_detail(height: f64) -> Result<(), JsValue>;
}

#[cfg(feature = "hydrate")]
pub(super) fn show_block_detail_js(height: u64) {
    let _ = js_show_block_detail(height as f64);
}

/// Resolve once `/js/heartbeat.js` (route-scoped in `app.rs`) has attached
/// `window.initHeartbeat`, invoking `on_ready` synchronously if already loaded.
#[cfg(feature = "hydrate")]
pub(super) fn ensure_heartbeat_module_ready(on_ready: impl FnOnce() + 'static) {
    use leptos::web_sys::js_sys;
    use wasm_bindgen::JsCast;

    let win = leptos::prelude::window();
    let already_ready =
        js_sys::Reflect::get(&win, &JsValue::from_str("initHeartbeat"))
            .ok()
            .is_some_and(|v| v.is_function());
    if already_ready {
        on_ready();
        return;
    }
    let ensure_fn =
        js_sys::Reflect::get(&win, &JsValue::from_str("__hbEnsureLoaded"))
            .ok()
            .and_then(|v| v.dyn_into::<js_sys::Function>().ok());
    if let Some(f) = ensure_fn {
        if let Ok(promise_val) = f.call0(&win) {
            if let Ok(promise) = promise_val.dyn_into::<js_sys::Promise>() {
                let mut cb_opt = Some(on_ready);
                let then_cb = Closure::once(move |_val: JsValue| {
                    if let Some(cb) = cb_opt.take() {
                        cb();
                    }
                });
                let _ = promise.then(&then_cb);
                then_cb.forget();
                return;
            }
        }
    }
    on_ready();
}

/// Open the Transaction Anatomy modal once `#tx-detail-modal` (portaled by
/// `<BlockDetailModal/>`) and `window.showTxDetail` (from deferred `stats.js`)
/// are both present in the DOM. Retries briefly so cold loads of
/// `/observatory/tx/<txid>` or `/observatory/heartbeat?tx=<txid>&anatomy=1`
/// never race hydration or script execution.
#[cfg(feature = "hydrate")]
pub(super) fn open_tx_anatomy_when_ready(
    txid: String,
    attempt: u8,
    alive: leptos::prelude::StoredValue<bool>,
) {
    use leptos::prelude::WithValue;
    let delay_ms = if attempt == 0 { 20 } else { 60 };
    leptos::prelude::set_timeout(
        move || {
            if !alive.try_with_value(|a| *a).unwrap_or(false) {
                return;
            }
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
                crate::routes::observatory::components::show_tx_detail(&txid);
                return;
            }
            if attempt < 25 {
                open_tx_anatomy_when_ready(txid, attempt + 1, alive);
            }
        },
        std::time::Duration::from_millis(delay_ms),
    );
}

#[cfg(not(feature = "hydrate"))]
pub(super) fn show_block_detail_js(_height: u64) {}

#[cfg(not(feature = "hydrate"))]
pub(super) fn push_heartbeat_blocks(_: &str, _: bool) {}
#[cfg(not(feature = "hydrate"))]
pub(super) fn update_heartbeat_live(_: &str) {}
#[cfg(not(feature = "hydrate"))]
pub(super) fn destroy_heartbeat() {}
#[cfg(not(feature = "hydrate"))]
pub(super) fn get_heartbeat_vitals() -> String {
    "{}".to_string()
}
#[cfg(not(feature = "hydrate"))]
pub(super) fn render_rhythm_strip(_: &str, _: &str) {}
#[cfg(not(feature = "hydrate"))]
#[allow(dead_code)]
pub(super) fn get_heartbeat_latest_block() -> String {
    "{}".to_string()
}
#[cfg(not(feature = "hydrate"))]
#[allow(dead_code)]
pub(super) fn get_heartbeat_connection_state() -> String {
    "live".to_string()
}
