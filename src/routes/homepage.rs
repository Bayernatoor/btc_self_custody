use crate::extras::schema::{static_docs, StaticJsonLd};
use leptos::prelude::*;
use leptos_meta::*;

#[cfg(test)]
mod homepage_tests {
    /// Read back this file so layout and copy invariants test the rendered
    /// markup directly rather than a duplicated mirror.
    const SELF: &str = include_str!("homepage.rs");

    fn markup() -> &'static str {
        let start = SELF
            .rfind("pub fn HomePage()")
            .expect("HomePage component not found");
        &SELF[start..]
    }

    #[test]
    fn hero_leads_with_observatory_and_links_both_pillars() {
        let html = markup();
        let hero_start = html
            .find("aria-label=\"Hero\"")
            .expect("Hero section missing");
        let hero_end = html[hero_start..]
            .find("</section>")
            .expect("Hero section never closes")
            + hero_start;
        let hero = &html[hero_start..hero_end];

        let obs_pos = hero
            .find("href=\"/observatory\"")
            .expect("Hero missing Observatory portal link");
        let guides_pos = hero
            .find("href=\"/guides\"")
            .expect("Hero missing Guides portal link");
        assert!(
            obs_pos < guides_pos,
            "Observatory portal should lead before Guides portal in the hero"
        );
        assert!(
            hero.contains("Be your own bank"),
            "Hero should preserve the 'Be your own bank' headline"
        );
    }

    #[test]
    fn observatory_section_precedes_self_custody_section() {
        let html = markup();
        let obs = html
            .find("aria-label=\"Inside The Observatory\"")
            .expect("Inside The Observatory section missing");
        let guides = html
            .find("aria-label=\"Start With Self-Custody\"")
            .expect("Start With Self-Custody section missing");
        assert!(
            obs < guides,
            "Inside The Observatory should appear before Start With Self-Custody"
        );
    }

    #[test]
    fn no_hardcoded_chart_count_or_emdashes() {
        let html = markup();
        let lower = html.to_ascii_lowercase();
        assert!(
            !lower.contains("77 interactive") && !lower.contains("77 chart"),
            "Homepage should not hardcode a chart count"
        );
        assert!(
            !html.contains('\u{2014}'),
            "Homepage copy should not contain emdashes"
        );
    }

    #[test]
    fn all_four_observatory_rooms_are_linked() {
        let html = markup();
        for needle in [
            "href=\"/observatory/heartbeat\"",
            "href=\"/observatory/charts/network\"",
            "href=\"/observatory/lookout\"",
            "href=\"/observatory/almanac\"",
            "/img/observatory_hero.png",
            "/img/bitcoin_logo.png",
        ] {
            assert!(
                html.contains(needle),
                "Homepage missing expected observatory asset/route: {needle}"
            );
        }
    }

    #[test]
    fn all_four_basic_wallets_and_advisory_are_linked() {
        let html = markup();
        for needle in [
            "/logos/cove.png",
            "/logos/nunchuk.png",
            "/logos/bull.png",
            "/logos/sparrow.png",
            "href=\"/guides/basic\"",
            "href=\"/guides/basic/desktop\"",
            "href=\"/coldcard-migration\"",
        ] {
            assert!(
                html.contains(needle),
                "Homepage missing expected guide asset/route: {needle}"
            );
        }
    }
}

/// Renders the home page of the application.
#[component]
pub fn HomePage() -> impl IntoView {
    view! {
        <Title text="We Hodl BTC - The Bitcoin Observatory & Self-Custody Guides"/>
        <Meta name="description" content="Full-chain Bitcoin analytics, live mempool Heartbeat, and free open-source Bitcoin self-custody guides powered by an archival Bitcoin Core node."/>
        <crate::extras::schema::SocialMeta
            title="We Hodl BTC - The Bitcoin Observatory & Self-Custody Guides"
            description="Full-chain Bitcoin analytics from an archival Bitcoin Core node and free, open-source self-custody guides."
            url="https://www.wehodlbtc.com/"
        />
        <Link rel="canonical" href="https://www.wehodlbtc.com/"/>
        <StaticJsonLd doc=static_docs::SITE/>

        // Hero: Observatory-first split front door with subtle atmospheric light
        <div class="hp-hero-glow">
            <section
                aria-label="Hero"
                class="max-w-7xl mx-auto px-4 sm:px-6 md:px-10 lg:px-8 pt-9 pb-10 sm:pt-16 sm:pb-16 opacity-0 animate-fadeinone"
            >
                <div class="grid md:grid-cols-[1.15fr_0.85fr] items-center gap-6 lg:gap-8 mb-6 sm:mb-10">
                    <div>
                        <h1 class="text-[2.75rem] sm:text-5xl md:text-6xl lg:text-[4.25rem] font-title font-medium tracking-tight leading-[1.03] text-white">
                            "Be your own bank"
                        </h1>
                        <p class="mt-3.5 sm:mt-4 text-[0.92rem] sm:text-base lg:text-[1.05rem] text-white/70 leading-relaxed max-w-2xl text-pretty">
                            "A full-chain Bitcoin Observatory powered by my own archival node, paired with opinionated self-custody guides. Free, open source, with no ads or tracking."
                        </p>
                        // Compact hairline EKG signature on mobile so hero keeps its motif
                        <svg
                            class="md:hidden mt-4 w-56 h-7 pointer-events-none select-none"
                            viewBox="0 0 220 28"
                            fill="none"
                            aria-hidden="true"
                        >
                            <defs>
                                <linearGradient id="hp-ekg-mob-fade" x1="0" y1="0" x2="220" y2="0" gradientUnits="userSpaceOnUse">
                                    <stop offset="0%" stop-color="#f7931a" stop-opacity="0.35"/>
                                    <stop offset="28%" stop-color="#f7931a" stop-opacity="0.72"/>
                                    <stop offset="68%" stop-color="#f7931a" stop-opacity="0.32"/>
                                    <stop offset="100%" stop-color="#f7931a" stop-opacity="0"/>
                                </linearGradient>
                            </defs>
                            <path
                                d="M 1 16 L 34 16 L 40 12 L 45 16 L 52 16 L 56 20 L 62 4 L 68 24 L 73 13 L 78 16 L 106 16 L 111 12 L 116 16 L 130 16 L 134 10 L 138 19 L 142 16 L 218 16"
                                stroke="url(#hp-ekg-mob-fade)"
                                stroke-width="1.4"
                                stroke-linecap="round"
                                stroke-linejoin="round"
                            />
                        </svg>
                    </div>

                    // Subtle architectural EKG watermark on desktop
                    <div
                        class="hidden md:flex items-center justify-end relative h-28 select-none pointer-events-none"
                        aria-hidden="true"
                    >
                        <div
                            class="absolute right-14 w-52 h-20 rounded-full"
                            style="background: radial-gradient(circle, rgba(247,147,26,0.08) 0%, rgba(247,147,26,0) 72%)"
                        ></div>
                        <svg
                            class="w-full max-w-[21rem] h-24"
                            viewBox="0 0 260 80"
                            fill="none"
                        >
                            <defs>
                                <linearGradient id="hp-ekg-fade" x1="0" y1="0" x2="260" y2="0" gradientUnits="userSpaceOnUse">
                                    <stop offset="0%" stop-color="#f7931a" stop-opacity="0"/>
                                    <stop offset="20%" stop-color="#f7931a" stop-opacity="0.30"/>
                                    <stop offset="52%" stop-color="#f7931a" stop-opacity="0.62"/>
                                    <stop offset="82%" stop-color="#f7931a" stop-opacity="0.32"/>
                                    <stop offset="100%" stop-color="#f7931a" stop-opacity="0"/>
                                </linearGradient>
                                <linearGradient id="hp-ekg-base" x1="0" y1="0" x2="260" y2="0" gradientUnits="userSpaceOnUse">
                                    <stop offset="0%" stop-color="#ffffff" stop-opacity="0"/>
                                    <stop offset="28%" stop-color="#ffffff" stop-opacity="0.09"/>
                                    <stop offset="72%" stop-color="#ffffff" stop-opacity="0.09"/>
                                    <stop offset="100%" stop-color="#ffffff" stop-opacity="0"/>
                                </linearGradient>
                                <filter id="hp-ekg-glow" x="-15%" y="-30%" width="130%" height="160%">
                                    <feGaussianBlur stdDeviation="1.6" result="b"/>
                                    <feMerge>
                                        <feMergeNode in="b"/>
                                        <feMergeNode in="SourceGraphic"/>
                                    </feMerge>
                                </filter>
                            </defs>
                            <line
                                x1="8"
                                y1="44"
                                x2="252"
                                y2="44"
                                stroke="url(#hp-ekg-base)"
                                stroke-width="1"
                                stroke-dasharray="2 6"
                            />
                            <path
                                d="M 8 44 L 74 44 L 84 44 L 91 37 L 98 44 L 109 44 L 116 51 L 126 18 L 136 62 L 144 39 L 152 44 L 176 44 L 184 38 L 192 44 L 208 44 L 214 33 L 220 50 L 226 44 L 252 44"
                                stroke="url(#hp-ekg-fade)"
                                stroke-width="1.35"
                                stroke-linecap="round"
                                stroke-linejoin="round"
                                filter="url(#hp-ekg-glow)"
                            />
                        </svg>
                    </div>
                </div>

                // Two equal whole-card front-door portals
                <div class="grid gap-3.5 sm:gap-4 md:grid-cols-2">
                    // Pillar 1: The Bitcoin Observatory (leads on desktop & mobile)
                    <a
                        href="/observatory"
                        class="group relative overflow-hidden rounded-2xl bg-[#0d2137] border border-white/10 hover:border-[#f7931a]/40 p-5 sm:p-7 flex flex-col justify-between gap-5 sm:gap-6 min-h-[10.75rem] sm:min-h-[13.5rem] hover:-translate-y-0.5 hover:shadow-[0_18px_42px_rgba(0,0,0,0.28)] focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 transition-all duration-200"
                    >
                        <div
                            class="absolute inset-y-0 right-0 w-[56%] sm:w-[54%] pointer-events-none overflow-hidden"
                            aria-hidden="true"
                        >
                            <picture>
                                <source srcset="/img/observatory_hero.webp" type="image/webp"/>
                                <img
                                    src="/img/observatory_hero.png"
                                    alt=""
                                    width="1408"
                                    height="768"
                                    fetchpriority="high"
                                    decoding="async"
                                    class="w-full h-full object-cover object-[center_42%] opacity-55 group-hover:opacity-65 transition-opacity duration-200"
                                />
                            </picture>
                            <div
                                class="absolute inset-0"
                                style="background: linear-gradient(90deg, #0d2137 0%, rgba(13,33,55,0.72) 38%, rgba(13,33,55,0.10) 100%)"
                            ></div>
                        </div>
                        <div class="relative z-10">
                            <h2 class="text-[1.4rem] sm:text-[1.75rem] font-title font-semibold tracking-wide text-white leading-[1.12] group-hover:text-[#f4a949] transition-colors">
                                "The Bitcoin Observatory"
                            </h2>
                            <p class="mt-2 sm:mt-2.5 text-[0.84rem] sm:text-sm text-white/70 leading-relaxed max-w-sm text-pretty">
                                "Full-chain history from genesis to the live mempool, read directly from an archival Bitcoin Core node. No third-party APIs."
                            </p>
                        </div>
                        <div class="relative z-10">
                            <span class="inline-flex items-center gap-1.5 text-xs sm:text-sm font-semibold text-[#f7931a] bg-[#f7931a]/10 border border-[#f7931a]/40 group-hover:bg-[#f7931a]/20 group-hover:border-[#f7931a]/65 rounded-lg px-4 py-2 transition-colors">
                                "Enter Observatory \u{2192}"
                            </span>
                        </div>
                    </a>

                    // Pillar 2: Self-Custody Guides (matched dark portal with subtle Bitcoin watermark)
                    <a
                        href="/guides"
                        class="group relative overflow-hidden rounded-2xl bg-[#0d2137] border border-white/10 hover:border-[#f7931a]/40 p-5 sm:p-7 flex flex-col justify-between gap-5 sm:gap-6 min-h-[10.75rem] sm:min-h-[13.5rem] hover:-translate-y-0.5 hover:shadow-[0_18px_42px_rgba(0,0,0,0.28)] focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 transition-all duration-200"
                    >
                        <div
                            class="absolute inset-y-0 right-0 w-[54%] sm:w-[52%] pointer-events-none flex items-center justify-end pr-6 overflow-hidden"
                            aria-hidden="true"
                        >
                            <div
                                class="absolute -right-6 top-1/2 -translate-y-1/2 w-56 h-56 rounded-full"
                                style="background: radial-gradient(circle, rgba(247,147,26,0.16) 0%, rgba(247,147,26,0) 68%)"
                            ></div>
                            <img
                                src="/img/bitcoin_logo.png"
                                alt=""
                                class="w-36 sm:w-40 h-36 sm:h-40 object-contain opacity-[0.14] group-hover:opacity-[0.20] translate-x-4 rotate-[10deg] saturate-[0.85] transition-opacity duration-200"
                            />
                            <div
                                class="absolute inset-0"
                                style="background: linear-gradient(90deg, #0d2137 0%, rgba(13,33,55,0.55) 45%, rgba(13,33,55,0) 100%)"
                            ></div>
                        </div>
                        <div class="relative z-10">
                            <h2 class="text-[1.4rem] sm:text-[1.75rem] font-title font-semibold tracking-wide text-white leading-[1.12] group-hover:text-[#f4a949] transition-colors">
                                "Self-Custody Guides"
                            </h2>
                            <p class="mt-2 sm:mt-2.5 text-[0.84rem] sm:text-sm text-white/70 leading-relaxed max-w-sm text-pretty">
                                "Step-by-step, screenshot-verified walkthroughs for Bitcoin-only, open-source wallets. Create keys, back them up cleanly, and verify recovery."
                            </p>
                        </div>
                        <div class="relative z-10">
                            <span class="inline-flex items-center gap-1.5 text-xs sm:text-sm font-semibold text-[#f7931a] bg-[#f7931a]/10 border border-[#f7931a]/40 group-hover:bg-[#f7931a]/20 group-hover:border-[#f7931a]/65 rounded-lg px-4 py-2 transition-colors">
                                "Start a Guide \u{2192}"
                            </span>
                        </div>
                    </a>
                </div>
            </section>
        </div>

        // Section 2: Inside The Observatory
        <section
            aria-label="Inside The Observatory"
            class="max-w-7xl mx-auto px-4 sm:px-6 md:px-10 lg:px-8 py-10 sm:py-12"
        >
            <div class="flex flex-wrap items-end justify-between gap-4 mb-6">
                <div>
                    <h2 class="text-2xl sm:text-[1.75rem] font-title font-semibold text-white leading-tight">
                        "Inside The Observatory"
                    </h2>
                    <div class="w-11 h-0.5 bg-[#f7931a] mt-2"></div>
                    <p class="mt-2.5 text-sm text-white/55 max-w-xl">
                        "Four ways to inspect the Bitcoin network directly from the chain."
                    </p>
                </div>
                <a
                    href="/observatory"
                    class="text-xs sm:text-sm font-medium text-white/65 hover:text-[#f7931a] focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 rounded transition-colors whitespace-nowrap"
                >
                    "View live Readings \u{2192}"
                </a>
            </div>

            <div class="grid gap-4 sm:grid-cols-2 lg:grid-cols-4">
                <a
                    href="/observatory/heartbeat"
                    class="group flex flex-col gap-2.5 bg-[#0d2137]/80 hover:bg-[#0d2137] border border-white/10 hover:border-[#f7931a]/35 rounded-xl p-5 hover:-translate-y-0.5 hover:shadow-[0_14px_34px_rgba(0,0,0,0.22)] focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 transition-all duration-200 opacity-0 animate-slideup"
                    style="animation-delay: 80ms"
                >
                    <div class="w-9 h-9 rounded-lg bg-[#f7931a]/10 flex items-center justify-center">
                        <svg class="w-4 h-4 text-[#f7931a]" fill="none" stroke="currentColor" viewBox="0 0 24 24" stroke-width="2" aria-hidden="true">
                            <path stroke-linecap="round" stroke-linejoin="round" d="M3 12h4l2.5-6 4 12 2.5-6H21"/>
                        </svg>
                    </div>
                    <h3 class="text-[0.95rem] font-semibold text-white group-hover:text-[#f4a949] transition-colors">
                        "Heartbeat"
                    </h3>
                    <p class="text-[0.82rem] text-white/60 leading-relaxed flex-1">
                        "Live mempool EKG, fee queue, CPFP lineage trees, and RBF replacement timelines."
                    </p>
                    <span class="text-xs font-semibold text-[#f7931a]/85 group-hover:text-[#f7931a] transition-colors mt-1">
                        "Watch live \u{2192}"
                    </span>
                </a>

                <a
                    href="/observatory/charts/network"
                    class="group flex flex-col gap-2.5 bg-[#0d2137]/80 hover:bg-[#0d2137] border border-white/10 hover:border-[#f7931a]/35 rounded-xl p-5 hover:-translate-y-0.5 hover:shadow-[0_14px_34px_rgba(0,0,0,0.22)] focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 transition-all duration-200 opacity-0 animate-slideup"
                    style="animation-delay: 140ms"
                >
                    <div class="w-9 h-9 rounded-lg bg-[#f7931a]/10 flex items-center justify-center">
                        <svg class="w-4 h-4 text-[#f7931a]" fill="none" stroke="currentColor" viewBox="0 0 24 24" stroke-width="2" aria-hidden="true">
                            <path stroke-linecap="round" stroke-linejoin="round" d="M7 12l3-3 3 3 4-4M8 21l4-4 4 4M3 4h18M4 4h16v12a1 1 0 01-1 1H5a1 1 0 01-1-1V4z"/>
                        </svg>
                    </div>
                    <h3 class="text-[0.95rem] font-semibold text-white group-hover:text-[#f4a949] transition-colors">
                        "Interactive Charts"
                    </h3>
                    <p class="text-[0.82rem] text-white/60 leading-relaxed flex-1">
                        "Full-chain history from 2009 across network activity, fees, mining pools, embedded data, and post-quantum exposure."
                    </p>
                    <span class="text-xs font-semibold text-[#f7931a]/85 group-hover:text-[#f7931a] transition-colors mt-1">
                        "Explore charts \u{2192}"
                    </span>
                </a>

                <a
                    href="/observatory/lookout"
                    class="group flex flex-col gap-2.5 bg-[#0d2137]/80 hover:bg-[#0d2137] border border-white/10 hover:border-[#f7931a]/35 rounded-xl p-5 hover:-translate-y-0.5 hover:shadow-[0_14px_34px_rgba(0,0,0,0.22)] focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 transition-all duration-200 opacity-0 animate-slideup"
                    style="animation-delay: 200ms"
                >
                    <div class="w-9 h-9 rounded-lg bg-[#f7931a]/10 flex items-center justify-center">
                        <svg class="w-4 h-4 text-[#f7931a]" fill="none" stroke="currentColor" viewBox="0 0 24 24" stroke-width="2" aria-hidden="true">
                            <path stroke-linecap="round" stroke-linejoin="round" d="M15 12a3 3 0 11-6 0 3 3 0 016 0z"/>
                            <path stroke-linecap="round" stroke-linejoin="round" d="M2.458 12C3.732 7.943 7.523 5 12 5c4.478 0 8.268 2.943 9.542 7-1.274 4.057-5.064 7-9.542 7-4.477 0-8.268-2.943-9.542-7z"/>
                        </svg>
                    </div>
                    <h3 class="text-[0.95rem] font-semibold text-white group-hover:text-[#f4a949] transition-colors">
                        "The Lookout"
                    </h3>
                    <p class="text-[0.82rem] text-white/60 leading-relaxed flex-1">
                        "Notable transactions live and across history: whale moves, dormant coin wakes, fee outliers, and OP_RETURN messages."
                    </p>
                    <span class="text-xs font-semibold text-[#f7931a]/85 group-hover:text-[#f7931a] transition-colors mt-1">
                        "Browse feed \u{2192}"
                    </span>
                </a>

                <a
                    href="/observatory/almanac"
                    class="group flex flex-col gap-2.5 bg-[#0d2137]/80 hover:bg-[#0d2137] border border-white/10 hover:border-[#f7931a]/35 rounded-xl p-5 hover:-translate-y-0.5 hover:shadow-[0_14px_34px_rgba(0,0,0,0.22)] focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 transition-all duration-200 opacity-0 animate-slideup"
                    style="animation-delay: 260ms"
                >
                    <div class="w-9 h-9 rounded-lg bg-[#f7931a]/10 flex items-center justify-center">
                        <svg class="w-4 h-4 text-[#f7931a]" fill="none" stroke="currentColor" viewBox="0 0 24 24" stroke-width="2" aria-hidden="true">
                            <path stroke-linecap="round" stroke-linejoin="round" d="M8 7V3m8 4V3m-9 8h10M5 21h14a2 2 0 002-2V7a2 2 0 00-2-2H5a2 2 0 00-2 2v12a2 2 0 002 2z"/>
                        </svg>
                    </div>
                    <h3 class="text-[0.95rem] font-semibold text-white group-hover:text-[#f4a949] transition-colors">
                        "Almanac"
                    </h3>
                    <p class="text-[0.82rem] text-white/60 leading-relaxed flex-1">
                        "On-this-day chain history for any calendar date: blocks, fees, prices, and milestones from 2009 to today."
                    </p>
                    <span class="text-xs font-semibold text-[#f7931a]/85 group-hover:text-[#f7931a] transition-colors mt-1">
                        "Open calendar \u{2192}"
                    </span>
                </a>
            </div>
        </section>

        // Section 3: Start With Self-Custody
        <section
            aria-label="Start With Self-Custody"
            class="max-w-7xl mx-auto px-4 sm:px-6 md:px-10 lg:px-8 py-10 sm:py-12"
        >
            <div class="flex flex-wrap items-end justify-between gap-4 mb-6">
                <div>
                    <h2 class="text-2xl sm:text-[1.75rem] font-title font-semibold text-white leading-tight">
                        "Start With Self-Custody"
                    </h2>
                    <div class="w-11 h-0.5 bg-[#f7931a] mt-2"></div>
                    <p class="mt-2.5 text-sm text-white/55 max-w-xl">
                        "Four open-source Basic guides. Pick the wallet that fits how you hold or spend."
                    </p>
                </div>
                <a
                    href="/guides"
                    class="text-xs sm:text-sm font-medium text-white/65 hover:text-[#f7931a] focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 rounded transition-colors whitespace-nowrap"
                >
                    "Open guided picker \u{2192}"
                </a>
            </div>

            <div class="grid gap-4 sm:grid-cols-2 lg:grid-cols-4">
                <a
                    href="/guides/basic"
                    class="group flex flex-col gap-3 bg-[#0d2137]/80 hover:bg-[#0d2137] border border-white/10 hover:border-[#f7931a]/35 rounded-xl p-5 hover:-translate-y-0.5 hover:shadow-[0_14px_34px_rgba(0,0,0,0.22)] focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 transition-all duration-200 opacity-0 animate-slideup"
                    style="animation-delay: 80ms"
                >
                    <div class="flex items-center gap-3">
                        <div class="w-10 h-10 rounded-lg bg-white/[0.08] border border-white/10 flex items-center justify-center shrink-0 overflow-hidden">
                            <img src="/logos/cove.png" alt="Cove logo" width="30" height="30" class="w-7 h-7 object-contain rounded" loading="lazy"/>
                        </div>
                        <div class="min-w-0">
                            <h3 class="text-[0.95rem] font-semibold text-white leading-tight group-hover:text-[#f4a949] transition-colors">
                                "Cove"
                            </h3>
                            <div class="text-xs text-white/50 mt-0.5">"iOS \u{b7} Android"</div>
                        </div>
                    </div>
                    <p class="text-[0.82rem] text-white/60 leading-relaxed flex-1">
                        "The wallet to start with. Clean, Bitcoin-only, with optional encrypted cloud backup alongside your written words."
                    </p>
                    <span class="text-xs font-semibold text-[#f7931a]/85 group-hover:text-[#f7931a] transition-colors">
                        "Open guide \u{2192}"
                    </span>
                </a>

                <a
                    href="/guides/basic"
                    class="group flex flex-col gap-3 bg-[#0d2137]/80 hover:bg-[#0d2137] border border-white/10 hover:border-[#f7931a]/35 rounded-xl p-5 hover:-translate-y-0.5 hover:shadow-[0_14px_34px_rgba(0,0,0,0.22)] focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 transition-all duration-200 opacity-0 animate-slideup"
                    style="animation-delay: 140ms"
                >
                    <div class="flex items-center gap-3">
                        <div class="w-10 h-10 rounded-lg bg-white/[0.08] border border-white/10 flex items-center justify-center shrink-0 overflow-hidden">
                            <img src="/logos/nunchuk.png" alt="Nunchuk logo" width="30" height="30" class="w-7 h-7 object-contain rounded" loading="lazy"/>
                        </div>
                        <div class="min-w-0">
                            <h3 class="text-[0.95rem] font-semibold text-white leading-tight group-hover:text-[#f4a949] transition-colors">
                                "Nunchuk"
                            </h3>
                            <div class="text-xs text-white/50 mt-0.5">"iOS \u{b7} Android"</div>
                        </div>
                    </div>
                    <p class="text-[0.82rem] text-white/60 leading-relaxed flex-1">
                        "The wallet you grow into. Start single-key today and keep the same app when you move to hardware or multisig."
                    </p>
                    <span class="text-xs font-semibold text-[#f7931a]/85 group-hover:text-[#f7931a] transition-colors">
                        "Open guide \u{2192}"
                    </span>
                </a>

                <a
                    href="/guides/basic"
                    class="group flex flex-col gap-3 bg-[#0d2137]/80 hover:bg-[#0d2137] border border-white/10 hover:border-[#f7931a]/35 rounded-xl p-5 hover:-translate-y-0.5 hover:shadow-[0_14px_34px_rgba(0,0,0,0.22)] focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 transition-all duration-200 opacity-0 animate-slideup"
                    style="animation-delay: 200ms"
                >
                    <div class="flex items-center gap-3">
                        <div class="w-10 h-10 rounded-lg bg-white/[0.08] border border-white/10 flex items-center justify-center shrink-0 overflow-hidden">
                            <img src="/logos/bull.png" alt="Bull Bitcoin logo" width="30" height="30" class="w-7 h-7 object-contain rounded" loading="lazy"/>
                        </div>
                        <div class="min-w-0">
                            <h3 class="text-[0.95rem] font-semibold text-white leading-tight group-hover:text-[#f4a949] transition-colors">
                                "Bull Bitcoin"
                            </h3>
                            <div class="text-xs text-white/50 mt-0.5">"iOS \u{b7} Android"</div>
                        </div>
                    </div>
                    <p class="text-[0.82rem] text-white/60 leading-relaxed flex-1">
                        "The wallet for spending. Bitcoin and Liquid in one open-source app, with optional integrated buy and sell."
                    </p>
                    <span class="text-xs font-semibold text-[#f7931a]/85 group-hover:text-[#f7931a] transition-colors">
                        "Open guide \u{2192}"
                    </span>
                </a>

                <a
                    href="/guides/basic/desktop"
                    class="group flex flex-col gap-3 bg-[#0d2137]/80 hover:bg-[#0d2137] border border-white/10 hover:border-[#f7931a]/35 rounded-xl p-5 hover:-translate-y-0.5 hover:shadow-[0_14px_34px_rgba(0,0,0,0.22)] focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 transition-all duration-200 opacity-0 animate-slideup"
                    style="animation-delay: 260ms"
                >
                    <div class="flex items-center gap-3">
                        <div class="w-10 h-10 rounded-lg bg-white/[0.08] border border-white/10 flex items-center justify-center shrink-0 overflow-hidden">
                            <img src="/logos/sparrow.png" alt="Sparrow Wallet logo" width="30" height="30" class="w-7 h-7 object-contain rounded" loading="lazy"/>
                        </div>
                        <div class="min-w-0">
                            <h3 class="text-[0.95rem] font-semibold text-white leading-tight group-hover:text-[#f4a949] transition-colors">
                                "Sparrow Wallet"
                            </h3>
                            <div class="text-xs text-white/50 mt-0.5">"Linux \u{b7} macOS \u{b7} Windows"</div>
                        </div>
                    </div>
                    <p class="text-[0.82rem] text-white/60 leading-relaxed flex-1">
                        "The desktop standard. Full coin control, fee visibility, and seamless graduation to hardware signers and your own node."
                    </p>
                    <span class="text-xs font-semibold text-[#f7931a]/85 group-hover:text-[#f7931a] transition-colors">
                        "Open guide \u{2192}"
                    </span>
                </a>
            </div>

            // Single calm rebuilding status row for Hardware & Multisig tiers
            <div class="mt-4 flex flex-wrap items-center justify-between gap-3 sm:gap-4 rounded-xl bg-[#0a1a2e]/45 border border-white/10 px-4 py-3.5">
                <div class="flex flex-wrap sm:flex-nowrap items-center gap-3 flex-1 min-w-[16rem]">
                    <span class="font-title text-[0.65rem] font-semibold uppercase tracking-[0.14em] text-caution-text bg-caution-tint/10 border border-caution-tint/25 rounded-full px-2.5 py-0.5 whitespace-nowrap shrink-0">
                        "Rebuilding"
                    </span>
                    <p class="text-xs sm:text-[0.82rem] text-white/70 leading-relaxed">
                        <strong class="text-white font-semibold">"Hardware Wallet & 2-of-3 Multisig tiers"</strong>
                        " are being rebuilt around multi-vendor hardware after the July 2026 Coldcard RNG disclosure."
                    </p>
                </div>
                <a
                    href="/coldcard-migration"
                    class="text-xs sm:text-[0.82rem] font-medium text-caution-text hover:text-white hover:underline underline-offset-4 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 rounded whitespace-nowrap shrink-0 transition-colors"
                >
                    "Migration advisory \u{2192}"
                </a>
            </div>
        </section>

        // Section 4: Compact editorial ethos strip
        <section
            aria-label="Principles"
            class="max-w-7xl mx-auto px-4 sm:px-6 md:px-10 lg:px-8 pt-6 pb-8 sm:pt-8 sm:pb-12"
        >
            <div class="grid gap-6 md:grid-cols-3 border-t border-white/10 pt-8">
                <div>
                    <h3 class="text-[0.95rem] font-semibold text-white mb-1.5">
                        "Run on my own node"
                    </h3>
                    <p class="text-sm text-white/55 leading-relaxed">
                        "Every block, chart, and mempool view comes straight from an archival Bitcoin Core node, with public methodology."
                    </p>
                </div>
                <div>
                    <h3 class="text-[0.95rem] font-semibold text-white mb-1.5">
                        "Your keys, no middleman"
                    </h3>
                    <p class="text-sm text-white/55 leading-relaxed">
                        "Self-custody removes exchange and custodian risk. Every wallet here is open source, non-custodial, and Bitcoin-only."
                    </p>
                </div>
                <div>
                    <h3 class="text-[0.95rem] font-semibold text-white mb-1.5">
                        "Free and open source"
                    </h3>
                    <p class="text-sm text-white/55 leading-relaxed">
                        "No ads, no affiliate links, no sponsors, and no tracking. Published under GPLv3 by one Bitcoiner."
                    </p>
                </div>
            </div>
        </section>
    }
}
