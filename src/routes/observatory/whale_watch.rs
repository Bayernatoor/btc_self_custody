//! The Lookout: dedicated page for browsing notable Bitcoin transactions.
//!
//! Extends the real-time feed on the Heartbeat page with historical browsing,
//! category and confirmation filtering, aggregate stats, and a category-aware
//! leaderboard.

use leptos::prelude::*;
use leptos_meta::*;
use leptos_router::hooks::use_query_map;

#[cfg(feature = "hydrate")]
use leptos::web_sys;
#[cfg(feature = "hydrate")]
use wasm_bindgen::prelude::*;

use super::components::show_block_detail;
use super::helpers::{format_compact, format_number};
use super::metric_tips::*;
use crate::stats::server_fns::{
    fetch_notable_stats, fetch_notable_top, fetch_notable_txs,
    fetch_script_template_detail, fetch_script_templates,
};
use crate::stats::types::{NotableTxFilter, NotableTxInfo, ScriptTemplateInfo};

// JS interop: call window.showTxDetail defined in stats.js.
// Second arg is a JSON object of local data (fee, vsize, value, feeRate, etc.).
#[cfg(feature = "hydrate")]
#[wasm_bindgen]
extern "C" {
    #[wasm_bindgen(js_name = showTxDetail, catch)]
    fn js_show_tx_detail(
        txid: &str,
        local_data: JsValue,
    ) -> Result<(), JsValue>;
}

#[cfg(not(feature = "hydrate"))]
#[allow(dead_code)]
fn js_show_tx_detail(_txid: &str, _local_data: ()) -> Result<(), ()> {
    Ok(())
}

fn copy_text_clipboard(text: &str) {
    let _ = super::helpers::copy_to_clipboard(text);
}

// ---------------------------------------------------------------------------
// Filter enums (match server-side notable_type strings)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum TopMetric {
    Usd,
    Inputs,
    Outputs,
    InscriptionBytes,
    Fee,
    CoinAge,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum TypeFilter {
    All,
    Whale,
    DormantCoin,
    QuantumSafe,
    TapscriptVm,
    NonStandard,
    LargeInscription,
    Consolidation,
    FanOut,
    FeeOutlier,
    OpReturnMsg,
}

impl TypeFilter {
    fn slug(self) -> &'static str {
        match self {
            Self::All => "all",
            Self::Whale => "whale",
            Self::DormantCoin => "dormant_coin",
            Self::QuantumSafe => "quantum_safe",
            Self::TapscriptVm => "tapscript_vm",
            Self::NonStandard => "non_standard",
            Self::LargeInscription => "large_inscription",
            Self::Consolidation => "consolidation",
            Self::FanOut => "fan_out",
            Self::FeeOutlier => "fee_outlier",
            Self::OpReturnMsg => "op_return_msg",
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::All => "All",
            Self::Whale => "Whales",
            Self::DormantCoin => "Dormant Coins",
            Self::QuantumSafe => "PQ Scripts",
            Self::TapscriptVm => "BitVM / Tapscript",
            Self::NonStandard => "Non-Standard",
            Self::LargeInscription => "Inscriptions",
            Self::Consolidation => "Consolidations",
            Self::FanOut => "Fan-outs",
            Self::FeeOutlier => "Fee Outliers",
            Self::OpReturnMsg => "Messages",
        }
    }

    fn description(self) -> &'static str {
        match self {
            Self::All => "All notable transactions",
            Self::Whale => "Effective transfer >= $10M USD or >= 1,000 BTC (self-change and peel-chain adjusted)",
            Self::DormantCoin => "Coins untouched for 10+ years: Satoshi-era or P2PK coinbase wakes (any value), P2PK spends >= 1 BTC, or any 10y+ spend >= 1 BTC",
            Self::QuantumSafe => "Non-Taproot post-quantum custody script spends (Grind-PQ P2WSH / PQSB, PQB v1, and legacy/P2WSH hash-based signature locks)",
            Self::TapscriptVm => "Taproot script-path hash-ladder spends (BitVM2 / Winternitz state commitments and ZK verifier leaves; not quantum-safe custody due to the P2TR key-path)",
            Self::NonStandard => "Confirmed transactions violating Bitcoin Core's default standardness (relay) policy (Taproot annex, unknown versions, bare scripts, oversized weight, out-of-band zero-fee)",
            Self::LargeInscription => "Single Taproot Ordinals inscription payload >= 100 KB",
            Self::Consolidation => "100+ inputs merged into <= 5 outputs (>= 25x ratio, >= $10k or 1 BTC or 500+ inputs)",
            Self::FanOut => "<= 15 inputs sprayed to 150+ value outputs (>= 20x ratio, non-dust)",
            Self::FeeOutlier => "Regime-aware extreme fee rate, >= 25% fat-finger fee, or >= 1 BTC blunder (>= $500)",
            Self::OpReturnMsg => "Human-readable UTF-8 text embedded via OP_RETURN (protocol payloads filtered)",
        }
    }

    fn leaderboard_title(self) -> Option<&'static str> {
        match self {
            Self::All => Some("Top 10 by Effective Value"),
            Self::Whale => Some("Top 10 Whales by Effective Value"),
            Self::DormantCoin => Some("Top 10 Oldest Coins Moved"),
            Self::QuantumSafe => Some("Top 10 PQ Scripts by Value"),
            Self::TapscriptVm => Some("Top 10 BitVM / Tapscript by Value"),
            Self::NonStandard => Some("Top 10 Non-Standard by Value"),
            Self::LargeInscription => {
                Some("Top 10 Inscriptions by Payload Size")
            }
            Self::Consolidation => Some("Top 10 Consolidations by Inputs"),
            Self::FanOut => Some("Top 10 Fan-outs by Outputs"),
            Self::FeeOutlier => Some("Top 10 Fee Outliers by Fee Paid"),
            Self::OpReturnMsg => None,
        }
    }

    fn leaderboard_short_title(self) -> Option<&'static str> {
        match self {
            Self::All => Some("Top 10 \u{00b7} Value"),
            Self::Whale => Some("Top 10 \u{00b7} Whales"),
            Self::DormantCoin => Some("Top 10 \u{00b7} Oldest"),
            Self::QuantumSafe => Some("Top 10 \u{00b7} PQ"),
            Self::TapscriptVm => Some("Top 10 \u{00b7} BitVM"),
            Self::NonStandard => Some("Top 10 \u{00b7} Non-Std"),
            Self::LargeInscription => Some("Top 10 \u{00b7} Size"),
            Self::Consolidation => Some("Top 10 \u{00b7} Inputs"),
            Self::FanOut => Some("Top 10 \u{00b7} Outputs"),
            Self::FeeOutlier => Some("Top 10 \u{00b7} Fees"),
            Self::OpReturnMsg => None,
        }
    }

    fn leaderboard_supports_all_time(self) -> bool {
        matches!(
            self,
            Self::All
                | Self::Whale
                | Self::DormantCoin
                | Self::QuantumSafe
                | Self::TapscriptVm
        )
    }

    fn leaderboard_metric(self) -> TopMetric {
        match self {
            Self::All
            | Self::Whale
            | Self::QuantumSafe
            | Self::TapscriptVm
            | Self::NonStandard
            | Self::OpReturnMsg => TopMetric::Usd,
            Self::DormantCoin => TopMetric::CoinAge,
            Self::Consolidation => TopMetric::Inputs,
            Self::FanOut => TopMetric::Outputs,
            Self::LargeInscription => TopMetric::InscriptionBytes,
            Self::FeeOutlier => TopMetric::Fee,
        }
    }

    fn from_slug(s: &str) -> Self {
        match s {
            "whale" => Self::Whale,
            "dormant_coin" => Self::DormantCoin,
            "quantum_safe" => Self::QuantumSafe,
            "tapscript_vm" => Self::TapscriptVm,
            "non_standard" => Self::NonStandard,
            "large_inscription" => Self::LargeInscription,
            "consolidation" => Self::Consolidation,
            "fan_out" => Self::FanOut,
            "fee_outlier" => Self::FeeOutlier,
            "op_return_msg" => Self::OpReturnMsg,
            _ => Self::All,
        }
    }

    fn to_filter(self) -> Option<String> {
        if self == Self::All {
            None
        } else {
            Some(self.slug().to_string())
        }
    }
}

const FILTERS: &[TypeFilter] = &[
    TypeFilter::All,
    TypeFilter::Whale,
    TypeFilter::DormantCoin,
    TypeFilter::QuantumSafe,
    TypeFilter::TapscriptVm,
    TypeFilter::NonStandard,
    TypeFilter::LargeInscription,
    TypeFilter::Consolidation,
    TypeFilter::FanOut,
    TypeFilter::FeeOutlier,
    TypeFilter::OpReturnMsg,
];

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum StatusFilter {
    All,
    Confirmed,
    Mempool,
}

impl StatusFilter {
    fn label(self) -> &'static str {
        match self {
            Self::All => "All",
            Self::Confirmed => "Confirmed",
            Self::Mempool => "Mempool",
        }
    }

    fn confirmed_only(self) -> bool {
        self == Self::Confirmed
    }

    fn unconfirmed_only(self) -> bool {
        self == Self::Mempool
    }
}

const STATUSES: &[StatusFilter] = &[
    StatusFilter::All,
    StatusFilter::Confirmed,
    StatusFilter::Mempool,
];

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum TimeWindow {
    Hour,
    Day,
    Week,
    Month,
    AllTime,
}

impl TimeWindow {
    fn label(self) -> &'static str {
        match self {
            Self::Hour => "1H",
            Self::Day => "24H",
            Self::Week => "7D",
            Self::Month => "30D",
            Self::AllTime => "All",
        }
    }

    #[allow(dead_code)] // used in #[cfg(feature = "hydrate")] URL sync
    fn slug(self) -> &'static str {
        match self {
            Self::Hour => "1h",
            Self::Day => "24h",
            Self::Week => "7d",
            Self::Month => "30d",
            Self::AllTime => "all",
        }
    }

    fn from_slug(s: &str) -> Option<Self> {
        match s {
            "1h" | "1H" => Some(Self::Hour),
            "24h" | "24H" | "1d" | "1D" => Some(Self::Day),
            "7d" | "7D" => Some(Self::Week),
            "30d" | "30D" => Some(Self::Month),
            "all" | "ALL" => Some(Self::AllTime),
            _ => None,
        }
    }

    fn since(self) -> u64 {
        match self {
            Self::AllTime => 0,
            Self::Hour => now_secs().saturating_sub(3600),
            Self::Day => now_secs().saturating_sub(86400),
            Self::Week => now_secs().saturating_sub(604800),
            Self::Month => now_secs().saturating_sub(2_592_000),
        }
    }

    fn since_opt(self) -> Option<u64> {
        let s = self.since();
        (s > 0).then_some(s)
    }
}

fn now_secs() -> u64 {
    // chrono::Utc::now() works on both SSR (std) and WASM (chrono pulls in js-sys)
    chrono::Utc::now().timestamp() as u64
}

const WINDOWS: &[TimeWindow] = &[
    TimeWindow::Hour,
    TimeWindow::Day,
    TimeWindow::Week,
    TimeWindow::Month,
    TimeWindow::AllTime,
];

#[derive(Clone, PartialEq, Eq, Debug)]
enum ParsedSearch {
    Empty,
    ExactTxid(String),
    TxidPrefix(String),
    BlockHeight(u64),
    Invalid,
}

impl ParsedSearch {
    fn is_active(&self) -> bool {
        matches!(
            self,
            Self::ExactTxid(_) | Self::TxidPrefix(_) | Self::BlockHeight(_)
        )
    }
}

/// Parse Lookout search input into a block height, TXID prefix/exact match, or
/// invalid state (so mid-typing `< 4` hex chars does not trigger broad scans).
fn parse_search(raw: &str) -> ParsedSearch {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return ParsedSearch::Empty;
    }

    // Explicit `#height` always parses as a block height.
    if let Some(rest) = trimmed.strip_prefix('#') {
        let digits: String = rest
            .chars()
            .filter(|c| !matches!(c, ',' | '_' | ' '))
            .collect();
        if !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()) {
            if let Ok(h) = digits.parse::<u64>() {
                if h <= 20_000_000 {
                    return ParsedSearch::BlockHeight(h);
                }
            }
        }
        return ParsedSearch::Invalid;
    }

    // Bare 1..=7 digit numbers (with optional commas) parse as a block height.
    let stripped_num: String = trimmed.chars().filter(|&c| c != ',').collect();
    if (1..=7).contains(&stripped_num.len())
        && stripped_num.bytes().all(|b| b.is_ascii_digit())
    {
        if let Ok(h) = stripped_num.parse::<u64>() {
            if h <= 20_000_000 {
                return ParsedSearch::BlockHeight(h);
            }
        }
    }

    let norm = trimmed.to_ascii_lowercase();
    if norm.bytes().all(|b| b.is_ascii_hexdigit()) {
        if norm.len() == 64 {
            return ParsedSearch::ExactTxid(norm);
        }
        if (4..64).contains(&norm.len()) {
            return ParsedSearch::TxidPrefix(norm);
        }
    }

    ParsedSearch::Invalid
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum ViewMode {
    Transactions,
    Templates,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum TemplateSort {
    Newest,
    Rarest,
    MostSeen,
    Recent,
}

impl TemplateSort {
    fn slug(self) -> &'static str {
        match self {
            Self::Newest => "newest",
            Self::Rarest => "rarest",
            Self::MostSeen => "most_seen",
            Self::Recent => "recent",
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Newest => "Newest",
            Self::Rarest => "Rarest",
            Self::MostSeen => "Most Seen",
            Self::Recent => "Last Active",
        }
    }
}

const TEMPLATE_SORTS: &[TemplateSort] = &[
    TemplateSort::Newest,
    TemplateSort::Rarest,
    TemplateSort::MostSeen,
    TemplateSort::Recent,
];

fn normalize_template_param(raw: &str) -> Option<String> {
    let norm = raw.trim().trim_start_matches('#').to_ascii_lowercase();
    ((8..=32).contains(&norm.len())
        && norm.bytes().all(|b| b.is_ascii_hexdigit()))
    .then_some(norm)
}

fn pretty_script_context(slug: &str) -> &'static str {
    match slug {
        "tapscript" => "Tapscript",
        "bare" => "Bare",
        "p2sh" => "P2SH",
        _ => "P2WSH",
    }
}

// ---------------------------------------------------------------------------
// Page
// ---------------------------------------------------------------------------

#[component]
pub fn WhaleWatchPage() -> impl IntoView {
    let query = use_query_map();

    let initial_filter = query
        .read_untracked()
        .get("type")
        .map(|s| TypeFilter::from_slug(&s))
        .unwrap_or(TypeFilter::All);

    let initial_template = query
        .read_untracked()
        .get("template")
        .and_then(|s| normalize_template_param(&s));

    let initial_view = if initial_template.is_none()
        && query
            .read_untracked()
            .get("view")
            .is_some_and(|v| v.eq_ignore_ascii_case("templates"))
    {
        ViewMode::Templates
    } else {
        ViewMode::Transactions
    };

    let default_window = if initial_template.is_some()
        || matches!(
            initial_filter,
            TypeFilter::QuantumSafe
                | TypeFilter::TapscriptVm
                | TypeFilter::DormantCoin
        ) {
        // Ultra-rare historical categories and template deep links default to
        // All time so readers never land on an empty 24H view.
        TimeWindow::AllTime
    } else {
        TimeWindow::Day
    };
    let initial_window = query
        .read_untracked()
        .get("window")
        .and_then(|s| TimeWindow::from_slug(&s))
        .unwrap_or(default_window);

    let (active_filter, set_active_filter) = signal(initial_filter);
    let (window, set_window) = signal(initial_window);
    let (status_filter, set_status_filter) = signal(StatusFilter::All);
    let (search_input, set_search_input) = signal(String::new());
    let (template_filter, set_template_filter) = signal(initial_template);
    let (view_mode, set_view_mode) = signal(initial_view);
    let (template_sort, set_template_sort) = signal(TemplateSort::Newest);
    let (templates_page, set_templates_page) = signal(0u64);
    Effect::new(move |_| {
        let _ = active_filter.get();
        let _ = template_sort.get();
        if templates_page.get_untracked() != 0 {
            set_templates_page.set(0);
        }
    });
    let (page, set_page) = signal(0u64);
    let (top_collapsed, set_top_collapsed) = signal(false);
    let (top_show_all, set_top_show_all) = signal(false);
    let (copied_txid, set_copied_txid) = signal::<Option<String>>(None);

    let parsed_search = Memo::new(move |_| parse_search(&search_input.get()));

    // Query-driving search key: stays `None` while the user is mid-typing an
    // invalid/short query so we do not fire wasted server requests.
    let active_search = Memo::new(move |_| {
        let p = parsed_search.get();
        if p.is_active() {
            Some(p)
        } else {
            None
        }
    });

    const PAGE_SIZE: u64 = 50;

    let on_select_category = Callback::new(move |f: TypeFilter| {
        set_page.set(0);
        set_active_filter.set(f);
        set_template_filter.set(None);
        if !matches!(
            f,
            TypeFilter::QuantumSafe | TypeFilter::TapscriptVm | TypeFilter::All
        ) {
            set_view_mode.set(ViewMode::Transactions);
        }
        if active_search.get_untracked().is_some() {
            set_search_input.set(String::new());
        }
    });

    let on_select_template = Callback::new(move |hash: String| {
        if let Some(norm) = normalize_template_param(&hash) {
            set_page.set(0);
            set_template_filter.set(Some(norm));
            set_view_mode.set(ViewMode::Transactions);
            set_window.set(TimeWindow::AllTime);
            if active_search.get_untracked().is_some() {
                set_search_input.set(String::new());
            }
        }
    });

    // Listen for in-page template selection dispatched from the TX Detail modal
    // when the user is already on `/observatory/lookout`, and react to router
    // query transitions (e.g. browser back/forward).
    Effect::new(move |prev_tpl: Option<Option<String>>| {
        let next_tpl = query
            .get()
            .get("template")
            .and_then(|s| normalize_template_param(&s));
        if let Some(prev) = prev_tpl {
            if prev != next_tpl {
                if let Some(ref h) = next_tpl {
                    on_select_template.run(h.clone());
                } else {
                    set_template_filter.set(None);
                }
            }
        }
        next_tpl
    });

    #[cfg(feature = "hydrate")]
    {
        use leptos::web_sys::js_sys::Reflect;
        use web_sys::wasm_bindgen::closure::Closure;
        use web_sys::wasm_bindgen::{JsCast, JsValue};
        if let Some(win) = web_sys::window() {
            let cb = Closure::<dyn Fn(web_sys::Event)>::new(
                move |ev: web_sys::Event| {
                    if let Ok(detail) =
                        Reflect::get(&ev, &JsValue::from_str("detail"))
                    {
                        if let Some(hash) = detail.as_string() {
                            on_select_template.run(hash);
                        }
                    }
                },
            );
            let _ = win.add_event_listener_with_callback(
                "wehodl-lookout-template",
                cb.as_ref().unchecked_ref(),
            );
            let stored_cb = StoredValue::new_local(Some(cb));
            on_cleanup(move || {
                if let Some(win_clean) = web_sys::window() {
                    if let Some(Some(cb)) =
                        stored_cb.try_update_value(|v| v.take())
                    {
                        let _ = win_clean.remove_event_listener_with_callback(
                            "wehodl-lookout-template",
                            cb.as_ref().unchecked_ref(),
                        );
                    }
                }
            });
        }
    }

    // Reset page to 0 when filter, window, status, template, or active search changes
    Effect::new(move || {
        let _ = active_filter.get();
        let _ = window.get();
        let _ = status_filter.get();
        let _ = active_search.get();
        let _ = template_filter.get();
        if page.get_untracked() != 0 {
            set_page.set(0);
        }
    });

    // Main tx list resource
    let tx_list = LocalResource::new(move || {
        let search = active_search.get();
        let filter = active_filter.get();
        let w = window.get();
        let st = status_filter.get();
        let tpl = template_filter.get();
        let p = page.get();
        async move {
            let (f, offset) = match search {
                Some(ParsedSearch::ExactTxid(txid)) => (
                    NotableTxFilter {
                        txid_prefix: Some(txid),
                        ..Default::default()
                    },
                    0,
                ),
                Some(ParsedSearch::TxidPrefix(txid)) => (
                    NotableTxFilter {
                        txid_prefix: Some(txid),
                        ..Default::default()
                    },
                    p * PAGE_SIZE,
                ),
                Some(ParsedSearch::BlockHeight(h)) => (
                    NotableTxFilter {
                        block_height: Some(h),
                        ..Default::default()
                    },
                    p * PAGE_SIZE,
                ),
                _ => (
                    NotableTxFilter {
                        notable_type: if tpl.is_some() {
                            None
                        } else {
                            filter.to_filter()
                        },
                        since: w.since_opt(),
                        confirmed_only: st.confirmed_only(),
                        unconfirmed_only: st.unconfirmed_only(),
                        template_hash: tpl,
                        ..Default::default()
                    },
                    p * PAGE_SIZE,
                ),
            };
            fetch_notable_txs(f, PAGE_SIZE, offset).await
        }
    });

    // Active template detail banner resource (only fetches when `?template=` is active)
    let active_template_detail = LocalResource::new(move || {
        let tpl = template_filter.get();
        async move {
            match tpl {
                Some(hash) => fetch_script_template_detail(hash).await,
                None => Ok(None),
            }
        }
    });

    // Unique structural script templates list (for `ViewMode::Templates`)
    const TEMPLATES_PAGE_SIZE: u64 = 50;
    let templates_list = LocalResource::new(move || {
        let vm = view_mode.get();
        let filter = active_filter.get();
        let sort = template_sort.get();
        let t_page = templates_page.get();
        async move {
            if vm != ViewMode::Templates {
                return Ok(crate::stats::types::ScriptTemplatePage::default());
            }
            let type_arg = match filter {
                TypeFilter::QuantumSafe => Some("quantum_safe".to_string()),
                TypeFilter::TapscriptVm => Some("tapscript_vm".to_string()),
                _ => None,
            };
            fetch_script_templates(
                type_arg,
                Some(sort.slug().to_string()),
                TEMPLATES_PAGE_SIZE,
                t_page.saturating_mul(TEMPLATES_PAGE_SIZE),
            )
            .await
        }
    });

    // Aggregate stats resource
    let stats = LocalResource::new(move || {
        let w = window.get();
        async move { fetch_notable_stats(w.since()).await }
    });

    // Category-aware, status-aware top 10 leaderboard
    let top = LocalResource::new(move || {
        let filter = active_filter.get();
        let w = window.get();
        let st = status_filter.get();
        async move {
            if filter == TypeFilter::OpReturnMsg {
                return Ok(Vec::new());
            }
            if w == TimeWindow::AllTime
                && !filter.leaderboard_supports_all_time()
                && !st.unconfirmed_only()
            {
                return Ok(Vec::new());
            }
            fetch_notable_top(
                w.since(),
                10,
                filter.to_filter(),
                Some(st.confirmed_only()),
                Some(st.unconfirmed_only()),
            )
            .await
        }
    });

    // URL sync
    #[cfg(feature = "hydrate")]
    {
        Effect::new(move || {
            let f = active_filter.get();
            let w = window.get();
            let tpl = template_filter.get();
            let vm = view_mode.get();
            if let Some(win) = web_sys::window() {
                if let Ok(history) = win.history() {
                    let slug = f.slug();
                    let mut params = Vec::new();
                    if slug != "all" {
                        params.push(format!("type={slug}"));
                    }
                    let default_win = if tpl.is_some()
                        || matches!(
                            f,
                            TypeFilter::QuantumSafe
                                | TypeFilter::TapscriptVm
                                | TypeFilter::DormantCoin
                        ) {
                        TimeWindow::AllTime
                    } else {
                        TimeWindow::Day
                    };
                    if w != default_win {
                        params.push(format!("window={}", w.slug()));
                    }
                    if let Some(ref h) = tpl {
                        params.push(format!("template={h}"));
                    } else if vm == ViewMode::Templates {
                        params.push("view=templates".to_string());
                    }
                    let search = if params.is_empty() {
                        String::new()
                    } else {
                        format!("?{}", params.join("&"))
                    };
                    let path = format!("/observatory/lookout{search}");
                    let _ = history.replace_state_with_url(
                        &web_sys::wasm_bindgen::JsValue::NULL,
                        "",
                        Some(&path),
                    );
                }
            }
        });
    }

    let (info_open, set_info_open) = signal(false);

    view! {
        <Title text="The Lookout: Notable Bitcoin Transactions | We Hodl BTC"/>
        <Meta name="description" content="Live and historical archive of notable Bitcoin transactions since 2009: whales, dormant coins, post-quantum spends, fee outliers, and OP_RETURN messages."/>
        <crate::extras::schema::SocialMeta
            title="The Lookout: Notable Bitcoin Transactions | We Hodl BTC"
            description="Live and historical archive of notable Bitcoin transactions since 2009: whales, dormant coins, post-quantum spends, fee outliers, and OP_RETURN messages."
            url="https://www.wehodlbtc.com/observatory/lookout"
            image="https://www.wehodlbtc.com/api/stats/og/page/lookout.png"
        />
        <Link rel="canonical" href="https://www.wehodlbtc.com/observatory/lookout"/>
        <crate::extras::schema::StaticJsonLd doc=crate::extras::schema::static_docs::DATASET_LOOKOUT/>
        <crate::extras::schema::JsonLd data=crate::extras::schema::observatory_breadcrumbs(&[("The Lookout", "")])/>

        // SEO text (hidden, crawlable)
        <p class="sr-only">"The Lookout tracks notable Bitcoin transactions in real-time and across full block history. It detects whale transfers, Satoshi-era and long-dormant coin wakes, script-level post-quantum spends, confirmed non-standard policy transactions, UTXO consolidations, exchange batch payouts, large Ordinals inscriptions, extreme fee rates, and readable OP_RETURN messages. Browse historical data with filters, leaderboards, and aggregated statistics."</p>

        <crate::routes::observatory::shared::ObservatoryPageHeader
            title="The Lookout"
            description="Notable transactions spotted in real-time"
            tip=LOOKOUT_PAGE
        />

        // Top toolbar: About + Heartbeat link on left; status switch + time windows on right
        <div class="flex flex-col md:flex-row md:items-center gap-2 sm:gap-3 mb-4 sm:mb-5">
            <div class="flex items-center justify-between sm:justify-start gap-3">
                <button
                    type="button"
                    aria-expanded=move || if info_open.get() { "true" } else { "false" }
                    class="inline-flex items-center gap-1 px-2.5 py-1 rounded-full border border-[#f7931a]/45 text-[#f7931a] hover:border-[#f7931a]/80 hover:bg-[#f7931a]/10 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 transition-colors cursor-pointer shrink-0"
                    data-tip="About The Lookout"
                    on:click=move |_| set_info_open.update(|v| *v = !*v)
                >
                    <svg class="w-3.5 h-3.5 shrink-0" fill="none" stroke="currentColor" viewBox="0 0 24 24" stroke-width="2" aria-hidden="true">
                        <circle cx="12" cy="12" r="10"/>
                        <path d="M12 16v-4M12 8h.01"/>
                    </svg>
                    <span class="text-[11px] font-semibold uppercase tracking-wider">"About"</span>
                </button>
                <a
                    href="/observatory/heartbeat"
                    class="text-xs font-medium text-white/75 hover:text-[#f7931a] focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 rounded px-1 -mx-1 py-0.5 transition-colors"
                >
                    "Live on the Heartbeat \u{2192}"
                </a>
            </div>
            <div class="flex items-center justify-between sm:justify-start gap-2 sm:gap-2.5 md:ml-auto flex-wrap">
                // 3-way confirmation status segmented control
                <div
                    class="inline-flex items-center p-0.5 rounded-full bg-[#0d2137] border border-white/15"
                    role="group"
                    aria-label="Confirmation status filter"
                >
                    {STATUSES.iter().map(|&st| {
                        let status_tip = match st {
                            StatusFilter::Confirmed => Some(LOOKOUT_STATUS_CONFIRMED),
                            StatusFilter::Mempool => Some(LOOKOUT_STATUS_MEMPOOL),
                            StatusFilter::All => None,
                        };
                        let tip_text = status_tip.map(|t| t.tip_text()).unwrap_or_default();
                        let tip_href = status_tip.and_then(|t| t.href).unwrap_or("");
                        let tip_link = status_tip.and_then(|t| t.link_label).unwrap_or("");
                        view! {
                            <button
                                type="button"
                                aria-pressed=move || if status_filter.get() == st { "true" } else { "false" }
                                data-tip=tip_text
                                data-tip-href=tip_href
                                data-tip-link=tip_link
                                on:click=move |_| {
                                    set_page.set(0);
                                    set_status_filter.set(st);
                                }
                                class=move || {
                                    if status_filter.get() == st {
                                        "px-2.5 py-1 rounded-full text-[11px] sm:text-xs font-semibold bg-white/15 text-white whitespace-nowrap focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 transition-colors cursor-pointer"
                                    } else {
                                        "px-2.5 py-1 rounded-full text-[11px] sm:text-xs font-medium text-white/75 hover:text-white whitespace-nowrap focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 transition-colors cursor-pointer"
                                    }
                                }
                            >
                                {st.label()}
                            </button>
                        }
                    }).collect::<Vec<_>>()}
                </div>

                // Time window buttons
                <div class="flex items-center gap-1" role="group" aria-label="Time window">
                    {WINDOWS.iter().map(|&w| {
                        view! {
                            <button
                                type="button"
                                aria-pressed=move || if window.get() == w { "true" } else { "false" }
                                on:click=move |_| {
                                    set_page.set(0);
                                    set_window.set(w);
                                }
                                class=move || {
                                    if window.get() == w {
                                        "px-2.5 py-1 rounded-full text-[11px] sm:text-xs font-semibold bg-[#f7931a] text-black whitespace-nowrap focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 transition-all active:scale-95 cursor-pointer"
                                    } else {
                                        "px-2.5 py-1 rounded-full text-[11px] sm:text-xs font-medium bg-white/[0.06] text-white/80 border border-white/10 hover:bg-white/15 hover:text-white whitespace-nowrap focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 transition-all active:scale-95 cursor-pointer"
                                    }
                                }
                            >
                                {w.label()}
                            </button>
                        }
                    }).collect::<Vec<_>>()}
                </div>
            </div>
        </div>

        // Info panel (toggleable)
        <Show when=move || info_open.get()>
            <div class="mb-5 p-4 bg-[#0d2137] border border-white/15 rounded-xl text-xs sm:text-sm text-white/85 leading-relaxed space-y-2 opacity-0 animate-fadeinone">
                <p>"Transactions are flagged tentatively as they enter my node's mempool and reconciled canonically upon block confirmation via Bitcoin Core (getblock v3). Transactions matching multiple categories carry all tags simultaneously."</p>
                <p>
                    <span class="text-[#f7931a] font-semibold">"Change & peel-chain adjustment."</span>
                    " Whale classification subtracts exact same-address self-change (from spent prevout scripts) and multi-hop rotating-address peel-chain change so exchange hot-wallet churn does not inflate volume or hijack the leaderboard."
                </p>
                <p class="text-white/70 text-xs">"Fee outliers adapt to the rolling 144-block fee regime; dormant coin wakes track coins untouched for 10+ years (Satoshi-era coinbases of any value, P2PK spends >= 1 BTC, and 10y+ spends >= 1 BTC); non-standard flags confirmed Core policy violations (excluding pure dust and Core 30 OP_RETURN sizes); PQ scripts track non-Taproot post-quantum custody script spends such as Grind-PQ P2WSH, PQB v1, and P2WSH/legacy hash-based signatures; BitVM / Tapscript separates Taproot script-path hash-ladder verifiers (BitVM2 / Winternitz state commitments and ZK leaves); OP_RETURN messages use full pushdata decoding; large inscriptions measure the largest single Taproot envelope payload."</p>
            </div>
        </Show>

        // Aggregate summary stat cards
        <StatsCards
            stats=stats
            on_select_category=on_select_category
        />

        // Category filter pills + indexed TXID / #block search
        <div class="mb-4">
            <div class="flex flex-col lg:flex-row lg:items-start justify-between gap-2.5">
                <div class="relative min-w-0 flex-1">
                    <div class="flex items-center gap-2 overflow-x-auto lg:flex-wrap lg:overflow-visible pb-1 pr-8 lg:pb-0 lg:pr-0 scrollbar-hide" role="group" aria-label="Category filter">
                        {FILTERS.iter().map(|&f| {
                            let label = f.label();
                            let tip_def = lookout_filter_tip(f.slug());
                            let tip_text = tip_def.tip_text();
                            let tip_href = tip_def.href.unwrap_or("");
                            let tip_link = tip_def.link_label.unwrap_or("");
                            let count_sig = Signal::derive(move || {
                                stats.get().and_then(|res| res.ok()).map(|s| {
                                    if f == TypeFilter::All {
                                        s.total_count
                                    } else {
                                        s.by_type
                                            .iter()
                                            .find(|(slug, _, _)| slug == f.slug())
                                            .map(|(_, cnt, _)| *cnt)
                                            .unwrap_or(0)
                                    }
                                })
                            });
                            view! {
                                <button
                                    type="button"
                                    aria-pressed=move || {
                                        if active_search.get().is_none() && active_filter.get() == f {
                                            "true"
                                        } else {
                                            "false"
                                        }
                                    }
                                    on:click=move |_| {
                                        on_select_category.run(f);
                                    }
                                    data-tip=tip_text
                                    data-tip-href=tip_href
                                    data-tip-link=tip_link
                                    class=move || {
                                        let searching = active_search.get().is_some();
                                        let active = !searching && active_filter.get() == f;
                                        let is_zero = count_sig.get() == Some(0);
                                        if active {
                                            "inline-flex items-center gap-1.5 px-3 py-1.5 rounded-full text-xs font-semibold bg-[#f7931a] text-black whitespace-nowrap focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 transition-all flex-shrink-0 active:scale-95 cursor-pointer"
                                        } else if is_zero {
                                            "inline-flex items-center gap-1.5 px-3 py-1.5 rounded-full text-xs font-medium bg-white/[0.04] text-white/60 border border-white/10 hover:bg-white/[0.10] hover:text-white/85 whitespace-nowrap focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 transition-all flex-shrink-0 active:scale-95 cursor-pointer"
                                        } else {
                                            "inline-flex items-center gap-1.5 px-3 py-1.5 rounded-full text-xs font-medium bg-white/[0.06] text-white/85 border border-white/15 hover:bg-white/15 hover:text-white whitespace-nowrap focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 transition-all flex-shrink-0 active:scale-95 cursor-pointer"
                                        }
                                    }
                                >
                                    <span>{label}</span>
                                    {move || count_sig.get().map(|c| {
                                        let searching = active_search.get().is_some();
                                        let active = !searching && active_filter.get() == f;
                                        let cls = if active {
                                            "font-mono tabular-nums text-[11px] font-semibold text-black/80"
                                        } else {
                                            "font-mono tabular-nums text-[11px] text-white/65"
                                        };
                                        view! { <span class=cls>{format_compact(c)}</span> }
                                    })}
                                </button>
                            }
                        }).collect::<Vec<_>>()}
                    </div>
                    <div
                        class="lg:hidden pointer-events-none absolute inset-y-0 right-0 w-9 bg-gradient-to-l from-[#123c64] via-[#123c64]/80 to-transparent"
                        aria-hidden="true"
                    ></div>
                </div>

                // Compact TXID / #block search input
                <div class="relative w-full sm:w-72 lg:w-68 shrink-0">
                    <svg
                        class="w-4 h-4 text-white/70 absolute left-3 top-1/2 -translate-y-1/2 pointer-events-none"
                        fill="none"
                        stroke="currentColor"
                        viewBox="0 0 24 24"
                        stroke-width="2"
                        stroke-linecap="round"
                        stroke-linejoin="round"
                        aria-hidden="true"
                    >
                        <circle cx="11" cy="11" r="8"/>
                        <path d="m21 21-4.3-4.3"/>
                    </svg>
                    <input
                        type="text"
                        aria-label="Search by TXID or block height"
                        placeholder="Search TXID or #block..."
                        autocomplete="off"
                        spellcheck="false"
                        prop:value=move || search_input.get()
                        on:input=move |ev| {
                            set_page.set(0);
                            set_search_input.set(event_target_value(&ev));
                        }
                        on:keydown=move |ev| {
                            if ev.key() == "Escape" {
                                set_page.set(0);
                                set_search_input.set(String::new());
                            }
                        }
                        class="w-full bg-[#0d2137] border border-white/20 focus:border-[#f7931a]/75 rounded-full pl-9 pr-9 py-2 text-xs sm:text-[13px] font-mono text-white placeholder:text-white/60 placeholder:font-sans focus:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 transition-colors"
                    />
                    {move || (!search_input.get().is_empty()).then(|| view! {
                        <button
                            type="button"
                            aria-label="Clear search"
                            data-tip="Clear search"
                            on:click=move |_| {
                                set_page.set(0);
                                set_search_input.set(String::new());
                            }
                            class="absolute right-2 top-1/2 -translate-y-1/2 p-1 rounded-full text-white/70 hover:text-white hover:bg-white/10 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 transition-colors cursor-pointer"
                        >
                            <svg class="w-4 h-4" fill="none" stroke="currentColor" viewBox="0 0 24 24" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
                                <path d="M18 6 6 18M6 6l12 12"/>
                            </svg>
                        </button>
                    })}
                </div>
            </div>

            // Search validation hint or inline category rule
            {move || {
                match parsed_search.get() {
                    ParsedSearch::Invalid => Some(view! {
                        <p class="mt-2 text-xs text-caution-text leading-relaxed" role="status">
                            "Enter at least 4 hex characters for a TXID prefix, a full 64-character TXID, or a block height (e.g. #840000)."
                        </p>
                    }.into_any()),
                    p if p.is_active() => None,
                    _ => {
                        let f = active_filter.get();
                        (f != TypeFilter::All).then(|| {
                            let tip_def = lookout_filter_tip(f.slug());
                            view! {
                                <p class="mt-2 text-xs text-white/75 leading-relaxed">
                                    <span class="font-semibold text-[#a3b5c7]">{f.label()}": "</span>
                                    {f.description()}
                                    {tip_def.href.zip(tip_def.link_label).map(|(href, link_lbl)| view! {
                                        <span class="ml-2 whitespace-nowrap">
                                            <a
                                                href=href
                                                class="font-medium text-[#f7931a] hover:text-[#f4a949] underline decoration-[#f7931a]/40 hover:decoration-[#f7931a] underline-offset-2 transition-colors"
                                            >
                                                {link_lbl}
                                            </a>
                                        </span>
                                    })}
                                </p>
                            }.into_any()
                        })
                    }
                }
            }}
        </div>

        // Category-aware Top 10 leaderboard (hidden during search, template filter, or Unique Templates view)
        {move || (active_search.get().is_none()
            && template_filter.get().is_none()
            && view_mode.get() == ViewMode::Transactions)
            .then(|| view! {
                <TopLeaderboard
                    top=top
                    active_filter=active_filter
                    window=window
                    set_window=set_window
                    set_page=set_page
                    status_filter=status_filter
                    collapsed=top_collapsed
                    set_collapsed=set_top_collapsed
                    show_all=top_show_all
                    set_show_all=set_top_show_all
                    copied_txid=copied_txid
                    set_copied_txid=set_copied_txid
                    on_select_category=on_select_category
                    on_select_template=on_select_template
                />
            })}

        // Main transactions / unique templates container
        <div class="bg-[#0d2137] border border-white/10 rounded-2xl overflow-hidden mb-4">
            <div class="flex items-center justify-between gap-3 px-4 py-3 border-b border-white/10 flex-wrap">
                <div class="flex items-center gap-2.5 min-w-0 flex-wrap">
                    <div class="inline-flex items-center gap-1.5">
                        <h2 class="text-xs font-semibold text-white/90 uppercase tracking-wider">
                            {move || if view_mode.get() == ViewMode::Templates {
                                "Unique Script Templates"
                            } else {
                                "Transactions"
                            }}
                        </h2>
                        {move || (view_mode.get() == ViewMode::Templates).then(|| view! {
                            <MetricTip tip=LOOKOUT_UNIQUE_TEMPLATES label="Unique Script Templates"/>
                        })}
                    </div>
                    // Segmented switch shown on script-fingerprinted categories (`PQ Scripts` / `BitVM / Tapscript`) or when already in Templates view
                    {move || {
                        let show_switch = matches!(
                            active_filter.get(),
                            TypeFilter::QuantumSafe | TypeFilter::TapscriptVm
                        ) || view_mode.get() == ViewMode::Templates;
                        show_switch.then(|| view! {
                            <div class="inline-flex items-center rounded-full bg-white/[0.04] border border-white/10 p-0.5 text-[11px]" role="group" aria-label="View mode">
                                <button
                                    type="button"
                                    on:click=move |_| set_view_mode.set(ViewMode::Transactions)
                                    class=move || if view_mode.get() == ViewMode::Transactions {
                                        "px-2.5 py-0.5 rounded-full font-semibold bg-[#f7931a] text-black transition-colors cursor-pointer"
                                    } else {
                                        "px-2.5 py-0.5 rounded-full font-medium text-white/70 hover:text-white transition-colors cursor-pointer"
                                    }
                                >
                                    "Transactions"
                                </button>
                                <button
                                    type="button"
                                    on:click=move |_| {
                                        set_template_filter.set(None);
                                        set_view_mode.set(ViewMode::Templates);
                                    }
                                    data-tip="Switch to Unique Script Templates view"
                                    class=move || if view_mode.get() == ViewMode::Templates {
                                        "px-2.5 py-0.5 rounded-full font-semibold bg-[#f7931a] text-black transition-colors cursor-pointer"
                                    } else {
                                        "px-2.5 py-0.5 rounded-full font-medium text-white/70 hover:text-white transition-colors cursor-pointer"
                                    }
                                >
                                    "Unique Templates"
                                </button>
                            </div>
                        })
                    }}
                    {move || template_filter.get().map(|h| {
                        let short = format!("#{}", &h[..8.min(h.len())]);
                        view! {
                            <span class="inline-flex items-center gap-1.5 pl-2.5 pr-1.5 py-0.5 rounded-full text-xs font-mono bg-info-tint/10 text-info-text border border-info-tint/30">
                                <span>{format!("Template {short}")}</span>
                                <button
                                    type="button"
                                    aria-label="Clear template filter"
                                    on:click=move |_| {
                                        set_page.set(0);
                                        set_template_filter.set(None);
                                    }
                                    class="p-0.5 rounded-full hover:text-white hover:bg-white/10 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 transition-colors cursor-pointer"
                                    data-tip="Clear template filter"
                                >
                                    <svg class="w-3.5 h-3.5" fill="none" stroke="currentColor" viewBox="0 0 24 24" stroke-width="2.5" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
                                        <path d="M18 6 6 18M6 6l12 12"/>
                                    </svg>
                                </button>
                            </span>
                        }
                    })}
                    {move || active_search.get().map(|s| {
                        let badge = match s {
                            ParsedSearch::ExactTxid(ref t) => format!("All-time TXID {}", shorten_txid(t)),
                            ParsedSearch::TxidPrefix(ref p) => format!("All-time TXID {p}..."),
                            ParsedSearch::BlockHeight(h) => format!("Block #{}", format_number(h)),
                            _ => String::new(),
                        };
                        view! {
                            <span class="inline-flex items-center gap-1.5 pl-2.5 pr-1.5 py-0.5 rounded-full text-xs font-mono bg-[#f7931a]/15 text-[#f7931a] border border-[#f7931a]/40">
                                <span>{badge}</span>
                                <button
                                    type="button"
                                    aria-label="Clear active search"
                                    on:click=move |_| {
                                        set_page.set(0);
                                        set_search_input.set(String::new());
                                    }
                                    class="p-0.5 rounded-full hover:text-white hover:bg-white/10 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 transition-colors cursor-pointer"
                                    data-tip="Clear search"
                                >
                                    <svg class="w-3.5 h-3.5" fill="none" stroke="currentColor" viewBox="0 0 24 24" stroke-width="2.5" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
                                        <path d="M18 6 6 18M6 6l12 12"/>
                                    </svg>
                                </button>
                            </span>
                        }
                    })}
                </div>
                <div class="flex items-center gap-2 flex-wrap">
                    {move || if view_mode.get() == ViewMode::Templates {
                        view! {
                            <div class="flex items-center gap-2 flex-wrap">
                                <span class="text-xs font-mono tabular-nums text-white/70" aria-live="polite">
                                    {move || match templates_list.get() {
                                        Some(Ok(p)) => format!(
                                            "{} unique \u{00b7} {} sightings",
                                            format_number(p.total),
                                            format_number(p.total_sightings)
                                        ),
                                        _ => "Loading...".to_string(),
                                    }}
                                </span>
                                <div class="inline-flex items-center rounded-full bg-white/[0.04] border border-white/10 p-0.5 text-[11px]" role="group" aria-label="Sort templates">
                                    {TEMPLATE_SORTS.iter().map(|&s| view! {
                                        <button
                                            type="button"
                                            on:click=move |_| set_template_sort.set(s)
                                            class=move || if template_sort.get() == s {
                                                "px-2 py-0.5 rounded-full font-semibold bg-white/15 text-white transition-colors cursor-pointer"
                                            } else {
                                                "px-2 py-0.5 rounded-full font-medium text-white/65 hover:text-white transition-colors cursor-pointer"
                                            }
                                        >
                                            {s.label()}
                                        </button>
                                    }).collect::<Vec<_>>()}
                                </div>
                            </div>
                        }.into_any()
                    } else {
                        view! {
                            <div class="flex items-center gap-2 flex-wrap">
                                <span class="text-xs font-mono tabular-nums text-white/70" aria-live="polite">
                                    {move || match tx_list.get() {
                                        Some(Ok(p)) => {
                                            if p.total == 0 {
                                                "0 total".to_string()
                                            } else {
                                                let start = p.offset + 1;
                                                let end = (p.offset + p.items.len() as u64).min(p.total);
                                                format!(
                                                    "{}-{} of {}",
                                                    format_number(start),
                                                    format_number(end),
                                                    format_number(p.total)
                                                )
                                            }
                                        }
                                        _ => "Loading...".to_string(),
                                    }}
                                </span>
                                {move || tx_list.get().and_then(|r| r.ok()).filter(|p| !p.items.is_empty()).map(|p| {
                                    let items_csv = p.items.clone();
                                    let items_json = p.items;
                                    let slug = active_filter.get_untracked().slug();
                                    let win_slug = window.get_untracked().slug();
                                    let csv_name = format!("wehodlbtc-lookout-{slug}-{win_slug}.csv");
                                    let json_name = format!("wehodlbtc-lookout-{slug}-{win_slug}.json");
                                    view! {
                                        <div class="inline-flex items-center gap-1" role="group" aria-label="Export current view">
                                            <button
                                                type="button"
                                                data-tip="Download current table page as CSV"
                                                on:click=move |_| {
                                                    let body = notable_txs_to_csv(&items_csv);
                                                    trigger_text_download(&csv_name, "text/csv;charset=utf-8", &body);
                                                }
                                                class="px-2 py-0.5 rounded-md text-[11px] font-mono text-white/75 hover:text-[#f7931a] bg-white/[0.04] hover:bg-white/[0.09] border border-white/10 hover:border-[#f7931a]/45 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 transition-colors cursor-pointer"
                                            >
                                                "CSV"
                                            </button>
                                            <button
                                                type="button"
                                                data-tip="Download current table page as JSON"
                                                on:click=move |_| {
                                                    let body = notable_txs_to_json(&items_json);
                                                    trigger_text_download(&json_name, "application/json;charset=utf-8", &body);
                                                }
                                                class="px-2 py-0.5 rounded-md text-[11px] font-mono text-white/75 hover:text-[#f7931a] bg-white/[0.04] hover:bg-white/[0.09] border border-white/10 hover:border-[#f7931a]/45 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 transition-colors cursor-pointer"
                                            >
                                                "JSON"
                                            </button>
                                        </div>
                                    }
                                })}
                            </div>
                        }.into_any()
                    }}
                </div>
            </div>

            // Active template DNA summary bar when filtering by `?template=<hash>`
            {move || (view_mode.get() == ViewMode::Transactions && template_filter.get().is_some()).then(|| {
                active_template_detail.get().and_then(|r| r.ok()).flatten().map(|tpl| {
                    let short = format!("#{}", &tpl.template_hash[..8.min(tpl.template_hash.len())]);
                    let fam = pretty_pq_family(&tpl.family);
                    let ctx = pretty_script_context(&tpl.context);
                    let bytes_lbl = if tpl.max_script_bytes > tpl.script_bytes {
                        format!("{}-{} B", format_number(tpl.script_bytes), format_number(tpl.max_script_bytes))
                    } else {
                        format!("{} B", format_number(tpl.script_bytes))
                    };
                    let first_h = tpl.first_seen_height;
                    let skel = tpl.skeleton_summary.clone();
                    view! {
                        <div class="px-4 py-3 bg-white/[0.03] border-b border-white/10 text-xs space-y-1.5">
                            <div class="flex flex-wrap items-center justify-between gap-2">
                                <div class="flex flex-wrap items-center gap-2">
                                    <span class="font-mono font-semibold text-info-text">{short}</span>
                                    {let fam_tip = pq_family_tip(&tpl.family);
                                    view! {
                                        <button
                                            type="button"
                                            data-tip=fam_tip.tip_text()
                                            data-tip-href=fam_tip.href.unwrap_or("")
                                            data-tip-link=fam_tip.link_label.unwrap_or("")
                                            data-tip-click=""
                                            class="px-1.5 py-0.5 rounded text-[11px] font-medium bg-white/[0.06] text-white/80 border border-white/10 hover:border-[#f7931a]/45 hover:text-white focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-[#f7931a]/70 transition-colors cursor-help"
                                        >
                                            {fam}
                                        </button>
                                    }}
                                    <span class="px-1.5 py-0.5 rounded text-[11px] font-mono bg-white/[0.06] text-white/80 border border-white/10">{ctx}</span>
                                    <span class="font-mono tabular-nums text-white/75">
                                        {format!("{bytes_lbl} \u{00b7} {} ops \u{00b7} {} hashes \u{00b7} {} commitments",
                                            format_number(tpl.op_count as u64),
                                            format_number(tpl.hash_ops as u64),
                                            format_number(tpl.commitments as u64),
                                        )}
                                    </span>
                                </div>
                                <div class="flex items-center gap-3 font-mono tabular-nums text-white/75">
                                    <span>{format!("{} sightings ({} confirmed)", format_number(tpl.seen_count), format_number(tpl.confirmed_count))}</span>
                                    {first_h.map(|h| view! {
                                        <button
                                            type="button"
                                            on:click=move |_| show_block_detail(h)
                                            class="text-white/80 hover:text-[#f7931a] underline decoration-dotted cursor-pointer"
                                        >
                                            {format!("First #{}", format_number(h))}
                                        </button>
                                    })}
                                </div>
                            </div>
                            <div class="font-mono text-[11px] text-white/65 truncate" data-tip=skel.clone()>
                                <span class="text-white/45 mr-1.5">"Skeleton:"</span>
                                {skel.clone()}
                            </div>
                        </div>
                    }
                })
            })}

            {move || if view_mode.get() == ViewMode::Templates {
                view! {
                    <ScriptTemplatesPanel
                        templates_list=templates_list
                        page=templates_page
                        set_page=set_templates_page
                        page_size=TEMPLATES_PAGE_SIZE
                        on_select_template=on_select_template
                    />
                }.into_any()
            } else {
                view! {
                    <div>
                        <Suspense fallback=|| view! {
                            <div class="px-4 py-8 text-center text-white/70 text-sm">"Loading transactions..."</div>
                        }>
                {move || tx_list.get().map(|result| match result {
                    Ok(page_data) => {
                        if page_data.items.is_empty() {
                            match active_search.get() {
                                Some(ParsedSearch::ExactTxid(txid)) => {
                                    let txid_click = txid.clone();
                                    view! {
                                        <div class="px-4 py-10 text-center space-y-3">
                                            <p class="text-white/75 text-sm">
                                                "This transaction is not flagged as notable in The Lookout."
                                            </p>
                                            <button
                                                type="button"
                                                on:click=move |_| show_tx_detail(&txid_click)
                                                class="inline-flex items-center gap-1.5 px-4 py-2 rounded-full text-xs font-semibold bg-[#f7931a] text-black hover:bg-[#f7931a]/90 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 transition-colors cursor-pointer"
                                            >
                                                "Inspect full transaction details \u{2192}"
                                            </button>
                                        </div>
                                    }.into_any()
                                }
                                Some(ParsedSearch::BlockHeight(h)) => {
                                    view! {
                                        <div class="px-4 py-10 text-center space-y-3">
                                            <p class="text-white/75 text-sm">
                                                {format!("No notable transactions flagged in block #{}.", format_number(h))}
                                            </p>
                                            <button
                                                type="button"
                                                on:click=move |_| show_block_detail(h)
                                                class="inline-flex items-center gap-1.5 px-4 py-2 rounded-full text-xs font-semibold bg-white/[0.08] text-white border border-white/20 hover:border-[#f7931a]/60 hover:text-[#f7931a] focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 transition-colors cursor-pointer"
                                            >
                                                {format!("Inspect block #{} \u{2192}", format_number(h))}
                                            </button>
                                        </div>
                                    }.into_any()
                                }
                                Some(ParsedSearch::TxidPrefix(prefix)) => {
                                    view! {
                                        <div class="px-4 py-12 text-center text-white/70 text-sm">
                                            {format!("No notable transactions starting with {prefix}.")}
                                        </div>
                                    }.into_any()
                                }
                                _ => view! {
                                    <div class="px-4 py-12 text-center text-white/70 text-sm">
                                        <p class="italic">"No notable transactions match the current filters."</p>
                                        {(window.get() != TimeWindow::AllTime).then(|| view! {
                                            <button
                                                type="button"
                                                on:click=move |_| set_window.set(TimeWindow::AllTime)
                                                class="mt-3 inline-flex items-center gap-1.5 px-4 py-1.5 rounded-full text-xs font-semibold bg-[#f7931a]/15 text-[#f7931a] border border-[#f7931a]/40 hover:bg-[#f7931a]/25 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 transition-colors cursor-pointer"
                                            >
                                                "Switch to All time"
                                            </button>
                                        })}
                                    </div>
                                }.into_any(),
                            }
                        } else {
                            let items_desktop = page_data.items.clone();
                            let items_mobile = page_data.items;
                            view! {
                                <div>
                                    // Desktop aligned table
                                    <div class="hidden md:block overflow-x-auto">
                                        <table class="w-full text-left border-collapse text-[13px]">
                                            <thead>
                                                <tr class="border-b border-white/[0.08] text-[11px] font-semibold uppercase tracking-wider text-[#a3b5c7] bg-white/[0.015]">
                                                    <th scope="col" class="px-4 py-2.5 font-semibold">"Category"</th>
                                                    <th scope="col" class="px-3 py-2.5 font-semibold text-right whitespace-nowrap">
                                                        <span class="inline-flex items-center justify-end gap-1">
                                                            "Value (USD)"
                                                            <MetricTip tip=LOOKOUT_COL_VALUE label="Value (USD)"/>
                                                        </span>
                                                    </th>
                                                    <th scope="col" class="px-3 py-2.5 font-semibold text-right whitespace-nowrap">"Amount / Detail"</th>
                                                    <th scope="col" class="px-3 py-2.5 font-semibold text-right whitespace-nowrap">
                                                        <span class="inline-flex items-center justify-end gap-1">
                                                            "I/O"
                                                            <MetricTip tip=LOOKOUT_COL_IO label="Inputs and Outputs"/>
                                                        </span>
                                                    </th>
                                                    <th scope="col" class="px-3 py-2.5 font-semibold text-right whitespace-nowrap">
                                                        <span class="inline-flex items-center justify-end gap-1">
                                                            "Fee"
                                                            <MetricTip tip=LOOKOUT_COL_FEE label="Fee"/>
                                                        </span>
                                                    </th>
                                                    <th scope="col" class="px-3 py-2.5 font-semibold whitespace-nowrap">"Status"</th>
                                                    <th scope="col" class="px-3 py-2.5 font-semibold whitespace-nowrap">"TXID"</th>
                                                    <th scope="col" class="px-4 py-2.5 font-semibold text-right whitespace-nowrap">"Age"</th>
                                                </tr>
                                            </thead>
                                            <tbody>
                                                {items_desktop.into_iter().map(|tx| view! {
                                                    <TxTableRows
                                                        tx=tx
                                                        rank=None
                                                        highlight_metric=None
                                                        copied_txid=copied_txid
                                                        set_copied_txid=set_copied_txid
                                                        on_select_category=on_select_category
                                                        on_select_template=on_select_template
                                                    />
                                                }).collect::<Vec<_>>()}
                                            </tbody>
                                        </table>
                                    </div>

                                    // Mobile compact cards
                                    <div class="md:hidden divide-y divide-white/[0.08]">
                                        {items_mobile.into_iter().map(|tx| view! {
                                            <TxMobileCard
                                                tx=tx
                                                rank=None
                                                highlight_metric=None
                                                on_select_category=on_select_category
                                                on_select_template=on_select_template
                                            />
                                        }).collect::<Vec<_>>()}
                                    </div>
                                </div>
                            }.into_any()
                        }
                    }
                    Err(_) => view! {
                        <div class="px-4 py-8 text-center text-alert-text text-sm">"Failed to load transactions"</div>
                    }.into_any(),
                })}
            </Suspense>

            // Pagination
            {move || {
                let current_page = page.get();
                let total = tx_list.get().and_then(|r| r.ok()).map(|p| p.total).unwrap_or(0);
                let total_pages = total.div_ceil(PAGE_SIZE.max(1));
                if total_pages <= 1 {
                    view! { <div></div> }.into_any()
                } else {
                    view! {
                        <div class="flex items-center justify-between px-4 py-3 border-t border-white/10">
                            <button
                                type="button"
                                on:click=move |_| {
                                    if current_page > 0 { set_page.set(current_page - 1); }
                                }
                                disabled=move || page.get() == 0
                                class="px-3.5 py-1.5 rounded-md text-xs font-medium bg-white/[0.06] text-white/85 border border-white/15 hover:bg-white/15 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 active:scale-95 disabled:opacity-35 disabled:cursor-not-allowed transition-all cursor-pointer"
                            >
                                "\u{2190} Prev"
                            </button>
                            <span class="text-xs font-mono tabular-nums text-white/75">
                                {format!("Page {} of {}", format_number(current_page + 1), format_number(total_pages))}
                            </span>
                            <button
                                type="button"
                                on:click=move |_| {
                                    let p = page.get_untracked();
                                    if p + 1 < total_pages { set_page.set(p + 1); }
                                }
                                disabled=move || {
                                    let p = page.get();
                                    p + 1 >= total_pages
                                }
                                class="px-3.5 py-1.5 rounded-md text-xs font-medium bg-white/[0.06] text-white/85 border border-white/15 hover:bg-white/15 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 active:scale-95 disabled:opacity-35 disabled:cursor-not-allowed transition-all cursor-pointer"
                            >
                                "Next \u{2192}"
                            </button>
                        </div>
                    }.into_any()
                }
            }}
                    </div>
                }.into_any()
            }}
        </div>
    }
}

/// Unique structural script templates panel (collapses boilerplate repeats into
/// distinct opcode constructions ordered newest/rarest/most-seen first).
#[component]
fn ScriptTemplatesPanel(
    templates_list: LocalResource<
        Result<crate::stats::types::ScriptTemplatePage, ServerFnError>,
    >,
    page: ReadSignal<u64>,
    set_page: WriteSignal<u64>,
    page_size: u64,
    on_select_template: Callback<String>,
) -> impl IntoView {
    view! {
        <Suspense fallback=|| view! {
            <div class="px-4 py-8 text-center text-white/70 text-sm">"Loading unique script templates..."</div>
        }>
            {move || templates_list.get().map(|result| match result {
                Ok(page_data) => {
                    if page_data.items.is_empty() {
                        let msg = if !page_data.ready {
                            "Indexing historical PQ and Tapscript templates (~5,000 transactions). Refresh in a few seconds."
                        } else {
                            "No distinct script templates recorded for this category yet."
                        };
                        view! {
                            <div class="px-4 py-12 text-center text-white/70 text-sm italic">
                                {msg}
                            </div>
                        }.into_any()
                    } else {
                        let items_desktop = page_data.items.clone();
                        let items_mobile = page_data.items;
                        view! {
                            <div>
                                <div class="hidden md:block overflow-x-auto">
                                    <table class="w-full text-left border-collapse text-[13px]">
                                        <thead>
                                            <tr class="border-b border-white/[0.08] text-[11px] font-semibold uppercase tracking-wider text-[#a3b5c7] bg-white/[0.015]">
                                                <th scope="col" class="px-4 py-2.5 font-semibold whitespace-nowrap">
                                                    <span class="inline-flex items-center gap-1">
                                                        "Template"
                                                        <MetricTip tip=LOOKOUT_TEMPLATE_HASH label="Template Hash"/>
                                                    </span>
                                                </th>
                                                <th scope="col" class="px-3 py-2.5 font-semibold">"Family / Context"</th>
                                                <th scope="col" class="px-3 py-2.5 font-semibold whitespace-nowrap">
                                                    <span class="inline-flex items-center gap-1">
                                                        "Opcode Skeleton"
                                                        <MetricTip tip=LOOKOUT_OPCODE_SKELETON label="Opcode Skeleton"/>
                                                    </span>
                                                </th>
                                                <th scope="col" class="px-3 py-2.5 font-semibold text-right whitespace-nowrap">"Size / Ops"</th>
                                                <th scope="col" class="px-3 py-2.5 font-semibold text-right whitespace-nowrap">"Sightings"</th>
                                                <th scope="col" class="px-3 py-2.5 font-semibold whitespace-nowrap">"First Seen"</th>
                                                <th scope="col" class="px-4 py-2.5 font-semibold text-right whitespace-nowrap">"Inspect"</th>
                                            </tr>
                                        </thead>
                                        <tbody>
                                            {items_desktop.into_iter().map(|t| {
                                                let hash_btn = t.template_hash.clone();
                                                let short = format!("#{}", &t.template_hash[..8.min(t.template_hash.len())]);
                                                let fam = pretty_pq_family(&t.family);
                                                let ctx = pretty_script_context(&t.context);
                                                let fam_cls = "inline-flex items-center px-2 py-0.5 rounded-md text-xs font-medium bg-white/[0.05] text-white/80 border border-white/10";
                                                let bytes_str = if t.max_script_bytes > t.script_bytes {
                                                    format!("{}-{} B", format_number(t.script_bytes), format_number(t.max_script_bytes))
                                                } else {
                                                    format!("{} B", format_number(t.script_bytes))
                                                };
                                                let novelty_pill = if t.seen_count <= 1 {
                                                    Some(("NEW", "px-1.5 py-0.5 rounded text-[10px] font-bold uppercase tracking-wide bg-safe-tint/10 text-safe-text border border-safe-tint/25"))
                                                } else if t.seen_count <= 5 {
                                                    Some(("RARE", "px-1.5 py-0.5 rounded text-[10px] font-bold uppercase tracking-wide bg-caution-tint/10 text-caution-text border border-caution-tint/25"))
                                                } else {
                                                    None
                                                };
                                                let first_txid = t.first_seen_txid.clone();
                                                let first_h = t.first_seen_height;
                                                let first_age = fmt_time_ago(t.first_seen_at);
                                                let skel = t.skeleton_summary.clone();
                                                let skel_tip = skel.clone();
                                                let seen = t.seen_count;
                                                let conf = t.confirmed_count;
                                                view! {
                                                    <tr class="border-b border-white/[0.06] last:border-b-0 hover:bg-white/[0.04] transition-colors">
                                                        <td class="px-4 py-2.5 whitespace-nowrap">
                                                            <div class="inline-flex items-center gap-1.5">
                                                                <span class="font-mono font-semibold text-xs text-info-text">{short}</span>
                                                                {novelty_pill.map(|(lbl, cls)| view! {
                                                                    <span class=cls>{lbl}</span>
                                                                })}
                                                            </div>
                                                        </td>
                                                        <td class="px-3 py-2.5 whitespace-nowrap">
                                                            {let fam_tip = pq_family_tip(&t.family);
                                                            view! {
                                                                <div class="inline-flex items-center gap-1.5">
                                                                    <button
                                                                        type="button"
                                                                        class=format!("{fam_cls} hover:border-[#f7931a]/45 hover:text-white focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-[#f7931a]/70 transition-colors cursor-help")
                                                                        data-tip=fam_tip.tip_text()
                                                                        data-tip-href=fam_tip.href.unwrap_or("")
                                                                        data-tip-link=fam_tip.link_label.unwrap_or("")
                                                                        data-tip-click=""
                                                                    >
                                                                        {fam}
                                                                    </button>
                                                                    <span class="px-1.5 py-0.5 rounded text-[11px] font-mono bg-white/[0.05] text-white/75 border border-white/10">{ctx}</span>
                                                                </div>
                                                            }}
                                                        </td>
                                                        <td class="px-3 py-2.5 max-w-xs lg:max-w-md">
                                                            <div class="font-mono text-[11px] text-white/70 truncate" data-tip=skel_tip>
                                                                {skel}
                                                            </div>
                                                        </td>
                                                        <td class="px-3 py-2.5 text-right font-mono tabular-nums whitespace-nowrap text-xs text-white/85">
                                                            <div>{bytes_str}</div>
                                                            <div class="text-[11px] text-white/55">
                                                                {format!("{} ops \u{00b7} {} hash", format_number(t.op_count as u64), format_number(t.hash_ops as u64))}
                                                            </div>
                                                        </td>
                                                        <td class="px-3 py-2.5 text-right font-mono tabular-nums whitespace-nowrap">
                                                            <div class="font-semibold text-white">{format!("{}\u{00d7}", format_number(seen))}</div>
                                                            {(conf < seen).then(|| view! {
                                                                <div class="text-[11px] text-caution-text">
                                                                    {format!("{} mempool", format_number(seen - conf))}
                                                                </div>
                                                            })}
                                                        </td>
                                                        <td class="px-3 py-2.5 whitespace-nowrap font-mono tabular-nums text-xs">
                                                            <div class="flex items-center gap-1.5">
                                                                {match first_h {
                                                                    Some(h) => view! {
                                                                        <button
                                                                            type="button"
                                                                            on:click=move |_| show_block_detail(h)
                                                                            class="text-safe-text hover:text-[#f7931a] underline decoration-dotted cursor-pointer"
                                                                        >
                                                                            {format!("#{}", format_number(h))}
                                                                        </button>
                                                                    }.into_any(),
                                                                    None => view! {
                                                                        <span class="text-caution-text">"mempool"</span>
                                                                    }.into_any(),
                                                                }}
                                                                <span class="text-white/45">"\u{00b7}"</span>
                                                                <button
                                                                    type="button"
                                                                    on:click=move |_| show_tx_detail(&first_txid)
                                                                    class="text-white/70 hover:text-[#f7931a] cursor-pointer"
                                                                    data-tip="Inspect first-seen transaction"
                                                                >
                                                                    {shorten_txid(&t.first_seen_txid)}
                                                                </button>
                                                            </div>
                                                            <div class="text-[11px] text-white/55">{first_age}</div>
                                                        </td>
                                                        <td class="px-4 py-2.5 text-right whitespace-nowrap">
                                                            <button
                                                                type="button"
                                                                on:click=move |_| on_select_template.run(hash_btn.clone())
                                                                class="px-2.5 py-1 rounded-full text-xs font-medium bg-white/[0.05] text-white/85 border border-white/15 hover:bg-[#f7931a]/15 hover:text-[#f7931a] hover:border-[#f7931a]/40 transition-colors cursor-pointer"
                                                            >
                                                                {format!("View {} tx{}", format_number(seen), if seen == 1 { "" } else { "s" })}
                                                                " \u{2192}"
                                                            </button>
                                                        </td>
                                                    </tr>
                                                }
                                            }).collect::<Vec<_>>()}
                                        </tbody>
                                    </table>
                                </div>

                                // Mobile cards
                                <div class="md:hidden divide-y divide-white/[0.08]">
                                    {items_mobile.into_iter().map(|t: ScriptTemplateInfo| {
                                        let hash_btn = t.template_hash.clone();
                                        let short = format!("#{}", &t.template_hash[..8.min(t.template_hash.len())]);
                                        let fam = pretty_pq_family(&t.family);
                                        let ctx = pretty_script_context(&t.context);
                                        let seen = t.seen_count;
                                        let skel = t.skeleton_summary.clone();
                                        let first_h = t.first_seen_height;
                                        view! {
                                            <div class="px-4 py-3 text-xs space-y-2">
                                                <div class="flex items-center justify-between gap-2">
                                                    <div class="flex items-center gap-1.5 flex-wrap">
                                                        <span class="font-mono font-semibold text-info-text">{short}</span>
                                                        {(seen <= 1).then(|| view! {
                                                            <span class="px-1.5 py-0.5 rounded text-[10px] font-bold bg-safe-tint/10 text-safe-text border border-safe-tint/25">"NEW"</span>
                                                        })}
                                                        {(seen > 1 && seen <= 5).then(|| view! {
                                                            <span class="px-1.5 py-0.5 rounded text-[10px] font-bold bg-caution-tint/10 text-caution-text border border-caution-tint/25">"RARE"</span>
                                                        })}
                                                        <span class="text-white/85 font-medium">{fam}</span>
                                                        <span class="text-white/55 font-mono">{ctx}</span>
                                                    </div>
                                                    <span class="font-mono font-semibold text-white shrink-0">{format!("{}\u{00d7}", format_number(seen))}</span>
                                                </div>
                                                <div class="font-mono text-[11px] text-white/65 truncate">{skel}</div>
                                                <div class="flex items-center justify-between gap-2 text-[11px] text-white/65 font-mono">
                                                    <span>
                                                        {format!("{} B \u{00b7} {} ops", format_number(t.script_bytes), format_number(t.op_count as u64))}
                                                        {first_h.map(|h| format!(" \u{00b7} #{}", format_number(h))).unwrap_or_default()}
                                                    </span>
                                                    <button
                                                        type="button"
                                                        on:click=move |_| on_select_template.run(hash_btn.clone())
                                                        class="px-2.5 py-0.5 rounded-full bg-white/[0.05] text-white/85 border border-white/15 hover:bg-[#f7931a]/15 hover:text-[#f7931a] hover:border-[#f7931a]/40 cursor-pointer transition-colors"
                                                    >
                                                        {format!("View {} \u{2192}", format_number(seen))}
                                                    </button>
                                                </div>
                                            </div>
                                        }
                                    }).collect::<Vec<_>>()}
                                </div>
                            </div>
                        }.into_any()
                    }
                }
                Err(_) => view! {
                    <div class="px-4 py-8 text-center text-alert-text text-sm">"Failed to load unique script templates."</div>
                }.into_any(),
            })}
        </Suspense>

        // Templates pagination (> 50 unique structural templates)
        {move || {
            let current_page = page.get();
            let total = templates_list
                .get()
                .and_then(|r| r.ok())
                .map(|p| p.total)
                .unwrap_or(0);
            let total_pages = total.div_ceil(page_size.max(1));
            if total_pages <= 1 {
                view! { <div></div> }.into_any()
            } else {
                let start_row = current_page.saturating_mul(page_size).saturating_add(1).min(total);
                let end_row = current_page.saturating_add(1).saturating_mul(page_size).min(total);
                view! {
                    <div class="flex items-center justify-between px-4 py-3 border-t border-white/10">
                        <button
                            type="button"
                            on:click=move |_| {
                                if current_page > 0 { set_page.set(current_page - 1); }
                            }
                            disabled=move || page.get() == 0
                            class="px-3.5 py-1.5 rounded-md text-xs font-medium bg-white/[0.06] text-white/85 border border-white/15 hover:bg-white/15 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 active:scale-95 disabled:opacity-35 disabled:cursor-not-allowed transition-all cursor-pointer"
                        >
                            "\u{2190} Prev"
                        </button>
                        <span class="text-xs font-mono tabular-nums text-white/75">
                            {format!(
                                "Page {} of {} ({}\u{2013}{} of {})",
                                format_number(current_page + 1),
                                format_number(total_pages),
                                format_number(start_row),
                                format_number(end_row),
                                format_number(total),
                            )}
                        </span>
                        <button
                            type="button"
                            on:click=move |_| {
                                let p = page.get_untracked();
                                if p + 1 < total_pages { set_page.set(p + 1); }
                            }
                            disabled=move || {
                                let p = page.get();
                                p + 1 >= total_pages
                            }
                            class="px-3.5 py-1.5 rounded-md text-xs font-medium bg-white/[0.06] text-white/85 border border-white/15 hover:bg-white/15 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 active:scale-95 disabled:opacity-35 disabled:cursor-not-allowed transition-all cursor-pointer"
                        >
                            "Next \u{2192}"
                        </button>
                    </div>
                }.into_any()
            }
        }}
    }
}

// ---------------------------------------------------------------------------
// Sub-components
// ---------------------------------------------------------------------------

#[component]
fn StatsCards(
    stats: LocalResource<
        Result<crate::stats::types::NotableStatsInfo, ServerFnError>,
    >,
    on_select_category: Callback<TypeFilter>,
) -> impl IntoView {
    view! {
        <Suspense fallback=|| view! {
            <div class="grid grid-cols-2 lg:grid-cols-4 gap-3 mb-5">
                <div class="bg-[#0d2137] border border-white/10 rounded-xl p-4 h-[82px] animate-pulse"></div>
                <div class="bg-[#0d2137] border border-white/10 rounded-xl p-4 h-[82px] animate-pulse"></div>
                <div class="bg-[#0d2137] border border-white/10 rounded-xl p-4 h-[82px] animate-pulse"></div>
                <div class="bg-[#0d2137] border border-white/10 rounded-xl p-4 h-[82px] animate-pulse"></div>
            </div>
        }>
            {move || stats.get().map(|result| match result {
                Ok(s) => {
                    let total_count = s.total_count;
                    let total_usd = s.total_value_usd;
                    let top_usd = s.top_value_usd;
                    let top_txid = s.top_txid.clone().unwrap_or_default();
                    let top_txid_click = top_txid.clone();
                    let has_top_tx = !top_txid.is_empty();
                    let top_type_slug = s.by_type.first().map(|(t, _, _)| t.clone()).unwrap_or_default();
                    let top_type_label = if top_type_slug.is_empty() {
                        "\u{2014}".to_string()
                    } else {
                        pretty_type(&top_type_slug)
                    };
                    let top_type_count = s.by_type.first().map(|(_, c, _)| *c).unwrap_or(0);
                    let top_filter = if top_type_slug.is_empty() {
                        None
                    } else {
                        Some(TypeFilter::from_slug(&top_type_slug))
                    };
                    view! {
                        <div class="grid grid-cols-2 lg:grid-cols-4 gap-2.5 sm:gap-3 mb-5">
                            <div class="bg-[#0d2137] border border-white/10 rounded-xl p-3 sm:p-4">
                                <div class="flex items-center gap-1.5 mb-1">
                                    <span class="text-[11px] font-semibold text-[#a3b5c7] uppercase tracking-wider">
                                        "Detected"
                                    </span>
                                    <MetricTip tip=LOOKOUT_DETECTED label="Detected"/>
                                </div>
                                <div class="text-base sm:text-2xl font-bold text-[#f7931a] font-mono tabular-nums leading-tight">
                                    {format_number(total_count)}
                                </div>
                                <div class="text-xs text-white/65 mt-0.5 truncate">"notable transactions"</div>
                            </div>

                            <div class="bg-[#0d2137] border border-white/10 rounded-xl p-3 sm:p-4">
                                <div class="flex items-center gap-1.5 mb-1">
                                    <span class="text-[11px] font-semibold text-[#a3b5c7] uppercase tracking-wider">
                                        "Combined Value"
                                    </span>
                                    <MetricTip tip=LOOKOUT_COMBINED_VALUE label="Combined Value"/>
                                </div>
                                <div class="text-base sm:text-2xl font-bold text-[#f7931a] font-mono tabular-nums leading-tight">
                                    {format!("${}", fmt_usd_short(total_usd))}
                                </div>
                                <div class="text-xs text-white/65 mt-0.5 truncate">"effective volume"</div>
                            </div>

                            <div
                                class=if has_top_tx {
                                    "group relative text-left bg-[#0d2137] border border-white/10 hover:border-[#f7931a]/50 hover:bg-[#102842] rounded-xl p-3 sm:p-4 transition-colors min-w-0"
                                } else {
                                    "relative text-left bg-[#0d2137] border border-white/10 rounded-xl p-3 sm:p-4 min-w-0"
                                }
                            >
                                {has_top_tx.then(|| {
                                    let top_txid_btn = top_txid_click.clone();
                                    view! {
                                        <button
                                            type="button"
                                            aria-label="Open largest transaction details"
                                            data-tip="Open largest transaction details"
                                            on:click=move |_| show_tx_detail(&top_txid_btn)
                                            class="absolute inset-0 w-full h-full rounded-xl cursor-pointer focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70"
                                        ></button>
                                    }
                                })}
                                <div class="relative pointer-events-none">
                                    <div class="flex items-center justify-between gap-2 mb-1">
                                        <div class="flex items-center gap-1.5 min-w-0">
                                            <span class="text-[11px] font-semibold text-[#a3b5c7] uppercase tracking-wider">
                                                "Largest"
                                            </span>
                                            <MetricTip tip=LOOKOUT_LARGEST label="Largest"/>
                                        </div>
                                        {has_top_tx.then(|| view! {
                                            <span class="text-xs text-white/65 group-hover:text-[#f7931a] transition-colors" aria-hidden="true">"\u{2197}"</span>
                                        })}
                                    </div>
                                    <div class="text-base sm:text-2xl font-bold text-[#f7931a] font-mono tabular-nums leading-tight">
                                        {format!("${}", fmt_usd_short(top_usd))}
                                    </div>
                                    <div class="text-xs font-mono text-white/65 tabular-nums mt-0.5 truncate">
                                        {if top_txid.is_empty() {
                                            "in this window".to_string()
                                        } else {
                                            shorten_txid(&top_txid)
                                        }}
                                    </div>
                                </div>
                            </div>

                            <div
                                class=if top_filter.is_some() {
                                    "group relative text-left bg-[#0d2137] border border-white/10 hover:border-[#f7931a]/50 hover:bg-[#102842] rounded-xl p-3 sm:p-4 transition-colors min-w-0"
                                } else {
                                    "relative text-left bg-[#0d2137] border border-white/10 rounded-xl p-3 sm:p-4 min-w-0"
                                }
                            >
                                {top_filter.map(|tf| view! {
                                    <button
                                        type="button"
                                        aria-label="Filter by top category"
                                        data-tip="Filter by top category"
                                        on:click=move |_| on_select_category.run(tf)
                                        class="absolute inset-0 w-full h-full rounded-xl cursor-pointer focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70"
                                    ></button>
                                })}
                                <div class="relative pointer-events-none">
                                    <div class="flex items-center justify-between gap-2 mb-1">
                                        <div class="flex items-center gap-1.5 min-w-0">
                                            <span class="text-[11px] font-semibold text-[#a3b5c7] uppercase tracking-wider">
                                                "Top Category"
                                            </span>
                                            <MetricTip tip=LOOKOUT_TOP_CATEGORY label="Top Category"/>
                                        </div>
                                        {top_filter.is_some().then(|| view! {
                                            <span class="text-xs text-white/65 group-hover:text-[#f7931a] transition-colors" aria-hidden="true">"\u{2192}"</span>
                                        })}
                                    </div>
                                    <div class="text-base sm:text-2xl font-bold text-white group-hover:text-[#f7931a] font-mono leading-tight truncate transition-colors">
                                        {top_type_label}
                                    </div>
                                    <div class="text-xs text-white/65 tabular-nums mt-0.5 truncate">
                                        {format!("{} detected", format_number(top_type_count))}
                                    </div>
                                </div>
                            </div>
                        </div>
                    }.into_any()
                }
                Err(_) => view! { <div></div> }.into_any(),
            })}
        </Suspense>
    }
}

#[component]
#[allow(clippy::too_many_arguments)]
fn TopLeaderboard(
    top: LocalResource<Result<Vec<NotableTxInfo>, ServerFnError>>,
    active_filter: ReadSignal<TypeFilter>,
    window: ReadSignal<TimeWindow>,
    set_window: WriteSignal<TimeWindow>,
    set_page: WriteSignal<u64>,
    status_filter: ReadSignal<StatusFilter>,
    collapsed: ReadSignal<bool>,
    set_collapsed: WriteSignal<bool>,
    show_all: ReadSignal<bool>,
    set_show_all: WriteSignal<bool>,
    copied_txid: ReadSignal<Option<String>>,
    set_copied_txid: WriteSignal<Option<String>>,
    on_select_category: Callback<TypeFilter>,
    on_select_template: Callback<String>,
) -> impl IntoView {
    view! {
        {move || {
            let f = active_filter.get();
            let Some(title) = f.leaderboard_title() else {
                // Messages have no numeric leaderboard; keep focus on the feed.
                return view! { <div></div> }.into_any();
            };

            let w = window.get();
            let st = status_filter.get();
            let guarded_all_time = w == TimeWindow::AllTime
                && !f.leaderboard_supports_all_time()
                && !st.unconfirmed_only();

            if guarded_all_time {
                return view! {
                    <div class="bg-[#0d2137] border border-white/10 rounded-2xl px-4 py-3 mb-4 flex flex-wrap items-center justify-between gap-2 text-xs text-white/75">
                        <span>
                            <span class="font-semibold text-white/90">{title}</span>
                            " is available on 1H to 30D windows (or Mempool view)."
                        </span>
                        <button
                            type="button"
                            on:click=move |_| {
                                set_page.set(0);
                                set_window.set(TimeWindow::Month);
                            }
                            class="px-3 py-1.5 rounded-full text-xs font-medium bg-white/[0.08] text-white/90 border border-white/15 hover:border-[#f7931a]/60 hover:text-[#f7931a] focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 transition-colors cursor-pointer"
                        >
                            "Switch to 30D"
                        </button>
                    </div>
                }.into_any();
            }

            let metric = f.leaderboard_metric();
            let short_title = f.leaderboard_short_title().unwrap_or(title);
            let is_collapsed = collapsed.get();
            let expanded_all = show_all.get();

            view! {
                <div class="bg-[#0d2137] border border-white/10 rounded-2xl overflow-hidden mb-4">
                    <div class="flex items-center justify-between gap-2 sm:gap-3 px-4 py-3 border-b border-white/10">
                        <div class="flex items-center gap-2 min-w-0">
                            <h2 class="text-xs font-semibold text-white/90 uppercase tracking-wider truncate">
                                <span class="sm:hidden">{short_title}</span>
                                <span class="hidden sm:inline">{title}</span>
                            </h2>
                            <MetricTip tip=LOOKOUT_LEADERBOARD label="Top 10 Leaderboard"/>
                            <span class="hidden sm:inline-block px-2 py-0.5 rounded text-[11px] font-mono bg-white/[0.06] text-[#cbd8e6] border border-white/15 shrink-0">
                                {w.label()}
                            </span>
                        </div>
                        <div class="flex items-center gap-2 shrink-0">
                            {move || {
                                let count = top.get().and_then(|r| r.ok()).map(|v| v.len()).unwrap_or(0);
                                (!is_collapsed && count > 5).then(|| view! {
                                    <button
                                        type="button"
                                        on:click=move |_| set_show_all.update(|v| *v = !*v)
                                        class="px-2 py-1 rounded text-xs font-medium text-white/75 hover:text-[#f7931a] focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 transition-colors cursor-pointer"
                                    >
                                        {if expanded_all {
                                            "Show top 5".to_string()
                                        } else {
                                            format!("Show all {count}")
                                        }}
                                    </button>
                                })
                            }}
                            <button
                                type="button"
                                on:click=move |_| set_collapsed.update(|v| *v = !*v)
                                class="inline-flex items-center gap-1 px-2 py-1 rounded text-xs font-medium text-white/75 hover:text-white hover:bg-white/[0.06] focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 transition-colors cursor-pointer"
                                aria-expanded=if is_collapsed { "false" } else { "true" }
                            >
                                <span>{if is_collapsed { "Show" } else { "Hide" }}</span>
                                <svg
                                    class=if is_collapsed {
                                        "w-4 h-4 transition-transform"
                                    } else {
                                        "w-4 h-4 rotate-180 transition-transform"
                                    }
                                    fill="none"
                                    stroke="currentColor"
                                    viewBox="0 0 24 24"
                                    stroke-width="2"
                                    stroke-linecap="round"
                                    stroke-linejoin="round"
                                    aria-hidden="true"
                                >
                                    <path d="m6 9 6 6 6-6"/>
                                </svg>
                            </button>
                        </div>
                    </div>

                    {(!is_collapsed).then(|| view! {
                        <Suspense fallback=|| view! {
                            <div class="px-4 py-6 text-center text-white/70 text-sm">"Loading leaderboard..."</div>
                        }>
                            {move || top.get().map(|result| match result {
                                Ok(items) if !items.is_empty() => {
                                    let visible_limit = if show_all.get() { items.len() } else { 5.min(items.len()) };
                                    let visible: Vec<NotableTxInfo> = items.into_iter().take(visible_limit).collect();
                                    let visible_mobile = visible.clone();
                                    view! {
                                        <div>
                                            <div class="hidden md:block overflow-x-auto">
                                                <table class="w-full text-left border-collapse text-[13px]">
                                                    <thead>
                                                        <tr class="border-b border-white/[0.08] text-[11px] font-semibold uppercase tracking-wider text-[#a3b5c7] bg-white/[0.015]">
                                                            <th scope="col" class="pl-4 pr-2 py-2.5 font-semibold w-10">"#"</th>
                                                            <th scope="col" class="px-3 py-2.5 font-semibold">"Category"</th>
                                                            <th scope="col" class="px-3 py-2.5 font-semibold text-right whitespace-nowrap">
                                                                <span class="inline-flex items-center justify-end gap-1">
                                                                    "Value (USD)"
                                                                    <MetricTip tip=LOOKOUT_COL_VALUE label="Value (USD)"/>
                                                                </span>
                                                            </th>
                                                            <th scope="col" class="px-3 py-2.5 font-semibold text-right whitespace-nowrap">"Amount / Detail"</th>
                                                            <th scope="col" class="px-3 py-2.5 font-semibold text-right whitespace-nowrap">
                                                                <span class="inline-flex items-center justify-end gap-1">
                                                                    "I/O"
                                                                    <MetricTip tip=LOOKOUT_COL_IO label="Inputs and Outputs"/>
                                                                </span>
                                                            </th>
                                                            <th scope="col" class="px-3 py-2.5 font-semibold text-right whitespace-nowrap">
                                                                <span class="inline-flex items-center justify-end gap-1">
                                                                    "Fee"
                                                                    <MetricTip tip=LOOKOUT_COL_FEE label="Fee"/>
                                                                </span>
                                                            </th>
                                                            <th scope="col" class="px-3 py-2.5 font-semibold whitespace-nowrap">"Status"</th>
                                                            <th scope="col" class="px-3 py-2.5 font-semibold whitespace-nowrap">"TXID"</th>
                                                            <th scope="col" class="px-4 py-2.5 font-semibold text-right whitespace-nowrap">"Age"</th>
                                                        </tr>
                                                    </thead>
                                                    <tbody>
                                                        {visible.into_iter().enumerate().map(|(i, tx)| view! {
                                                            <TxTableRows
                                                                tx=tx
                                                                rank=Some(i + 1)
                                                                highlight_metric=Some(metric)
                                                                copied_txid=copied_txid
                                                                set_copied_txid=set_copied_txid
                                                                on_select_category=on_select_category
                                                                on_select_template=on_select_template
                                                            />
                                                        }).collect::<Vec<_>>()}
                                                    </tbody>
                                                </table>
                                            </div>
                                            <div class="md:hidden divide-y divide-white/[0.08]">
                                                {visible_mobile.into_iter().enumerate().map(|(i, tx)| view! {
                                                    <TxMobileCard
                                                        tx=tx
                                                        rank=Some(i + 1)
                                                        highlight_metric=Some(metric)
                                                        on_select_category=on_select_category
                                                        on_select_template=on_select_template
                                                    />
                                                }).collect::<Vec<_>>()}
                                            </div>
                                        </div>
                                    }.into_any()
                                }
                                Ok(_) => view! {
                                    <div class="px-4 py-6 text-center text-white/70 text-sm italic">
                                        "No leaderboard entries in this window."
                                    </div>
                                }.into_any(),
                                Err(_) => view! {
                                    <div class="px-4 py-6 text-center text-alert-text text-sm">
                                        "Failed to load leaderboard."
                                    </div>
                                }.into_any(),
                            })}
                        </Suspense>
                    })}
                </div>
            }.into_any()
        }}
    }
}

/// Shared desktop table row (plus optional OP_RETURN quote sub-row) used by
/// both the Top 10 leaderboard and the main Transactions table so every column
/// lines up identically across the page.
#[component]
fn TxTableRows(
    tx: NotableTxInfo,
    rank: Option<usize>,
    highlight_metric: Option<TopMetric>,
    copied_txid: ReadSignal<Option<String>>,
    set_copied_txid: WriteSignal<Option<String>>,
    on_select_category: Callback<TypeFilter>,
    on_select_template: Callback<String>,
) -> impl IntoView {
    let tx_for_click = tx.clone();
    let txid_for_click = tx.txid.clone();
    let tx_for_key = tx.clone();
    let txid_for_key = tx.txid.clone();
    let tx_for_msg_click = tx.clone();
    let txid_for_msg_click = tx.txid.clone();
    let txid_for_copy = tx.txid.clone();
    let txid_for_copied_check = tx.txid.clone();
    let txid_for_prefetch = tx.txid.clone();
    let txid_short = shorten_txid(&tx.txid);

    let type_label = pretty_type(&tx.notable_type);
    let primary_badge_cls = primary_badge_class(&tx.notable_type);
    let secondary = secondary_tags(tx.flags, &tx.notable_type);
    let disp_usd = effective_display_usd(&tx);
    let usd_str = format!("${}", fmt_usd_short(disp_usd));
    let DetailCell {
        main: detail_main,
        title: detail_title,
        chip: detail_chip,
        origin_block,
    } = format_detail_cell(&tx);

    let io_in = format_number(tx.input_count);
    let io_out = format_number(tx.output_count);
    let fee_str = format_fee_cell(&tx);
    let time_str = fmt_time_ago(tx.first_seen);

    let confirmed = tx.confirmed_height.is_some();
    let conf_badge = match tx.confirmed_height {
        Some(h) if h > 0 => format!("#{}", format_number(h)),
        Some(_) => "confirmed".to_string(),
        None => "mempool".to_string(),
    };

    let msg_text = tx.op_return_text.clone().unwrap_or_default();
    let has_msg = !msg_text.is_empty();
    let col_span = if rank.is_some() { 9 } else { 8 };

    let usd_cls = if highlight_metric == Some(TopMetric::Usd) {
        "px-3 py-2.5 text-right font-mono tabular-nums font-semibold text-[#f7931a] whitespace-nowrap"
    } else {
        "px-3 py-2.5 text-right font-mono tabular-nums font-semibold text-white group-hover:text-[#f7931a] transition-colors whitespace-nowrap"
    };
    let detail_cls = if matches!(
        highlight_metric,
        Some(TopMetric::InscriptionBytes | TopMetric::CoinAge)
    ) {
        "px-3 py-2.5 text-right font-mono tabular-nums font-semibold text-[#f7931a] whitespace-nowrap"
    } else {
        "px-3 py-2.5 text-right font-mono tabular-nums text-white/85 whitespace-nowrap"
    };
    let fee_cls = if highlight_metric == Some(TopMetric::Fee) {
        "px-3 py-2.5 text-right font-mono tabular-nums font-semibold text-[#f7931a] whitespace-nowrap"
    } else {
        "px-3 py-2.5 text-right font-mono tabular-nums text-white/75 whitespace-nowrap"
    };
    let in_cls = if highlight_metric == Some(TopMetric::Inputs) {
        "text-[#f7931a] font-semibold"
    } else {
        "text-white/85"
    };
    let out_cls = if highlight_metric == Some(TopMetric::Outputs) {
        "text-[#f7931a] font-semibold"
    } else {
        "text-white/85"
    };
    let row_border = if has_msg {
        "group cursor-pointer hover:bg-white/[0.04] focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-[#f7931a]/70 transition-colors"
    } else {
        "group border-b border-white/[0.06] last:border-b-0 cursor-pointer hover:bg-white/[0.04] focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-[#f7931a]/70 transition-colors"
    };

    view! {
        <tr
            tabindex="0"
            class=row_border
            on:mouseenter=move |_| super::components::schedule_tx_prefetch(&txid_for_prefetch)
            on:mouseleave=move |_| super::components::cancel_tx_prefetch()
            on:click=move |_| show_tx_detail_with_data(&txid_for_click, &tx_for_click)
            on:keydown=move |ev| {
                if ev.key() == "Enter" || ev.key() == " " {
                    ev.prevent_default();
                    show_tx_detail_with_data(&txid_for_key, &tx_for_key);
                }
            }
        >
            {rank.map(|r| view! {
                <td class="pl-4 pr-2 py-2.5 font-mono tabular-nums text-xs text-white/65 whitespace-nowrap">
                    {format!("#{r}")}
                </td>
            })}
            <td class=if rank.is_some() { "px-3 py-2.5 whitespace-nowrap" } else { "px-4 py-2.5 whitespace-nowrap" }>
                <div class="inline-flex items-center gap-1.5 flex-wrap">
                    <span class=primary_badge_cls>
                        {type_label}
                    </span>
                    {secondary.into_iter().map(|slug| {
                        let lbl = pretty_type(slug);
                        let tip = format!("Filter by {lbl}");
                        let target = TypeFilter::from_slug(slug);
                        view! {
                            <button
                                type="button"
                                data-tip=tip
                                on:click=move |ev| {
                                    ev.stop_propagation();
                                    on_select_category.run(target);
                                }
                                on:keydown=move |ev| {
                                    if ev.key() == "Enter" || ev.key() == " " {
                                        ev.stop_propagation();
                                    }
                                }
                                class="inline-flex items-center px-1.5 py-0.5 rounded text-[11px] font-medium bg-white/[0.04] text-white/80 border border-white/10 hover:bg-[#f7931a]/15 hover:text-[#f7931a] hover:border-[#f7931a]/45 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 transition-colors cursor-pointer"
                            >
                                {lbl}
                            </button>
                        }
                    }).collect::<Vec<_>>()}
                </div>
            </td>
            <td class=usd_cls>
                {usd_str}
            </td>
            <td class=detail_cls data-tip=detail_title>
                <span>{detail_main}</span>
                {origin_block.map(|oh| view! {
                    <button
                        type="button"
                        data-tip=format!("Inspect origin block #{}", format_number(oh))
                        on:click=move |ev| {
                            ev.stop_propagation();
                            show_block_detail(oh);
                        }
                        on:keydown=move |ev| {
                            if ev.key() == "Enter" || ev.key() == " " {
                                ev.stop_propagation();
                            }
                        }
                        class="ml-1.5 px-1.5 py-0.5 rounded text-[11px] font-mono bg-caution-tint/10 text-caution-text border border-caution-tint/25 hover:bg-caution-tint/20 hover:border-caution-tint/45 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 transition-colors cursor-pointer"
                    >
                        {format!("Created #{}", format_number(oh))}
                    </button>
                })}
                {detail_chip.map(|(m, chip_tip)| {
                    if let Some(tip) = chip_tip {
                        view! {
                            <button
                                type="button"
                                class="ml-1.5 px-1.5 py-0.5 rounded text-[11px] bg-white/[0.06] text-white/80 border border-white/15 hover:border-[#f7931a]/45 hover:text-white focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-[#f7931a]/70 transition-colors cursor-help"
                                data-tip=tip.tip_text()
                                data-tip-href=tip.href.unwrap_or("")
                                data-tip-link=tip.link_label.unwrap_or("")
                                data-tip-click=""
                                on:click=move |ev| ev.stop_propagation()
                                on:keydown=move |ev| {
                                    if ev.key() == "Enter" || ev.key() == " " {
                                        ev.stop_propagation();
                                    }
                                }
                            >
                                {m}
                            </button>
                        }.into_any()
                    } else {
                        view! {
                            <span class="ml-1.5 px-1.5 py-0.5 rounded text-[11px] bg-white/[0.06] text-white/80 border border-white/15">
                                {m}
                            </span>
                        }.into_any()
                    }
                })}
                {tx.template_hash.clone().map(|tpl_hash| {
                    let short = format!("#{}", &tpl_hash[..8.min(tpl_hash.len())]);
                    let seen = tx.template_seen_count;
                    let is_origin = tx.template_is_origin;
                    let (chip_text, chip_cls, tip) = match seen {
                        Some(1) => (
                            format!("{short} \u{00b7} 1\u{00d7} NEW"),
                            "ml-1.5 px-1.5 py-0.5 rounded text-[11px] font-mono font-semibold bg-safe-tint/10 text-safe-text border border-safe-tint/25 hover:bg-safe-tint/20 transition-colors cursor-pointer",
                            "Unique script template (1 sighting). Click to filter.".to_string(),
                        ),
                        Some(c) if c <= 5 => (
                            format!(
                                "{short} \u{00b7} {}\u{00d7}{}",
                                format_number(c),
                                if is_origin { " 1ST" } else { " RARE" }
                            ),
                            "ml-1.5 px-1.5 py-0.5 rounded text-[11px] font-mono font-semibold bg-caution-tint/10 text-caution-text border border-caution-tint/25 hover:bg-caution-tint/20 transition-colors cursor-pointer",
                            format!("Rare script template ({} sightings). Click to view all.", format_number(c)),
                        ),
                        Some(c) => (
                            format!(
                                "{short} \u{00b7} {}\u{00d7}{}",
                                format_number(c),
                                if is_origin { " 1ST" } else { "" }
                            ),
                            "ml-1.5 px-1.5 py-0.5 rounded text-[11px] font-mono bg-white/[0.04] text-white/65 border border-white/10 hover:bg-info-tint/15 hover:text-info-text hover:border-info-tint/35 transition-colors cursor-pointer",
                            format!("Recurring script template ({} sightings). Click to view all.", format_number(c)),
                        ),
                        None => (
                            short,
                            "ml-1.5 px-1.5 py-0.5 rounded text-[11px] font-mono bg-white/[0.04] text-white/65 border border-white/10 hover:bg-info-tint/15 hover:text-info-text hover:border-info-tint/35 transition-colors cursor-pointer",
                            "Click to filter by this script template".to_string(),
                        ),
                    };
                    view! {
                        <button
                            type="button"
                            data-tip=tip
                            on:click=move |ev| {
                                ev.stop_propagation();
                                on_select_template.run(tpl_hash.clone());
                            }
                            on:keydown=move |ev| {
                                if ev.key() == "Enter" || ev.key() == " " {
                                    ev.stop_propagation();
                                }
                            }
                            class=chip_cls
                        >
                            {chip_text}
                        </button>
                    }
                })}
            </td>
            <td class="px-3 py-2.5 text-right font-mono tabular-nums whitespace-nowrap">
                <span class=in_cls>{io_in}</span>
                <span class="text-white/55 mx-1" aria-hidden="true">"\u{2192}"</span>
                <span class=out_cls>{io_out}</span>
            </td>
            <td class=fee_cls>
                {fee_str}
            </td>
            <td class="px-3 py-2.5 whitespace-nowrap">
                <span class=if confirmed {
                    "font-mono tabular-nums text-xs text-safe-text"
                } else {
                    "font-mono text-xs text-caution-text"
                }>
                    {if confirmed { "\u{2713} " } else { "\u{25CB} " }}
                    {conf_badge}
                </span>
            </td>
            <td class="px-3 py-2.5 whitespace-nowrap">
                <div class="inline-flex items-center gap-1">
                    <span class="font-mono text-xs text-white/75 group-hover:text-white transition-colors">
                        {txid_short}
                    </span>
                    <button
                        type="button"
                        data-tip="Copy full TXID"
                        aria-label="Copy transaction ID"
                        class="p-1.5 rounded-md text-white/65 hover:text-[#f7931a] hover:bg-white/10 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 transition-colors cursor-pointer"
                        on:keydown=move |ev| {
                            if ev.key() == "Enter" || ev.key() == " " {
                                ev.stop_propagation();
                            }
                        }
                        on:click=move |ev| {
                            ev.stop_propagation();
                            copy_text_clipboard(&txid_for_copy);
                            let cid = txid_for_copy.clone();
                            set_copied_txid.set(Some(cid.clone()));
                            #[cfg(feature = "hydrate")]
                            set_timeout(
                                move || {
                                    let _ = set_copied_txid.try_update(|cur| {
                                        if cur.as_deref() == Some(cid.as_str()) {
                                            *cur = None;
                                        }
                                    });
                                },
                                std::time::Duration::from_millis(1400),
                            );
                        }
                    >
                        {move || {
                            let is_copied = copied_txid.get().as_deref() == Some(txid_for_copied_check.as_str());
                            if is_copied {
                                view! {
                                    <svg class="w-4 h-4 text-safe-text" fill="none" stroke="currentColor" viewBox="0 0 24 24" stroke-width="2.5" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
                                        <path d="M20 6 9 17l-5-5"/>
                                    </svg>
                                }.into_any()
                            } else {
                                view! {
                                    <svg class="w-4 h-4" fill="none" stroke="currentColor" viewBox="0 0 24 24" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
                                        <rect width="14" height="14" x="8" y="8" rx="2" ry="2"/>
                                        <path d="M4 16c-1.1 0-2-.9-2-2V4c0-1.1.9-2 2-2h10c1.1 0 2 .9 2 2"/>
                                    </svg>
                                }.into_any()
                            }
                        }}
                    </button>
                </div>
            </td>
            <td class="px-4 py-2.5 text-right font-mono tabular-nums text-xs text-white/70 whitespace-nowrap">
                {time_str}
            </td>
        </tr>
        {has_msg.then(|| {
            let quoted = if msg_text.chars().count() > 160 {
                format!(
                    "\"{}\u{2026}\"",
                    msg_text.chars().take(160).collect::<String>()
                )
            } else {
                format!("\"{msg_text}\"")
            };
            view! {
                <tr
                    class="border-b border-white/[0.06] last:border-b-0 cursor-pointer hover:bg-white/[0.04] transition-colors"
                    on:click=move |_| show_tx_detail_with_data(&txid_for_msg_click, &tx_for_msg_click)
                >
                    <td colspan=col_span class="px-4 pt-0 pb-3">
                        <div class="pl-3 border-l-2 border-[#f7931a]/55 text-xs sm:text-[13px] text-white/85 italic truncate max-w-4xl">
                            {quoted}
                        </div>
                    </td>
                </tr>
            }
        })}
    }
}

/// Clean 2-row mobile card view (rendered below `md` breakpoint).
/// Full fee rate, I/O, and copyable TXID live in the TX Detail modal on tap,
/// keeping the mobile list uncluttered and easy to scan.
#[component]
fn TxMobileCard(
    tx: NotableTxInfo,
    rank: Option<usize>,
    highlight_metric: Option<TopMetric>,
    on_select_category: Callback<TypeFilter>,
    on_select_template: Callback<String>,
) -> impl IntoView {
    let tx_for_click = tx.clone();
    let txid_for_click = tx.txid.clone();
    let tx_for_key = tx.clone();
    let txid_for_key = tx.txid.clone();
    let type_label = pretty_type(&tx.notable_type);
    let primary_badge_cls = primary_badge_class(&tx.notable_type);
    let secondary = secondary_tags(tx.flags, &tx.notable_type);
    let disp_usd = effective_display_usd(&tx);
    let usd_str = format!("${}", fmt_usd_short(disp_usd));
    let DetailCell {
        main: detail_main,
        chip: detail_chip,
        origin_block,
        ..
    } = format_detail_cell(&tx);

    // Pick the single most meaningful mobile headline detail for this category.
    let sub_metric = match tx.notable_type.as_str() {
        "consolidation" | "fan_out" => format!(
            "{} \u{2192} {}",
            format_number(tx.input_count),
            format_number(tx.output_count)
        ),
        "fee_outlier" => format!("{} fee", fmt_btc(tx.fee)),
        "dormant_coin" => {
            if let Some(oh) = origin_block {
                format!("{detail_main} \u{00b7} #{}", format_number(oh))
            } else {
                detail_main
            }
        }
        "non_standard" | "quantum_safe" | "tapscript_vm" => {
            if let Some((chip, _)) = detail_chip {
                format!("{chip} \u{00b7} {detail_main}")
            } else {
                detail_main
            }
        }
        _ => detail_main,
    };
    let time_str = fmt_time_ago(tx.first_seen);
    let confirmed = tx.confirmed_height.is_some();
    let conf_badge = match tx.confirmed_height {
        Some(h) if h > 0 => format!("#{}", format_number(h)),
        Some(_) => "confirmed".to_string(),
        None => "mempool".to_string(),
    };
    let msg_text = tx.op_return_text.clone().unwrap_or_default();

    let usd_cls = if highlight_metric == Some(TopMetric::Usd) {
        "font-mono tabular-nums font-semibold text-sm text-[#f7931a] shrink-0"
    } else {
        "font-mono tabular-nums font-semibold text-sm text-white shrink-0"
    };
    let metric_cls = if matches!(
        highlight_metric,
        Some(
            TopMetric::Inputs
                | TopMetric::Outputs
                | TopMetric::InscriptionBytes
                | TopMetric::Fee
                | TopMetric::CoinAge
        )
    ) {
        "text-[#f7931a] font-semibold truncate"
    } else {
        "text-white/85 truncate"
    };

    let txid_aria = format!(
        "Inspect transaction {}…",
        &txid_for_key[..txid_for_key.len().min(12)]
    );
    let _ = tx_for_key;

    view! {
        <div class="relative w-full text-left px-4 py-3 text-xs hover:bg-white/[0.04] active:bg-white/[0.06] transition-colors space-y-1.5">
            <button
                type="button"
                aria-label=txid_aria
                class="absolute inset-0 w-full h-full cursor-pointer focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-[#f7931a]/70"
                on:click=move |_| show_tx_detail_with_data(&txid_for_click, &tx_for_click)
            ></button>
            <div class="relative flex items-center justify-between gap-2 pointer-events-none">
                <div class="flex items-center gap-1.5 min-w-0 flex-wrap">
                    {rank.map(|r| view! {
                        <span class="font-mono tabular-nums text-white/65 text-xs">{format!("#{r}")}</span>
                    })}
                    <span class=primary_badge_cls>
                        {type_label}
                    </span>
                    {secondary.into_iter().map(|slug| {
                        let lbl = pretty_type(slug);
                        let tip = format!("Filter by {lbl}");
                        let target = TypeFilter::from_slug(slug);
                        view! {
                            <button
                                type="button"
                                data-tip=tip
                                on:click=move |ev| {
                                    ev.stop_propagation();
                                    on_select_category.run(target);
                                }
                                class="pointer-events-auto relative z-10 px-1.5 py-0.5 rounded text-[11px] font-medium bg-white/[0.04] text-white/80 border border-white/10 hover:bg-[#f7931a]/15 hover:text-[#f7931a] hover:border-[#f7931a]/45 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 transition-colors cursor-pointer"
                            >
                                {lbl}
                            </button>
                        }
                    }).collect::<Vec<_>>()}
                    {tx.template_hash.clone().map(|tpl_hash| {
                        let short = format!("#{}", &tpl_hash[..8.min(tpl_hash.len())]);
                        let seen = tx.template_seen_count;
                        let is_origin = tx.template_is_origin;
                        let (lbl, cls) = match seen {
                            Some(1) => (
                                format!("{short} \u{00b7} 1\u{00d7} NEW"),
                                "pointer-events-auto relative z-10 px-1.5 py-0.5 rounded text-[10px] font-mono font-semibold bg-safe-tint/10 text-safe-text border border-safe-tint/25 cursor-pointer",
                            ),
                            Some(c) if c <= 5 => (
                                format!(
                                    "{short} \u{00b7} {}\u{00d7}{}",
                                    format_number(c),
                                    if is_origin { " 1ST" } else { " RARE" }
                                ),
                                "pointer-events-auto relative z-10 px-1.5 py-0.5 rounded text-[10px] font-mono font-semibold bg-caution-tint/10 text-caution-text border border-caution-tint/25 cursor-pointer",
                            ),
                            Some(c) => (
                                format!(
                                    "{short} \u{00b7} {}\u{00d7}{}",
                                    format_number(c),
                                    if is_origin { " 1ST" } else { "" }
                                ),
                                "pointer-events-auto relative z-10 px-1.5 py-0.5 rounded text-[10px] font-mono bg-white/[0.04] text-white/65 border border-white/10 cursor-pointer",
                            ),
                            None => (
                                short,
                                "pointer-events-auto relative z-10 px-1.5 py-0.5 rounded text-[10px] font-mono bg-white/[0.04] text-white/65 border border-white/10 cursor-pointer",
                            ),
                        };
                        view! {
                            <button
                                type="button"
                                on:click=move |ev| {
                                    ev.stop_propagation();
                                    on_select_template.run(tpl_hash.clone());
                                }
                                class=cls
                            >
                                {lbl}
                            </button>
                        }
                    })}
                </div>
                <span class=usd_cls>{usd_str}</span>
            </div>

            <div class="relative pointer-events-none flex items-center justify-between gap-2 text-xs font-mono tabular-nums">
                <div class="flex items-center gap-1.5 min-w-0">
                    <span class=metric_cls>{sub_metric}</span>
                    <span class="text-white/40 shrink-0">"\u{00b7}"</span>
                    <span class=if confirmed { "text-safe-text shrink-0" } else { "text-caution-text shrink-0" }>
                        {if confirmed { "\u{2713} " } else { "\u{25CB} " }}
                        {conf_badge}
                    </span>
                </div>
                <span class="text-white/65 shrink-0">{time_str}</span>
            </div>

            {(!msg_text.is_empty()).then(|| {
                let quoted = if msg_text.chars().count() > 120 {
                    format!(
                        "\"{}\u{2026}\"",
                        msg_text.chars().take(120).collect::<String>()
                    )
                } else {
                    format!("\"{msg_text}\"")
                };
                view! {
                    <div class="pl-2.5 border-l-2 border-[#f7931a]/55 text-xs text-white/85 italic truncate">
                        {quoted}
                    </div>
                }
            })}
        </div>
    }
}

// ---------------------------------------------------------------------------
// Formatting helpers
// ---------------------------------------------------------------------------

fn primary_badge_class(_slug: &str) -> &'static str {
    "inline-flex items-center px-2 py-0.5 rounded-md text-xs font-medium bg-white/[0.06] text-[#d5e1ee] border border-white/15"
}

fn fmt_coin_age_years(blocks: u64) -> String {
    let years = blocks as f64 / 52_596.0;
    if years >= 1.0 {
        format!("{years:.1}y")
    } else {
        let days = (blocks as f64 / 144.0).round() as u64;
        format!("{days}d")
    }
}

fn pretty_nonstandard_reason(code: &str) -> &'static str {
    match code {
        "taproot_annex" => "Taproot Annex",
        "unknown_tapleaf" => "Unknown Tapleaf",
        "op_success" => "OP_SUCCESS",
        "unknown_witness_v" => "Unknown Witness Ver",
        "nonstandard_script" => "Non-Std Script",
        "bare_multisig_gt3" => "Bare Multisig >3",
        "oversized_weight" => ">400k WU",
        "p2wsh_policy" => "P2WSH Policy",
        "invalid_version" => "Unusual Version",
        "undersized_tx" => "<65B Stripped",
        "scriptsig_policy" => "ScriptSig Policy",
        "zero_fee_solo" => "0-Fee Out-of-Band",
        _ => "Policy Violation",
    }
}

fn pretty_pq_family(slug: &str) -> &'static str {
    match slug {
        "grind_pq_p2wsh" => "Grind-PQ P2WSH",
        "pqb_v1" => "PQB v1",
        "hash_sig_pq" => "Hash-Sig PQ",
        "tapscript_hash_ladder" => "Tapscript Hash-Ladder",
        _ => "PQ Script",
    }
}

struct DetailCell {
    main: String,
    title: String,
    chip: Option<(String, Option<MetricTipDef>)>,
    origin_block: Option<u64>,
}

fn format_detail_cell(tx: &NotableTxInfo) -> DetailCell {
    let disp_sats = effective_display_sats(tx);
    let has_change_adj =
        tx.effective_value > 0 && tx.effective_value < tx.value;
    let title = if has_change_adj {
        format!(
            "Effective {} (raw total {})",
            fmt_btc(disp_sats),
            fmt_btc(tx.value)
        )
    } else {
        String::new()
    };

    let meta_json: Option<serde_json::Value> = tx
        .detail_meta
        .as_deref()
        .and_then(|s| serde_json::from_str(s).ok());

    if tx.notable_type == "dormant_coin" && tx.coin_age_blocks > 0 {
        let age_str = fmt_coin_age_years(tx.coin_age_blocks);
        let origin_h = meta_json
            .as_ref()
            .and_then(|m| m.get("origin_height"))
            .and_then(|v| v.as_u64());
        let dormant_sats = meta_json
            .as_ref()
            .and_then(|m| m.get("dormant_sats"))
            .and_then(|v| v.as_u64())
            .filter(|&s| s > 0)
            .unwrap_or(disp_sats);
        let main = format!("{age_str} \u{00b7} {}", fmt_btc(dormant_sats));
        let hover = format!(
            "{} blocks dormant ({age_str})",
            format_number(tx.coin_age_blocks)
        );
        return DetailCell {
            main,
            title: hover,
            chip: None,
            origin_block: origin_h,
        };
    }

    if tx.notable_type == "quantum_safe" || tx.notable_type == "tapscript_vm" {
        let fallback_slug = if tx.notable_type == "tapscript_vm" {
            "tapscript_hash_ladder"
        } else {
            "pq_script"
        };
        let family_slug = meta_json
            .as_ref()
            .and_then(|m| m.get("pq_family"))
            .and_then(|v| v.as_str())
            .unwrap_or(fallback_slug);
        let family = pretty_pq_family(family_slug);
        let script_bytes = meta_json
            .as_ref()
            .and_then(|m| m.get("pq_script_bytes"))
            .and_then(|v| v.as_u64());
        let op_count = meta_json
            .as_ref()
            .and_then(|m| m.get("pq_op_count"))
            .and_then(|v| v.as_u64());
        let chip = match (script_bytes, op_count) {
            (Some(sb), Some(ops)) => {
                format!(
                    "{family} ({} B, {} ops)",
                    format_number(sb),
                    format_number(ops)
                )
            }
            _ => family.to_string(),
        };
        return DetailCell {
            main: fmt_btc(disp_sats),
            title,
            chip: Some((chip, Some(pq_family_tip(family_slug)))),
            origin_block: None,
        };
    }

    if tx.notable_type == "non_standard" {
        let chip = tx.nonstandard_reason.as_deref().map(|r| {
            (
                pretty_nonstandard_reason(r).to_string(),
                Some(nonstandard_reason_tip(r)),
            )
        });
        return DetailCell {
            main: fmt_btc(disp_sats),
            title,
            chip,
            origin_block: None,
        };
    }

    if tx.notable_type == "large_inscription" && tx.inscription_bytes > 0 {
        let size_label = if tx.inscription_bytes >= 1_000_000 {
            format!("{:.2} MB", tx.inscription_bytes as f64 / 1_000_000.0)
        } else {
            format!("{:.1} KB", tx.inscription_bytes as f64 / 1_000.0)
        };
        DetailCell {
            main: size_label,
            title: format!(
                "{} bytes payload",
                format_number(tx.inscription_bytes)
            ),
            chip: tx.inscription_mime.clone().map(|m| (m, None)),
            origin_block: None,
        }
    } else {
        DetailCell {
            main: fmt_btc(disp_sats),
            title,
            chip: tx.inscription_mime.clone().map(|m| (m, None)),
            origin_block: None,
        }
    }
}

fn format_fee_rate_short(rate: f64) -> String {
    if !rate.is_finite() || rate <= 0.0 {
        return "0".to_string();
    }
    if rate >= 100.0 {
        format_number(rate.round() as u64)
    } else {
        format!("{rate:.1}")
    }
}

fn format_fee_cell(tx: &NotableTxInfo) -> String {
    if tx.vsize == 0 {
        return "\u{2014}".to_string();
    }
    let rate = tx.fee as f64 / tx.vsize as f64;
    if tx.notable_type == "fee_outlier" {
        let total_in = tx.value.saturating_add(tx.fee);
        let pct = if total_in > 0 {
            (tx.fee as f64 / total_in as f64) * 100.0
        } else {
            0.0
        };
        format!(
            "{} ({:.0}% \u{00b7} {} sat/vB)",
            fmt_btc(tx.fee),
            pct,
            format_fee_rate_short(rate)
        )
    } else {
        format!("{} sat/vB", format_fee_rate_short(rate))
    }
}

fn effective_display_usd(tx: &NotableTxInfo) -> f64 {
    if tx.effective_value_usd > 0.0 {
        tx.effective_value_usd
    } else {
        tx.value_usd
    }
}

fn effective_display_sats(tx: &NotableTxInfo) -> u64 {
    if tx.effective_value > 0 {
        tx.effective_value
    } else {
        tx.value
    }
}

/// Return secondary notable category slugs from the `flags` bitmask, excluding
/// the primary badge already shown.
fn secondary_tags(flags: u32, primary: &str) -> Vec<&'static str> {
    const ALL: &[(u32, &str)] = &[
        (1 << 22, "quantum_safe"),
        (1 << 26, "tapscript_vm"),
        (1 << 20, "dormant_coin"),
        (1 << 21, "non_standard"),
        (1 << 1, "fee_outlier"),
        (1 << 4, "large_inscription"),
        (1 << 6, "op_return_msg"),
        (1 << 3, "fan_out"),
        (1 << 2, "consolidation"),
        (1 << 0, "whale"),
    ];
    ALL.iter()
        .filter(|&&(bit, slug)| (flags & bit) != 0 && slug != primary)
        .map(|&(_, slug)| slug)
        .collect()
}

/// Add thousands commas to the integer part of a formatted decimal string
/// (e.g. `"52000.25"` -> `"52,000.25"`).
fn add_commas_to_decimal(s: &str) -> String {
    match s.split_once('.') {
        Some((int_part, frac_part)) => {
            if let Ok(n) = int_part.parse::<u64>() {
                format!("{}.{frac_part}", format_number(n))
            } else {
                s.to_string()
            }
        }
        None => int_part_with_commas(s),
    }
}

fn int_part_with_commas(s: &str) -> String {
    s.parse::<u64>()
        .map(format_number)
        .unwrap_or_else(|_| s.to_string())
}

/// Format BTC with enough precision to avoid rounding artifacts and with
/// thousands commas on large whole-BTC amounts.
/// 99.99998 BTC should NOT display as "100.0000 BTC".
fn fmt_btc(sats: u64) -> String {
    let btc = sats as f64 / 1e8;
    if btc >= 100.0 {
        let s = format!("{:.6}", btc);
        let trimmed = s.trim_end_matches('0');
        let trimmed = if trimmed.ends_with('.') {
            &s[..trimmed.len() + 2]
        } else {
            trimmed
        };
        let dot_pos = trimmed.find('.').unwrap_or(trimmed.len());
        let decimals = trimmed.len().saturating_sub(dot_pos + 1);
        let raw = if decimals < 2 {
            format!("{:.2}", btc)
        } else {
            trimmed.to_string()
        };
        format!("{} BTC", add_commas_to_decimal(&raw))
    } else if btc >= 1.0 {
        format!("{:.4} BTC", btc)
    } else if btc >= 0.01 {
        format!("{:.6} BTC", btc)
    } else {
        format!("{:.8} BTC", btc)
    }
}

fn shorten_txid(txid: &str) -> String {
    if txid.len() >= 16 {
        format!("{}...{}", &txid[..8], &txid[txid.len() - 6..])
    } else {
        txid.to_string()
    }
}

fn pretty_type(t: &str) -> String {
    match t {
        "whale" => "Whale".to_string(),
        "dormant_coin" => "Dormant Coin".to_string(),
        "non_standard" => "Non-Standard".to_string(),
        "quantum_safe" => "PQ Script".to_string(),
        "tapscript_vm" => "BitVM / Tapscript".to_string(),
        "large_inscription" => "Inscription".to_string(),
        "consolidation" => "Consolidation".to_string(),
        "fan_out" => "Fan-out".to_string(),
        "fee_outlier" => "Fee Outlier".to_string(),
        "op_return_msg" => "Message".to_string(),
        _ => t.to_string(),
    }
}

fn fmt_usd_short(v: f64) -> String {
    if !v.is_finite() || v <= 0.0 {
        return "0".to_string();
    }
    if v >= 1_000_000_000_000.0 {
        format!("{:.2}T", v / 1_000_000_000_000.0)
    } else if v >= 1_000_000_000.0 {
        format!("{:.2}B", v / 1_000_000_000.0)
    } else if v >= 1_000_000.0 {
        format!("{:.2}M", v / 1_000_000.0)
    } else if v >= 1_000.0 {
        format!("{:.1}K", v / 1_000.0)
    } else {
        format!("{:.0}", v)
    }
}

fn fmt_time_ago(ts: u64) -> String {
    let now = now_secs();
    if ts >= now {
        return "just now".to_string();
    }
    let delta = now - ts;
    if delta < 60 {
        format!("{}s ago", delta)
    } else if delta < 3600 {
        format!("{}m ago", delta / 60)
    } else if delta < 86400 {
        format!("{}h ago", delta / 3600)
    } else {
        format!("{}d ago", delta / 86400)
    }
}

/// Open the tx detail modal with full Lookout v2 metadata pre-populated.
#[cfg(feature = "hydrate")]
fn show_tx_detail_with_data(txid: &str, tx: &NotableTxInfo) {
    let fee_rate = if tx.vsize > 0 {
        tx.fee as f64 / tx.vsize as f64
    } else {
        0.0
    };
    let mut tags: Vec<serde_json::Value> = Vec::new();
    tags.push(serde_json::json!({
        "label": pretty_type(&tx.notable_type),
        "color": "#f7931a",
    }));
    for slug in secondary_tags(tx.flags, &tx.notable_type) {
        tags.push(serde_json::json!({
            "label": pretty_type(slug),
            "color": "#a3b5c7",
        }));
    }
    let payload = serde_json::json!({
        "fee": tx.fee,
        "vsize": tx.vsize,
        "feeRate": fee_rate,
        "value": tx.value,
        "valueUsd": tx.value_usd,
        "effectiveValue": tx.effective_value,
        "effectiveValueUsd": tx.effective_value_usd,
        "matchedOutputValue": tx.matched_output_value,
        "notableType": tx.notable_type,
        "tags": tags,
        "opReturnText": tx.op_return_text,
        "inscriptionBytes": tx.inscription_bytes,
        "inscriptionMime": tx.inscription_mime,
        "witnessBytes": tx.witness_bytes,
        "firstSeen": tx.first_seen,
        "confirmedHeight": tx.confirmed_height,
        "inputCount": tx.input_count,
        "outputCount": tx.output_count,
        "coinAgeBlocks": tx.coin_age_blocks,
        "nonstandardReason": tx.nonstandard_reason,
        "detailMeta": tx.detail_meta,
    });
    let json = payload.to_string();
    let local_data =
        web_sys::js_sys::JSON::parse(&json).unwrap_or(JsValue::NULL);
    let _ = js_show_tx_detail(txid, local_data);
}

#[cfg(not(feature = "hydrate"))]
fn show_tx_detail_with_data(_txid: &str, _tx: &NotableTxInfo) {}

/// Open the tx detail modal with just a txid (no local data).
fn show_tx_detail(txid: &str) {
    #[cfg(feature = "hydrate")]
    {
        let _ = js_show_tx_detail(txid, JsValue::NULL);
    }
    #[cfg(not(feature = "hydrate"))]
    {
        let _ = txid;
    }
}

#[cfg(feature = "hydrate")]
#[wasm_bindgen::prelude::wasm_bindgen]
extern "C" {
    #[wasm_bindgen::prelude::wasm_bindgen(js_name = downloadTextFile)]
    fn js_download_text_file(filename: &str, mime: &str, content: &str);
}

fn trigger_text_download(filename: &str, mime: &str, content: &str) {
    #[cfg(feature = "hydrate")]
    {
        js_download_text_file(filename, mime, content);
    }
    #[cfg(not(feature = "hydrate"))]
    {
        let _ = (filename, mime, content);
    }
}

/// Escape a single CSV cell per RFC 4180 and neutralize spreadsheet formula
/// prefixes (`=`, `+`, `-`, `@`, `\t`, `\r`, `\n`, including after leading
/// whitespace) for attacker-controlled OP_RETURN text.
fn csv_cell(raw: &str) -> String {
    let starts_ctrl = raw
        .as_bytes()
        .first()
        .is_some_and(|b| matches!(b, b'\t' | b'\r' | b'\n'));
    let starts_formula = raw
        .trim_start()
        .as_bytes()
        .first()
        .is_some_and(|b| matches!(b, b'=' | b'+' | b'-' | b'@'));
    let safe = if starts_ctrl || starts_formula {
        format!("'{raw}")
    } else {
        raw.to_string()
    };
    if safe.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", safe.replace('"', "\"\""))
    } else {
        safe
    }
}

/// Serialize a slice of Lookout transactions as RFC-4180 CSV.
fn notable_txs_to_csv(items: &[NotableTxInfo]) -> String {
    let mut out = String::from(
        "txid,primary_category,secondary_categories,effective_btc,effective_usd,raw_btc,fee_sats,vsize,fee_rate_sat_vb,inputs,outputs,confirmed_height,first_seen_utc,coin_age_blocks,nonstandard_reason,op_return_text\n",
    );
    for tx in items {
        let sec = secondary_tags(tx.flags, &tx.notable_type).join("|");
        let eff_sats = effective_display_sats(tx);
        let eff_usd = effective_display_usd(tx);
        let fee_rate = if tx.vsize > 0 {
            tx.fee as f64 / tx.vsize as f64
        } else {
            0.0
        };
        let conf = tx
            .confirmed_height
            .map(|h| h.to_string())
            .unwrap_or_default();
        let ns = tx.nonstandard_reason.as_deref().unwrap_or("");
        let opret = tx.op_return_text.as_deref().unwrap_or("");
        let first_seen_utc = chrono::DateTime::<chrono::Utc>::from_timestamp(
            tx.first_seen as i64,
            0,
        )
        .map(|dt| dt.format("%Y-%m-%dT%H:%M:%SZ").to_string())
        .unwrap_or_else(|| tx.first_seen.to_string());
        let row = [
            csv_cell(&tx.txid),
            csv_cell(&tx.notable_type),
            csv_cell(&sec),
            format!("{:.8}", eff_sats as f64 / 1e8),
            format!("{:.2}", eff_usd),
            format!("{:.8}", tx.value as f64 / 1e8),
            tx.fee.to_string(),
            tx.vsize.to_string(),
            format!("{:.2}", fee_rate),
            tx.input_count.to_string(),
            tx.output_count.to_string(),
            conf,
            first_seen_utc,
            tx.coin_age_blocks.to_string(),
            csv_cell(ns),
            csv_cell(opret),
        ];
        out.push_str(&row.join(","));
        out.push('\n');
    }
    out
}

/// Serialize a slice of Lookout transactions as pretty-printed JSON.
fn notable_txs_to_json(items: &[NotableTxInfo]) -> String {
    serde_json::to_string_pretty(items).unwrap_or_else(|_| "[]".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn csv_export_escapes_quotes_commas_and_formula_prefixes() {
        let tx = NotableTxInfo {
            txid: "a".repeat(64),
            notable_type: "op_return_msg".to_string(),
            flags: (1 << 6) | (1 << 0),
            value: 100_000_000,
            effective_value: 100_000_000,
            value_usd: 90_000.0,
            effective_value_usd: 90_000.0,
            fee: 1_000,
            vsize: 200,
            input_count: 1,
            output_count: 2,
            first_seen: 1_700_000_000,
            confirmed_height: Some(840_000),
            confirmed_at: Some(1_700_000_600),
            op_return_text: Some("=SUM(A1), \"hello\"\nworld".to_string()),
            max_output_value: 100_000_000,
            matched_output_value: 100_000_000,
            inscription_bytes: 0,
            inscription_mime: None,
            witness_bytes: 0,
            coin_age_blocks: 0,
            nonstandard_reason: None,
            detail_meta: None,
            ..Default::default()
        };
        let csv = notable_txs_to_csv(std::slice::from_ref(&tx));
        assert!(csv.starts_with("txid,primary_category,secondary_categories,"));
        assert!(csv.contains("\"'=SUM(A1), \"\"hello\"\"\nworld\""));
        assert!(csv.contains(",whale,"));
        assert!(csv.contains(",2023-11-14T22:13:20Z,"));
        assert_eq!(csv_cell(" =SUM(A1)"), "' =SUM(A1)");
        assert_eq!(csv_cell("\n=1+1"), "\"'\n=1+1\"");
        let json = notable_txs_to_json(&[tx]);
        assert!(json.contains("\"op_return_msg\""));
    }

    #[test]
    fn parse_search_handles_txid_prefix_exact_and_heights() {
        assert_eq!(parse_search(""), ParsedSearch::Empty);
        assert_eq!(parse_search("   "), ParsedSearch::Empty);

        // Block heights (with or without '#' and commas)
        assert_eq!(parse_search("#840000"), ParsedSearch::BlockHeight(840_000));
        assert_eq!(
            parse_search("#840,000"),
            ParsedSearch::BlockHeight(840_000)
        );
        assert_eq!(parse_search("840000"), ParsedSearch::BlockHeight(840_000));
        assert_eq!(parse_search("0"), ParsedSearch::BlockHeight(0));

        // TXID prefixes (4..64 hex chars, case-insensitive)
        assert_eq!(
            parse_search("77D321A6"),
            ParsedSearch::TxidPrefix("77d321a6".to_string())
        );
        assert_eq!(
            parse_search("00000000"),
            ParsedSearch::TxidPrefix("00000000".to_string())
        );

        // Exact 64-char TXID
        let full = "A".repeat(64);
        assert_eq!(
            parse_search(&full),
            ParsedSearch::ExactTxid("a".repeat(64))
        );

        // Short / non-hex rejected
        assert_eq!(parse_search("abc"), ParsedSearch::Invalid);
        assert_eq!(parse_search("not-hex"), ParsedSearch::Invalid);
        assert_eq!(parse_search("#abc"), ParsedSearch::Invalid);
    }

    #[test]
    fn lookout_metric_formatters_handle_trillions_commas_and_payloads() {
        assert_eq!(fmt_usd_short(13_896_628_577_738.0), "13.90T");
        assert_eq!(fmt_usd_short(1_520_000_000.0), "1.52B");
        assert_eq!(fmt_usd_short(42_350_000.0), "42.35M");
        assert_eq!(fmt_usd_short(8_450.0), "8.4K");
        assert_eq!(fmt_usd_short(0.0), "0");

        assert_eq!(fmt_btc(5_200_000_000_000), "52,000.00 BTC");
        assert_eq!(fmt_btc(123_456_789_000), "1,234.56789 BTC");
        assert_eq!(fmt_btc(10_000_000_000), "100.00 BTC");
        assert_eq!(fmt_btc(9_950_000_000), "99.5000 BTC");

        let mut fee_tx = NotableTxInfo {
            notable_type: "fee_outlier".to_string(),
            fee: 14_800_000 * 100,
            vsize: 100,
            value: 100_000_000,
            ..Default::default()
        };
        assert!(format_fee_cell(&fee_tx).contains("14,800,000 sat/vB"));
        fee_tx.notable_type = "whale".to_string();
        fee_tx.fee = 2_873 * 200;
        fee_tx.vsize = 200;
        assert_eq!(format_fee_cell(&fee_tx), "2,873 sat/vB");
        fee_tx.fee = 1_550;
        fee_tx.vsize = 100;
        assert_eq!(format_fee_cell(&fee_tx), "15.5 sat/vB");

        let insc_tx = NotableTxInfo {
            notable_type: "large_inscription".to_string(),
            inscription_bytes: 3_992_800,
            ..Default::default()
        };
        let DetailCell {
            main, title: hover, ..
        } = format_detail_cell(&insc_tx);
        assert_eq!(main, "3.99 MB");
        assert_eq!(hover, "3,992,800 bytes payload");
    }
}
