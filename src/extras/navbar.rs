use leptos::html::Div;
use leptos::prelude::*;
use leptos_use::{on_click_outside_with_options, OnClickOutsideOptions};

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

    let _ = on_click_outside_with_options(
        navbar_menu,
        move |_event| set_menu_open.set(false),
        OnClickOutsideOptions::default().ignore(["#navbar_hamburger_menu"]),
    );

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

                // Mobile / tablet hamburger (mirrors ObservatoryNav's right-side site menu button)
                <button
                    id="navbar_hamburger_menu"
                    type="button"
                    aria-label="Toggle menu"
                    aria-haspopup="menu"
                    aria-expanded=move || menu_open.get().to_string()
                    on:click=move |_| set_menu_open.update(|v| *v = !*v)
                    class="flex lg:hidden items-center justify-center w-8 h-8 text-white/85 hover:text-white bg-white/[0.06] hover:bg-white/[0.12] border border-white/15 hover:border-white/30 rounded-lg focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 transition-colors cursor-pointer shrink-0"
                >
                    <svg
                        class="w-4 h-4 transition-transform duration-200"
                        class:rotate-90=move || menu_open.get()
                        fill="none"
                        viewBox="0 0 24 24"
                        stroke="currentColor"
                        stroke-width="2"
                        aria-hidden="true"
                    >
                        <path
                            stroke-linecap="round"
                            stroke-linejoin="round"
                            d="M4 6h16M4 12h16M4 18h16"
                            class:hidden=move || menu_open.get()
                        />
                        <path
                            stroke-linecap="round"
                            stroke-linejoin="round"
                            d="M6 18L18 6M6 6l12 12"
                            class:hidden=move || !menu_open.get()
                        />
                    </svg>
                </button>
            </div>

            // Mobile dropdown
            <div
                node_ref=navbar_menu
                role="menu"
                // Anchored to the navbar (which is sticky, so it is the containing
                // block) rather than the viewport. `fixed top-12` assumed the navbar
                // sat at the very top of the page, so anything above it (the advisory
                // banner) pushed the navbar down and left this menu floating over the
                // banner instead of under the hamburger.
                class="lg:hidden absolute top-full right-3 sm:right-4 mt-2 z-50 w-56 overflow-hidden"
                class:hidden=move || !menu_open.get()
            >
                <div
                    class="bg-[#0d2137] border border-white/15 rounded-xl shadow-2xl ring-1 ring-black/25 p-1.5 animate-slidedown"
                >
                    <a
                        href="/guides"
                        role="menuitem"
                        class="group flex items-center gap-3 px-3 py-2.5 rounded-lg text-[13px] font-medium text-white/85 hover:bg-white/[0.08] hover:text-white focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 transition-colors"
                        on:click=move |_| set_menu_open.set(false)
                    >
                        <svg class="w-4 h-4 text-[#f7931a]/80 group-hover:text-[#f7931a] shrink-0 transition-colors" fill="none" stroke="currentColor" viewBox="0 0 24 24" stroke-width="1.8" aria-hidden="true">
                            <path stroke-linecap="round" stroke-linejoin="round" d="M12 6.253v13m0-13C10.832 5.477 9.246 5 7.5 5S4.168 5.477 3 6.253v13C4.168 18.477 5.754 18 7.5 18s3.332.477 4.5 1.253m0-13C13.168 5.477 14.754 5 16.5 5c1.747 0 3.332.477 4.5 1.253v13C19.832 18.477 18.247 18 16.5 18c-1.746 0-3.332.477-4.5 1.253"/>
                        </svg>
                        <span>"Self-Custody Guides"</span>
                    </a>
                    <a
                        href="/observatory"
                        role="menuitem"
                        class="group flex items-center gap-3 px-3 py-2.5 rounded-lg text-[13px] font-medium text-white/85 hover:bg-white/[0.08] hover:text-white focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 transition-colors"
                        on:click=move |_| set_menu_open.set(false)
                    >
                        <svg class="w-4 h-4 shrink-0" viewBox="0 0 24 24" fill="none" aria-hidden="true">
                            <path d="M12.2 12.6L8 20.2M12.2 12.6L16.4 20.2" stroke="rgba(255,255,255,0.75)" stroke-width="1.8" stroke-linecap="round"/>
                            <path d="M3.2 14.3L5.6 13.2" stroke="#f7931a" stroke-width="2.1" stroke-linecap="round"/>
                            <path d="M5.4 11.7L18.1 5.2L20.1 9.1L7.2 14.6Z" fill="#f7931a"/>
                            <path d="M18.3 4.8L20.5 9.2" stroke="#ffd199" stroke-width="1.4" stroke-linecap="round"/>
                        </svg>
                        <span>"The Observatory"</span>
                    </a>
                    <a
                        href="/faq"
                        role="menuitem"
                        class="group flex items-center gap-3 px-3 py-2.5 rounded-lg text-[13px] font-medium text-white/85 hover:bg-white/[0.08] hover:text-white focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 transition-colors"
                        on:click=move |_| set_menu_open.set(false)
                    >
                        <svg class="w-4 h-4 text-[#f7931a]/80 group-hover:text-[#f7931a] shrink-0 transition-colors" fill="none" stroke="currentColor" viewBox="0 0 24 24" stroke-width="1.8" aria-hidden="true">
                            <path stroke-linecap="round" stroke-linejoin="round" d="M8.228 9c.549-1.165 2.03-2 3.772-2 2.21 0 4 1.343 4 3 0 1.4-1.278 2.575-3.006 2.907-.542.104-.994.54-.994 1.093m0 3h.01M21 12a9 9 0 11-18 0 9 9 0 0118 0z"/>
                        </svg>
                        <span>"Help Desk"</span>
                    </a>
                    <a
                        href="/about"
                        role="menuitem"
                        class="group flex items-center gap-3 px-3 py-2.5 rounded-lg text-[13px] font-medium text-white/85 hover:bg-white/[0.08] hover:text-white focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 transition-colors"
                        on:click=move |_| set_menu_open.set(false)
                    >
                        <svg class="w-4 h-4 text-[#f7931a]/80 group-hover:text-[#f7931a] shrink-0 transition-colors" fill="none" stroke="currentColor" viewBox="0 0 24 24" stroke-width="1.8" aria-hidden="true">
                            <path stroke-linecap="round" stroke-linejoin="round" d="M13 16h-1v-4h-1m1-4h.01M21 12a9 9 0 11-18 0 9 9 0 0118 0z"/>
                        </svg>
                        <span>"About"</span>
                    </a>
                </div>
            </div>
        </nav>
    }
}
