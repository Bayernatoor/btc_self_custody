//! JS interop bridge (hydrate `wasm_bindgen` externs + non-hydrate SSR stubs).

// ---------------------------------------------------------------------------
// JS interop bridge (hydrate externs + non-hydrate SSR stubs)
// ---------------------------------------------------------------------------

#[cfg(feature = "hydrate")]
mod imp {
    use wasm_bindgen::prelude::*;

    #[wasm_bindgen]
    extern "C" {
        #[wasm_bindgen(js_name = hbV2InstallSnapshot, catch)]
        fn js_hb_v2_install_snapshot(
            json: &str,
            is_resync: bool,
        ) -> Result<(), JsValue>;

        #[wasm_bindgen(js_name = hbV2InstallSnapshot, catch)]
        fn js_hb_v2_install_snapshot_js(
            json: &JsValue,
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

        #[wasm_bindgen(js_name = hbV2FocusLineageChain, catch)]
        fn js_hb_v2_focus_lineage_chain() -> Result<bool, JsValue>;

        #[wasm_bindgen(js_name = hbV2SetSpotlightFilter, catch)]
        fn js_hb_v2_set_spotlight_filter(
            band_mask: u32,
            xray_mask: u32,
            block_mask: u32,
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

    pub fn hb_v2_install_snapshot_js(json: &JsValue, is_resync: bool) {
        let _ = js_hb_v2_install_snapshot_js(json, is_resync);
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

    pub fn hb_v2_focus_lineage_chain() -> bool {
        js_hb_v2_focus_lineage_chain().unwrap_or(false)
    }

    pub fn hb_v2_set_spotlight_filter(
        band_mask: u16,
        xray_mask: u32,
        block_mask: u8,
    ) {
        let _ = js_hb_v2_set_spotlight_filter(
            u32::from(band_mask),
            xray_mask,
            u32::from(block_mask),
        );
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
mod imp {
    pub fn hb_v2_install_snapshot(_json: &str, _is_resync: bool) {}
    pub fn hb_v2_apply_effect(_json: &str) {}
    pub fn hb_v2_focus_tx(_txid: &str) -> bool {
        false
    }
    pub fn hb_v2_set_pinned_tx(_txid: Option<&str>) {}
    pub fn hb_v2_set_pinned_lineage(_lineage_json: Option<&str>) {}
    pub fn hb_v2_focus_lineage_chain() -> bool {
        false
    }
    pub fn hb_v2_set_spotlight_filter(
        _band_mask: u16,
        _xray_mask: u32,
        _block_mask: u8,
    ) {
    }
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

pub use imp::{
    hb_v2_apply_effect, hb_v2_enter_history_mode, hb_v2_exit_history_mode,
    hb_v2_focus_block_height, hb_v2_focus_lineage_chain,
    hb_v2_focus_pending_slot, hb_v2_focus_tx, hb_v2_install_snapshot,
    hb_v2_is_pending_slot_offscreen, hb_v2_set_connection_state,
    hb_v2_set_pinned_lineage, hb_v2_set_pinned_tx, hb_v2_set_spotlight_filter,
    hb_v2_step_spotlight,
};

#[cfg(feature = "hydrate")]
pub(super) use imp::{
    hb_v2_install_snapshot_js, refresh_rhythm_strip_from_canvas,
};
