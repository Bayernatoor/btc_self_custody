use leptos::html::Div;
use leptos::prelude::*;

/// Close a popover or dropdown menu when a pointer interaction lands outside
/// `target` while `is_open` is true.
///
/// Replaces `leptos_use::on_click_outside`, whose iOS workaround calls
/// `js_sys::Function::default()` (`new Function("")`) — blocked by our strict
/// CSP (no `'unsafe-eval'`), which aborted WASM hydration on every iOS device.
/// Capture-phase `"pointerdown"` fires natively on iOS Safari without any
/// dummy click-bubbling listener.
pub(crate) fn on_click_outside_when_open(
    target: NodeRef<Div>,
    is_open: ReadSignal<bool>,
    on_outside: impl Fn() + 'static,
) {
    #[cfg(feature = "hydrate")]
    {
        use wasm_bindgen::closure::Closure;
        use wasm_bindgen::JsCast;

        let cb = Closure::<dyn Fn(leptos::web_sys::Event)>::new(
            move |ev: leptos::web_sys::Event| {
                if !is_open.try_get_untracked().unwrap_or(false) {
                    return;
                }
                let Some(el) = target.get_untracked() else {
                    return;
                };
                let el_node: &leptos::web_sys::Node = el.as_ref();
                let inside = ev
                    .target()
                    .and_then(|t| t.dyn_into::<leptos::web_sys::Node>().ok())
                    .is_some_and(|n| el_node.contains(Some(&n)));
                if !inside {
                    on_outside();
                }
            },
        );
        if let Some(doc) = leptos::prelude::window().document() {
            let _ = doc.add_event_listener_with_callback_and_bool(
                "pointerdown",
                cb.as_ref().unchecked_ref(),
                true,
            );
        }
        let holder = StoredValue::new_local(Some(cb));
        on_cleanup(move || {
            let _ = holder.try_update_value(|slot| {
                if let Some(cb) = slot.take() {
                    if let Some(doc) = leptos::prelude::window().document() {
                        let _ = doc
                            .remove_event_listener_with_callback_and_bool(
                                "pointerdown",
                                cb.as_ref().unchecked_ref(),
                                true,
                            );
                    }
                }
            });
        });
    }
    #[cfg(not(feature = "hydrate"))]
    {
        let _ = (target, is_open, on_outside);
    }
}

#[allow(clippy::redundant_closure)]
#[component]
pub fn NavBar() -> impl IntoView {
    let (menu_open, set_menu_open) = signal(false);
    let navbar_menu = NodeRef::<Div>::new();

    // Hide the global marketing navbar inside the Observatory: ObservatoryPage
    // renders its own unified Observatory Mode Top Bar (with the same
    // "We Hodl BTC" home link on the left and a right-aligned site menu
    // popover) so users never face a stacked double-header. `class:hidden`
    // keeps the DOM identical across SSR and hydration.
    let location = leptos_router::hooks::use_location();
    let on_observatory = Signal::derive(move || {
        let p = location.pathname.get();
        p == "/observatory" || p.starts_with("/observatory/")
    });

    on_click_outside_when_open(navbar_menu, menu_open, move || {
        set_menu_open.set(false)
    });

    let nav_links: [(&'static str, &'static str); 4] = [
        ("/guides", "Guides"),
        ("/observatory", "Observatory"),
        ("/faq", "Help Desk"),
        ("/about", "About"),
    ];

    view! {
        <nav
            class="bg-[#123c64] text-white sticky top-0 z-30 w-full border-b border-white/15"
            class:hidden=on_observatory
        >
            <div class="max-w-[1750px] mx-auto px-3 sm:px-4 lg:px-5 xl:px-8 h-14 flex justify-between items-center">
                // Logo (matches ObservatoryNav left anchor so switching routes never shifts it)
                <a
                    href="/"
                    class="font-title text-[15px] sm:text-xl lg:text-lg xl:text-xl font-medium tracking-wide text-white/95 hover:text-[#f7931a] focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 rounded-lg transition-colors leading-none whitespace-nowrap shrink-0"
                >
                    "We Hodl BTC"
                </a>

                // Desktop nav (matches ObservatoryNav underline-tab chrome)
                <div class="hidden lg:flex items-stretch h-14 gap-1 xl:gap-2">
                    {nav_links.into_iter().map(|(href, label)| {
                        let href_str = href.to_string();
                        view! {
                            <a
                                href=href
                                class=move || {
                                    let path = location.pathname.get();
                                    let active = if href_str == "/guides" {
                                        path == "/guides" || path.starts_with("/guide")
                                    } else {
                                        path == href_str || path.starts_with(&format!("{href_str}/"))
                                    };
                                    if active {
                                        "inline-flex items-center px-2.5 xl:px-3 text-sm font-semibold text-[#f7931a] border-b-2 border-[#f7931a] focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 focus-visible:ring-inset transition-colors whitespace-nowrap"
                                    } else {
                                        "inline-flex items-center px-2.5 xl:px-3 text-sm font-medium text-white/75 hover:text-white border-b-2 border-transparent focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 focus-visible:ring-inset transition-colors whitespace-nowrap"
                                    }
                                }
                            >
                                {label}
                            </a>
                        }
                    }).collect::<Vec<_>>()}
                </div>

                // Mobile / tablet hamburger + right-anchored dropdown inside one click-outside root
                <div
                    node_ref=navbar_menu
                    class="relative lg:hidden shrink-0"
                    on:keydown=move |ev: leptos::ev::KeyboardEvent| {
                        if ev.key() == "Escape" && menu_open.get() {
                            set_menu_open.set(false);
                        }
                    }
                >
                    <button
                        id="navbar_hamburger_menu"
                        type="button"
                        aria-label="Toggle menu"
                        aria-haspopup="menu"
                        aria-expanded=move || menu_open.get().to_string()
                        on:click=move |_| set_menu_open.update(|v| *v = !*v)
                        class=move || {
                            if menu_open.get() {
                                "flex items-center justify-center w-10 h-10 -mr-1.5 text-[#f7931a] bg-white/[0.10] rounded-xl focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 transition-colors cursor-pointer shrink-0"
                            } else {
                                "flex items-center justify-center w-10 h-10 -mr-1.5 text-white/85 hover:text-white hover:bg-white/[0.08] rounded-xl focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 transition-colors cursor-pointer shrink-0"
                            }
                        }
                    >
                        <span class="relative w-[18px] h-[14px] pointer-events-none" aria-hidden="true">
                            <span class=move || {
                                if menu_open.get() {
                                    "absolute left-0 top-[6px] w-full h-[1.75px] rounded-full bg-current rotate-45 transition-all duration-200 origin-center"
                                } else {
                                    "absolute left-0 top-0 w-full h-[1.75px] rounded-full bg-current transition-all duration-200 origin-center"
                                }
                            }></span>
                            <span class=move || {
                                if menu_open.get() {
                                    "absolute right-0 top-[6px] w-full h-[1.75px] rounded-full bg-current opacity-0 scale-x-0 transition-all duration-200"
                                } else {
                                    "absolute right-0 top-[6px] w-[13px] h-[1.75px] rounded-full bg-current transition-all duration-200"
                                }
                            }></span>
                            <span class=move || {
                                if menu_open.get() {
                                    "absolute left-0 top-[6px] w-full h-[1.75px] rounded-full bg-current -rotate-45 transition-all duration-200 origin-center"
                                } else {
                                    "absolute left-0 top-[12px] w-full h-[1.75px] rounded-full bg-current transition-all duration-200 origin-center"
                                }
                            }></span>
                        </span>
                    </button>

                    // Mobile dropdown
                    <div
                        role="menu"
                        class="absolute top-full right-0 mt-2.5 z-50 w-72 overflow-hidden"
                        class:hidden=move || !menu_open.get()
                    >
                        <div class="bg-[#0a1a2d]/95 backdrop-blur-md border border-white/15 rounded-2xl shadow-[0_24px_60px_rgba(0,0,0,0.48)] ring-1 ring-white/[0.05] p-2 animate-slidedown">
                            // Primary destinations (Observatory first, matching homepage front door)
                            <div class="space-y-1">
                                <a
                                    href="/observatory"
                                    role="menuitem"
                                    class=move || {
                                        let active = location.pathname.get().starts_with("/observatory");
                                        if active {
                                            "group flex items-center gap-3 px-2.5 py-2.5 rounded-xl bg-[#f7931a]/12 border border-[#f7931a]/30 text-white focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 transition-colors"
                                        } else {
                                            "group flex items-center gap-3 px-2.5 py-2.5 rounded-xl border border-transparent text-white/90 hover:bg-white/[0.07] hover:text-white focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 transition-colors"
                                        }
                                    }
                                    on:click=move |_| set_menu_open.set(false)
                                >
                                    <span class="w-8 h-8 rounded-lg bg-[#f7931a]/12 border border-[#f7931a]/25 flex items-center justify-center shrink-0">
                                        <svg class="w-4 h-4 text-[#f7931a]" fill="none" stroke="currentColor" viewBox="0 0 24 24" stroke-width="2" aria-hidden="true">
                                            <path stroke-linecap="round" stroke-linejoin="round" d="M3 12h4l2.5-6 4 12 2.5-6H21"/>
                                        </svg>
                                    </span>
                                    <span class="min-w-0 flex-1">
                                        <span class="block text-[13.5px] font-semibold leading-tight group-hover:text-[#f4a949] transition-colors">
                                            "The Observatory"
                                        </span>
                                        <span class="block text-[11px] text-white/50 leading-snug mt-0.5">
                                            "Live node telemetry & chain history"
                                        </span>
                                    </span>
                                    <span class="text-xs text-white/30 group-hover:text-[#f7931a] transition-colors shrink-0" aria-hidden="true">
                                        "\u{2192}"
                                    </span>
                                </a>

                                <a
                                    href="/guides"
                                    role="menuitem"
                                    class=move || {
                                        let path = location.pathname.get();
                                        let active = path == "/guides" || path.starts_with("/guide");
                                        if active {
                                            "group flex items-center gap-3 px-2.5 py-2.5 rounded-xl bg-[#f7931a]/12 border border-[#f7931a]/30 text-white focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 transition-colors"
                                        } else {
                                            "group flex items-center gap-3 px-2.5 py-2.5 rounded-xl border border-transparent text-white/90 hover:bg-white/[0.07] hover:text-white focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 transition-colors"
                                        }
                                    }
                                    on:click=move |_| set_menu_open.set(false)
                                >
                                    <span class="w-8 h-8 rounded-lg bg-[#f7931a]/12 border border-[#f7931a]/25 flex items-center justify-center shrink-0">
                                        <svg class="w-4 h-4 text-[#f7931a]" fill="none" stroke="currentColor" viewBox="0 0 24 24" stroke-width="1.9" aria-hidden="true">
                                            <path stroke-linecap="round" stroke-linejoin="round" d="M12 6.253v13m0-13C10.832 5.477 9.246 5 7.5 5S4.168 5.477 3 6.253v13C4.168 18.477 5.754 18 7.5 18s3.332.477 4.5 1.253m0-13C13.168 5.477 14.754 5 16.5 5c1.747 0 3.332.477 4.5 1.253v13C19.832 18.477 18.247 18 16.5 18c-1.746 0-3.332.477-4.5 1.253"/>
                                        </svg>
                                    </span>
                                    <span class="min-w-0 flex-1">
                                        <span class="block text-[13.5px] font-semibold leading-tight group-hover:text-[#f4a949] transition-colors">
                                            "Self-Custody Guides"
                                        </span>
                                        <span class="block text-[11px] text-white/50 leading-snug mt-0.5">
                                            "Step-by-step wallet walkthroughs"
                                        </span>
                                    </span>
                                    <span class="text-xs text-white/30 group-hover:text-[#f7931a] transition-colors shrink-0" aria-hidden="true">
                                        "\u{2192}"
                                    </span>
                                </a>
                            </div>

                            <div class="my-1.5 border-t border-white/10"></div>

                            // Secondary pages (aligned on the same w-8 icon rail as primary rows)
                            <div class="space-y-0.5">
                                <a
                                    href="/faq"
                                    role="menuitem"
                                    class=move || {
                                        let active = location.pathname.get().starts_with("/faq");
                                        if active {
                                            "group flex items-center gap-3 px-2.5 py-2 rounded-xl text-[13px] font-semibold text-[#f7931a] bg-[#f7931a]/10 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 transition-colors"
                                        } else {
                                            "group flex items-center gap-3 px-2.5 py-2 rounded-xl text-[13px] font-medium text-white/80 hover:bg-white/[0.07] hover:text-white focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 transition-colors"
                                        }
                                    }
                                    on:click=move |_| set_menu_open.set(false)
                                >
                                    <span class="w-8 h-8 rounded-lg bg-white/[0.05] border border-white/10 group-hover:bg-[#f7931a]/10 group-hover:border-[#f7931a]/30 flex items-center justify-center shrink-0 transition-colors">
                                        <svg class="w-4 h-4 text-white/60 group-hover:text-[#f7931a] transition-colors" fill="none" stroke="currentColor" viewBox="0 0 24 24" stroke-width="1.8" aria-hidden="true">
                                            <path stroke-linecap="round" stroke-linejoin="round" d="M8.228 9c.549-1.165 2.03-2 3.772-2 2.21 0 4 1.343 4 3 0 1.4-1.278 2.575-3.006 2.907-.542.104-.994.54-.994 1.093m0 3h.01M21 12a9 9 0 11-18 0 9 9 0 0118 0z"/>
                                        </svg>
                                    </span>
                                    <span>"Help Desk"</span>
                                </a>
                                <a
                                    href="/about"
                                    role="menuitem"
                                    class=move || {
                                        let active = location.pathname.get().starts_with("/about");
                                        if active {
                                            "group flex items-center gap-3 px-2.5 py-2 rounded-xl text-[13px] font-semibold text-[#f7931a] bg-[#f7931a]/10 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 transition-colors"
                                        } else {
                                            "group flex items-center gap-3 px-2.5 py-2 rounded-xl text-[13px] font-medium text-white/80 hover:bg-white/[0.07] hover:text-white focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 transition-colors"
                                        }
                                    }
                                    on:click=move |_| set_menu_open.set(false)
                                >
                                    <span class="w-8 h-8 rounded-lg bg-white/[0.05] border border-white/10 group-hover:bg-[#f7931a]/10 group-hover:border-[#f7931a]/30 flex items-center justify-center shrink-0 transition-colors">
                                        <svg class="w-4 h-4 text-white/60 group-hover:text-[#f7931a] transition-colors" fill="none" stroke="currentColor" viewBox="0 0 24 24" stroke-width="1.8" aria-hidden="true">
                                            <path stroke-linecap="round" stroke-linejoin="round" d="M13 16h-1v-4h-1m1-4h.01M21 12a9 9 0 11-18 0 9 9 0 0118 0z"/>
                                        </svg>
                                    </span>
                                    <span>"About"</span>
                                </a>
                            </div>
                        </div>
                    </div>
                </div>
            </div>
        </nav>
    }
}

#[cfg(all(test, feature = "ssr"))]
mod tests {
    use std::path::Path;

    fn collect_rs_files(dir: &Path, out: &mut Vec<std::path::PathBuf>) {
        let entries = std::fs::read_dir(dir).expect("read src dir");
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                collect_rs_files(&path, out);
            } else if path.extension().and_then(|e| e.to_str()) == Some("rs") {
                out.push(path);
            }
        }
    }

    /// Guard against re-introducing `leptos_use::on_click_outside` or
    /// `js_sys::Function::default`/`new_*`, which invoke `new Function("")`
    /// under strict CSP (no `'unsafe-eval'`) and abort WASM hydration on iOS.
    #[test]
    fn no_csp_unsafe_eval_function_constructors_in_src() {
        let src_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut files = Vec::new();
        collect_rs_files(&src_dir, &mut files);
        assert!(!files.is_empty(), "expected Rust sources under src/");

        // Split tokens and labels so this test file itself never false-positives
        // while still guarding production code in `navbar.rs`.
        let forbidden: [(&str, String); 4] = [
            (
                "leptos_use on_click_outside",
                format!("{}{}", "leptos_use::", "on_click_outside"),
            ),
            (
                "js_sys Function default constructor",
                format!("{}{}", "Function::", "default"),
            ),
            (
                "js_sys Function new_no_args constructor",
                format!("{}{}", "Function::", "new_no_args"),
            ),
            (
                "js_sys Function new_with_args constructor",
                format!("{}{}", "Function::", "new_with_args"),
            ),
        ];

        for file in files {
            let content =
                std::fs::read_to_string(&file).expect("read source file");
            for (label, needle) in &forbidden {
                // Skip doc comments so explanatory comments can name the bug.
                let violation =
                    content.lines().enumerate().find(|(_, line)| {
                        let trimmed = line.trim_start();
                        !trimmed.starts_with("//") && trimmed.contains(needle)
                    });
                assert!(
                    violation.is_none(),
                    "{} found in {}:{} — violates strict CSP without 'unsafe-eval' on iOS",
                    label,
                    file.display(),
                    violation.map(|(i, _)| i + 1).unwrap_or(0),
                );
            }
        }
    }
}
