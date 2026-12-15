//! Accordion menu component for FAQ sections.
//!
//! Loads markdown FAQ files from `src/faqs/<faq_name>/` via a server function,
//! supports optional `<!-- category: ... -->` metadata for grouped sections,
//! topic filtering, and live keyword search, and renders unified single-card
//! collapsible accordion panels.

use crate::extras::spinner::Spinner;
use crate::helpers::markdown;
use leptos::prelude::*;
use serde::{Deserialize, Serialize};

// An FAQ - values come from an md file
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct FAQ {
    pub id: u32,
    pub title: String,
    pub content: String,
    #[serde(default)]
    pub category: String,
}

impl FAQ {
    pub fn new_faq(id: u32, title: String, content: String) -> Self {
        Self {
            id,
            title,
            content,
            category: String::new(),
        }
    }
}

/// Extract `#anchor` from a markdown title like `### [Question?](#anchor)`,
/// safely handling parentheses inside the question text itself.
fn extract_anchor(title: &str) -> Option<String> {
    title
        .rsplit_once("](")
        .and_then(|(_, rest)| rest.split(')').next())
        .filter(|a| a.starts_with('#'))
        .map(ToString::to_string)
}

/// Extract an optional `<!-- category: Name -->` directive from the body lines.
#[cfg(feature = "ssr")]
fn extract_category(lines: &[&str]) -> (String, String) {
    let mut category = String::new();
    let mut body = Vec::with_capacity(lines.len());
    for line in lines {
        let trimmed = line.trim();
        if category.is_empty() {
            if let Some(inner) = trimmed
                .strip_prefix("<!--")
                .and_then(|s| s.strip_suffix("-->"))
            {
                if let Some(val) = inner.trim().strip_prefix("category:") {
                    category = val.trim().to_string();
                    continue;
                }
            }
        }
        body.push(*line);
    }
    (category, body.join("\n"))
}

// Server function to fetch FAQ md files
#[server(prefix = "/api", endpoint = "faq")]
pub async fn fetch_faq(faq_name: String) -> Result<Vec<FAQ>, ServerFnError> {
    use std::{fs, io};

    if faq_name.is_empty()
        || !faq_name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
    {
        return Err(ServerFnError::new("Invalid FAQ section name"));
    }

    let path = format!("./src/faqs/{}", faq_name);

    let mut files = fs::read_dir(path)?
        .map(|dir| dir.map(|file| file.path()))
        .collect::<Result<Vec<_>, io::Error>>()?;

    files.retain(|p| p.extension().and_then(|e| e.to_str()) == Some("md"));
    files.sort();

    let mut faqs = Vec::new();

    for (idx, faq) in files.into_iter().enumerate() {
        let id = (idx + 1) as u32;
        let content = fs::read_to_string(faq)?;
        let lines: Vec<&str> = content.lines().collect();
        let title = lines.first().copied().unwrap_or_default().to_string();
        let (category, faq_content) = if lines.len() > 1 {
            extract_category(&lines[1..])
        } else {
            (String::new(), String::new())
        };
        faqs.push(FAQ {
            id,
            title,
            content: faq_content,
            category,
        });
    }

    Ok(faqs)
}

#[component]
#[allow(non_snake_case)]
#[allow(unused_variables)] // set_link_copied only used in hydrate
fn Menu(
    faq_title: String,
    faq_content: String,
    faq_anchor: Option<String>,
    faq_category: String,
    show_category_badge: Signal<bool>,
    menu_id: u32,
    open_menu: ReadSignal<Option<u32>>,
    set_open_menu: WriteSignal<Option<u32>>,
) -> impl IntoView {
    let (link_copied, set_link_copied) = signal(false);

    let is_open = move || open_menu.get() == Some(menu_id);

    let handle_menu_click = move |_| {
        if is_open() {
            set_open_menu.set(None);
        } else {
            set_open_menu.set(Some(menu_id));
        }
    };

    let has_cat = !faq_category.is_empty();
    let dom_id = faq_anchor
        .as_deref()
        .map(|a| a.trim_start_matches('#').to_string())
        .unwrap_or_else(|| format!("faq-{menu_id}"));

    view! {
        <div
            id=dom_id
            class=move || if is_open() {
                "mb-2.5 rounded-xl bg-white/[0.07] border border-[#f7931a]/40 border-l-2 border-l-[#f7931a] shadow-lg shadow-black/15 overflow-hidden transition-all duration-200 scroll-mt-24"
            } else {
                "mb-2.5 rounded-xl bg-white/[0.04] border border-white/10 hover:bg-white/[0.08] hover:border-white/20 overflow-hidden transition-all duration-200 scroll-mt-24"
            }
        >
            <h2>
                <button
                    type="button"
                    class="group flex items-center justify-between gap-4 w-full px-5 py-4 text-left cursor-pointer focus:outline-none"
                    aria-expanded=is_open
                    on:click=handle_menu_click
                >
                    <span
                        class=move || if is_open() {
                            "faq-title-html text-white text-[0.96rem] sm:text-[1rem] font-semibold pr-2 transition-colors"
                        } else {
                            "faq-title-html text-white/90 group-hover:text-white text-[0.95rem] sm:text-[0.98rem] font-medium pr-2 transition-colors"
                        }
                        inner_html=faq_title
                    ></span>
                    <div class="flex items-center gap-2.5 shrink-0">
                        {has_cat.then(|| {
                            let cat_text = faq_category.clone();
                            view! {
                                <span
                                    class=move || if show_category_badge.get() {
                                        "hidden sm:inline-block px-2 py-0.5 rounded-full text-[10px] font-medium bg-white/[0.06] text-white/55 border border-white/10"
                                    } else {
                                        "hidden"
                                    }
                                >
                                    {cat_text}
                                </span>
                            }
                        })}
                        <svg
                            class=move || if is_open() {
                                "w-4 h-4 shrink-0 text-[#f7931a] rotate-180 transition-transform duration-200"
                            } else {
                                "w-4 h-4 shrink-0 text-white/40 group-hover:text-white/75 transition-transform duration-200"
                            }
                            fill="none"
                            stroke="currentColor"
                            viewBox="0 0 24 24"
                        >
                            <path stroke-linecap="round" stroke-linejoin="round" stroke-width="2" d="M19 9l-7 7-7-7"/>
                        </svg>
                    </div>
                </button>
            </h2>
            <div class=move || if is_open() { "block border-t border-white/10" } else { "hidden" }>
                <div class="px-5 pt-4 pb-4 animate-slidedown">
                    <div
                        class="step-content max-w-3xl text-[0.92rem] leading-[1.75] text-white/80"
                        inner_html=faq_content
                    ></div>
                    {faq_anchor.map(|anchor| {
                        let anchor_copy = anchor.clone();
                        view! {
                            <div class="mt-3 pt-2.5 border-t border-white/[0.07] flex justify-end">
                                <button
                                    type="button"
                                    class=move || if link_copied.get() {
                                        "inline-flex items-center gap-1.5 px-2.5 py-1 rounded-lg text-[11px] font-medium bg-emerald-500/15 text-emerald-300 border border-emerald-400/35 cursor-pointer transition-colors"
                                    } else {
                                        "inline-flex items-center gap-1.5 px-2.5 py-1 rounded-lg text-[11px] font-medium text-white/50 hover:text-white/85 bg-white/[0.03] hover:bg-white/[0.08] border border-white/10 cursor-pointer transition-colors"
                                    }
                                    on:click=move |_| {
                                        #[cfg(feature = "hydrate")]
                                        {
                                            let loc = leptos::prelude::window().location();
                                            let origin = loc.origin().unwrap_or_else(|_| "https://www.wehodlbtc.com".to_string());
                                            let path = loc.pathname().unwrap_or_else(|_| "/faq".to_string());
                                            let full = format!("{origin}{path}{anchor_copy}");
                                            let _ = leptos::prelude::window()
                                                .navigator()
                                                .clipboard()
                                                .write_text(&full);
                                            set_link_copied.set(true);
                                            leptos::prelude::set_timeout(
                                                move || set_link_copied.set(false),
                                                std::time::Duration::from_secs(2),
                                            );
                                        }
                                        #[cfg(not(feature = "hydrate"))]
                                        {
                                            let _ = &anchor_copy;
                                        }
                                    }
                                >
                                    <svg class="w-3 h-3" fill="none" stroke="currentColor" viewBox="0 0 24 24">
                                        <path stroke-linecap="round" stroke-linejoin="round" stroke-width="2" d="M13.828 10.172a4 4 0 00-5.656 0l-4 4a4 4 0 105.656 5.656l1.102-1.101m-.758-4.899a4 4 0 005.656 0l4-4a4 4 0 00-5.656-5.656l-1.1 1.1"/>
                                    </svg>
                                    {move || if link_copied.get() { "Link copied" } else { "Copy link" }}
                                </button>
                            </div>
                        }
                    })}
                </div>
            </div>
        </div>
    }
}

#[component]
#[allow(non_snake_case)]
pub fn AccordionMenu(#[prop(optional)] faq_name: String) -> impl IntoView {
    let (open_menu, set_open_menu) = signal(None::<u32>);
    let (active_category, set_active_category) = signal("All".to_string());
    let (search_query, set_search_query) = signal(String::new());

    let faqs = LocalResource::new(move || fetch_faq(faq_name.clone()));

    // Check URL hash on mount, open the matching FAQ, and scroll it into view
    Effect::new(move |_| {
        if let Some(data) = faqs.get() {
            if let Ok(faq_vec) = data.as_ref() {
                if let Ok(hash) = window().location().hash() {
                    if !hash.is_empty() {
                        for faq in faq_vec {
                            if extract_anchor(&faq.title).as_deref()
                                == Some(hash.as_str())
                            {
                                set_active_category.set("All".to_string());
                                set_search_query.set(String::new());
                                set_open_menu.set(Some(faq.id));
                                #[cfg(feature = "hydrate")]
                                {
                                    let target_id = hash
                                        .trim_start_matches('#')
                                        .to_string();
                                    leptos::prelude::set_timeout(
                                        move || {
                                            if let Some(doc) =
                                                leptos::prelude::window()
                                                    .document()
                                            {
                                                if let Some(el) = doc
                                                    .get_element_by_id(
                                                        &target_id,
                                                    )
                                                {
                                                    el.scroll_into_view();
                                                }
                                            }
                                        },
                                        std::time::Duration::from_millis(80),
                                    );
                                }
                                break;
                            }
                        }
                    }
                }
            }
        }
    });

    // Only show per-row category badges when searching across All (when not
    // searching, grouped section headers already label every category cleanly).
    let show_category_badge = Signal::derive(move || {
        active_category.get() == "All" && !search_query.get().trim().is_empty()
    });

    view! {
        <div>
            <Suspense fallback=move || {
                view! {
                    <div class="flex justify-center pt-4">
                        <Spinner/>
                    </div>
                }
            }>
                {move || {
                    faqs.get().map(|result| {
                        match result {
                            Ok(faqs_vec) => {
                                // Collect unique categories in encounter order
                                let mut categories: Vec<(String, usize)> = Vec::new();
                                for faq in &faqs_vec {
                                    if !faq.category.is_empty() {
                                        if let Some(entry) = categories.iter_mut().find(|(c, _)| c == &faq.category) {
                                            entry.1 += 1;
                                        } else {
                                            categories.push((faq.category.clone(), 1));
                                        }
                                    }
                                }
                                let has_categories = !categories.is_empty();
                                let total_count = faqs_vec.len();
                                let cat_order_sv = StoredValue::new(categories.clone());
                                let all_faqs = StoredValue::new(faqs_vec);

                                let filtered_rows = Signal::derive(move || {
                                    let cat = active_category.get();
                                    let q = search_query.get().trim().to_lowercase();
                                    let is_grouped = has_categories && cat == "All" && q.is_empty();
                                    all_faqs.with_value(|list| {
                                        let matched: Vec<FAQ> = list
                                            .iter()
                                            .filter(|f| {
                                                let cat_ok = cat == "All" || f.category == cat;
                                                let q_ok = q.is_empty()
                                                    || f.title.to_lowercase().contains(&q)
                                                    || f.content.to_lowercase().contains(&q);
                                                cat_ok && q_ok
                                            })
                                            .cloned()
                                            .collect();

                                        let mut out: Vec<(Option<(String, usize)>, FAQ)> =
                                            Vec::with_capacity(matched.len());
                                        let mut prev_cat = String::new();
                                        for faq in matched {
                                            let header = if is_grouped
                                                && !faq.category.is_empty()
                                                && faq.category != prev_cat
                                            {
                                                let cnt = cat_order_sv.with_value(|counts| {
                                                    counts
                                                        .iter()
                                                        .find(|(c, _)| c == &faq.category)
                                                        .map(|(_, n)| *n)
                                                        .unwrap_or(0)
                                                });
                                                prev_cat = faq.category.clone();
                                                Some((faq.category.clone(), cnt))
                                            } else {
                                                None
                                            };
                                            out.push((header, faq));
                                        }
                                        out
                                    })
                                });

                                view! {
                                    <div>
                                        {has_categories.then(|| view! {
                                            <div class="mb-7 space-y-3.5">
                                                // Search input
                                                <div class="relative max-w-xl mx-auto">
                                                    <svg
                                                        class="w-4 h-4 text-white/40 absolute left-3.5 top-1/2 -translate-y-1/2 pointer-events-none"
                                                        fill="none"
                                                        stroke="currentColor"
                                                        viewBox="0 0 24 24"
                                                    >
                                                        <path stroke-linecap="round" stroke-linejoin="round" stroke-width="2" d="M21 21l-4.35-4.35M17 11a6 6 0 11-12 0 6 6 0 0112 0z"/>
                                                    </svg>
                                                    <input
                                                        type="text"
                                                        aria-label="Filter frequently asked questions"
                                                        placeholder=format!("Search {total_count} questions (e.g. seed phrase, UTXO, Lightning, fees)...")
                                                        prop:value=move || search_query.get()
                                                        on:input=move |ev| {
                                                            set_search_query.set(event_target_value(&ev));
                                                        }
                                                        class="w-full pl-10 pr-9 py-2.5 text-sm bg-white/5 border border-white/15 rounded-xl text-white placeholder-white/40 focus:outline-none focus:border-[#f7931a]/55 focus:bg-white/[0.08] transition-all duration-200"
                                                    />
                                                    <button
                                                        type="button"
                                                        aria-label="Clear search"
                                                        class=move || if search_query.get().is_empty() {
                                                            "hidden"
                                                        } else {
                                                            "absolute right-2.5 top-1/2 -translate-y-1/2 px-1.5 py-0.5 text-xs text-white/50 hover:text-white cursor-pointer"
                                                        }
                                                        on:click=move |_| set_search_query.set(String::new())
                                                    >"\u{2715}"</button>
                                                </div>

                                                // Category filter pills
                                                <div class="flex flex-wrap items-center justify-center gap-2">
                                                    <button
                                                        type="button"
                                                        on:click=move |_| set_active_category.set("All".to_string())
                                                        class=move || if active_category.get() == "All" {
                                                            "px-3.5 py-1.5 rounded-full text-xs font-semibold bg-[#f7931a]/15 text-[#f7931a] border border-[#f7931a]/50 cursor-pointer transition-all duration-200"
                                                        } else {
                                                            "px-3.5 py-1.5 rounded-full text-xs font-medium bg-white/5 text-white/70 hover:text-white hover:bg-white/10 border border-white/10 cursor-pointer transition-all duration-200"
                                                        }
                                                    >
                                                        {format!("All ({total_count})")}
                                                    </button>
                                                    {categories.into_iter().map(|(cat, count)| {
                                                        let cat_click = cat.clone();
                                                        let cat_cmp = cat.clone();
                                                        view! {
                                                            <button
                                                                type="button"
                                                                on:click=move |_| set_active_category.set(cat_click.clone())
                                                                class=move || if active_category.get() == cat_cmp {
                                                                    "px-3.5 py-1.5 rounded-full text-xs font-semibold bg-[#f7931a]/15 text-[#f7931a] border border-[#f7931a]/50 cursor-pointer transition-all duration-200"
                                                                } else {
                                                                    "px-3.5 py-1.5 rounded-full text-xs font-medium bg-white/5 text-white/70 hover:text-white hover:bg-white/10 border border-white/10 cursor-pointer transition-all duration-200"
                                                                }
                                                            >
                                                                {format!("{cat} ({count})")}
                                                            </button>
                                                        }
                                                    }).collect_view()}
                                                </div>
                                            </div>
                                        })}

                                        // Single deduplicated accordion list (with inline section headers when browsing All)
                                        <div class="flex flex-col">
                                            <For
                                                each=move || filtered_rows.get()
                                                key=|(hdr, faq)| (faq.id, hdr.is_some())
                                                children=move |(hdr, faq)| {
                                                    let anchor = extract_anchor(&faq.title);
                                                    let is_first_group = faq.id == 1;
                                                    view! {
                                                        <div>
                                                            {hdr.map(|(cat_name, count)| {
                                                                let spacing = if is_first_group {
                                                                    "flex items-center gap-2.5 mb-3 px-1"
                                                                } else {
                                                                    "flex items-center gap-2.5 mt-7 mb-3 px-1"
                                                                };
                                                                view! {
                                                                    <div class=spacing>
                                                                        <span class="w-1.5 h-4 rounded-full bg-[#f7931a]"></span>
                                                                        <h3 class="text-xs font-semibold uppercase tracking-widest text-[#f7931a]">
                                                                            {cat_name}
                                                                        </h3>
                                                                        <span class="text-[11px] font-mono text-white/40">
                                                                            {format!("({count})")}
                                                                        </span>
                                                                    </div>
                                                                }
                                                            })}
                                                            <Menu
                                                                faq_title=markdown::to_html(&faq.title)
                                                                faq_content=markdown::to_html(&faq.content)
                                                                faq_anchor=anchor
                                                                faq_category=faq.category.clone()
                                                                show_category_badge=show_category_badge
                                                                menu_id=faq.id
                                                                open_menu=open_menu
                                                                set_open_menu=set_open_menu
                                                            />
                                                        </div>
                                                    }
                                                }
                                            />
                                        </div>

                                        <div class=move || if filtered_rows.get().is_empty() {
                                            "text-center py-10 px-4 bg-white/5 border border-white/10 rounded-xl"
                                        } else {
                                            "hidden"
                                        }>
                                            <p class="text-sm text-white/70 mb-3">"No matching questions found."</p>
                                            <button
                                                type="button"
                                                class="px-3.5 py-1.5 rounded-lg text-xs font-medium text-[#f7931a] bg-[#f7931a]/10 border border-[#f7931a]/40 hover:bg-[#f7931a]/20 cursor-pointer transition-colors"
                                                on:click=move |_| {
                                                    set_active_category.set("All".to_string());
                                                    set_search_query.set(String::new());
                                                }
                                            >"Reset filters"</button>
                                        </div>
                                    </div>
                                }.into_any()
                            }
                            Err(error) => {
                                let msg = format!("Error rendering faqs: {}", error);
                                view! { <div>{msg}</div> }.into_any()
                            }
                        }
                    })
                }}
            </Suspense>
        </div>
    }
}

#[cfg(test)]
mod tests {
    use super::extract_anchor;

    #[test]
    fn extract_anchor_handles_plain_and_parenthesized_faq_titles() {
        assert_eq!(
            extract_anchor(
                "### [What are transaction fees?](#what-are-transaction-fees)"
            )
            .as_deref(),
            Some("#what-are-transaction-fees")
        );
        assert_eq!(
            extract_anchor("### [Why are there different Bitcoin address formats (`1...`, `3...`, `bc1q...`, `bc1p...`, `sp1q...`)?](#bitcoin-address-formats)").as_deref(),
            Some("#bitcoin-address-formats")
        );
        assert_eq!(
            extract_anchor("### [My transaction is stuck (RBF / CPFP)?](#stuck-transaction-rbf-cpfp)").as_deref(),
            Some("#stuck-transaction-rbf-cpfp")
        );
        assert_eq!(extract_anchor("### Plain heading without link"), None);
    }
}
