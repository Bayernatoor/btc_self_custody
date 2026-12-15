//! Global client-side `Cmd+K` / `/` Observatory Jump Bar.
//!
//! 100% client-side WASM with zero backend queries:
//! - Paste a 64-hex TXID -> open TX Detail modal or jump to `/observatory/heartbeat?tx=...`
//! - Type a block height (e.g. `840000`, `#840,000`, `0`) -> open Block Detail modal or Heartbeat
//! - Fuzzy-search all Observatory charts, Archives landmarks, Horizon proposals, and Observatory wings.

use leptos::html::Input;
use leptos::portal::Portal;
use leptos::prelude::*;

use crate::routes::observatory::components::{
    show_block_detail, show_tx_detail,
};
use crate::routes::observatory::helpers::format_number;
use crate::stats::charts::registry::CHARTS;
use crate::stats::hall_of_fame_data::HALL_OF_FAME;
use crate::stats::horizon_data::PROPOSALS;

/// Maximum block height accepted as a direct block lookup (well past #1,000,000
/// while avoiding treating large Unix timestamps or random numbers as heights).
const MAX_DIRECT_BLOCK_HEIGHT: u64 = 2_000_000;

/// Maximum results displayed in the jump list at once.
const MAX_RESULTS: usize = 16;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum JumpKind {
    Action,
    Wing,
    Chart,
    Archive,
    Proposal,
}

impl JumpKind {
    fn badge(self) -> &'static str {
        match self {
            Self::Action => "Direct",
            Self::Wing => "Page",
            Self::Chart => "Chart",
            Self::Archive => "Archive",
            Self::Proposal => "Horizon",
        }
    }

    fn badge_class(self) -> &'static str {
        match self {
            Self::Action => {
                "bg-[#f7931a]/20 text-[#f7931a] border border-[#f7931a]/40"
            }
            Self::Wing => {
                "bg-sky-500/15 text-sky-300 border border-sky-400/25"
            }
            Self::Chart => {
                "bg-emerald-500/15 text-emerald-300 border border-emerald-400/25"
            }
            Self::Archive => {
                "bg-amber-500/15 text-amber-300 border border-amber-400/25"
            }
            Self::Proposal => {
                "bg-violet-500/15 text-violet-300 border border-violet-400/25"
            }
        }
    }
}

#[derive(Clone, PartialEq, Eq, Debug)]
enum JumpAction {
    Navigate(String),
    InspectBlock(u64),
    InspectTx(String),
}

#[derive(Clone, PartialEq, Eq, Debug)]
struct JumpItem {
    kind: JumpKind,
    title: String,
    subtitle: String,
    action: JumpAction,
}

struct StaticWing {
    href: &'static str,
    title: &'static str,
    subtitle: &'static str,
    keywords: &'static str,
}

const WINGS: &[StaticWing] = &[
    StaticWing {
        href: "/observatory",
        title: "Readings",
        subtitle: "Live network overview, recent blocks, difficulty & halving clocks",
        keywords: "home overview dashboard live readings pulse",
    },
    StaticWing {
        href: "/observatory/heartbeat",
        title: "Heartbeat",
        subtitle: "Live mempool & block EKG canvas, X-Ray filters, package inspector",
        keywords: "ekg mempool live stream bricks xray rbf cpfp package",
    },
    StaticWing {
        href: "/observatory/charts/network",
        title: "Network Charts",
        subtitle: "Block size, weight, transactions, SegWit, Taproot, UTXOs & RBF",
        keywords: "charts blocks adoption segwit taproot witness coinjoin utxo",
    },
    StaticWing {
        href: "/observatory/charts/fees",
        title: "Fee Charts",
        subtitle: "Vbyte-weighted fee rates, miner revenue, subsidy & protocol fees",
        keywords: "charts fees sat/vb revenue subsidy percentiles",
    },
    StaticWing {
        href: "/observatory/charts/mining",
        title: "Mining Charts",
        subtitle: "Difficulty adjustments, hashrate, pool dominance & empty blocks",
        keywords: "charts mining pools foundry antpool ocean difficulty hashrate",
    },
    StaticWing {
        href: "/observatory/charts/embedded",
        title: "Embedded Data Charts",
        subtitle: "OP_RETURN, Runes, Ordinals inscriptions, BRC-20, Omni, Counterparty & Stamps",
        keywords: "charts embedded op_return runes inscriptions ordinals brc20 stamps",
    },
    StaticWing {
        href: "/observatory/charts/post-quantum",
        title: "Post-Quantum Exposure",
        subtitle: "Exposed on-chain public keys (P2PK, Bare Multisig, P2TR) & UTXO stock",
        keywords: "charts quantum pq p2pk p2tr pubkey utxo exposure",
    },
    StaticWing {
        href: "/observatory/logbook",
        title: "The Logbook",
        subtitle: "Range-filtered network statistics & clickable all-time extremes",
        keywords: "stats summary records extremes range logbook",
    },
    StaticWing {
        href: "/observatory/almanac",
        title: "The Almanac",
        subtitle: "On This Day in Bitcoin history across every year since 2009",
        keywords: "on this day calendar anniversary history almanac",
    },
    StaticWing {
        href: "/observatory/archives",
        title: "The Archives",
        subtitle: "Searchable landmark Bitcoin blocks & historic transactions",
        keywords: "hall of fame milestones genesis pizza taproot archives",
    },
    StaticWing {
        href: "/observatory/lookout",
        title: "The Lookout",
        subtitle: "Notable transactions: whales, 10y+ dormant coins, PQ spends, OP_RETURN",
        keywords: "whale watch notable dormant non-standard quantum-safe lookout",
    },
    StaticWing {
        href: "/observatory/horizon",
        title: "Horizon",
        subtitle: "Live BIP-9 & BIP-54 signaling, soft-fork history & consensus proposals",
        keywords: "signaling consensus soft fork bip54 ctv op_cat bip360 horizon",
    },
    StaticWing {
        href: "/observatory/learn/post-quantum",
        title: "Post-Quantum & SHRINCS Guide",
        subtitle: "Interactive SHRINCS visual map, WOTS+C, address checker & Dec 2026 proposals",
        keywords: "learn docs guide post-quantum pq shrincs wots p2mr bip360 hashcover delving 3338 p521 tripwire",
    },
    StaticWing {
        href: "/observatory/learn/methodology",
        title: "Data Methodology",
        subtitle: "How The Bitcoin Observatory sources, parses & classifies chain data",
        keywords: "learn docs specification formulas methodology",
    },
    StaticWing {
        href: "/observatory/learn/protocols",
        title: "Embedding Protocols Guide",
        subtitle: "Compare Omni, Counterparty, Stamps, Ordinals, BRC-20 & Runes",
        keywords: "learn docs guide protocols",
    },
];

/// Parse a 64-character ASCII hex TXID (case-insensitive, returns lowercase).
fn parse_direct_txid(input: &str) -> Option<String> {
    let trimmed = input.trim();
    if trimmed.len() == 64 && trimmed.bytes().all(|b| b.is_ascii_hexdigit()) {
        Some(trimmed.to_ascii_lowercase())
    } else {
        None
    }
}

/// Parse a direct block height (`840000`, `#840,000`, `0`) within `0..=MAX_DIRECT_BLOCK_HEIGHT`.
fn parse_direct_height(input: &str) -> Option<u64> {
    let trimmed = input.trim().strip_prefix('#').unwrap_or(input.trim());
    if trimmed.is_empty() {
        return None;
    }
    let cleaned: String =
        trimmed.chars().filter(|&c| c != ',' && c != '_').collect();
    if cleaned.is_empty() || !cleaned.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    cleaned
        .parse::<u64>()
        .ok()
        .filter(|&h| h <= MAX_DIRECT_BLOCK_HEIGHT)
}

/// Ordered subsequence match (classic command-palette fuzzy match).
fn is_subsequence(needle: &str, haystack: &str) -> bool {
    let mut n_iter = needle.chars();
    let Some(mut cur) = n_iter.next() else {
        return true;
    };
    for h in haystack.chars() {
        if h == cur {
            match n_iter.next() {
                Some(next) => cur = next,
                None => return true,
            }
        }
    }
    false
}

/// Score a candidate item against lowercased `query` and its whitespace tokens.
/// Returns `None` if it does not match. Higher scores rank earlier.
fn score_match(
    query: &str,
    tokens: &[&str],
    primary: &str,
    secondary: &str,
) -> Option<u32> {
    let p = primary.to_ascii_lowercase();
    let s = secondary.to_ascii_lowercase();

    if p == query {
        return Some(1_000);
    }
    if p.starts_with(query) {
        return Some(850);
    }
    if p.contains(query) {
        return Some(700);
    }

    // Multi-token AND match across primary + secondary text.
    if tokens.len() > 1 {
        let mut all_ok = true;
        let mut primary_hits = 0u32;
        for tok in tokens {
            if p.contains(tok) {
                primary_hits += 1;
            } else if !s.contains(tok) {
                all_ok = false;
                break;
            }
        }
        if all_ok {
            return Some(520 + primary_hits * 40);
        }
    }

    if s.contains(query) {
        return Some(420);
    }

    // Fallback subsequence match on primary title for short typos/abbreviations
    // (e.g. "pq" -> "Post-Quantum", "mrv" -> "Miner Revenue").
    if query.len() >= 2 && !query.contains(' ') && is_subsequence(query, &p) {
        return Some(260);
    }

    None
}

/// Build the ranked jump list for `raw_query` purely client-side.
fn search_jump_items(raw_query: &str) -> Vec<JumpItem> {
    let trimmed = raw_query.trim();

    // Empty query: show primary Observatory wings + key quick jumps.
    if trimmed.is_empty() {
        return WINGS
            .iter()
            .take(12)
            .map(|w| JumpItem {
                kind: JumpKind::Wing,
                title: w.title.to_string(),
                subtitle: w.subtitle.to_string(),
                action: JumpAction::Navigate(w.href.to_string()),
            })
            .collect();
    }

    let mut direct: Vec<JumpItem> = Vec::new();

    // 1. Direct 64-hex TXID detection.
    if let Some(txid) = parse_direct_txid(trimmed) {
        let short = format!("{}…{}", &txid[..10], &txid[txid.len() - 8..]);
        direct.push(JumpItem {
            kind: JumpKind::Action,
            title: format!("Inspect Transaction {short}"),
            subtitle: "Open full transaction detail modal (inputs, outputs, fees & scripts)".to_string(),
            action: JumpAction::InspectTx(txid.clone()),
        });
        direct.push(JumpItem {
            kind: JumpKind::Action,
            title: format!("Open {short} in Heartbeat"),
            subtitle:
                "Jump to this transaction in the live mempool & block timeline"
                    .to_string(),
            action: JumpAction::Navigate(format!(
                "/observatory/heartbeat?tx={txid}"
            )),
        });
        // Also surface any Archives landmark matching this TXID.
        for entry in HALL_OF_FAME {
            if entry.txid.is_some_and(|t| t.eq_ignore_ascii_case(&txid)) {
                direct.push(JumpItem {
                    kind: JumpKind::Archive,
                    title: entry.title.to_string(),
                    subtitle: format!("{} · {}", entry.date, entry.description),
                    action: JumpAction::Navigate(format!(
                        "/observatory/archives?category=all#{}",
                        entry.slug
                    )),
                });
            }
        }
        return direct;
    }

    // 2. Direct Block Height detection.
    let direct_height = parse_direct_height(trimmed);
    if let Some(height) = direct_height {
        let h_fmt = format_number(height);
        direct.push(JumpItem {
            kind: JumpKind::Action,
            title: format!("Inspect Block #{h_fmt}"),
            subtitle:
                "Open block detail modal (miner, fees, weight, protocols & txs)"
                    .to_string(),
            action: JumpAction::InspectBlock(height),
        });
        direct.push(JumpItem {
            kind: JumpKind::Action,
            title: format!("Jump to Block #{h_fmt} in Heartbeat"),
            subtitle: "Load this block in Heartbeat historical mode"
                .to_string(),
            action: JumpAction::Navigate(format!(
                "/observatory/heartbeat?block={height}"
            )),
        });
    }

    // 3. Fuzzy search across Wings, Charts (77), Archives (77), and Horizon Proposals (9).
    let query = trimmed.to_ascii_lowercase();
    let tokens: Vec<&str> = query.split_whitespace().collect();
    let mut scored: Vec<(u32, JumpItem)> = Vec::new();

    for w in WINGS {
        let sec = format!("{} {}", w.subtitle, w.keywords);
        if let Some(sc) = score_match(&query, &tokens, w.title, &sec) {
            scored.push((
                sc + 40,
                JumpItem {
                    kind: JumpKind::Wing,
                    title: w.title.to_string(),
                    subtitle: w.subtitle.to_string(),
                    action: JumpAction::Navigate(w.href.to_string()),
                },
            ));
        }
    }

    for chart in CHARTS {
        let desc = if !chart.desc_daily.is_empty() {
            chart.desc_daily
        } else {
            chart.desc_per_block
        };
        let sec = format!("{} {} {}", chart.slug, chart.category.label(), desc);
        if let Some(sc) = score_match(&query, &tokens, chart.title, &sec) {
            scored.push((
                sc + 20,
                JumpItem {
                    kind: JumpKind::Chart,
                    title: chart.title.to_string(),
                    subtitle: format!("{} · {}", chart.category.label(), desc),
                    action: JumpAction::Navigate(format!(
                        "/observatory/chart/{}",
                        chart.slug
                    )),
                },
            ));
        }
    }

    for prop in PROPOSALS {
        let primary = format!("{}: {}", prop.bip, prop.title);
        let sec = format!(
            "{} {} {} {}",
            prop.slug, prop.category, prop.status, prop.eli5
        );
        if let Some(sc) = score_match(&query, &tokens, &primary, &sec) {
            scored.push((
                sc + 15,
                JumpItem {
                    kind: JumpKind::Proposal,
                    title: primary,
                    subtitle: format!("{} · {}", prop.status, prop.category),
                    action: JumpAction::Navigate(format!(
                        "/observatory/horizon?tab=proposals#{}",
                        prop.slug
                    )),
                },
            ));
        }
    }

    for entry in HALL_OF_FAME {
        let exact_height_bonus =
            if direct_height.is_some() && entry.block == direct_height {
                Some(920)
            } else {
                None
            };
        let height_str = entry
            .block
            .map(|h| format!("#{h} {}", format_number(h)))
            .unwrap_or_default();
        let sec = format!(
            "{} {} {} {} {}",
            entry.slug,
            entry.date,
            height_str,
            entry.category.label(),
            entry.description
        );
        if let Some(sc) = exact_height_bonus
            .or_else(|| score_match(&query, &tokens, entry.title, &sec))
        {
            let meta_prefix = match entry.block {
                Some(h) => format!("{} · #{}", entry.date, format_number(h)),
                None => entry.date.to_string(),
            };
            scored.push((
                sc,
                JumpItem {
                    kind: JumpKind::Archive,
                    title: entry.title.to_string(),
                    subtitle: format!("{meta_prefix} · {}", entry.description),
                    action: JumpAction::Navigate(format!(
                        "/observatory/archives?category=all#{}",
                        entry.slug
                    )),
                },
            ));
        }
    }

    scored
        .sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.title.cmp(&b.1.title)));

    let remaining = MAX_RESULTS.saturating_sub(direct.len());
    direct.extend(scored.into_iter().take(remaining).map(|(_, item)| item));
    direct
}

/// Global Observatory `Cmd+K` / `/` Jump Bar trigger + portaled command modal.
#[component]
pub fn ObservatoryJumpBar() -> impl IntoView {
    let (open, set_open) = signal(false);
    let (query, set_query) = signal(String::new());
    let (active_idx, set_active_idx) = signal(0usize);
    let input_ref = NodeRef::<Input>::new();
    let location = leptos_router::hooks::use_location();
    let obs_state = expect_context::<super::ObservatoryState>();
    let navigate = StoredValue::new_local(leptos_router::hooks::use_navigate());

    let results = Memo::new(move |_| search_jump_items(&query.get()));

    // Clamp active index whenever results shrink.
    Effect::new(move |_| {
        let len = results.with(|r| r.len());
        let cur = active_idx.get_untracked();
        if len == 0 {
            if cur != 0 {
                set_active_idx.set(0);
            }
        } else if cur >= len {
            set_active_idx.set(0);
        }
    });

    // Focus input and exit browser fullscreen whenever modal opens.
    #[cfg(feature = "hydrate")]
    Effect::new(move |_| {
        if open.get() {
            if let Some(doc) =
                leptos::web_sys::window().and_then(|w| w.document())
            {
                if doc.fullscreen_element().is_some() {
                    doc.exit_fullscreen();
                }
            }
            if let Some(el) = input_ref.get() {
                let _ = el.focus();
                el.select();
            }
        }
    });

    // Global `Cmd+K` / `Ctrl+K` / `/` keyboard shortcut listener.
    #[cfg(feature = "hydrate")]
    {
        use wasm_bindgen::closure::Closure;
        use wasm_bindgen::JsCast;

        let on_keydown =
            Closure::<dyn FnMut(leptos::web_sys::KeyboardEvent)>::new(
                move |e: leptos::web_sys::KeyboardEvent| {
                    let key = e.key();
                    let is_open = open.get_untracked();

                    // Cmd+K / Ctrl+K toggles from anywhere.
                    if (e.meta_key() || e.ctrl_key())
                        && !e.alt_key()
                        && key.eq_ignore_ascii_case("k")
                    {
                        e.prevent_default();
                        e.stop_propagation();
                        if is_open {
                            set_open.set(false);
                        } else {
                            set_query.set(String::new());
                            set_active_idx.set(0);
                            set_open.set(true);
                        }
                        return;
                    }

                    // Escape closes when open.
                    if is_open && key == "Escape" {
                        e.prevent_default();
                        e.stop_propagation();
                        set_open.set(false);
                        return;
                    }

                    // Bare `/` opens when not typing in an input or inside another modal.
                    if !is_open
                        && key == "/"
                        && !e.meta_key()
                        && !e.ctrl_key()
                        && !e.alt_key()
                    {
                        let Some(doc) = leptos::web_sys::window()
                            .and_then(|w| w.document())
                        else {
                            return;
                        };
                        if doc
                            .query_selector(
                                r#"[role="dialog"][aria-modal="true"]"#,
                            )
                            .ok()
                            .flatten()
                            .is_some()
                        {
                            return;
                        }
                        if let Some(active) = doc.active_element() {
                            let tag = active.tag_name().to_ascii_uppercase();
                            if tag == "INPUT"
                                || tag == "TEXTAREA"
                                || tag == "SELECT"
                                || active
                                    .dyn_ref::<leptos::web_sys::HtmlElement>()
                                    .is_some_and(|el| el.is_content_editable())
                            {
                                return;
                            }
                        }
                        e.prevent_default();
                        e.stop_propagation();
                        set_query.set(String::new());
                        set_active_idx.set(0);
                        set_open.set(true);
                    }
                },
            );

        if let Some(win) = leptos::web_sys::window() {
            let _ = win.add_event_listener_with_callback(
                "keydown",
                on_keydown.as_ref().unchecked_ref(),
            );
        }
        let stored_cb = StoredValue::new_local(Some(on_keydown));
        on_cleanup(move || {
            let cb = stored_cb.try_update_value(|s| s.take()).flatten();
            if let (Some(cb), Some(win)) = (cb, leptos::web_sys::window()) {
                let _ = win.remove_event_listener_with_callback(
                    "keydown",
                    cb.as_ref().unchecked_ref(),
                );
            }
        });
    }

    let execute_action = move |action: JumpAction| {
        set_open.set(false);
        set_query.set(String::new());
        set_active_idx.set(0);
        match action {
            JumpAction::Navigate(href) => {
                // If already mounted on Heartbeat and jumping to `?block=` or `?tx=`,
                // trigger the reactive jump signal directly so Heartbeat executes
                // immediately without needing a route remount (even for a repeat block).
                if location.pathname.get_untracked() == "/observatory/heartbeat"
                {
                    if let Some(q) = href
                        .strip_prefix("/observatory/heartbeat?block=")
                        .or_else(|| {
                            href.strip_prefix("/observatory/heartbeat?tx=")
                        })
                    {
                        let next_nonce = obs_state
                            .heartbeat_jump
                            .get_untracked()
                            .map(|(n, _)| n.wrapping_add(1))
                            .unwrap_or(1);
                        obs_state
                            .heartbeat_jump
                            .set(Some((next_nonce, q.to_string())));
                    }
                }
                navigate.with_value(|nav| nav(&href, Default::default()));
            }
            JumpAction::InspectBlock(height) => {
                show_block_detail(height);
            }
            JumpAction::InspectTx(txid) => {
                show_tx_detail(&txid);
            }
        }
    };

    view! {
        // Trigger button in ObservatoryNav
        <button
            id="obs-jump-bar-btn"
            type="button"
            aria-label="Quick jump (Command+K or /)"
            title="Quick jump: paste TXID, block height, or search charts, archives & proposals (⌘K or /)"
            class="inline-flex items-center justify-center gap-1.5 w-8 sm:w-auto h-8 px-0 sm:px-2.5 text-white bg-[#0d2137]/85 hover:bg-[#132d4a] border border-white/25 hover:border-[#f7931a]/70 rounded-lg focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 transition-colors cursor-pointer shrink-0"
            on:click=move |_| {
                set_query.set(String::new());
                set_active_idx.set(0);
                set_open.set(true);
            }
        >
            <svg class="w-3.5 h-3.5 text-white shrink-0" fill="none" stroke="currentColor" viewBox="0 0 24 24" stroke-width="2.2" aria-hidden="true">
                <path stroke-linecap="round" stroke-linejoin="round" d="M21 21l-4.35-4.35M17 11a6 6 0 11-12 0 6 6 0 0112 0z"/>
            </svg>
            <span class="hidden xl:inline text-[11px] font-mono text-white/85 bg-white/[0.10] border border-white/20 rounded px-1 py-0.25 leading-tight">
                "\u{2318}K"
            </span>
        </button>

        // Portaled Command Palette Modal (escapes ObservatoryPage animate-fadeinone stacking context)
        <Portal>
            <Show when=move || open.get()>
                <div
                    class="fixed inset-0 flex items-start justify-center pt-[10vh] sm:pt-[13vh] px-3 sm:px-4 bg-black/70 backdrop-blur-xs"
                    style="z-index: 10050"
                    on:click=move |_| set_open.set(false)
                >
                    <div
                        role="dialog"
                        aria-modal="true"
                        aria-label="Observatory Quick Jump"
                        class="w-full max-w-2xl bg-[#0d2137] border border-white/15 rounded-2xl shadow-2xl ring-1 ring-black/40 overflow-hidden text-white"
                        on:click=move |e| e.stop_propagation()
                    >
                        // Search input row
                        <div class="flex items-center gap-3 px-4 py-3.5 border-b border-white/10 bg-[#0a1a2e]/80">
                            <svg class="w-4 h-4 text-[#f7931a] shrink-0" fill="none" stroke="currentColor" viewBox="0 0 24 24" stroke-width="2" aria-hidden="true">
                                <path stroke-linecap="round" stroke-linejoin="round" d="M21 21l-4.35-4.35M17 11a6 6 0 11-12 0 6 6 0 0112 0z"/>
                            </svg>
                            <input
                                node_ref=input_ref
                                type="text"
                                autocomplete="off"
                                spellcheck="false"
                                placeholder="Search charts, archives, proposals — or paste a TXID / block height"
                                class="w-full bg-transparent text-sm sm:text-[15px] text-white placeholder-white/40 focus:outline-none"
                                prop:value=move || query.get()
                                on:input=move |ev| {
                                    set_query.set(event_target_value(&ev));
                                    set_active_idx.set(0);
                                }
                                on:keydown=move |ev| {
                                    let key = ev.key();
                                    let len = results.with(|r| r.len());
                                    if key == "ArrowDown" {
                                        ev.prevent_default();
                                        if len > 0 {
                                            set_active_idx.update(|i| *i = (*i + 1) % len);
                                        }
                                    } else if key == "ArrowUp" {
                                        ev.prevent_default();
                                        if len > 0 {
                                            set_active_idx.update(|i| {
                                                *i = if *i == 0 { len - 1 } else { *i - 1 };
                                            });
                                        }
                                    } else if key == "Enter" {
                                        ev.prevent_default();
                                        let idx = active_idx.get_untracked();
                                        let chosen = results.with(|r| r.get(idx).map(|item| item.action.clone()));
                                        if let Some(act) = chosen {
                                            execute_action(act);
                                        }
                                    } else if key == "Escape" {
                                        ev.prevent_default();
                                        ev.stop_propagation();
                                        set_open.set(false);
                                    }
                                }
                            />
                            {move || (!query.get().is_empty()).then(move || view! {
                                <button
                                    type="button"
                                    aria-label="Clear search"
                                    class="text-xs text-white/45 hover:text-white px-1.5 py-0.5 rounded hover:bg-white/10 transition-colors cursor-pointer"
                                    on:click=move |_| {
                                        set_query.set(String::new());
                                        set_active_idx.set(0);
                                    }
                                >
                                    "Clear"
                                </button>
                            })}
                            <button
                                type="button"
                                aria-label="Close quick jump"
                                class="text-[11px] font-mono text-white/45 hover:text-white bg-white/[0.06] border border-white/10 rounded px-1.5 py-0.5 cursor-pointer shrink-0"
                                on:click=move |_| set_open.set(false)
                            >
                                "ESC"
                            </button>
                        </div>

                        // Results list
                        <div class="max-h-[60vh] overflow-y-auto divide-y divide-white/[0.05]">
                            {move || {
                                let items = results.get();
                                if items.is_empty() {
                                    return view! {
                                        <div class="px-5 py-10 text-center">
                                            <p class="text-sm text-white/60">"No matching Observatory charts, archives, or proposals."</p>
                                            <p class="text-xs text-white/40 mt-1.5">"Try a block height (e.g. 840000), a 64-char TXID, \"taproot\", \"bip-54\", or \"fee rate\"."</p>
                                        </div>
                                    }.into_any();
                                }
                                view! {
                                    <ul role="listbox" class="py-1.5">
                                        {items.into_iter().enumerate().map(|(idx, item)| {
                                            let action = item.action.clone();
                                            let kind = item.kind;
                                            view! {
                                                <li role="option" aria-selected=move || (active_idx.get() == idx).to_string()>
                                                    <button
                                                        type="button"
                                                        class=move || {
                                                            if active_idx.get() == idx {
                                                                "w-full text-left px-4 py-2.5 flex items-start justify-between gap-3 bg-[#f7931a]/14 border-l-2 border-[#f7931a] transition-colors cursor-pointer"
                                                            } else {
                                                                "w-full text-left px-4 py-2.5 flex items-start justify-between gap-3 border-l-2 border-transparent hover:bg-white/[0.05] transition-colors cursor-pointer"
                                                            }
                                                        }
                                                        on:mouseenter=move |_| set_active_idx.set(idx)
                                                        on:click=move |_| execute_action(action.clone())
                                                    >
                                                        <div class="min-w-0">
                                                            <p class="text-sm font-medium text-white truncate">{item.title}</p>
                                                            <p class="text-xs text-white/55 truncate mt-0.5">{item.subtitle}</p>
                                                        </div>
                                                        <span class=format!("text-[10px] font-mono uppercase tracking-wide px-2 py-0.5 rounded-full shrink-0 mt-0.5 {}", kind.badge_class())>
                                                            {kind.badge()}
                                                        </span>
                                                    </button>
                                                </li>
                                            }
                                        }).collect_view()}
                                    </ul>
                                }.into_any()
                            }}
                        </div>

                        // Footer keyboard legend
                        <div class="px-4 py-2.5 border-t border-white/10 bg-[#0a1a2e]/70 flex flex-wrap items-center justify-between gap-2 text-[11px] text-white/45">
                            <div class="flex items-center gap-3 font-mono">
                                <span>"\u{2191}\u{2193} navigate"</span>
                                <span>"\u{21b5} open"</span>
                                <span>"esc close"</span>
                            </div>
                            <span>{format!("{} charts \u{b7} {} archives \u{b7} {} proposals \u{b7} instant client search", CHARTS.len(), HALL_OF_FAME.len(), PROPOSALS.len())}</span>
                        </div>
                    </div>
                </div>
            </Show>
        </Portal>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_direct_txids_and_block_heights() {
        let tx = "A1".repeat(32);
        assert_eq!(parse_direct_txid(&tx), Some("a1".repeat(32)));
        assert_eq!(parse_direct_txid("not-a-txid"), None);
        assert_eq!(parse_direct_txid(&"a1".repeat(31)), None);

        assert_eq!(parse_direct_height("0"), Some(0));
        assert_eq!(parse_direct_height("840000"), Some(840_000));
        assert_eq!(parse_direct_height("#840,000"), Some(840_000));
        assert_eq!(parse_direct_height("1,000,000"), Some(1_000_000));
        assert_eq!(parse_direct_height("2500000"), None);
        assert_eq!(parse_direct_height("840000a"), None);
    }

    #[test]
    fn search_covers_direct_txid_height_charts_archives_proposals_and_wings() {
        // Direct TXID yields TX modal + Heartbeat jump actions first.
        let tx =
            "4a5e1e4baab89f3a32518a88c31bc87f618f76673e2cc77ab2127b7afdeda33b";
        let tx_res = search_jump_items(tx);
        assert!(matches!(tx_res[0].action, JumpAction::InspectTx(_)));
        assert!(matches!(
            tx_res[1].action,
            JumpAction::Navigate(ref u) if u.starts_with("/observatory/heartbeat?tx=")
        ));

        // Direct block height yields Block modal + Heartbeat jump + matching archive.
        let h_res = search_jump_items("#840,000");
        assert_eq!(h_res[0].action, JumpAction::InspectBlock(840_000));
        assert_eq!(
            h_res[1].action,
            JumpAction::Navigate("/observatory/heartbeat?block=840000".into())
        );

        // Fuzzy search finds Horizon proposals, Archives, Charts, and Wings.
        assert!(search_jump_items("bip-54")
            .iter()
            .any(|i| i.kind == JumpKind::Proposal));
        assert!(search_jump_items("pizza")
            .iter()
            .any(|i| i.kind == JumpKind::Archive));
        assert!(search_jump_items("fee rate")
            .iter()
            .any(|i| i.kind == JumpKind::Chart));
        assert!(search_jump_items("methodology")
            .iter()
            .any(|i| i.kind == JumpKind::Wing));
        assert!(!search_jump_items("").is_empty());
    }
}
