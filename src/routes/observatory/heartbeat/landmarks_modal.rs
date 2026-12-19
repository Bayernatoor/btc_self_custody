//! Portaled Historic Landmarks browser modal for jumping Heartbeat to curated
//! Archive blocks.

use leptos::portal::Portal;
use leptos::prelude::*;

use super::vitals::{heartbeat_landmarks, landmark_matches, HeartbeatLandmark};
#[cfg(feature = "hydrate")]
use crate::stats::heartbeat_client::HeartbeatClient;
use crate::stats::types::HofCategory;

#[derive(Clone, Copy)]
pub(super) struct LandmarksModalProps {
    pub set_search_query: WriteSignal<String>,
    pub set_search_feedback: WriteSignal<Option<(bool, String)>>,
    pub show_landmarks: ReadSignal<bool>,
    pub set_show_landmarks: WriteSignal<bool>,
    pub landmark_cat: ReadSignal<Option<HofCategory>>,
    pub set_landmark_cat: WriteSignal<Option<HofCategory>>,
    pub landmark_filter: ReadSignal<String>,
    pub set_landmark_filter: WriteSignal<String>,
    #[cfg(feature = "hydrate")]
    pub hb_client: StoredValue<Option<HeartbeatClient>, LocalStorage>,
}

pub(super) fn render_landmarks_modal(
    props: LandmarksModalProps,
) -> impl IntoView {
    let LandmarksModalProps {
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
    } = props;
    #[cfg(not(feature = "hydrate"))]
    let _ = (set_search_query, set_search_feedback);

    view! {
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
                                                    let height_tag = format!("#{}", crate::routes::observatory::helpers::format_number(height));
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
    }
}
