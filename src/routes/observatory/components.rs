//! Reusable chart and stats UI components.

use leptos::prelude::*;

#[cfg(feature = "hydrate")]
use wasm_bindgen::prelude::*;

#[cfg(feature = "hydrate")]
#[wasm_bindgen]
extern "C" {
    #[wasm_bindgen(js_name = setChartOptionLazy)]
    fn set_chart_option_lazy(id: &str, option_json: &str);

    #[wasm_bindgen(js_name = disposeChart)]
    fn dispose_chart(id: &str);

    #[wasm_bindgen(js_name = disposeChartElement)]
    fn dispose_chart_element(el: &leptos::web_sys::HtmlElement);
}

#[cfg(feature = "hydrate")]
#[wasm_bindgen]
extern "C" {
    #[wasm_bindgen(js_name = showBlockDetail)]
    pub fn show_block_detail(height: u64);

    #[wasm_bindgen(js_name = showTxDetail)]
    pub fn show_tx_detail(txid: &str);

    #[wasm_bindgen(js_name = scheduleTxPrefetch)]
    pub fn schedule_tx_prefetch(txid: &str);

    #[wasm_bindgen(js_name = cancelTxPrefetch)]
    pub fn cancel_tx_prefetch();

    #[wasm_bindgen(js_name = downloadChartCSV)]
    fn download_chart_csv(chart_id: &str, title: &str, range: &str);

    #[wasm_bindgen(js_name = downloadChartPNG)]
    fn download_chart_png(chart_id: &str, title: &str);
}

#[cfg(not(feature = "hydrate"))]
fn set_chart_option_lazy(_id: &str, _json: &str) {}

#[cfg(not(feature = "hydrate"))]
fn dispose_chart(_id: &str) {}

#[cfg(not(feature = "hydrate"))]
pub fn show_block_detail(_height: u64) {}

#[cfg(not(feature = "hydrate"))]
pub fn show_tx_detail(_txid: &str) {}

#[cfg(not(feature = "hydrate"))]
pub fn schedule_tx_prefetch(_txid: &str) {}

#[cfg(not(feature = "hydrate"))]
pub fn cancel_tx_prefetch() {}

#[cfg(not(feature = "hydrate"))]
fn download_chart_csv(_id: &str, _title: &str, _range: &str) {}

#[cfg(not(feature = "hydrate"))]
fn download_chart_png(_id: &str, _title: &str) {}

// ---------------------------------------------------------------------------
// Chart component
// ---------------------------------------------------------------------------

#[component]
pub fn Chart(
    #[prop(into)] id: String,
    #[prop(into)] option: Signal<String>,
    #[prop(optional, into)] class: Option<String>,
) -> impl IntoView {
    let node_ref = NodeRef::<leptos::html::Div>::new();
    let id_clone = id.clone();
    let last_json = std::cell::RefCell::new(String::new());
    Effect::new(move |_| {
        let json = option.get();
        if !json.is_empty() && *last_json.borrow() != json {
            *last_json.borrow_mut() = json.clone();
            set_chart_option_lazy(&id_clone, &json);
        }
    });

    #[cfg(feature = "hydrate")]
    {
        // Capture the mounted element directly before tachys detaches it on
        // unmount, so `on_cleanup` disposes the exact old ECharts instance
        // instead of failing on `document.getElementById(id) === null` (F4).
        let mounted_el =
            StoredValue::new_local(None::<leptos::web_sys::HtmlElement>);
        Effect::new(move |_| {
            if let Some(el) = node_ref.get() {
                let html_el: leptos::web_sys::HtmlElement = el.into();
                mounted_el.set_value(Some(html_el));
            }
        });
        let id_cleanup = id.clone();
        on_cleanup(move || {
            let captured =
                mounted_el.try_update_value(|slot| slot.take()).flatten();
            if let Some(el) = captured {
                dispose_chart_element(&el);
            } else {
                dispose_chart(&id_cleanup);
            }
        });
    }

    #[cfg(not(feature = "hydrate"))]
    {
        let id_cleanup = id.clone();
        on_cleanup(move || {
            dispose_chart(&id_cleanup);
        });
    }

    let css_class =
        class.unwrap_or_else(|| "w-full h-[350px] lg:h-[600px]".to_string());

    view! {
        <div node_ref=node_ref id=id class=css_class></div>
    }
}

// ---------------------------------------------------------------------------
// Data load error with retry
// ---------------------------------------------------------------------------

/// Shared error state shown when a resource fetch fails.
/// Displays "Failed to load data" with a retry button.
#[component]
pub fn DataLoadError(#[prop(into)] on_retry: Callback<()>) -> impl IntoView {
    view! {
        <div class="flex flex-col items-center justify-center min-h-[200px] gap-4">
            <p class="text-white/75 text-sm">"Failed to load data"</p>
            <button
                class="px-4 py-2 bg-white/10 hover:bg-white/20 text-white/70 rounded-lg text-sm font-medium cursor-pointer"
                on:click=move |_| { on_retry.run(()); }
            >"Retry"</button>
        </div>
    }
}

// ---------------------------------------------------------------------------
// Node status banner
// ---------------------------------------------------------------------------

/// Banner shown across the observatory when the home node is unreachable
/// or returning stale data.
///
/// Two outage states the user should know about:
///   1. Live polling itself is failing (`!connected`). The server can't
///      reach the home node and even the RPC stale-on-error fallback
///      has nothing fresh.
///   2. Polling succeeds but the cached payload's `stale` flag is set.
///      The RPC layer served a stale fallback because Core was
///      unreachable; surface that honestly so users know live numbers
///      are not current.
///
/// Both render the same banner. Historical data on the page is still
/// authoritative (it lives on the droplet's SQLite, not the home node),
/// so the banner is informational rather than a global blocker.
#[component]
pub fn NodeStatusBanner() -> impl IntoView {
    let live_ctx = expect_context::<super::shared::LiveContext>();
    let state = expect_context::<super::shared::ObservatoryState>();
    let connected = live_ctx.connected;
    let node_unhealthy = live_ctx.node_unhealthy;
    let last_updated = live_ctx.last_updated;
    let live = live_ctx.live;
    let cached_live = state.cached_live;
    // Suppress until the live resource has resolved at least once, and gate on
    // the shared debounced `node_unhealthy` signal so brief hiccups (tab wake,
    // deploy swap, single Core validation stall) never flash the banner.
    let show = Signal::derive(move || {
        if live.get().is_none() {
            return false;
        }
        let stale = cached_live.get().map(|s| s.stale).unwrap_or(false);
        node_unhealthy.get() && (!connected.get() || stale)
    });
    view! {
        <Show when=move || show.get()>
            <div
                role="status"
                aria-live="polite"
                class="flex items-center gap-3 mb-4 px-4 py-2.5 rounded-xl border border-caution-tint/25 bg-caution-tint/10 text-caution-text"
            >
                <svg class="w-4 h-4 shrink-0 text-caution" fill="none" stroke="currentColor" viewBox="0 0 24 24" stroke-width="2">
                    <path stroke-linecap="round" stroke-linejoin="round" d="M12 9v3.75m0 3.75h.007M5.13 19.5h13.74c1.54 0 2.5-1.67 1.73-3L13.73 4.5c-.77-1.33-2.69-1.33-3.46 0L3.4 16.5c-.77 1.33.19 3 1.73 3z"/>
                </svg>
                <span class="text-xs sm:text-sm">
                    "Home node not currently responding. Live readings may be stale; historical data is unaffected."
                </span>
                <span class="ml-auto text-[10px] sm:text-xs text-caution-text/75 font-mono whitespace-nowrap">
                    {move || last_updated.get()}
                </span>
            </div>
        </Show>
    }
}

// ---------------------------------------------------------------------------
// Section heading (anchor target for drawer navigation)
// ---------------------------------------------------------------------------

#[component]
pub fn SectionHeading(
    #[prop(into)] id: String,
    #[prop(into)] title: String,
    /// One sentence saying what the section answers.
    #[prop(optional, into)]
    lede: Option<String>,
    /// A small caps line above the title, for a section whose figures are
    /// true as of one moment rather than continuously.
    #[prop(optional, into)]
    stamp: Option<String>,
    /// Drop the rule above the title, for a section whose boundary is already
    /// drawn by something sitting between it and the previous one.
    #[prop(optional)]
    flush: bool,
    /// Optional canonical `?` tooltip explaining the section.
    #[prop(optional)]
    tip: Option<super::metric_tips::MetricTipDef>,
) -> impl IntoView {
    let tip_label = title.clone();
    // Plain grey label unless the caller gives it something to say. Four
    // pages use the bare form and are left exactly as they were.
    if lede.is_none() && stamp.is_none() {
        return view! {
            <h2 id=id class="scroll-mt-32 lg:scroll-mt-28 text-base text-white/60 font-semibold pt-4 first:pt-0 mb-3 flex items-center gap-2">
                <span>{title}</span>
                {tip.map(|t| view! {
                    <super::metric_tips::MetricTip tip=t label=tip_label/>
                })}
            </h2>
        }
        .into_any();
    }
    view! {
        <div id=id class=if flush { "scroll-mt-32 lg:scroll-mt-28 pt-0" } else { "scroll-mt-32 lg:scroll-mt-28 pt-6 first:pt-0 border-t border-white/10" }>
            {stamp.map(|s| view! {
                <div class="text-[11px] uppercase tracking-[0.12em] text-[#f7931a]/80 font-semibold mb-1">
                    {s}
                </div>
            })}
            <h2 class="text-2xl sm:text-3xl text-white font-semibold tracking-tight flex items-center gap-2">
                <span>{title}</span>
                {tip.map(|t| view! {
                    <super::metric_tips::MetricTip tip=t label=tip_label/>
                })}
            </h2>
            {lede.map(|l| view! {
                <p class="text-sm text-white/55 mt-1 max-w-3xl leading-relaxed">{l}</p>
            })}
        </div>
    }
    .into_any()
}

// ---------------------------------------------------------------------------
// Chart card with expand toggle
// ---------------------------------------------------------------------------

#[allow(unused_variables)] // share button vars only used in hydrate feature
#[component]
pub fn ChartCard(
    #[prop(into)] title: String,
    #[prop(into)] description: Signal<String>,
    #[prop(into)] chart_id: String,
    #[prop(into)] option: Signal<String>,
    /// Optional content to render in the header right area (e.g. toggle button)
    #[prop(optional)]
    children: Option<Children>,
    /// Show a "Coming Soon" overlay over the chart area
    #[prop(optional)]
    coming_soon: bool,
) -> impl IntoView {
    let (info_open, set_info_open) = signal(false);
    let download_id = chart_id.clone();
    let download_title = title.clone();
    // The single-chart route's slug is the card's `chart_id` minus the prefix,
    // which is also how the registry keys it.
    let page_slug = chart_id
        .strip_prefix("chart-")
        .unwrap_or(chart_id.as_str())
        .to_string();
    // Long-form copy comes from the registry, keyed by the same slug the
    // card's page link uses, so a card and its page cannot describe the same
    // chart differently.
    let about = crate::stats::charts::registry::find(page_slug.as_str())
        .and_then(|m| m.about);
    let about_slug = page_slug.clone();
    let png_id = chart_id.clone();
    let png_title = title.clone();
    let expand_slug = page_slug.clone();
    let share_slug = page_slug.clone();
    let (copied, set_copied) = signal(false);
    let state = expect_context::<super::shared::ObservatoryState>();
    let loading = state.data_loading;
    let range = state.range;
    view! {
        // Normal inline card (`scroll-mt-*` clears the sticky Observatory top bar + Charts sub-bar)
        <div id=format!("card-{}", chart_id) class="scroll-mt-32 lg:scroll-mt-28 bg-[#0d2137] border border-white/10 rounded-2xl p-4 xl:p-5">
            <div class="flex items-start justify-between gap-3 mb-2.5 xl:mb-3">
                // `min-w-0 flex-1` or the icon row squeezes this column: a flex
                // item will not shrink past its content width without it, so
                // the title wrapped to one word per line on a phone.
                <div class="min-w-0 flex-1">
                    // A link to the chart's own page, not click-to-copy. The
                    // copy-link button sits a few pixels to the right and does
                    // that already, so the title was spending the most obvious
                    // click target on the less useful of the two actions.
                    <h3 class="text-base text-white font-semibold">
                        <a
                            href=format!("/observatory/chart/{page_slug}")
                            class="hover:text-[#f7931a] transition-colors"
                        >
                            {title.clone()}
                        </a>
                    </h3>
                    <div class="flex items-center gap-1.5 mt-0.5">
                        <p class="text-sm text-white/85 text-pretty">{move || description.get()}</p>
                        {about.map(|_| view! {
                            <button
                                type="button"
                                class="text-white/60 hover:text-[#f7931a] transition-colors cursor-pointer shrink-0"
                                aria-label="How to read this chart"
                                aria-expanded=move || if info_open.get() { "true" } else { "false" }
                                data-tip="Toggle definition and measurement notes for this chart"
                                on:click=move |_| set_info_open.update(|v| *v = !*v)
                            >
                                <svg class="w-4 h-4" fill="none" stroke="currentColor" viewBox="0 0 24 24" stroke-width="2">
                                    <circle cx="12" cy="12" r="10"/>
                                    <path d="M12 16v-4M12 8h.01"/>
                                </svg>
                            </button>
                        })}
                    </div>
                </div>
                // CSV, PNG and copy-link are hidden on a phone. Three icons
                // cost about 90px of a ~295px card, which is what squeezed the
                // title to one word per line, and none of them is much use on
                // a touch screen: the same precedent already hides the ECharts
                // toolbox there. Expand stays, because it reaches the chart's
                // own page where all three live under "Get this data".
                <div class="flex items-center gap-1 shrink-0">
                    {children.map(|c| c())}
                    <button
                        type="button"
                        class="hidden sm:inline-flex text-white/50 hover:text-[#f7931a] transition-colors cursor-pointer p-1.5 rounded-lg hover:bg-white/5"
                        aria-label="Download CSV"
                        data-tip="Download CSV"
                        on:click={
                            let id = download_id.clone();
                            let t = download_title.clone();
                            move |_| {
                                download_chart_csv(&id, &t, &range.get_untracked());
                            }
                        }
                    >
                        <svg class="w-5 h-5" fill="none" stroke="currentColor" viewBox="0 0 24 24" stroke-width="1.5">
                            <path stroke-linecap="round" stroke-linejoin="round" d="M3 16.5v2.25A2.25 2.25 0 0 0 5.25 21h13.5A2.25 2.25 0 0 0 21 18.75V16.5M16.5 12 12 16.5m0 0L7.5 12m4.5 4.5V3"/>
                        </svg>
                    </button>
                    <button
                        type="button"
                        class="hidden sm:inline-flex text-white/50 hover:text-[#f7931a] transition-colors cursor-pointer p-1.5 rounded-lg hover:bg-white/5"
                        aria-label="Download PNG"
                        data-tip="Download PNG"
                        on:click={
                            let id = png_id.clone();
                            let t = png_title.clone();
                            move |_| download_chart_png(&id, &t)
                        }
                    >
                        // A picture frame rather than a download arrow: the
                        // header's CSV control is an arrow, and two similar
                        // glyphs for two formats read as one control twice.
                        <svg class="w-5 h-5" fill="none" stroke="currentColor" viewBox="0 0 24 24" stroke-width="1.5">
                            <path stroke-linecap="round" stroke-linejoin="round" d="M2.25 15.75l5.159-5.159a2.25 2.25 0 0 1 3.182 0l5.159 5.159m-1.5-1.5l1.409-1.409a2.25 2.25 0 0 1 3.182 0l2.909 2.909M18 9.75h.008v.008H18V9.75zm.375 0a.375.375 0 1 1-.75 0 .375.375 0 0 1 .75 0z"/>
                            <path stroke-linecap="round" stroke-linejoin="round" d="M3.75 3h16.5A1.5 1.5 0 0 1 21.75 4.5v15a1.5 1.5 0 0 1-1.5 1.5H3.75a1.5 1.5 0 0 1-1.5-1.5v-15A1.5 1.5 0 0 1 3.75 3z"/>
                        </svg>
                    </button>
                    <button
                        type="button"
                        class="hidden sm:inline-flex text-white/50 hover:text-[#f7931a] transition-colors cursor-pointer p-1.5 rounded-lg hover:bg-white/5"
                        aria-label="Copy a link to this chart"
                        data-tip="Copy a direct link to this chart"
                        on:click={
                            let _slug = share_slug.clone();
                            move |_| {
                                #[cfg(feature = "hydrate")]
                                {
                                    let url = super::shared::build_chart_page_url(&_slug);
                                    if super::helpers::copy_to_clipboard(&url) {
                                        set_copied.set(true);
                                        leptos::prelude::set_timeout(
                                            move || {
                                                let _ = set_copied.try_set(false);
                                            },
                                            std::time::Duration::from_secs(2),
                                        );
                                    }
                                }
                            }
                        }
                    >
                        {move || if copied.get() {
                            view! {
                                <svg class="w-5 h-5 text-[#f7931a]" fill="none" stroke="currentColor" viewBox="0 0 24 24" stroke-width="2">
                                    <path stroke-linecap="round" stroke-linejoin="round" d="M4.5 12.75l6 6 9-13.5"/>
                                </svg>
                            }.into_any()
                        } else {
                            view! {
                                <svg class="w-5 h-5" fill="none" stroke="currentColor" viewBox="0 0 24 24" stroke-width="1.5">
                                    <path stroke-linecap="round" stroke-linejoin="round" d="M13.19 8.688a4.5 4.5 0 0 1 1.242 7.244l-4.5 4.5a4.5 4.5 0 0 1-6.364-6.364l1.757-1.757m9.364-9.364a4.5 4.5 0 0 1 6.364 6.364l-1.757 1.757m-7.07 7.07 4.243-4.243"/>
                                </svg>
                            }.into_any()
                        }}
                    </button>
                    // Expanding navigates to the chart's page rather than
                    // opening a modal over the one you are on. The page is a
                    // better version of what the modal was for: it is bigger,
                    // it carries the key figures and the exports, and it has
                    // a URL.
                    //
                    // Same tab as the title, and the duplicate external-link
                    // icon beside it is gone: an icon in the control row and
                    // a linked title are two affordances for one action, not
                    // three.
                    <a
                        href=format!("/observatory/chart/{expand_slug}")
                        class="text-white/50 hover:text-[#f7931a] transition-colors cursor-pointer p-1.5 rounded-lg hover:bg-white/5 inline-flex"
                        aria-label="Open full chart page"
                        data-tip="Open full size, with key facts and downloads"
                    >
                        <svg class="w-5 h-5" fill="none" stroke="currentColor" viewBox="0 0 24 24" stroke-width="2">
                            <path stroke-linecap="round" stroke-linejoin="round" d="M3.75 3.75v4.5m0-4.5h4.5m-4.5 0L9 9M3.75 20.25v-4.5m0 4.5h4.5m-4.5 0L9 15M20.25 3.75h-4.5m4.5 0v4.5m0-4.5L15 9m5.25 11.25h-4.5m4.5 0v-4.5m0 4.5L15 15"/>
                        </svg>
                    </a>
                </div>
            </div>
            // Outside the header row, not inside the title column. In there it
            // shared a flex row with four action icons, so on a phone the
            // expanded copy got under half the card and ran at about twenty
            // characters a line. Read from the registry, not passed in, so the
            // card and the chart's own page cannot explain one chart in two
            // voices.
            {about.map(|copy| view! {
                <Show when=move || info_open.get()>
                    <div class="mb-4 p-4 bg-white/[0.03] border border-white/10 rounded-xl text-sm text-white/80 leading-relaxed space-y-3 max-w-3xl">
                        {copy.definition.map(|d| view! {
                            <div class="space-y-2">
                                <div class="text-[0.65rem] uppercase tracking-widest text-[#f7931a]/85 font-semibold">"Definition"</div>
                                {d.split("\n\n")
                                    .map(|para| view! {
                                        <p>{super::single_chart::copy_with_links(para)}</p>
                                    })
                                    .collect_view()}
                            </div>
                        })}
                        <div class="space-y-2">
                            <div class="text-[0.65rem] uppercase tracking-widest text-[#f7931a]/85 font-semibold">"How it is measured"</div>
                            {copy.technical.split("\n\n")
                                .map(|para| view! {
                                    <p>{super::single_chart::copy_with_links(para)}</p>
                                })
                                .collect_view()}
                        </div>
                        <p class="text-xs text-white/55 pt-1 border-t border-white/5">
                            <a
                                href=format!("/observatory/chart/{about_slug}")
                                class="text-[#f7931a]/90 hover:text-[#f7931a] hover:underline transition-colors"
                            >
                                "Open full chart page, key figures and downloads ->"
                            </a>
                        </p>
                    </div>
                </Show>
            })}
            <div class="h-[340px] sm:h-[390px] lg:h-[clamp(360px,56svh,620px)] relative">
                <Chart id=chart_id.clone() option=option class="w-full h-full".to_string()/>
                // Show loading skeleton when chart data is empty or range is transitioning
                <Show when=move || option.get().is_empty() || loading.get()>
                    <div class="absolute inset-0 flex items-center justify-center bg-[#0d2137] rounded-2xl">
                        <div class="flex flex-col items-center gap-3">
                            <div class="animate-pulse">
                                <div class="w-12 h-12 rounded-lg bg-[#f7931a]/10 border border-[#f7931a]/20 flex items-center justify-center">
                                    <svg class="w-6 h-6 text-[#f7931a]/40" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.5">
                                        <rect x="3" y="3" width="18" height="18" rx="2"/>
                                        <path d="M9 3v18M15 3v18M3 9h18M3 15h18"/>
                                    </svg>
                                </div>
                            </div>
                            <span class="text-xs text-white/70">"Loading chart data..."</span>
                        </div>
                    </div>
                </Show>
                {coming_soon.then(|| view! {
                    <div class="absolute inset-0 flex items-center justify-center bg-[#0d2137]/90 rounded-2xl z-10">
                        <p class="text-white/70 text-lg font-semibold">"Coming Soon"</p>
                    </div>
                })}
            </div>
        </div>

    }
}

// ---------------------------------------------------------------------------
// Live stat card
// ---------------------------------------------------------------------------

#[component]
pub fn LiveCard(
    #[prop(into)] label: String,
    #[prop(into)] value: Signal<String>,
    #[prop(optional, into)] tooltip: Option<&'static str>,
    /// Secondary value shown on a second line below the main value.
    /// Useful for pairing related metrics (e.g. vsize vs memory usage).
    #[prop(optional, into)]
    sub_value: Option<Signal<String>>,
    /// Optional click action (e.g., opening Block Detail on Block Height).
    #[prop(optional)]
    on_click: Option<Callback<()>>,
) -> impl IntoView {
    let is_loading = Signal::derive(move || value.get() == "\u{2014}");
    let clickable = on_click.is_some();
    let card_class = if clickable {
        "bg-[#0d2137] border border-white/10 hover:border-[#f7931a]/50 hover:bg-[#112a46] rounded-lg p-2 sm:p-3 text-center overflow-hidden min-w-0 cursor-pointer transition-colors"
    } else {
        "bg-[#0d2137] border border-white/10 rounded-lg p-2 sm:p-3 text-center overflow-hidden min-w-0"
    };
    view! {
        <div
            class=card_class
            data-tip=tooltip.unwrap_or("")
            tabindex=if tooltip.is_some() || clickable { "0" } else { "-1" }
            role=if clickable { Some("button") } else { None }
            on:click=move |_| {
                if let Some(cb) = on_click {
                    cb.run(());
                }
            }
        >
            <div class="text-[0.6rem] sm:text-[0.7rem] text-[#a3b5c7] uppercase tracking-widest mb-1">{label}</div>
            <div
                class="text-sm sm:text-lg font-bold font-mono tabular-nums truncate"
                title=move || value.get()
            >
                {move || if is_loading.get() {
                    view! {
                        <span class="inline-flex items-center gap-[3px] text-[#f7931a]/30">
                            <span class="inline-block w-1.5 h-3 sm:w-2 sm:h-4 rounded-sm bg-[#f7931a]/30 animate-block-stack" style="animation-delay: 0s"></span>
                            <span class="inline-block w-1.5 h-3 sm:w-2 sm:h-4 rounded-sm bg-[#f7931a]/30 animate-block-stack" style="animation-delay: 0.2s"></span>
                            <span class="inline-block w-1.5 h-3 sm:w-2 sm:h-4 rounded-sm bg-[#f7931a]/30 animate-block-stack" style="animation-delay: 0.4s"></span>
                        </span>
                    }.into_any()
                } else {
                    view! { <span class="text-[#f7931a]">{value.get()}</span> }.into_any()
                }}
            </div>
            {sub_value.map(|sv| view! {
                <div class="text-[0.65rem] sm:text-[0.7rem] text-white/60 tabular-nums truncate mt-0.5" title=move || sv.get()>
                    {move || sv.get()}
                </div>
            })}
        </div>
    }
}
