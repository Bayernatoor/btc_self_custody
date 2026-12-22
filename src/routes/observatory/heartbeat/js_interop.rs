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
    pub(super) fn init_heartbeat(canvas_id: &str) -> bool;

    #[wasm_bindgen(js_name = pushHeartbeatBlocks)]
    pub(super) fn push_heartbeat_blocks(json: &str, replay: bool);

    #[wasm_bindgen(js_name = updateHeartbeatLive)]
    pub(super) fn update_heartbeat_live(json: &str);

    #[wasm_bindgen(js_name = setHeartbeatLandmarks)]
    pub(super) fn set_heartbeat_landmarks(json: &str);

    #[wasm_bindgen(js_name = destroyHeartbeat)]
    pub(super) fn destroy_heartbeat();

    #[wasm_bindgen(js_name = destroyHeartbeat)]
    pub(super) fn destroy_heartbeat_canvas(
        canvas: &leptos::web_sys::HtmlCanvasElement,
    );

    // Phase 2: Vital signs
    #[wasm_bindgen(js_name = getHeartbeatVitals)]
    pub(super) fn get_heartbeat_vitals() -> String;

    // Phase 3: Rhythm strip
    #[wasm_bindgen(js_name = renderRhythmStrip)]
    pub(super) fn render_rhythm_strip(canvas_id: &str, blocks_json: &str);

    #[wasm_bindgen(js_name = getHeartbeatRecentBlocks)]
    pub(super) fn get_heartbeat_recent_blocks() -> String;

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

#[cfg(feature = "hydrate")]
#[wasm_bindgen]
extern "C" {
    type JsInteropPromise;

    #[wasm_bindgen(method, js_name = "then")]
    fn then_js(
        this: &JsInteropPromise,
        on_fulfilled: &JsValue,
        on_rejected: &JsValue,
    ) -> leptos::web_sys::js_sys::Promise;
}

#[cfg(feature = "hydrate")]
type ModuleReadyCallbacks = (Box<dyn FnOnce()>, Box<dyn FnOnce()>);

#[cfg(feature = "hydrate")]
fn is_heartbeat_module_attached(win: &leptos::web_sys::Window) -> bool {
    leptos::web_sys::js_sys::Reflect::get(
        win,
        &JsValue::from_str("initHeartbeat"),
    )
    .ok()
    .is_some_and(|v| v.is_function())
}

#[cfg(feature = "hydrate")]
fn ensure_heartbeat_module_attempt(
    attempt: usize,
    alive: leptos::prelude::StoredValue<bool>,
    callbacks: std::rc::Rc<std::cell::RefCell<Option<ModuleReadyCallbacks>>>,
) {
    use leptos::prelude::WithValue;
    use leptos::web_sys::js_sys;
    use wasm_bindgen::JsCast;

    const RETRY_DELAYS_MS: [u64; 3] = [500, 1500, 3000];

    if !alive.try_with_value(|a| *a).unwrap_or(false) {
        let _ = callbacks.borrow_mut().take();
        return;
    }

    let win = leptos::prelude::window();
    if is_heartbeat_module_attached(&win) {
        if let Some((on_ready, _)) = callbacks.borrow_mut().take() {
            on_ready();
        }
        return;
    }

    let schedule_retry_or_fail = move |cbs: std::rc::Rc<
        std::cell::RefCell<Option<ModuleReadyCallbacks>>,
    >| {
        if !alive.try_with_value(|a| *a).unwrap_or(false) {
            let _ = cbs.borrow_mut().take();
            return;
        }
        if let Some(&delay_ms) = RETRY_DELAYS_MS.get(attempt) {
            leptos::prelude::set_timeout(
                move || {
                    ensure_heartbeat_module_attempt(attempt + 1, alive, cbs);
                },
                std::time::Duration::from_millis(delay_ms),
            );
        } else if let Some((_, on_failed)) = cbs.borrow_mut().take() {
            on_failed();
        }
    };

    // Prefer `window.__hbWhenLoaded(cb)` (defined inline in `app.rs`), which
    // invokes a single `Closure::once_into_js(bool)` on BOTH fulfill and reject
    // so zero wasm-bindgen closure handles leak without weak-refs.
    let when_loaded_fn =
        js_sys::Reflect::get(&win, &JsValue::from_str("__hbWhenLoaded"))
            .ok()
            .and_then(|v| v.dyn_into::<js_sys::Function>().ok());
    if let Some(f) = when_loaded_fn {
        let cbs_done = std::rc::Rc::clone(&callbacks);
        let on_done = Closure::once_into_js(move |ok: bool| {
            if !alive.try_with_value(|a| *a).unwrap_or(false) {
                let _ = cbs_done.borrow_mut().take();
                return;
            }
            let win = leptos::prelude::window();
            if ok && is_heartbeat_module_attached(&win) {
                if let Some((on_ready, _)) = cbs_done.borrow_mut().take() {
                    on_ready();
                }
            } else {
                schedule_retry_or_fail(cbs_done);
            }
        });
        if f.call1(&win, &on_done).is_ok() {
            return;
        }
    }

    let ensure_fn =
        js_sys::Reflect::get(&win, &JsValue::from_str("__hbEnsureLoaded"))
            .ok()
            .and_then(|v| v.dyn_into::<js_sys::Function>().ok());
    if let Some(f) = ensure_fn {
        if let Ok(promise_val) = f.call0(&win) {
            if let Ok(promise) = promise_val.dyn_into::<js_sys::Promise>() {
                let cbs_ok = std::rc::Rc::clone(&callbacks);
                let cbs_err = std::rc::Rc::clone(&callbacks);
                let on_ok = Closure::once_into_js(move |_val: JsValue| {
                    if !alive.try_with_value(|a| *a).unwrap_or(false) {
                        let _ = cbs_ok.borrow_mut().take();
                        return;
                    }
                    let win = leptos::prelude::window();
                    if is_heartbeat_module_attached(&win) {
                        if let Some((on_ready, _)) = cbs_ok.borrow_mut().take()
                        {
                            on_ready();
                        }
                    } else {
                        schedule_retry_or_fail(cbs_ok);
                    }
                });
                let on_err = Closure::once_into_js(move |_err: JsValue| {
                    schedule_retry_or_fail(cbs_err);
                });
                let _ = promise
                    .unchecked_ref::<JsInteropPromise>()
                    .then_js(&on_ok, &on_err);
                return;
            }
        }
    }

    schedule_retry_or_fail(callbacks);
}

/// Resolve once `/js/heartbeat.js` (route-scoped in `app.rs`) has attached
/// `window.initHeartbeat`, invoking `on_ready` synchronously if already loaded.
/// On rejection or missing attachment, retries with bounded backoff while the
/// component remains mounted and invokes `on_failed` once retries are exhausted
/// so the page never freezes behind its loading overlay.
#[cfg(feature = "hydrate")]
pub(super) fn ensure_heartbeat_module_ready(
    alive: leptos::prelude::StoredValue<bool>,
    on_ready: impl FnOnce() + 'static,
    on_failed: impl FnOnce() + 'static,
) {
    let callbacks = std::rc::Rc::new(std::cell::RefCell::new(Some((
        Box::new(on_ready) as Box<dyn FnOnce()>,
        Box::new(on_failed) as Box<dyn FnOnce()>,
    ))));
    ensure_heartbeat_module_attempt(0, alive, callbacks);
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
pub(super) fn get_heartbeat_recent_blocks() -> String {
    "[]".to_string()
}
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
