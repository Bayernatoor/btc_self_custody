//! Interactive Mempool Package & Lineage Tree Inspector modal.
//!
//! Renders a pure-Rust layered topological SVG DAG with drag-to-pan and
//! edge-arrow navigation, Bitcoin Core default package limit meters, a
//! sortable per-hop transaction table, and 1-click researcher exports
//! (JSON, CSV, Graphviz DOT, Mermaid).

use std::collections::HashMap;

use leptos::prelude::*;
#[cfg(feature = "hydrate")]
use wasm_bindgen::prelude::*;

use super::metric_tips::{self, MetricTip};
use crate::stats::lineage::{
    build_dag_layout, export_lineage_csv, export_lineage_dot,
    export_lineage_json, export_lineage_mermaid, format_fee_rate_compact,
    node_role_label, short_txid, LineageNode, PackageShape, TxLineage,
    CORE_DEFAULT_ANCESTOR_LIMIT, CORE_DEFAULT_DESCENDANT_LIMIT,
    CORE_DEFAULT_PACKAGE_VSIZE_LIMIT,
};

/// Active root transaction and lineage snapshot shown in the shared
/// Observatory Mempool Package Tree Inspector modal.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct PackageModalTarget {
    pub txid: String,
    pub lineage: TxLineage,
}

/// Shared Leptos context provided by `ObservatoryPage` so any Observatory view
/// (Lookout, Logbook, Readings, Heartbeat, etc.) can swap TX Anatomy for the
/// interactive Package Tree Inspector in-place without leaving the page.
#[derive(Clone, Copy)]
pub(super) struct ObservatoryPackageModal {
    pub open: RwSignal<bool>,
    pub target: RwSignal<Option<PackageModalTarget>>,
    /// Currently pinned txid on Heartbeat (when Heartbeat is mounted), so the
    /// modal can show `Pinned` vs `Pin ->` accurately on every row.
    pub pinned_heartbeat_txid: RwSignal<Option<String>>,
    /// Registered by `HeartbeatPage` while mounted so clicking `Pin` inside the
    /// modal pins in-place on Heartbeat; when `None`, `ObservatoryPage`
    /// navigates to `/observatory/heartbeat?tx=<txid>`.
    pub heartbeat_pin_cb: RwSignal<Option<Callback<String>>>,
}

impl ObservatoryPackageModal {
    pub(super) fn new() -> Self {
        Self {
            open: RwSignal::new(false),
            target: RwSignal::new(None),
            pinned_heartbeat_txid: RwSignal::new(None),
            heartbeat_pin_cb: RwSignal::new(None),
        }
    }

    pub(super) fn open_with(&self, txid: String, lineage: TxLineage) {
        self.target.set(Some(PackageModalTarget { txid, lineage }));
        self.open.set(true);
    }
}

#[cfg(feature = "hydrate")]
#[wasm_bindgen]
extern "C" {
    #[wasm_bindgen(js_name = hbDownloadTextFile)]
    fn hb_download_text_file(filename: &str, mime: &str, content: &str);
}

#[cfg(not(feature = "hydrate"))]
fn hb_download_text_file(_filename: &str, _mime: &str, _content: &str) {}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SortCol {
    Hop,
    FeeRate,
    Vsize,
    FirstSeen,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ExportFormat {
    Json,
    Csv,
    Dot,
    Mermaid,
}

impl ExportFormat {
    const fn label(self) -> &'static str {
        match self {
            Self::Json => "JSON",
            Self::Csv => "CSV",
            Self::Dot => "DOT",
            Self::Mermaid => "Mermaid",
        }
    }

    const fn ext(self) -> &'static str {
        match self {
            Self::Json => "json",
            Self::Csv => "csv",
            Self::Dot => "dot",
            Self::Mermaid => "mmd",
        }
    }

    const fn mime(self) -> &'static str {
        match self {
            Self::Json => "application/json;charset=utf-8",
            Self::Csv => "text/csv;charset=utf-8",
            Self::Dot => "text/vnd.graphviz;charset=utf-8",
            Self::Mermaid => "text/plain;charset=utf-8",
        }
    }

    const fn tip(self) -> &'static str {
        match self {
            Self::Json => {
                "Structured package snapshot with nodes, edges, and fee metrics."
            }
            Self::Csv => {
                "Spreadsheet-ready per-hop table (hop, txid, role, fees, size, first seen)."
            }
            Self::Dot => {
                "Graphviz DOT graph source for rendering with dot or Graphviz tools."
            }
            Self::Mermaid => {
                "Mermaid flowchart markup for Markdown docs, GitHub, and notes."
            }
        }
    }
}

/// Concise plain-English explainer for each classified `PackageShape`.
const fn shape_tooltip(shape: PackageShape) -> &'static str {
    match shape {
        PackageShape::CpfpRescue => {
            "Child-Pays-For-Parent: a higher-fee descendant lifts the combined package rate so miners have an incentive to confirm a low-fee parent."
        }
        PackageShape::PeelChain => {
            "A single line of unconfirmed transactions where each hop spends the previous output, often seen in exchange payouts or automated scripts."
        }
        PackageShape::FanOutTree => {
            "One transaction splits into multiple unconfirmed child branches spending different outputs."
        }
        PackageShape::Consolidation => {
            "Multiple unconfirmed parent transactions converge into a single child transaction."
        }
        PackageShape::ParentChildPair => {
            "Two linked unconfirmed transactions: one parent and one child spending its output."
        }
        PackageShape::ComplexDag => {
            "A multi-branch unconfirmed dependency graph with both fan-out and merge links."
        }
    }
}

/// Restrained badge color classes for each structural `PackageShape`.
/// Reserves color strictly for semantic meaning (safe = CPFP boost,
/// info = ancestor chain, neutral white ramp for structural shapes).
pub(super) const fn shape_badge_classes(shape: PackageShape) -> &'static str {
    match shape {
        PackageShape::CpfpRescue => {
            "bg-safe-tint/10 border-safe-tint/25 text-safe-text"
        }
        PackageShape::PeelChain => {
            "bg-info-tint/10 border-info-tint/25 text-info-text"
        }
        PackageShape::FanOutTree
        | PackageShape::Consolidation
        | PackageShape::ParentChildPair
        | PackageShape::ComplexDag => {
            "bg-white/[0.06] border-white/15 text-white/80"
        }
    }
}

fn format_compact_seen(ts: Option<u64>) -> String {
    let Some(ts) = ts.filter(|&t| t > 0) else {
        return "--".to_string();
    };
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
        let same_day = date.get_full_year() == now.get_full_year()
            && date.get_month() == now.get_month()
            && date.get_date() == now.get_date();
        let older_18h = now_secs.saturating_sub(ts) > 18 * 3600;
        if !same_day || older_18h {
            let month = MONTHS
                .get(date.get_month() as usize)
                .copied()
                .unwrap_or("???");
            format!(
                "{month} {}, {:02}:{:02}",
                date.get_date(),
                date.get_hours(),
                date.get_minutes(),
            )
        } else {
            format!(
                "{:02}:{:02}:{:02}",
                date.get_hours(),
                date.get_minutes(),
                date.get_seconds(),
            )
        }
    }
    #[cfg(not(feature = "hydrate"))]
    {
        chrono::DateTime::from_timestamp(ts as i64, 0)
            .map(|dt| dt.format("%b %-d, %H:%M UTC").to_string())
            .unwrap_or_else(|| "--".to_string())
    }
}

fn build_export_payload(
    fmt: ExportFormat,
    root_txid: &str,
    lineage: &TxLineage,
) -> String {
    match fmt {
        ExportFormat::Json => export_lineage_json(root_txid, lineage),
        ExportFormat::Csv => export_lineage_csv(root_txid, lineage),
        ExportFormat::Dot => export_lineage_dot(root_txid, lineage),
        ExportFormat::Mermaid => export_lineage_mermaid(root_txid, lineage),
    }
}

fn copy_text_clipboard(text: &str) {
    let _ = crate::routes::observatory::helpers::copy_to_clipboard(text);
}

#[derive(Default)]
#[cfg_attr(not(feature = "hydrate"), allow(dead_code))]
struct DragPanState {
    active: bool,
    moved: bool,
    start_x: i32,
    start_scroll_left: i32,
}

/// Interactive modal showing the topological DAG, Core package limit meters,
/// sortable hop table, and 1-click JSON/CSV/DOT/Mermaid exports for an
/// unconfirmed transaction's mempool package.
#[component]
pub(super) fn PackageTreeInspectorModal(
    open: ReadSignal<bool>,
    set_open: WriteSignal<bool>,
    target: ReadSignal<Option<PackageModalTarget>>,
    pinned_heartbeat_txid: ReadSignal<Option<String>>,
    on_jump_tx: Callback<String>,
) -> impl IntoView {
    let (focused_txid, set_focused_txid) = signal(Option::<String>::None);
    let (sort_col, set_sort_col) = signal(SortCol::Hop);
    let (sort_asc, set_sort_asc) = signal(true);
    let (export_fmt, set_export_fmt) = signal(ExportFormat::Json);
    let (export_copied, set_export_copied) = signal(false);
    let (copied_row_txid, set_copied_row_txid) = signal(Option::<String>::None);

    // DAG horizontal pan state (hidden native scrollbar, drag + edge arrows).
    let dag_scroll_ref: NodeRef<leptos::html::Div> = NodeRef::new();
    let modal_body_ref: NodeRef<leptos::html::Div> = NodeRef::new();
    #[cfg_attr(not(feature = "hydrate"), allow(unused_variables))]
    let (can_scroll_left, set_can_scroll_left) = signal(false);
    #[cfg_attr(not(feature = "hydrate"), allow(unused_variables))]
    let (can_scroll_right, set_can_scroll_right) = signal(false);
    #[cfg_attr(not(feature = "hydrate"), allow(unused_variables))]
    let (is_dragging_dag, set_is_dragging_dag) = signal(false);
    #[cfg_attr(not(feature = "hydrate"), allow(unused_variables))]
    let (smooth_dag_scroll, set_smooth_dag_scroll) = signal(false);
    let drag_state = StoredValue::new_local(DragPanState::default());
    let node_centers = StoredValue::new_local(HashMap::<String, f64>::new());
    let ordered_txids = StoredValue::new_local(Vec::<String>::new());

    let scroll_table_row_into_view = move |txid: &str| {
        #[cfg(feature = "hydrate")]
        {
            if let (Some(body_el), Some(doc)) = (
                modal_body_ref.get_untracked(),
                leptos::web_sys::window().and_then(|w| w.document()),
            ) {
                if let Some(row_el) =
                    doc.get_element_by_id(&format!("pkg-row-{txid}"))
                {
                    let container_rect = body_el.get_bounding_client_rect();
                    let row_rect = row_el.get_bounding_client_rect();
                    let pad = 16.0;
                    if row_rect.top() < container_rect.top() + pad {
                        let delta =
                            row_rect.top() - (container_rect.top() + pad);
                        body_el.set_scroll_top(
                            (body_el.scroll_top() as f64 + delta).round()
                                as i32,
                        );
                    } else if row_rect.bottom() > container_rect.bottom() - pad
                    {
                        let delta =
                            row_rect.bottom() - (container_rect.bottom() - pad);
                        body_el.set_scroll_top(
                            (body_el.scroll_top() as f64 + delta).round()
                                as i32,
                        );
                    }
                }
            }
        }
        #[cfg(not(feature = "hydrate"))]
        {
            let _ = txid;
        }
    };

    let sync_scroll_bounds = move || {
        #[cfg(feature = "hydrate")]
        {
            if let Some(el) = dag_scroll_ref.get_untracked() {
                let sl = el.scroll_left();
                let cw = el.client_width();
                let sw = el.scroll_width();
                let _ = set_can_scroll_left.try_set(sl > 4);
                let _ = set_can_scroll_right.try_set(sl + cw < sw - 4);
            } else {
                let _ = set_can_scroll_left.try_set(false);
                let _ = set_can_scroll_right.try_set(false);
            }
        }
    };

    let scroll_dag_to_txid = move |txid: &str, smooth: bool| {
        #[cfg(feature = "hydrate")]
        {
            let target_cx = node_centers
                .try_with_value(|m| m.get(txid).copied())
                .flatten();
            if let (Some(el), Some(cx)) =
                (dag_scroll_ref.get_untracked(), target_cx)
            {
                let cw = el.client_width() as f64;
                let sw = el.scroll_width() as f64;
                let max_sl = (sw - cw).max(0.0);
                // Account for px-4 (16px) left padding on the scroll viewport.
                let desired = (cx + 16.0 - cw * 0.5).clamp(0.0, max_sl);
                let _ = set_smooth_dag_scroll.try_set(smooth);
                el.set_scroll_left(desired.round() as i32);
                sync_scroll_bounds();
            }
        }
        #[cfg(not(feature = "hydrate"))]
        {
            let _ = (txid, smooth);
        }
    };

    let nudge_dag_scroll = move |delta_px: i32| {
        #[cfg(feature = "hydrate")]
        {
            if let Some(el) = dag_scroll_ref.get_untracked() {
                let max_sl = (el.scroll_width() - el.client_width()).max(0);
                let next = (el.scroll_left() + delta_px).clamp(0, max_sl);
                set_smooth_dag_scroll.set(true);
                el.set_scroll_left(next);
                set_can_scroll_left.set(next > 4);
                set_can_scroll_right
                    .set(next + el.client_width() < el.scroll_width() - 4);
            }
        }
        #[cfg(not(feature = "hydrate"))]
        {
            let _ = delta_px;
        }
    };

    // Global Escape handler + drag-to-pan window mousemove/mouseup + resize listeners.
    #[cfg(feature = "hydrate")]
    {
        use wasm_bindgen::JsCast;
        let on_keydown =
            Closure::<dyn FnMut(leptos::web_sys::KeyboardEvent)>::new(
                move |ev: leptos::web_sys::KeyboardEvent| {
                    if !open.get_untracked() {
                        return;
                    }
                    // Yield Escape and arrow keys to Transaction Anatomy when it is open above us.
                    if let Some(tx_modal) = leptos::web_sys::window()
                        .and_then(|w| w.document())
                        .and_then(|d| d.get_element_by_id("tx-detail-modal"))
                    {
                        if !tx_modal.class_list().contains("hidden") {
                            return;
                        }
                    }
                    let key = ev.key();
                    if key == "Escape" {
                        ev.prevent_default();
                        ev.stop_propagation();
                        set_open.set(false);
                        return;
                    }
                    if key == "ArrowLeft" || key == "ArrowRight" {
                        // Don't hijack arrow keys inside inputs or textareas.
                        if let Some(target) = ev.target().and_then(|t| {
                            t.dyn_into::<leptos::web_sys::Element>().ok()
                        }) {
                            let tag = target.tag_name();
                            if tag.eq_ignore_ascii_case("INPUT")
                                || tag.eq_ignore_ascii_case("TEXTAREA")
                            {
                                return;
                            }
                        }
                        let step: isize =
                            if key == "ArrowLeft" { -1 } else { 1 };
                        let cur = focused_txid.get_untracked();
                        let next_tx = ordered_txids
                            .try_with_value(|ids| {
                                if ids.is_empty() {
                                    return None;
                                }
                                let idx = cur
                                    .as_deref()
                                    .and_then(|c| {
                                        ids.iter().position(|id| id == c)
                                    })
                                    .unwrap_or(0);
                                let next_idx = (idx as isize + step)
                                    .clamp(0, (ids.len() - 1) as isize)
                                    as usize;
                                ids.get(next_idx).cloned()
                            })
                            .flatten();
                        if let Some(next_id) = next_tx {
                            ev.prevent_default();
                            ev.stop_propagation();
                            set_focused_txid.set(Some(next_id.clone()));
                            scroll_dag_to_txid(&next_id, true);
                            scroll_table_row_into_view(&next_id);
                        }
                    }
                },
            );
        let on_mousemove =
            Closure::<dyn FnMut(leptos::web_sys::MouseEvent)>::new(
                move |ev: leptos::web_sys::MouseEvent| {
                    let active = drag_state
                        .try_with_value(|d| d.active)
                        .unwrap_or(false);
                    if !active {
                        return;
                    }
                    let (start_x, start_sl) = drag_state
                        .try_with_value(|d| (d.start_x, d.start_scroll_left))
                        .unwrap_or((0, 0));
                    let dx = ev.client_x() - start_x;
                    if dx.abs() > 4 {
                        let _ = drag_state.try_update_value(|d| d.moved = true);
                    }
                    if let Some(el) = dag_scroll_ref.get_untracked() {
                        let max_sl =
                            (el.scroll_width() - el.client_width()).max(0);
                        let next = (start_sl - dx).clamp(0, max_sl);
                        el.set_scroll_left(next);
                        set_can_scroll_left.set(next > 4);
                        set_can_scroll_right.set(
                            next + el.client_width() < el.scroll_width() - 4,
                        );
                    }
                },
            );
        let on_mouseup = Closure::<dyn FnMut(leptos::web_sys::MouseEvent)>::new(
            move |_ev: leptos::web_sys::MouseEvent| {
                let was_active =
                    drag_state.try_with_value(|d| d.active).unwrap_or(false);
                if was_active {
                    let _ = drag_state.try_update_value(|d| d.active = false);
                    set_is_dragging_dag.set(false);
                }
            },
        );
        let on_resize = Closure::<dyn FnMut()>::new(move || {
            if open.get_untracked() {
                sync_scroll_bounds();
            }
        });

        if let Some(win) = leptos::web_sys::window() {
            let _ = win.add_event_listener_with_callback(
                "keydown",
                on_keydown.as_ref().unchecked_ref(),
            );
            let _ = win.add_event_listener_with_callback(
                "mousemove",
                on_mousemove.as_ref().unchecked_ref(),
            );
            let _ = win.add_event_listener_with_callback(
                "mouseup",
                on_mouseup.as_ref().unchecked_ref(),
            );
            let _ = win.add_event_listener_with_callback(
                "resize",
                on_resize.as_ref().unchecked_ref(),
            );
        }
        let stored_keydown = StoredValue::new_local(Some(on_keydown));
        let stored_mousemove = StoredValue::new_local(Some(on_mousemove));
        let stored_mouseup = StoredValue::new_local(Some(on_mouseup));
        let stored_resize = StoredValue::new_local(Some(on_resize));
        on_cleanup(move || {
            if let Some(win) = leptos::web_sys::window() {
                if let Some(Some(cb)) =
                    stored_keydown.try_update_value(|v| v.take())
                {
                    let _ = win.remove_event_listener_with_callback(
                        "keydown",
                        cb.as_ref().unchecked_ref(),
                    );
                }
                if let Some(Some(cb)) =
                    stored_mousemove.try_update_value(|v| v.take())
                {
                    let _ = win.remove_event_listener_with_callback(
                        "mousemove",
                        cb.as_ref().unchecked_ref(),
                    );
                }
                if let Some(Some(cb)) =
                    stored_mouseup.try_update_value(|v| v.take())
                {
                    let _ = win.remove_event_listener_with_callback(
                        "mouseup",
                        cb.as_ref().unchecked_ref(),
                    );
                }
                if let Some(Some(cb)) =
                    stored_resize.try_update_value(|v| v.take())
                {
                    let _ = win.remove_event_listener_with_callback(
                        "resize",
                        cb.as_ref().unchecked_ref(),
                    );
                }
            }
        });
    }

    // Track the previously inspected root txid so periodic 15s SWR refreshes on
    // the SAME pinned transaction never yank `focused_txid` or DAG scroll back
    // to hop 0 while the user is exploring another node in the tree.
    let last_root_txid: StoredValue<Option<String>> = StoredValue::new(None);
    #[cfg_attr(not(feature = "hydrate"), allow(unused_variables))]
    let last_centered_key: StoredValue<Option<String>> = StoredValue::new(None);

    // Reset focus and close if the active target clears (e.g. Heartbeat pinned
    // tx confirms or loses lineage). Preserve the user's current `focused_txid`
    // across SWR refreshes when `t.txid` has not changed.
    Effect::new(move |_| {
        let cur = target.get();
        if open.get_untracked() && cur.is_none() {
            set_open.set(false);
        }
        if let Some(t) = cur {
            let changed =
                last_root_txid.get_value().as_deref() != Some(t.txid.as_str());
            if changed {
                last_root_txid.set_value(Some(t.txid.clone()));
                set_focused_txid.set(Some(t.txid));
            }
        } else {
            last_root_txid.set_value(None);
            set_focused_txid.set(None);
        }
    });

    // Auto-center the DAG viewport on hop 0 (the selected TX) ONLY when the
    // modal first opens or the inspected root transaction changes.
    #[cfg(feature = "hydrate")]
    Effect::new(move |_| {
        if !open.get() {
            last_centered_key.set_value(None);
            set_can_scroll_left.set(false);
            set_can_scroll_right.set(false);
            return;
        }
        let Some(root_id) = target.get().map(|t| t.txid) else {
            return;
        };
        if last_centered_key.get_value().as_deref() == Some(root_id.as_str()) {
            return;
        }
        last_centered_key.set_value(Some(root_id.clone()));
        // Double-rAF ensures the modal DOM & SVG layout have committed before
        // measuring scroll_width / client_width, with an 80ms fallback pass.
        // Guards skip centering if the modal closed, unmounted, or the user
        // already focused another node / started dragging.
        let should_center = move |expected_id: &str| {
            open.try_get_untracked() == Some(true)
                && !is_dragging_dag.try_get_untracked().unwrap_or(false)
                && focused_txid.try_get_untracked().flatten().as_deref()
                    == Some(expected_id)
        };
        let id_raf = root_id.clone();
        request_animation_frame(move || {
            request_animation_frame(move || {
                if should_center(&id_raf) {
                    scroll_dag_to_txid(&id_raf, false);
                    sync_scroll_bounds();
                }
            });
        });
        set_timeout(
            move || {
                if should_center(&root_id) {
                    scroll_dag_to_txid(&root_id, false);
                    sync_scroll_bounds();
                }
            },
            std::time::Duration::from_millis(80),
        );
    });

    view! {
        {move || {
            if !open.get() {
                return view! { <div class="hidden"></div> }.into_any();
            }
            let Some(active) = target.get() else {
                return view! { <div class="hidden"></div> }.into_any();
            };
            let lin = active.lineage;
            let root_txid = active.txid;
            let layout = build_dag_layout(&root_txid, &lin);
            let mut centers_map = HashMap::with_capacity(layout.nodes.len());
            let mut ordered_ids = Vec::with_capacity(layout.nodes.len());
            for n in &layout.nodes {
                centers_map.insert(n.txid.clone(), n.x + n.w * 0.5);
                ordered_ids.push(n.txid.clone());
            }
            node_centers.set_value(centers_map);
            ordered_txids.set_value(ordered_ids);
            let pkg_totals_label: Option<String> = {
                let nodes = lin.effective_nodes(&root_txid);
                let mut sum_vb = 0u64;
                let mut sum_sats = 0u64;
                let mut has_vb = false;
                let mut has_sats = false;
                for n in &nodes {
                    if let Some(v) = n.vsize {
                        sum_vb = sum_vb.saturating_add(v);
                        has_vb = true;
                    }
                    if let Some(f) = n.fee_sats {
                        sum_sats = sum_sats.saturating_add(f);
                        has_sats = true;
                    }
                }
                match (has_vb, has_sats) {
                    (true, true) => Some(format!(
                        "{} vB \u{b7} {} sats total",
                        super::helpers::format_number(sum_vb),
                        super::helpers::format_number(sum_sats),
                    )),
                    (true, false) => Some(format!(
                        "{} vB total",
                        super::helpers::format_number(sum_vb),
                    )),
                    (false, true) => Some(format!(
                        "{} sats total",
                        super::helpers::format_number(sum_sats),
                    )),
                    (false, false) => None,
                }
            };
            let first_anc_jump: Option<(i32, String)> = layout
                .nodes
                .iter()
                .filter(|n| n.hop < 0)
                .min_by_key(|n| n.hop)
                .map(|n| (n.hop, n.txid.clone()));
            let last_desc_jump: Option<(i32, String)> = layout
                .nodes
                .iter()
                .filter(|n| n.hop > 0)
                .max_by_key(|n| n.hop)
                .map(|n| (n.hop, n.txid.clone()));
            let root_for_jump = root_txid.clone();

            let shape_cls = shape_badge_classes(lin.shape);
            let shape_text = if lin.shape_label.is_empty() {
                lin.shape.badge_label().to_string()
            } else {
                lin.shape_label.clone()
            };
            let cpfp_pill: Option<(String, &'static str, &'static str)> =
                lin.cpfp_badge_label().map(|label| {
                    if lin.cpfp_boosted {
                        (
                            label,
                            "bg-safe-tint/10 border-safe-tint/25 text-safe-text",
                            "Child-Pays-For-Parent: a higher-fee descendant lifts this transaction's effective fee rate so miners have an incentive to confirm it.",
                        )
                    } else {
                        (
                            label,
                            "bg-caution-tint/10 border-caution-tint/25 text-caution-text",
                            "This transaction spends a lower-fee unconfirmed parent, pulling its combined ancestor fee rate down until both confirm together.",
                        )
                    }
                });
            let eff_rate_str = format_fee_rate_compact(lin.effective_fee_rate);
            let walked_n = lin.walked_node_count();
            let total_reported = lin.total_reported_txs();

            // Core package limit percentages (warning caution strictly at >=80%).
            let anc_cnt_pct = ((lin.ancestor_count as f64 / CORE_DEFAULT_ANCESTOR_LIMIT as f64) * 100.0).clamp(0.0, 100.0);
            let desc_cnt_pct = ((lin.descendant_count as f64 / CORE_DEFAULT_DESCENDANT_LIMIT as f64) * 100.0).clamp(0.0, 100.0);
            let anc_vb_pct = ((lin.ancestor_vsize as f64 / CORE_DEFAULT_PACKAGE_VSIZE_LIMIT as f64) * 100.0).clamp(0.0, 100.0);
            let desc_vb_pct = ((lin.descendant_vsize as f64 / CORE_DEFAULT_PACKAGE_VSIZE_LIMIT as f64) * 100.0).clamp(0.0, 100.0);
            let anc_bar_pct = anc_cnt_pct.max(anc_vb_pct);
            let desc_bar_pct = desc_cnt_pct.max(desc_vb_pct);
            let anc_bar_cls = if anc_bar_pct >= 95.0 {
                "bg-[#f7931a]"
            } else if anc_bar_pct >= 80.0 {
                "bg-caution"
            } else {
                "bg-info/85"
            };
            let desc_bar_cls = if desc_bar_pct >= 95.0 {
                "bg-[#f7931a]"
            } else if desc_bar_pct >= 80.0 {
                "bg-caution"
            } else {
                "bg-safe/85"
            };

            let bottleneck_info = lin
                .bottleneck_txid
                .clone()
                .zip(lin.bottleneck_fee_rate);
            let booster_info = lin.booster_txid.clone().zip(lin.booster_fee_rate);

            // Clones for reactive table & export closures.
            let lin_for_table = lin.clone();
            let root_for_table = root_txid.clone();
            let lin_for_copy = lin.clone();
            let root_for_copy = root_txid.clone();
            let lin_for_dl = lin.clone();
            let root_for_dl = root_txid.clone();

            let svg_viewbox = format!("0 0 {:.0} {:.0}", layout.width, layout.height);
            let svg_width_px = format!("{:.0}", layout.width);
            let svg_height_px = format!("{:.0}", layout.height);

            view! {
                <div
                    id="heartbeat-package-inspector-modal"
                    role="dialog"
                    aria-modal="true"
                    aria-label="Mempool Package Tree Inspector"
                    class="fixed inset-0 z-50 flex items-center justify-center p-2 sm:p-4 lg:p-6 bg-[#040c16]/80 backdrop-blur-sm"
                    on:click=move |_| set_open.set(false)
                >
                    <div
                        class="w-full max-w-5xl xl:max-w-6xl 2xl:max-w-7xl max-h-[92vh] flex flex-col bg-[#071320] border border-white/12 rounded-2xl shadow-2xl text-white/85 overflow-hidden"
                        on:click=move |ev| ev.stop_propagation()
                    >
                        // Calm Header (title + single shape pill + selected tx & effective rate)
                        <div class="flex items-center justify-between gap-3 px-4 sm:px-5 py-3 border-b border-white/[0.08] bg-[#081523]">
                            <div class="flex flex-wrap items-center gap-x-3 gap-y-1 min-w-0">
                                <div class="flex flex-wrap items-center gap-2 min-w-0">
                                    <div class="inline-flex items-center gap-1.5">
                                        <h2 class="text-sm sm:text-[15px] font-semibold tracking-tight text-white">
                                            "Mempool Package"
                                        </h2>
                                        <MetricTip tip=metric_tips::PKG_INSPECTOR_TITLE label="Mempool Package"/>
                                    </div>
                                    <span
                                        tabindex="0"
                                        data-tip=shape_tooltip(lin.shape)
                                        data-tip-href="/faq#package-relay-truc-p2a"
                                        data-tip-link="Packages, TRUC & P2A in FAQ \u{2192}"
                                        class=format!("px-2 py-0.5 rounded-full border text-[10px] font-medium {}", shape_cls)
                                    >
                                        {shape_text}
                                    </span>
                                    {cpfp_pill.map(|(label, cls, tip)| view! {
                                        <span
                                            tabindex="0"
                                            data-tip=tip
                                            data-tip-href="/faq#stuck-transaction-rbf-cpfp"
                                            data-tip-link="RBF & CPFP in FAQ \u{2192}"
                                            class=format!("px-2 py-0.5 rounded-full border text-[10px] font-medium {}", cls)
                                        >
                                            {label}
                                        </span>
                                    })}
                                </div>
                                <div class="flex flex-wrap items-center gap-2 text-xs text-white/75">
                                    <span class="hidden sm:inline text-white/35">"|"</span>
                                    <span
                                        tabindex="0"
                                        data-tip="The transaction currently pinned on Heartbeat (hop 0)."
                                    >
                                        "Selected "<span class="font-mono text-[11px] text-white/95">{short_txid(&root_txid)}</span>
                                    </span>
                                    <span class="text-white/40">"\u{b7}"</span>
                                    <span
                                        tabindex="0"
                                        data-tip="Fee rate miners see for this transaction after accounting for unconfirmed parents it depends on and any higher-fee child boosting it (CPFP)."
                                        data-tip-href="/faq#stuck-transaction-rbf-cpfp"
                                        data-tip-link="RBF & CPFP in FAQ \u{2192}"
                                    >
                                        "Effective "<span class="font-mono text-[11px] text-white font-semibold tabular-nums">{eff_rate_str}</span>
                                    </span>
                                </div>
                            </div>
                            <button
                                type="button"
                                aria-label="Close package inspector"
                                class="shrink-0 w-7 h-7 rounded-lg bg-white/[0.06] hover:bg-white/15 border border-white/15 text-white/90 hover:text-white flex items-center justify-center cursor-pointer transition-colors"
                                on:click=move |_| set_open.set(false)
                            >
                                <svg class="w-4 h-4" fill="none" stroke="currentColor" viewBox="0 0 24 24" stroke-width="2.5" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
                                    <path d="M18 6 6 18M6 6l12 12"/>
                                </svg>
                            </button>
                        </div>

                        // Scrollable Body
                        <div
                            node_ref=modal_body_ref
                            class="flex-1 overflow-y-auto scroll-smooth p-4 sm:p-5 space-y-3.5"
                        >
                            // Unified Summary Strip: diagnosis + focus chips + Core limit meters
                            // Both rows share the exact same 2-column grid so the summary text wraps
                            // cleanly above Ancestors and the Bottleneck / CPFP chips align with Descendants.
                            <div class="rounded-xl bg-white/[0.025] border border-white/[0.08] divide-y divide-white/[0.07]">
                                <div class="px-4 py-3 grid grid-cols-1 sm:grid-cols-2 gap-3 sm:gap-6 sm:items-center">
                                    <p class="text-xs sm:text-[13px] text-white/85 leading-relaxed">
                                        {if lin.shape_detail.is_empty() {
                                            format!(
                                                "Unconfirmed mempool package of {} transactions scoring at {} effective.",
                                                total_reported,
                                                format_fee_rate_compact(lin.effective_fee_rate)
                                            )
                                        } else {
                                            lin.shape_detail.clone()
                                        }}
                                    </p>
                                    {(bottleneck_info.is_some() || booster_info.is_some()).then(|| view! {
                                        <div class="flex flex-wrap items-center gap-1.5 sm:justify-start text-[11px]">
                                            {bottleneck_info.map(|(bn_tx, bn_rate)| {
                                                let bn_jump = bn_tx.clone();
                                                view! {
                                                    <button
                                                        type="button"
                                                        class="inline-flex items-center gap-1.5 px-2.5 py-1 rounded-md bg-caution-tint/10 hover:bg-caution-tint/20 border border-caution-tint/25 text-caution-text hover:text-white cursor-pointer transition-colors"
                                                        data-tip="Lowest-fee unconfirmed ancestor dragging down this package's effective fee rate. Click to center it in the graph."
                                                        on:click=move |_| {
                                                            set_focused_txid.set(Some(bn_jump.clone()));
                                                            scroll_dag_to_txid(&bn_jump, true);
                                                            scroll_table_row_into_view(&bn_jump);
                                                        }
                                                    >
                                                        <span class="w-1.5 h-1.5 rounded-full bg-caution shrink-0"></span>
                                                        <span class="text-white/80 font-medium">"Bottleneck"</span>
                                                        <span class="font-mono text-white font-medium">{short_txid(&bn_tx)}</span>
                                                        <span class="font-mono text-caution-text tabular-nums">{format_fee_rate_compact(bn_rate)}</span>
                                                    </button>
                                                }
                                            })}
                                            {booster_info.map(|(bs_tx, bs_rate)| {
                                                let bs_jump = bs_tx.clone();
                                                view! {
                                                    <button
                                                        type="button"
                                                        class="inline-flex items-center gap-1.5 px-2.5 py-1 rounded-md bg-safe-tint/10 hover:bg-safe-tint/20 border border-safe-tint/25 text-safe-text hover:text-white cursor-pointer transition-colors"
                                                        data-tip="Higher-fee descendant paying enough to pull this transaction into a block via CPFP. Click to center it in the graph."
                                                        on:click=move |_| {
                                                            set_focused_txid.set(Some(bs_jump.clone()));
                                                            scroll_dag_to_txid(&bs_jump, true);
                                                            scroll_table_row_into_view(&bs_jump);
                                                        }
                                                    >
                                                        <span class="w-1.5 h-1.5 rounded-full bg-safe shrink-0"></span>
                                                        <span class="text-white/80 font-medium">"CPFP boost"</span>
                                                        <span class="font-mono text-white font-medium">{short_txid(&bs_tx)}</span>
                                                        <span class="font-mono text-safe-text tabular-nums">{format_fee_rate_compact(bs_rate)}</span>
                                                    </button>
                                                }
                                            })}
                                        </div>
                                    })}
                                </div>

                                // Inline Core Default Package Limit Meters (25 txs / 101 kvB)
                                <div class="px-4 py-3 grid grid-cols-1 sm:grid-cols-2 gap-3 sm:gap-6 text-[11px]">
                                    <div class="space-y-1.5">
                                        <div class="flex items-center justify-between gap-2">
                                            <span class="inline-flex items-center gap-1.5 text-white/80 font-semibold uppercase tracking-wider text-[10px]">
                                                <span class="w-1.5 h-1.5 rounded-full bg-info"></span>
                                                <span>"Ancestors"</span>
                                                <MetricTip tip=metric_tips::PKG_ANCESTORS label="Ancestors"/>
                                            </span>
                                            <span class="font-mono text-white/90 tabular-nums">
                                                {format!(
                                                    "{} / {} txs \u{b7} {:.1} / 101 kvB",
                                                    lin.ancestor_count,
                                                    CORE_DEFAULT_ANCESTOR_LIMIT,
                                                    lin.ancestor_vsize as f64 / 1000.0,
                                                )}
                                            </span>
                                        </div>
                                        <div class="h-1 rounded-full bg-white/[0.08] overflow-hidden">
                                            <div
                                                class=format!("h-full rounded-full transition-all {}", anc_bar_cls)
                                                style=format!("width: {:.1}%", anc_bar_pct.max(3.0))
                                            ></div>
                                        </div>
                                    </div>
                                    <div class="space-y-1.5">
                                        <div class="flex items-center justify-between gap-2">
                                            <span class="inline-flex items-center gap-1.5 text-white/80 font-semibold uppercase tracking-wider text-[10px]">
                                                <span class="w-1.5 h-1.5 rounded-full bg-safe"></span>
                                                <span>"Descendants"</span>
                                                <MetricTip tip=metric_tips::PKG_DESCENDANTS label="Descendants"/>
                                            </span>
                                            <span class="font-mono text-white/90 tabular-nums">
                                                {format!(
                                                    "{} / {} txs \u{b7} {:.1} / 101 kvB",
                                                    lin.descendant_count,
                                                    CORE_DEFAULT_DESCENDANT_LIMIT,
                                                    lin.descendant_vsize as f64 / 1000.0,
                                                )}
                                            </span>
                                        </div>
                                        <div class="h-1 rounded-full bg-white/[0.08] overflow-hidden">
                                            <div
                                                class=format!("h-full rounded-full transition-all {}", desc_bar_cls)
                                                style=format!("width: {:.1}%", desc_bar_pct.max(3.0))
                                            ></div>
                                        </div>
                                    </div>
                                </div>
                            </div>

                            // A. Interactive Layered Topological DAG SVG (drag-to-pan + floating edge arrows, no scrollbar)
                            <div class="rounded-xl bg-[#040d18] border border-white/[0.09] overflow-hidden">
                                <div class="flex flex-wrap items-center justify-between gap-2 px-3.5 py-2 border-b border-white/[0.07] bg-white/[0.015] text-[11px] text-white/75">
                                    <div class="flex flex-wrap items-center gap-2">
                                        <span class="text-[10px] text-white/95 font-semibold uppercase tracking-wider">
                                            "Lineage Graph"
                                        </span>
                                        {lin.truncated.then(|| view! {
                                            <span
                                                tabindex="0"
                                                class="text-white/70"
                                                data-tip="Capped at 64 relatives per side for custom-policy packages."
                                            >
                                                {format!("\u{b7} Showing {walked_n} of {total_reported} txs")}
                                            </span>
                                        })}
                                        {move || {
                                            let overflows = can_scroll_left.get() || can_scroll_right.get();
                                            if !overflows {
                                                return None;
                                            }
                                            let anc_btn = first_anc_jump.clone();
                                            let desc_btn = last_desc_jump.clone();
                                            let root_btn = root_for_jump.clone();
                                            Some(view! {
                                                <div class="inline-flex items-center rounded-md border border-white/12 bg-white/[0.03] divide-x divide-white/10 font-mono text-[10px] tabular-nums overflow-hidden">
                                                    {anc_btn.map(|(hop, txid)| {
                                                        view! {
                                                            <button
                                                                type="button"
                                                                data-tip=format!("Jump to earliest ancestor (hop {hop})")
                                                                class="px-1.5 py-0.5 text-info-text hover:bg-info-tint/15 hover:text-white cursor-pointer transition-colors"
                                                                on:click=move |_| {
                                                                    set_focused_txid.set(Some(txid.clone()));
                                                                    scroll_dag_to_txid(&txid, true);
                                                                    scroll_table_row_into_view(&txid);
                                                                }
                                                            >
                                                                {format!("{hop}")}
                                                            </button>
                                                        }
                                                    })}
                                                    <button
                                                        type="button"
                                                        data-tip="Center on selected transaction (hop 0)"
                                                        class="px-1.5 py-0.5 text-[#f7931a] font-semibold hover:bg-[#f7931a]/15 hover:text-[#f4a949] cursor-pointer transition-colors"
                                                        on:click=move |_| {
                                                            set_focused_txid.set(Some(root_btn.clone()));
                                                            scroll_dag_to_txid(&root_btn, true);
                                                            scroll_table_row_into_view(&root_btn);
                                                        }
                                                    >
                                                        "0"
                                                    </button>
                                                    {desc_btn.map(|(hop, txid)| {
                                                        view! {
                                                            <button
                                                                type="button"
                                                                data-tip=format!("Jump to furthest descendant (hop +{hop})")
                                                                class="px-1.5 py-0.5 text-safe-text hover:bg-safe-tint/15 hover:text-white cursor-pointer transition-colors"
                                                                on:click=move |_| {
                                                                    set_focused_txid.set(Some(txid.clone()));
                                                                    scroll_dag_to_txid(&txid, true);
                                                                    scroll_table_row_into_view(&txid);
                                                                }
                                                            >
                                                                {format!("+{hop}")}
                                                            </button>
                                                        }
                                                    })}
                                                </div>
                                                <span class="hidden lg:inline text-white/55">
                                                    "Drag to pan"
                                                </span>
                                            })
                                        }}
                                    </div>
                                    <div class="flex flex-wrap items-center gap-3">
                                        <span
                                            tabindex="0"
                                            data-tip="Unconfirmed transactions that must confirm before the selected transaction (negative hops)."
                                            class="inline-flex items-center gap-1.5"
                                        >
                                            <span class="w-1.5 h-1.5 rounded-full bg-info"></span>
                                            "Ancestors"
                                        </span>
                                        <span
                                            tabindex="0"
                                            data-tip="The inspected transaction (hop 0)."
                                            class="inline-flex items-center gap-1.5"
                                        >
                                            <span class="w-1.5 h-1.5 rounded-full bg-[#f7931a]"></span>
                                            "Selected"
                                        </span>
                                        <span
                                            tabindex="0"
                                            data-tip="Unconfirmed transactions spending outputs from the selected transaction (positive hops)."
                                            class="inline-flex items-center gap-1.5"
                                        >
                                            <span class="w-1.5 h-1.5 rounded-full bg-safe"></span>
                                            "Descendants"
                                        </span>
                                        {move || {
                                            let target = focused_txid.get()?;
                                            if pinned_heartbeat_txid
                                                .get()
                                                .as_deref()
                                                .is_some_and(|p| p.eq_ignore_ascii_case(&target))
                                            {
                                                return None;
                                            }
                                            let short = short_txid(&target);
                                            Some(view! {
                                                <button
                                                    type="button"
                                                    title="Pin this transaction on Heartbeat"
                                                    class="inline-flex items-center gap-1 px-2 py-0.5 rounded bg-[#f7931a]/15 hover:bg-[#f7931a]/30 border border-[#f7931a]/45 text-[10px] font-semibold text-[#f4a949] hover:text-white cursor-pointer transition-colors"
                                                    on:click=move |_| on_jump_tx.run(target.clone())
                                                >
                                                    <span>"Pin"</span>
                                                    <span class="font-mono">{short}</span>
                                                    <svg class="w-3 h-3 shrink-0" fill="none" stroke="currentColor" viewBox="0 0 24 24" stroke-width="2.5" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
                                                        <path d="M5 12h14m-6-6 6 6-6 6"/>
                                                    </svg>
                                                </button>
                                            })
                                        }}
                                    </div>
                                </div>

                                <div class="relative">
                                    // Left edge fade + floating scroll button (only when overflow exists left)
                                    {move || can_scroll_left.get().then(|| view! {
                                        <div class="pointer-events-none absolute inset-y-0 left-0 w-12 bg-gradient-to-r from-[#040d18] via-[#040d18]/75 to-transparent z-10"></div>
                                        <button
                                            type="button"
                                            aria-label="Pan graph left"
                                            title="Pan left"
                                            class="absolute left-2 top-1/2 -translate-y-1/2 z-20 w-8 h-8 rounded-full bg-[#0a1b2e]/95 hover:bg-[#132f4c] border border-white/25 text-white/90 hover:text-white shadow-lg flex items-center justify-center cursor-pointer transition-colors"
                                            on:click=move |_| nudge_dag_scroll(-280)
                                        >
                                            <svg class="w-4 h-4" fill="none" stroke="currentColor" viewBox="0 0 24 24" stroke-width="2.5" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
                                                <path d="m15 18-6-6 6-6"/>
                                            </svg>
                                        </button>
                                    })}

                                    // Right edge fade + floating scroll button (only when overflow exists right)
                                    {move || can_scroll_right.get().then(|| view! {
                                        <div class="pointer-events-none absolute inset-y-0 right-0 w-12 bg-gradient-to-l from-[#040d18] via-[#040d18]/75 to-transparent z-10"></div>
                                        <button
                                            type="button"
                                            aria-label="Pan graph right"
                                            title="Pan right"
                                            class="absolute right-2 top-1/2 -translate-y-1/2 z-20 w-8 h-8 rounded-full bg-[#0a1b2e]/95 hover:bg-[#132f4c] border border-white/25 text-white/90 hover:text-white shadow-lg flex items-center justify-center cursor-pointer transition-colors"
                                            on:click=move |_| nudge_dag_scroll(280)
                                        >
                                            <svg class="w-4 h-4" fill="none" stroke="currentColor" viewBox="0 0 24 24" stroke-width="2.5" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
                                                <path d="m9 18 6-6-6-6"/>
                                            </svg>
                                        </button>
                                    })}

                                    <div
                                        node_ref=dag_scroll_ref
                                        class=move || {
                                            let dragging = is_dragging_dag.get();
                                            let can_pan = can_scroll_left.get() || can_scroll_right.get();
                                            let cursor_cls = if dragging {
                                                "cursor-grabbing"
                                            } else if can_pan {
                                                "cursor-grab"
                                            } else {
                                                "cursor-default"
                                            };
                                            let smooth_cls = if smooth_dag_scroll.get() && !dragging {
                                                "scroll-smooth"
                                            } else {
                                                ""
                                            };
                                            format!("hb-no-scrollbar overflow-x-auto px-4 py-3 select-none {cursor_cls} {smooth_cls}")
                                        }
                                        on:scroll=move |_| sync_scroll_bounds()
                                        on:mousedown=move |ev: leptos::ev::MouseEvent| {
                                            if ev.button() != 0 {
                                                return;
                                            }
                                            #[cfg(feature = "hydrate")]
                                            {
                                                if let Some(el) = dag_scroll_ref.get_untracked() {
                                                    let sl = el.scroll_left();
                                                    let can_pan = el.scroll_width() > el.client_width() + 2;
                                                    if can_pan {
                                                        set_smooth_dag_scroll.set(false);
                                                        drag_state.set_value(DragPanState {
                                                            active: true,
                                                            moved: false,
                                                            start_x: ev.client_x(),
                                                            start_scroll_left: sl,
                                                        });
                                                        set_is_dragging_dag.set(true);
                                                    } else {
                                                        let _ = drag_state.try_update_value(|d| {
                                                            d.active = false;
                                                            d.moved = false;
                                                        });
                                                    }
                                                }
                                            }
                                            #[cfg(not(feature = "hydrate"))]
                                            {
                                                let _ = ev;
                                            }
                                        }
                                    >
                                        <svg
                                            viewBox=svg_viewbox
                                            width=svg_width_px
                                            height=svg_height_px
                                            class="block mx-auto select-none shrink-0"
                                        >
                                            <defs>
                                                <marker
                                                    id="pkg-arrow-anc"
                                                    viewBox="0 0 10 10"
                                                    refX="9"
                                                    refY="5"
                                                    markerWidth="7"
                                                    markerHeight="7"
                                                    orient="auto-start-reverse"
                                                >
                                                    <path d="M 0 1 L 10 5 L 0 9 z" fill="#3b96c8" fill-opacity="0.95"></path>
                                                </marker>
                                                <marker
                                                    id="pkg-arrow-desc"
                                                    viewBox="0 0 10 10"
                                                    refX="9"
                                                    refY="5"
                                                    markerWidth="7"
                                                    markerHeight="7"
                                                    orient="auto-start-reverse"
                                                >
                                                    <path d="M 0 1 L 10 5 L 0 9 z" fill="#34b37a" fill-opacity="0.95"></path>
                                                </marker>
                                            </defs>

                                            // Column hop headers
                                            {layout.columns.into_iter().map(|col| {
                                                let fill = if col.hop == 0 {
                                                    "#f7931a"
                                                } else if col.hop < 0 {
                                                    "#8dc3e6"
                                                } else {
                                                    "#7ed4ab"
                                                };
                                                view! {
                                                    <text
                                                        x=format!("{:.1}", col.cx)
                                                        y="18"
                                                        text-anchor="middle"
                                                        fill=fill
                                                        font-size="10"
                                                        font-weight="700"
                                                        font-family="ui-monospace, SFMono-Regular, Menlo, monospace"
                                                    >
                                                        {col.label}
                                                    </text>
                                                }
                                            }).collect_view()}

                                            // Directed parent -> child Bezier edges
                                            {layout.edges.into_iter().map(|edge| {
                                                let stroke = if edge.is_ancestor_side {
                                                    "#3b96c8"
                                                } else {
                                                    "#34b37a"
                                                };
                                                let marker = if edge.is_ancestor_side {
                                                    "url(#pkg-arrow-anc)"
                                                } else {
                                                    "url(#pkg-arrow-desc)"
                                                };
                                                view! {
                                                    <path
                                                        d=edge.d
                                                        fill="none"
                                                        stroke=stroke
                                                        stroke-opacity="0.82"
                                                        stroke-width="2"
                                                        marker-end=marker
                                                    />
                                                }
                                            }).collect_view()}

                                            // Dashed edge caps for bounded walks with unwalked ancestors/descendants
                                            {[layout.left_stub, layout.right_stub].into_iter().flatten().map(|stub| {
                                                let (accent, fill_tint, stroke_col, marker, sub_label) = if stub.is_ancestor_side {
                                                    (
                                                        "#a0c4de",
                                                        "rgba(122,168,200,0.06)",
                                                        "rgba(122,168,200,0.45)",
                                                        "url(#pkg-arrow-anc)",
                                                        if stub.count == 1 { "earlier ancestor" } else { "earlier ancestors" },
                                                    )
                                                } else {
                                                    (
                                                        "#9fd0b6",
                                                        "rgba(140,196,166,0.06)",
                                                        "rgba(140,196,166,0.45)",
                                                        "url(#pkg-arrow-desc)",
                                                        if stub.count == 1 { "later descendant" } else { "later descendants" },
                                                    )
                                                };
                                                let cx = format!("{:.1}", stub.x + stub.w * 0.5);
                                                let top_y = format!("{:.1}", stub.y + 17.0);
                                                let bot_y = format!("{:.1}", stub.y + 30.0);
                                                let title_txt = format!(
                                                    "{} more {} beyond the bounded RPC walk",
                                                    stub.count, sub_label
                                                );
                                                view! {
                                                    <g>
                                                        <title>{title_txt}</title>
                                                        <path
                                                            d=stub.edge_d
                                                            fill="none"
                                                            stroke=accent
                                                            stroke-opacity="0.65"
                                                            stroke-width="1.8"
                                                            stroke-dasharray="4 3"
                                                            marker-end=marker
                                                        />
                                                        <rect
                                                            x=format!("{:.1}", stub.x)
                                                            y=format!("{:.1}", stub.y)
                                                            width=format!("{:.1}", stub.w)
                                                            height=format!("{:.1}", stub.h)
                                                            rx="7"
                                                            fill=fill_tint
                                                            stroke=stroke_col
                                                            stroke-width="1.3"
                                                            stroke-dasharray="4 3"
                                                        />
                                                        <text
                                                            x=cx.clone()
                                                            y=top_y
                                                            text-anchor="middle"
                                                            fill=accent
                                                            font-size="10.5"
                                                            font-weight="700"
                                                            font-family="ui-monospace, SFMono-Regular, Menlo, monospace"
                                                        >
                                                            {format!("+{} more", stub.count)}
                                                        </text>
                                                        <text
                                                            x=cx
                                                            y=bot_y
                                                            text-anchor="middle"
                                                            fill="rgba(255,255,255,0.62)"
                                                            font-size="9"
                                                            font-family="Inter, ui-sans-serif, system-ui, sans-serif"
                                                        >
                                                            {sub_label}
                                                        </text>
                                                    </g>
                                                }
                                            }).collect_view()}

                                            // Interactive node boxes (unified lineage-role palette)
                                            {layout.nodes.into_iter().map(|node| {
                                                let click_tx = node.txid.clone();
                                                let cmp_tx = node.txid.clone();
                                                let cmp_tx_w = node.txid.clone();
                                                let (role_bar, base_fill, base_stroke) = if node.is_root {
                                                    ("#f7931a", "#1d160c", "#f7931a")
                                                } else if node.hop < 0 {
                                                    ("#6897b8", "#071a2d", "rgba(122,168,200,0.48)")
                                                } else {
                                                    ("#6eaa8b", "#071f1d", "rgba(140,196,166,0.48)")
                                                };
                                                let tx_label_y = format!("{:.1}", node.y + 18.0);
                                                let meta_label_y = format!("{:.1}", node.y + 35.0);
                                                let text_x = format!("{:.1}", node.x + 12.0);
                                                let fee_dot_cx = format!("{:.1}", node.x + 14.5);
                                                let fee_dot_cy = format!("{:.1}", node.y + 32.0);
                                                let meta_text_x = format!("{:.1}", node.x + 21.5);
                                                let node_title = if node.is_booster {
                                                    format!("{} ({}, {}) \u{b7} CPFP booster", node.txid, node.fee_rate_label, node.vsize_label)
                                                } else if node.is_bottleneck {
                                                    format!("{} ({}, {}) \u{b7} Bottleneck ancestor", node.txid, node.fee_rate_label, node.vsize_label)
                                                } else {
                                                    format!("{} ({}, {})", node.txid, node.fee_rate_label, node.vsize_label)
                                                };
                                                let default_sw = if node.is_root { "2" } else { "1.5" };
                                                view! {
                                                    <g
                                                        class="cursor-pointer"
                                                        on:click=move |_| {
                                                            let was_drag = drag_state
                                                                .try_with_value(|d| d.moved)
                                                                .unwrap_or(false);
                                                            if was_drag {
                                                                let _ = drag_state.try_update_value(|d| d.moved = false);
                                                                return;
                                                            }
                                                            set_focused_txid.set(Some(click_tx.clone()));
                                                            scroll_table_row_into_view(&click_tx);
                                                        }
                                                    >
                                                        <title>{node_title}</title>
                                                        <rect
                                                            x=format!("{:.1}", node.x)
                                                            y=format!("{:.1}", node.y)
                                                            width=format!("{:.1}", node.w)
                                                            height=format!("{:.1}", node.h)
                                                            rx="7"
                                                            fill=base_fill
                                                            stroke=move || {
                                                                if focused_txid.get().as_deref() == Some(cmp_tx.as_str()) {
                                                                    "#ffffff"
                                                                } else {
                                                                    base_stroke
                                                                }
                                                            }
                                                            stroke-width=move || {
                                                                if focused_txid.get().as_deref() == Some(cmp_tx_w.as_str()) {
                                                                    "2"
                                                                } else {
                                                                    default_sw
                                                                }
                                                            }
                                                        />
                                                        // Lineage-role left accent strip (sky = ancestor, orange = selected, emerald = descendant)
                                                        <rect
                                                            x=format!("{:.1}", node.x + 1.5)
                                                            y=format!("{:.1}", node.y + 4.0)
                                                            width="4"
                                                            height=format!("{:.1}", node.h - 8.0)
                                                            rx="2"
                                                            fill=role_bar
                                                        />
                                                        <text
                                                            x=text_x
                                                            y=tx_label_y
                                                            fill="#ffffff"
                                                            font-size="10.5"
                                                            font-weight="600"
                                                            font-family="ui-monospace, SFMono-Regular, Menlo, monospace"
                                                        >
                                                            {node.short_id}
                                                        </text>
                                                        // Inline fee-rate band dot beside the fee rate readout
                                                        <circle
                                                            cx=fee_dot_cx
                                                            cy=fee_dot_cy
                                                            r="2.8"
                                                            fill=node.tier_color
                                                        />
                                                        <text
                                                            x=meta_text_x
                                                            y=meta_label_y
                                                            fill="rgba(255,255,255,0.78)"
                                                            font-size="9.5"
                                                            font-family="ui-monospace, SFMono-Regular, Menlo, monospace"
                                                        >
                                                            {format!("{} \u{b7} {}", node.fee_rate_label, node.vsize_label)}
                                                        </text>
                                                        {(node.is_booster || node.is_bottleneck).then(|| {
                                                            let (pill_w, pill_fill, pill_stroke, pill_text_col, pill_label) = if node.is_booster {
                                                                (40.0, "rgba(140,196,166,0.14)", "rgba(140,196,166,0.45)", "#9fd0b6", "BOOST")
                                                            } else {
                                                                (36.0, "rgba(224,168,88,0.14)", "rgba(224,168,88,0.45)", "#e8be7d", "SLOW")
                                                            };
                                                            let px = node.x + node.w - pill_w - 6.0;
                                                            let py = node.y + 6.0;
                                                            let tx = px + pill_w * 0.5;
                                                            let ty = py + 10.0;
                                                            view! {
                                                                <g>
                                                                    <rect
                                                                        x=format!("{:.1}", px)
                                                                        y=format!("{:.1}", py)
                                                                        width=format!("{:.1}", pill_w)
                                                                        height="14"
                                                                        rx="4"
                                                                        fill=pill_fill
                                                                        stroke=pill_stroke
                                                                        stroke-width="1"
                                                                    />
                                                                    <text
                                                                        x=format!("{:.1}", tx)
                                                                        y=format!("{:.1}", ty)
                                                                        text-anchor="middle"
                                                                        fill=pill_text_col
                                                                        font-size="7.5"
                                                                        font-weight="700"
                                                                        letter-spacing="0.4"
                                                                        font-family="Inter, ui-sans-serif, system-ui, sans-serif"
                                                                    >
                                                                        {pill_label}
                                                                    </text>
                                                                </g>
                                                            }
                                                        })}
                                                    </g>
                                                }
                                            }).collect_view()}
                                        </svg>
                                    </div>
                                </div>
                            </div>

                            // B. Sortable Per-Hop Transaction Table
                            <div class="rounded-xl bg-white/[0.02] border border-white/[0.08] overflow-hidden">
                                <div class="flex flex-wrap items-center justify-between gap-2 px-3.5 py-2 border-b border-white/[0.07] bg-white/[0.015] text-[11px]">
                                    <div class="flex flex-wrap items-center gap-2">
                                        <span class="text-[10px] text-white/95 font-semibold uppercase tracking-wider">
                                            {if lin.truncated {
                                                format!("Transactions in Package ({walked_n} of {total_reported})")
                                            } else {
                                                format!("Transactions in Package ({walked_n})")
                                            }}
                                        </span>
                                        {pkg_totals_label.map(|totals| view! {
                                            <span
                                                tabindex="0"
                                                data-tip="Combined virtual size and total fees paid across all transactions in this package."
                                                class="font-mono text-[10px] text-white/75 tabular-nums"
                                            >
                                                {format!("\u{b7} {totals}")}
                                            </span>
                                        })}
                                    </div>
                                    <span class="text-white/65">
                                        "Click a row or use \u{2190}/\u{2192} to step \u{b7} Pin to jump on Heartbeat"
                                    </span>
                                </div>
                                <div class="overflow-x-auto">
                                    <table class="w-full text-left border-collapse text-xs">
                                        <thead>
                                            <tr class="border-b border-white/[0.08] text-[10px] font-medium uppercase tracking-wider text-white/75 bg-white/[0.015]">
                                                <th class="px-3 py-2">
                                                    <button
                                                        type="button"
                                                        data-tip="Steps from the selected transaction. Negative hops are ancestors (-1, -2); positive hops are descendants (+1, +2)."
                                                        class="inline-flex items-center gap-1 hover:text-white cursor-pointer"
                                                        on:click=move |_| {
                                                            if sort_col.get_untracked() == SortCol::Hop {
                                                                set_sort_asc.update(|v| *v = !*v);
                                                            } else {
                                                                set_sort_col.set(SortCol::Hop);
                                                                set_sort_asc.set(true);
                                                            }
                                                        }
                                                    >
                                                        "Hop"
                                                        {move || (sort_col.get() == SortCol::Hop).then(|| view! {
                                                            <svg class=move || if sort_asc.get() { "w-3 h-3 text-white shrink-0" } else { "w-3 h-3 text-white shrink-0 rotate-180" } fill="none" stroke="currentColor" viewBox="0 0 24 24" stroke-width="2.5" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
                                                                <path d="m18 15-6-6-6 6"/>
                                                            </svg>
                                                        })}
                                                    </button>
                                                </th>
                                                <th class="px-3 py-2">
                                                    <span tabindex="0" data-tip="Transaction ID. Click any TXID to copy the full 64-character hash.">"TXID"</span>
                                                </th>
                                                <th class="px-3 py-2">
                                                    <button
                                                        type="button"
                                                        data-tip="Standalone fee divided by virtual size (sat/vB). Dot color matches the Heartbeat fee band."
                                                        data-tip-href="/faq#what-are-transaction-fees"
                                                        data-tip-link="Transaction fees in FAQ \u{2192}"
                                                        class="inline-flex items-center gap-1 hover:text-white cursor-pointer"
                                                        on:click=move |_| {
                                                            if sort_col.get_untracked() == SortCol::FeeRate {
                                                                set_sort_asc.update(|v| *v = !*v);
                                                            } else {
                                                                set_sort_col.set(SortCol::FeeRate);
                                                                set_sort_asc.set(false);
                                                            }
                                                        }
                                                    >
                                                        "Fee Rate"
                                                        {move || (sort_col.get() == SortCol::FeeRate).then(|| view! {
                                                            <svg class=move || if sort_asc.get() { "w-3 h-3 text-white shrink-0" } else { "w-3 h-3 text-white shrink-0 rotate-180" } fill="none" stroke="currentColor" viewBox="0 0 24 24" stroke-width="2.5" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
                                                                <path d="m18 15-6-6-6 6"/>
                                                            </svg>
                                                        })}
                                                    </button>
                                                </th>
                                                <th class="px-3 py-2">
                                                    <span
                                                        tabindex="0"
                                                        data-tip="Combined fee rate of this transaction plus all its unconfirmed ancestors. Miners rank packages by ancestor fee rate."
                                                        data-tip-href="/faq#package-relay-truc-p2a"
                                                        data-tip-link="Packages & CPFP in FAQ \u{2192}"
                                                    >
                                                        "Anc Rate"
                                                    </span>
                                                </th>
                                                <th class="px-3 py-2">
                                                    <button
                                                        type="button"
                                                        data-tip="Virtual size in virtual bytes (vB). Each Bitcoin block holds up to 1,000,000 vB (4,000,000 weight units)."
                                                        data-tip-href="/faq#blocks-and-weight"
                                                        data-tip-link="Weight & vB in FAQ \u{2192}"
                                                        class="inline-flex items-center gap-1 hover:text-white cursor-pointer"
                                                        on:click=move |_| {
                                                            if sort_col.get_untracked() == SortCol::Vsize {
                                                                set_sort_asc.update(|v| *v = !*v);
                                                            } else {
                                                                set_sort_col.set(SortCol::Vsize);
                                                                set_sort_asc.set(false);
                                                            }
                                                        }
                                                    >
                                                        "Size"
                                                        {move || (sort_col.get() == SortCol::Vsize).then(|| view! {
                                                            <svg class=move || if sort_asc.get() { "w-3 h-3 text-white shrink-0" } else { "w-3 h-3 text-white shrink-0 rotate-180" } fill="none" stroke="currentColor" viewBox="0 0 24 24" stroke-width="2.5" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
                                                                <path d="m18 15-6-6-6 6"/>
                                                            </svg>
                                                        })}
                                                    </button>
                                                </th>
                                                <th class="px-3 py-2">
                                                    <button
                                                        type="button"
                                                        data-tip="Local time when my node first saw this transaction enter its mempool."
                                                        class="inline-flex items-center gap-1 hover:text-white cursor-pointer"
                                                        on:click=move |_| {
                                                            if sort_col.get_untracked() == SortCol::FirstSeen {
                                                                set_sort_asc.update(|v| *v = !*v);
                                                            } else {
                                                                set_sort_col.set(SortCol::FirstSeen);
                                                                set_sort_asc.set(true);
                                                            }
                                                        }
                                                    >
                                                        "First Seen"
                                                        {move || (sort_col.get() == SortCol::FirstSeen).then(|| view! {
                                                            <svg class=move || if sort_asc.get() { "w-3 h-3 text-white shrink-0" } else { "w-3 h-3 text-white shrink-0 rotate-180" } fill="none" stroke="currentColor" viewBox="0 0 24 24" stroke-width="2.5" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
                                                                <path d="m18 15-6-6-6 6"/>
                                                            </svg>
                                                        })}
                                                    </button>
                                                </th>
                                                <th class="px-3 py-2">
                                                    <span
                                                        tabindex="0"
                                                        data-tip="Position in the unconfirmed package (chain root, direct parent/child, leaf, bottleneck, or CPFP booster)."
                                                    >
                                                        "Role"
                                                    </span>
                                                </th>
                                                <th class="px-3 py-2 text-right">
                                                    <span
                                                        tabindex="0"
                                                        data-tip="Click Pin to focus that transaction on Heartbeat and inspect its own lineage."
                                                    >
                                                        "Action"
                                                    </span>
                                                </th>
                                            </tr>
                                        </thead>
                                        <tbody>
                                            {move || {
                                                let col = sort_col.get();
                                                let asc = sort_asc.get();
                                                let mut rows: Vec<LineageNode> = lin_for_table.effective_nodes(&root_for_table);
                                                rows.sort_by(|a, b| {
                                                    match col {
                                                        SortCol::Hop => {
                                                            let o = a.hop.cmp(&b.hop).then_with(|| a.txid.cmp(&b.txid));
                                                            if asc { o } else { o.reverse() }
                                                        }
                                                        SortCol::FeeRate => match (a.fee_rate, b.fee_rate) {
                                                            (Some(ra), Some(rb)) => {
                                                                let o = ra.total_cmp(&rb);
                                                                if asc { o } else { o.reverse() }
                                                            }
                                                            (Some(_), None) => std::cmp::Ordering::Less,
                                                            (None, Some(_)) => std::cmp::Ordering::Greater,
                                                            (None, None) => a.txid.cmp(&b.txid),
                                                        },
                                                        SortCol::Vsize => match (a.vsize, b.vsize) {
                                                            (Some(va), Some(vb)) => {
                                                                let o = va.cmp(&vb);
                                                                if asc { o } else { o.reverse() }
                                                            }
                                                            (Some(_), None) => std::cmp::Ordering::Less,
                                                            (None, Some(_)) => std::cmp::Ordering::Greater,
                                                            (None, None) => a.txid.cmp(&b.txid),
                                                        },
                                                        SortCol::FirstSeen => match (a.first_seen, b.first_seen) {
                                                            (Some(fa), Some(fb)) => {
                                                                let o = fa.cmp(&fb);
                                                                if asc { o } else { o.reverse() }
                                                            }
                                                            (Some(_), None) => std::cmp::Ordering::Less,
                                                            (None, Some(_)) => std::cmp::Ordering::Greater,
                                                            (None, None) => a.txid.cmp(&b.txid),
                                                        },
                                                    }
                                                });
                                                let bottleneck = lin_for_table.bottleneck_txid.as_deref();
                                                let booster = lin_for_table.booster_txid.as_deref();
                                                rows.into_iter().map(|n| {
                                                    let is_root = n.txid == root_for_table;
                                                    let role = node_role_label(
                                                        &n,
                                                        &root_for_table,
                                                        &lin_for_table.parents,
                                                        &lin_for_table.children,
                                                        bottleneck,
                                                        booster,
                                                    );
                                                    let hop_label = if n.hop > 0 {
                                                        format!("+{}", n.hop)
                                                    } else {
                                                        format!("{}", n.hop)
                                                    };
                                                    let hop_cls = if n.hop == 0 {
                                                        "text-[#f7931a] font-bold"
                                                    } else if n.hop < 0 {
                                                        "text-info-text"
                                                    } else {
                                                        "text-safe-text"
                                                    };
                                                    let tier_hex = crate::stats::lineage::fee_rate_tier_color(n.fee_rate);
                                                    let fee_str = n.fee_rate.map(format_fee_rate_compact).unwrap_or_else(|| "--".to_string());
                                                    let anc_str = n.ancestor_rate.map(format_fee_rate_compact).unwrap_or_else(|| "--".to_string());
                                                    let vs_str = n.vsize.map(|v| format!("{} vB", super::helpers::format_number(v))).unwrap_or_else(|| "--".to_string());
                                                    let seen_str = format_compact_seen(n.first_seen);
                                                    let row_tx_focus = n.txid.clone();
                                                    let row_tx_cmp = n.txid.clone();
                                                    let row_tx_copy = n.txid.clone();
                                                    let row_tx_copied_cmp = n.txid.clone();
                                                    let row_tx_jump = n.txid.clone();
                                                    let row_tx_inspect = n.txid.clone();
                                                    let row_tx_prefetch = n.txid.clone();
                                                    let short_id = short_txid(&n.txid);
                                                    let full_id = n.txid.clone();
                                                    let row_dom_id = format!("pkg-row-{}", n.txid);
                                                    view! {
                                                        <tr
                                                            id=row_dom_id
                                                            class=move || {
                                                                let is_focused = focused_txid.get().as_deref() == Some(row_tx_cmp.as_str());
                                                                if is_focused {
                                                                    "border-b border-white/[0.05] bg-white/[0.07] cursor-pointer"
                                                                } else if is_root {
                                                                    "border-b border-white/[0.05] bg-[#f7931a]/[0.06] cursor-pointer"
                                                                } else {
                                                                    "border-b border-white/[0.05] hover:bg-white/[0.035] cursor-pointer"
                                                                }
                                                            }
                                                            on:click=move |_| {
                                                                set_focused_txid.set(Some(row_tx_focus.clone()));
                                                                scroll_dag_to_txid(&row_tx_focus, true);
                                                            }
                                                        >
                                                            <td class=format!("px-3 py-2 font-mono text-[11px] tabular-nums {}", hop_cls)>{hop_label}</td>
                                                            <td class="px-3 py-2 whitespace-nowrap font-mono text-[11px]">
                                                                <button
                                                                    type="button"
                                                                    title=format!("Copy {full_id}")
                                                                    class="inline-flex items-center gap-1.5 text-white/90 hover:text-white cursor-pointer"
                                                                    on:click=move |ev| {
                                                                        ev.stop_propagation();
                                                                        copy_text_clipboard(&row_tx_copy);
                                                                        let cid = row_tx_copy.clone();
                                                                        set_copied_row_txid.set(Some(cid.clone()));
                                                                        #[cfg(feature = "hydrate")]
                                                                        set_timeout(
                                                                            move || {
                                                                                let _ = set_copied_row_txid.try_update(|cur| {
                                                                                    if cur.as_deref() == Some(cid.as_str()) {
                                                                                        *cur = None;
                                                                                    }
                                                                                });
                                                                            },
                                                                            std::time::Duration::from_millis(1400),
                                                                        );
                                                                    }
                                                                >
                                                                    <span>{short_id}</span>
                                                                    {move || (copied_row_txid.get().as_deref() == Some(row_tx_copied_cmp.as_str())).then(|| view! {
                                                                        <span class="font-sans text-[10px] text-safe-text font-semibold">"Copied"</span>
                                                                    })}
                                                                </button>
                                                            </td>
                                                            <td class="px-3 py-2 whitespace-nowrap font-mono text-[11px] tabular-nums">
                                                                <span class="inline-flex items-center gap-1.5">
                                                                    <span class="w-1.5 h-1.5 rounded-full shrink-0" style=format!("background:{tier_hex}")></span>
                                                                    <span class="text-white/95">{fee_str}</span>
                                                                </span>
                                                            </td>
                                                            <td class="px-3 py-2 whitespace-nowrap font-mono text-[11px] tabular-nums text-white/80">{anc_str}</td>
                                                            <td class="px-3 py-2 whitespace-nowrap font-mono text-[11px] tabular-nums text-white/85">{vs_str}</td>
                                                            <td class="px-3 py-2 whitespace-nowrap font-mono text-[11px] tabular-nums text-white/75">{seen_str}</td>
                                                            <td class="px-3 py-2 whitespace-nowrap text-xs text-white/85">{role}</td>
                                                            <td class="px-3 py-2 text-right whitespace-nowrap">
                                                                <div class="inline-flex items-center justify-end gap-1.5">
                                                                    <button
                                                                        type="button"
                                                                        title="Open Transaction Anatomy (scripts, witness, raw hex, audit)"
                                                                        class="inline-flex items-center px-2 py-0.5 rounded bg-[#f7931a]/15 hover:bg-[#f7931a]/25 border border-[#f7931a]/45 text-[11px] font-medium text-[#f7931a] hover:text-[#f4a949] cursor-pointer transition-colors"
                                                                        on:mouseenter=move |_| {
                                                                            super::components::schedule_tx_prefetch(&row_tx_prefetch);
                                                                        }
                                                                        on:mouseleave=move |_| {
                                                                            super::components::cancel_tx_prefetch();
                                                                        }
                                                                        on:click=move |ev| {
                                                                            ev.stop_propagation();
                                                                            set_open.set(false);
                                                                            super::components::show_tx_detail(&row_tx_inspect);
                                                                        }
                                                                    >
                                                                        "Inspect"
                                                                    </button>
                                                                    {move || {
                                                                        let is_pinned = pinned_heartbeat_txid
                                                                            .get()
                                                                            .as_deref()
                                                                            .is_some_and(|p| p.eq_ignore_ascii_case(&row_tx_jump));
                                                                        if is_pinned {
                                                                            view! {
                                                                                <span class="px-1.5 text-[11px] text-[#f7931a] font-semibold">"Pinned"</span>
                                                                            }.into_any()
                                                                        } else {
                                                                            let jump_id = row_tx_jump.clone();
                                                                            view! {
                                                                                <button
                                                                                    type="button"
                                                                                    title="Pin this transaction on Heartbeat"
                                                                                    class="inline-flex items-center gap-1 px-2 py-0.5 rounded bg-white/[0.06] hover:bg-white/15 border border-white/15 text-[11px] font-medium text-white/90 hover:text-white cursor-pointer transition-colors"
                                                                                    on:click=move |ev| {
                                                                                        ev.stop_propagation();
                                                                                        on_jump_tx.run(jump_id.clone());
                                                                                    }
                                                                                >
                                                                                    <span>"Pin"</span>
                                                                                    <svg class="w-3 h-3 shrink-0" fill="none" stroke="currentColor" viewBox="0 0 24 24" stroke-width="2.5" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
                                                                                        <path d="M5 12h14m-6-6 6 6-6 6"/>
                                                                                    </svg>
                                                                                </button>
                                                                            }.into_any()
                                                                        }
                                                                    }}
                                                                </div>
                                                            </td>
                                                        </tr>
                                                    }
                                                }).collect_view()
                                            }}
                                        </tbody>
                                    </table>
                                </div>
                            </div>
                        </div>

                        // Sticky Researcher Export Footer
                        <div class="flex flex-wrap items-center justify-between gap-2.5 px-4 sm:px-5 py-2.5 border-t border-white/[0.08] bg-[#081523]">
                            <div class="flex flex-wrap items-center gap-1.5 text-[11px]">
                                <span class="text-white/75 font-semibold text-[10px] uppercase tracking-wider mr-1">"Export:"</span>
                                {[ExportFormat::Json, ExportFormat::Csv, ExportFormat::Dot, ExportFormat::Mermaid].into_iter().map(|fmt| {
                                    view! {
                                        <button
                                            type="button"
                                            data-tip=fmt.tip()
                                            class=move || if export_fmt.get() == fmt {
                                                "px-2.5 py-1 rounded-md bg-white/15 border border-white/30 text-white font-semibold cursor-pointer transition-colors"
                                            } else {
                                                "px-2.5 py-1 rounded-md bg-white/[0.04] hover:bg-white/[0.10] border border-white/12 text-white/80 hover:text-white cursor-pointer transition-colors"
                                            }
                                            on:click=move |_| {
                                                set_export_fmt.set(fmt);
                                                set_export_copied.set(false);
                                            }
                                        >
                                            {fmt.label()}
                                        </button>
                                    }
                                }).collect_view()}
                            </div>
                            <div class="flex items-center gap-2 text-xs">
                                <button
                                    type="button"
                                    class="px-3 py-1.5 rounded-lg bg-white/[0.07] hover:bg-white/15 border border-white/15 text-white/90 hover:text-white font-medium cursor-pointer transition-colors"
                                    on:click=move |_| {
                                        let fmt = export_fmt.get_untracked();
                                        let payload = build_export_payload(fmt, &root_for_copy, &lin_for_copy);
                                        copy_text_clipboard(&payload);
                                        set_export_copied.set(true);
                                        #[cfg(feature = "hydrate")]
                                        set_timeout(
                                            move || {
                                                let _ = set_export_copied.try_set(false);
                                            },
                                            std::time::Duration::from_millis(1600),
                                        );
                                    }
                                >
                                    {move || if export_copied.get() {
                                        "Copied!".to_string()
                                    } else {
                                        format!("Copy {}", export_fmt.get().label())
                                    }}
                                </button>
                                <button
                                    type="button"
                                    class="px-3 py-1.5 rounded-lg bg-[#f7931a]/15 hover:bg-[#f7931a]/30 border border-[#f7931a]/45 text-[#f4a949] hover:text-white font-medium cursor-pointer transition-colors"
                                    on:click=move |_| {
                                        let fmt = export_fmt.get_untracked();
                                        let payload = build_export_payload(fmt, &root_for_dl, &lin_for_dl);
                                        let prefix: String = root_for_dl.chars().take(12).collect();
                                        let fname = format!("mempool-package-{prefix}.{}", fmt.ext());
                                        hb_download_text_file(&fname, fmt.mime(), &payload);
                                    }
                                >
                                    {move || format!("Download .{}", export_fmt.get().ext())}
                                </button>
                            </div>
                        </div>
                    </div>
                </div>
            }.into_any()
        }}
    }
}
