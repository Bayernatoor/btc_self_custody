//! Bitcoin Hall of Fame: curated museum of remarkable blocks and transactions.
//!
//! A static collection of notable Bitcoin events defined in
//! `stats::hall_of_fame_data`.
//! Each entry has a date, title, description, category, optional block height,
//! optional txid, and optional source link.
//!
//! Users can filter by category: Highlights (curated subset), All, Milestones,
//! Records, Attacks, Protocol, or Oddities. The active filter is synced to the
//! `?category=` query param. Entries are sorted chronologically. Each card links
//! to the On This Day page and can open the block detail modal.

use chrono::Datelike;
use leptos::prelude::*;
#[cfg(feature = "hydrate")]
use leptos::web_sys;
use leptos_meta::*;
use leptos_router::hooks::use_query_map;

use super::components::{show_block_detail, show_tx_detail};
use super::helpers::format_number;
use super::metric_tips::{archives_filter_tip, ARCHIVES_PAGE};
use crate::stats::hall_of_fame_data::HALL_OF_FAME;
use crate::stats::types::{HallOfFameEntry, HofCategory};

// ---------------------------------------------------------------------------
// Filter state
// ---------------------------------------------------------------------------

/// Which filter is active. `None` means "Highlights".
#[derive(Clone, Copy, PartialEq, Eq)]
enum Filter {
    Highlights,
    All,
    Category(HofCategory),
}

impl Filter {
    fn label(self) -> &'static str {
        match self {
            Self::Highlights => "Highlights",
            Self::All => "All",
            Self::Category(c) => c.label(),
        }
    }

    fn slug(self) -> &'static str {
        match self {
            Self::Highlights => "highlights",
            Self::All => "all",
            Self::Category(HofCategory::Milestones) => "milestones",
            Self::Category(HofCategory::Records) => "records",
            Self::Category(HofCategory::Attacks) => "attacks",
            Self::Category(HofCategory::Protocol) => "protocol",
            Self::Category(HofCategory::Oddities) => "oddities",
        }
    }

    fn from_slug(s: &str) -> Self {
        match s {
            "all" => Self::All,
            "milestones" => Self::Category(HofCategory::Milestones),
            "records" => Self::Category(HofCategory::Records),
            "attacks" => Self::Category(HofCategory::Attacks),
            "protocol" => Self::Category(HofCategory::Protocol),
            "oddities" => Self::Category(HofCategory::Oddities),
            _ => Self::Highlights,
        }
    }

    fn matches(self, entry: &HallOfFameEntry) -> bool {
        match self {
            Self::Highlights => entry.highlight,
            Self::All => true,
            Self::Category(c) => entry.category == c,
        }
    }
}

const FILTERS: &[Filter] = &[
    Filter::Highlights,
    Filter::All,
    Filter::Category(HofCategory::Milestones),
    Filter::Category(HofCategory::Records),
    Filter::Category(HofCategory::Attacks),
    Filter::Category(HofCategory::Protocol),
    Filter::Category(HofCategory::Oddities),
];

fn entry_matches(entry: &HallOfFameEntry, f: Filter, q: &str) -> bool {
    if q.is_empty() {
        f.matches(entry)
    } else {
        // When searching, match across the current category filter (or all if on Highlights so nothing is hidden)
        let cat_ok =
            matches!(f, Filter::Highlights | Filter::All) || f.matches(entry);
        if !cat_ok {
            return false;
        }
        let block_match = entry
            .block
            .map(|h| {
                h.to_string().contains(q)
                    || format_number(h).to_lowercase().contains(q)
            })
            .unwrap_or(false);
        let tx_match = entry
            .txid
            .map(|t| t.to_lowercase().contains(q))
            .unwrap_or(false);
        entry.title.to_lowercase().contains(q)
            || entry.description.to_lowercase().contains(q)
            || entry.date.contains(q)
            || entry.category.label().to_lowercase().contains(q)
            || block_match
            || tx_match
    }
}

// ---------------------------------------------------------------------------
// Page component
// ---------------------------------------------------------------------------

/// Hall of Fame page. Reads initial filter from `?category=` query param, renders
/// filter pill bar, entry count, and a responsive card grid sorted chronologically.
/// All archive entries are emitted in SSR HTML and toggled via CSS `hidden` so
/// search engines and LLMs can index the full catalog beyond the default Highlights.
#[component]
pub fn HallOfFamePage() -> impl IntoView {
    let query = use_query_map();

    let initial_filter = query
        .read_untracked()
        .get("category")
        .map(|s| Filter::from_slug(&s))
        .unwrap_or(Filter::Highlights);

    let (active_filter, set_active_filter) = signal(initial_filter);
    let (search_query, set_search_query) = signal(String::new());
    let (newest_first, set_newest_first) = signal(false);

    let mut chronological: Vec<&'static HallOfFameEntry> =
        HALL_OF_FAME.iter().collect();
    chronological.sort_by_key(|e| e.date);
    let total = chronological.len();

    let normalized_query =
        Memo::new(move |_| search_query.get().trim().to_lowercase());

    let visible_count = Signal::derive(move || {
        let f = active_filter.get();
        let q = normalized_query.get();
        HALL_OF_FAME
            .iter()
            .filter(|e| entry_matches(e, f, &q))
            .count()
    });

    // URL sync: update ?category= on filter change (client only), preserving
    // any `#slug` hash fragment so deep links from Block/TX modals can scroll.
    #[cfg(feature = "hydrate")]
    {
        Effect::new(move || {
            let f = active_filter.get();
            let slug = f.slug();
            if let Some(window) = web_sys::window() {
                let hash = window.location().hash().unwrap_or_default();
                if let Ok(history) = window.history() {
                    let search = if slug == "highlights" {
                        String::new()
                    } else {
                        format!("?category={slug}")
                    };
                    let path = format!("/observatory/archives{search}{hash}");
                    let _ = history.replace_state_with_url(
                        &web_sys::wasm_bindgen::JsValue::NULL,
                        "",
                        Some(&path),
                    );
                }
            }
        });
    }

    // Scroll to hash fragment on initial mount (switching to All if the target
    // slug isn't in the initial Highlights subset). Runs inside a post-hydration
    // `Effect` so hydration first matches SSR's initial filter cleanly.
    #[cfg(feature = "hydrate")]
    {
        Effect::new(move |_| {
            if let Some(window) = web_sys::window() {
                if let Ok(hash) = window.location().hash() {
                    let id = hash.trim_start_matches('#');
                    if !id.is_empty()
                        && !HALL_OF_FAME.iter().any(|e| {
                            e.slug == id
                                && active_filter.get_untracked().matches(e)
                        })
                    {
                        set_active_filter.set(Filter::All);
                    }
                }
            }
            leptos::prelude::set_timeout(
                move || {
                    if let Some(window) = web_sys::window() {
                        if let Ok(hash) = window.location().hash() {
                            let id = hash.trim_start_matches('#');
                            if !id.is_empty() {
                                if let Some(doc) = window.document() {
                                    if let Some(el) = doc.get_element_by_id(id)
                                    {
                                        el.scroll_into_view();
                                    }
                                }
                            }
                        }
                    }
                },
                std::time::Duration::from_millis(300),
            );
        });
    }

    let archive_count = HALL_OF_FAME.len();
    let meta_desc = format!(
        "{archive_count} searchable landmark Bitcoin blocks and transactions from 2009 to present, with built-in block and transaction inspectors."
    );
    let social_desc = meta_desc.clone();

    view! {
        <Title text="The Archives: Remarkable Blocks & Transactions | We Hodl BTC"/>
        <Meta name="description" content=meta_desc/>
        <crate::extras::schema::SocialMeta
            title="The Archives: Remarkable Blocks & Transactions | We Hodl BTC"
            description=social_desc
            url="https://www.wehodlbtc.com/observatory/archives"
            image="https://www.wehodlbtc.com/api/stats/og/page/archives.png"
        />
        <Link rel="canonical" href="https://www.wehodlbtc.com/observatory/archives"/>
        <crate::extras::schema::StaticJsonLd doc=crate::extras::schema::static_docs::ARCHIVES/>
        <crate::extras::schema::JsonLd data=crate::extras::schema::observatory_breadcrumbs(&[("The Archives", "")])/>

        <crate::routes::observatory::shared::ObservatoryPageHeader
            title="The Archives"
            description="Remarkable blocks, transactions, and events that shaped Bitcoin"
            tip=ARCHIVES_PAGE
        />

        // Controls: category pills + search + sort
        <div class="flex flex-col lg:flex-row lg:items-center justify-between gap-2.5 sm:gap-3 mb-3">
            <div class="relative min-w-0">
                <div class="flex items-center gap-2 overflow-x-auto pb-1 pr-8 lg:pb-0 lg:pr-0 scrollbar-hide" role="group" aria-label="Archive category filter">
                    {FILTERS.iter().map(|f| {
                        let f = *f;
                        let is_active = Signal::derive(move || active_filter.get() == f);
                        let tip = archives_filter_tip(f.slug());
                        let tip_text = tip.tip_text();
                        let tip_href = tip.href.unwrap_or("");
                        let tip_link = tip.link_label.unwrap_or("");
                        view! {
                            <button
                                type="button"
                                aria-pressed=move || if is_active.get() { "true" } else { "false" }
                                aria-description=tip.body
                                data-tip=tip_text
                                data-tip-href=tip_href
                                data-tip-link=tip_link
                                class=move || if is_active.get() {
                                    "px-3 py-1.5 rounded-full text-xs font-semibold bg-[#f7931a] text-black whitespace-nowrap focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 transition-all flex-shrink-0 cursor-pointer"
                                } else {
                                    "px-3 py-1.5 rounded-full text-xs font-medium bg-white/[0.06] text-white/80 border border-white/10 hover:bg-white/15 hover:text-white whitespace-nowrap focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 transition-all flex-shrink-0 cursor-pointer"
                                }
                                on:click=move |_| set_active_filter.set(f)
                            >
                                {f.label()}
                            </button>
                        }
                    }).collect::<Vec<_>>()}
                </div>
                <div
                    class="lg:hidden pointer-events-none absolute inset-y-0 right-0 w-9 bg-gradient-to-l from-[#123c64] via-[#123c64]/80 to-transparent"
                    aria-hidden="true"
                ></div>
            </div>

            <div class="flex items-center gap-2">
                <div class="relative flex-1 sm:w-64 lg:w-60">
                    <svg class="w-4 h-4 text-white/65 absolute left-3 top-1/2 -translate-y-1/2 pointer-events-none" fill="none" stroke="currentColor" viewBox="0 0 24 24" stroke-width="2" aria-hidden="true">
                        <path stroke-linecap="round" stroke-linejoin="round" d="M21 21l-4.35-4.35M11 19a8 8 0 100-16 8 8 0 000 16z"/>
                    </svg>
                    <input
                        type="text"
                        aria-label="Search The Archives"
                        placeholder="Search block, year, BIP, keyword..."
                        prop:value=move || search_query.get()
                        on:input=move |ev| set_search_query.set(event_target_value(&ev))
                        class="w-full bg-[#0a1a2e] border border-white/15 focus:border-[#f7931a]/65 rounded-lg pl-9 pr-8 py-1.5 text-xs text-white placeholder-white/60 focus:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 transition-colors"
                    />
                    {move || (!search_query.get().is_empty()).then(|| view! {
                        <button
                            type="button"
                            aria-label="Clear search"
                            on:click=move |_| set_search_query.set(String::new())
                            class="absolute right-1.5 top-1/2 -translate-y-1/2 text-white/65 hover:text-white text-xs cursor-pointer p-1 rounded focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70"
                        >"\u{2715}"</button>
                    })}
                </div>
                <button
                    type="button"
                    on:click=move |_| set_newest_first.update(|v| *v = !*v)
                    class="inline-flex items-center gap-1.5 px-3 py-1.5 rounded-lg text-xs font-medium bg-[#0a1a2e] border border-white/15 text-white/85 hover:text-white hover:border-white/30 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 whitespace-nowrap transition-colors cursor-pointer shrink-0"
                    aria-label=move || if newest_first.get() { "Sorted newest first; click for oldest first" } else { "Sorted oldest first; click for newest first" }
                    data-tip="Toggle chronological order (oldest first vs newest first)"
                >
                    <svg class="w-4 h-4 text-[#f7931a]" fill="none" stroke="currentColor" viewBox="0 0 24 24" stroke-width="2" aria-hidden="true">
                        <path stroke-linecap="round" stroke-linejoin="round" d="M7 16V4m0 0L3 8m4-4l4 4m6 0v12m0 0l4-4m-4 4l-4-4"/>
                    </svg>
                    {move || if newest_first.get() { "Newest" } else { "Oldest" }}
                </button>
            </div>
        </div>

        // Count
        <p class="text-xs text-white/65 mb-4">
            {move || {
                let count = visible_count.get();
                let q = search_query.get();
                if q.trim().is_empty() {
                    format!("Showing {} of {} entries", count, total)
                } else {
                    format!("{} matching entries for \"{}\"", count, q.trim())
                }
            }}
        </p>

        // Empty state (only mounted when a client search matches zero entries,
        // keeping the "No Archive entries" string out of SSR HTML)
        <Show when=move || visible_count.get() == 0>
            <div class="bg-[#0d2137] border border-white/10 rounded-xl p-10 text-center">
                <p class="text-sm text-white/80 mb-3">"No Archive entries match your search."</p>
                <button
                    type="button"
                    on:click=move |_| {
                        set_search_query.set(String::new());
                        set_active_filter.set(Filter::All);
                    }
                    class="px-3 py-1.5 rounded-lg text-xs font-semibold bg-[#f7931a]/15 hover:bg-[#f7931a]/25 text-[#f7931a] border border-[#f7931a]/40 transition-colors cursor-pointer"
                >"Clear search & show all"</button>
            </div>
        </Show>

        // Card grid: all entries rendered in SSR HTML so crawlers and LLMs see
        // the complete archive; visibility and sort direction toggle via CSS.
        <div class=move || if visible_count.get() == 0 {
            "hidden"
        } else {
            "grid grid-cols-1 md:grid-cols-2 xl:grid-cols-3 gap-3"
        }>
            {chronological.into_iter().enumerate().map(|(idx, entry)| {
                let visible = Signal::derive(move || {
                    let f = active_filter.get();
                    let q = normalized_query.get();
                    entry_matches(entry, f, &q)
                });
                let order = Signal::derive(move || {
                    if newest_first.get() {
                        total - idx
                    } else {
                        idx
                    }
                });
                view! { <HofEntryCard entry=entry visible=visible order=order/> }
            }).collect::<Vec<_>>()}
        </div>
    }
}

// ---------------------------------------------------------------------------
// Entry card
// ---------------------------------------------------------------------------

/// Individual Hall of Fame entry card with category badge, date, title, description,
/// and links (in-app TX modal, block detail modal, Almanac date, source reference).
#[component]
fn HofEntryCard(
    entry: &'static HallOfFameEntry,
    visible: Signal<bool>,
    order: Signal<usize>,
) -> impl IntoView {
    let cat_color = entry.category.color();
    let cat_label = entry.category.label();
    let dot_style = format!("background: {cat_color}");

    // Format date nicely + build the Almanac link
    let parsed_date =
        chrono::NaiveDate::parse_from_str(entry.date, "%Y-%m-%d").ok();
    let date_display = parsed_date
        .map(|d| d.format("%b %d, %Y").to_string())
        .unwrap_or_else(|| entry.date.to_string());
    let on_this_day_link = parsed_date.map(|d| {
        format!(
            "/observatory/almanac?date={:02}-{:02}&year={}",
            d.month(),
            d.day(),
            d.year()
        )
    });

    let tx_short = entry.txid.map(|t| {
        if t.len() > 16 {
            format!("{}...{}", &t[..8], &t[t.len() - 8..])
        } else {
            t.to_string()
        }
    });

    let block_height = entry.block;

    view! {
        <div
            id=entry.slug
            class=move || if visible.get() {
                "bg-[#0d2137] border border-white/10 rounded-xl p-4 sm:p-5 hover:border-white/25 transition-all flex flex-col scroll-mt-24"
            } else {
                "hidden"
            }
            style:order=move || order.get().to_string()
        >
            // Header: badge + date
            <div class="flex items-center justify-between gap-2 mb-2">
                <span class="inline-flex items-center gap-1.5 text-[10px] font-semibold uppercase tracking-wider px-2.5 py-0.5 rounded-full bg-white/[0.06] text-[#d5e1ee] border border-white/15">
                    <span
                        class="w-1.5 h-1.5 rounded-full shrink-0"
                        style=dot_style
                        aria-hidden="true"
                    ></span>
                    {cat_label}
                </span>
                {match on_this_day_link {
                    Some(href) => view! {
                        <a
                            href=href
                            class="text-[11px] text-white/70 hover:text-[#f7931a] font-mono transition-colors underline decoration-white/20 hover:decoration-[#f7931a] underline-offset-2"
                            aria-description="Open this date in the Almanac"
                            data-tip="Open this date in the Almanac"
                        >{date_display.clone()}</a>
                    }.into_any(),
                    None => view! {
                        <span class="text-[11px] text-white/70 font-mono">{date_display.clone()}</span>
                    }.into_any(),
                }}
            </div>

            // Title
            <h3 class="text-sm sm:text-base text-white font-bold mb-2 leading-snug">{entry.title}</h3>

            // Description
            <p class="text-xs sm:text-sm text-white/80 leading-relaxed mb-3 flex-1">{entry.description}</p>

            // Action pills row
            <div class="flex flex-wrap items-center gap-2 pt-2 border-t border-white/10">
                // View Block button (opens BlockDetailModal with live DB data)
                {block_height.map(|height| {
                    let label = format!("Block #{}", format_number(height));
                    let tip = format!("Inspect block #{}", format_number(height));
                    view! {
                        <button
                            type="button"
                            class="inline-flex items-center gap-1 px-2 py-0.5 rounded-md text-[11px] font-mono font-medium bg-[#f7931a]/15 hover:bg-[#f7931a]/25 text-[#f7931a] border border-[#f7931a]/35 hover:border-[#f7931a]/60 transition-colors cursor-pointer"
                            aria-description="Inspect block details"
                            data-tip=tip
                            on:click=move |_| show_block_detail(height)
                        >{label}</button>
                    }
                })}

                // In-app TX modal button (with mempool.space link inside modal)
                {entry.txid.map(|txid| {
                    let short = tx_short.clone().unwrap_or_default();
                    view! {
                        <button
                            type="button"
                            class="inline-flex items-center gap-1 px-2 py-0.5 rounded-md text-[11px] font-mono bg-info-tint/10 hover:bg-info-tint/20 text-info-text hover:text-white border border-info-tint/25 hover:border-info-tint/50 transition-colors cursor-pointer"
                            aria-description="Inspect transaction anatomy"
                            data-tip="Inspect transaction anatomy"
                            on:click=move |_| show_tx_detail(txid)
                        >
                            "TX "{short}
                        </button>
                    }
                })}

                // Source / reference link
                {entry.source.map(|(label, url)| {
                    view! {
                        <a
                            href=url
                            target="_blank"
                            rel="noopener"
                            class="inline-flex items-center gap-1 px-2 py-0.5 rounded-md text-[11px] bg-white/[0.05] hover:bg-white/[0.10] text-white/75 hover:text-white border border-white/10 hover:border-white/25 transition-colors"
                        >
                            {label}
                            <svg class="w-3 h-3" fill="none" stroke="currentColor" viewBox="0 0 24 24" stroke-width="2">
                                <path stroke-linecap="round" stroke-linejoin="round" d="M10 6H6a2 2 0 00-2 2v10a2 2 0 002 2h10a2 2 0 002-2v-4M14 4h6m0 0v6m0-6L10 14"/>
                            </svg>
                        </a>
                    }
                })}

                // Internal self-custody / advisory bridge for custody-critical incidents
                {match entry.slug {
                    "coldcard-seed-entropy-flaw" => Some(("Migration Guide", "/coldcard-migration")),
                    "mt-gox-hack" | "mt-gox-bankruptcy" | "bitfinex-hack" | "ftx-collapse" => {
                        Some(("Self-Custody Guides", "/guides"))
                    }
                    _ => None,
                }.map(|(label, href)| view! {
                    <a
                        href=href
                        class="inline-flex items-center gap-1 px-2 py-0.5 rounded-md text-[11px] font-medium bg-[#f7931a]/15 hover:bg-[#f7931a]/25 text-[#f7931a] hover:text-white border border-[#f7931a]/35 hover:border-[#f7931a]/60 transition-colors"
                    >
                        {label}" \u{2192}"
                    </a>
                })}
            </div>
        </div>
    }
}
