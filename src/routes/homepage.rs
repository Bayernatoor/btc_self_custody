use crate::extras::schema::{static_docs, StaticJsonLd};
use leptos::prelude::*;
use leptos_meta::*;

#[cfg(test)]
mod hero_tests {
    /// This file, read back, so the guard checks the markup that actually
    /// renders rather than a second copy of it.
    const SELF: &str = include_str!("homepage.rs");

    /// The hero's layout is held together by four classes that must all switch
    /// at the same breakpoint, and nothing in the markup says so.
    ///
    /// | class | what it does |
    /// |---|---|
    /// | `grid-cols-2` | splits the section into text and logo |
    /// | `text-left` | stops centring the text once it has its own column |
    /// | `hidden` | hides the inline logo, which only suits one column |
    /// | `flex` | reveals the side logo, which only suits two |
    ///
    /// **There are two Bitcoin logos in the hero.** One sits inside the text
    /// column for the stacked layout, one is the second grid column. Exactly
    /// one may be visible at any width. Move the grid's breakpoint without
    /// moving the other three and you get both at once, or neither, or text
    /// aligned against an empty column.
    ///
    /// That coupling is why the hero was stuck at `lg`: the breakpoint was too
    /// high for the content, but changing it alone did nothing visible,
    /// because the logos went on switching at `lg` by themselves.
    #[test]
    fn the_hero_switches_layout_at_one_breakpoint() {
        let start = SELF
            .find("aria-label=\"Hero\"")
            .expect("hero section not found; the parser, not the markup");
        let end = SELF[start..]
            .find("</section>")
            .expect("hero section never closes")
            + start;
        let hero = &SELF[start..end];

        let prefix_of = |suffix: &str| -> Vec<String> {
            let needle = format!(":{suffix}");
            let mut out: Vec<String> = hero
                .match_indices(&needle)
                .filter_map(|(i, _)| {
                    // the class ends here, so take the word before the colon
                    let before = &hero[..i];
                    let p = before.rsplit([' ', '"']).next()?;
                    // and reject a longer suffix, e.g. `:hidden` inside
                    // `:hidden-foo`, by checking what follows
                    let after = hero[i + needle.len()..].chars().next();
                    match after {
                        Some(c) if c.is_alphanumeric() || c == '-' => None,
                        _ => Some(p.to_string()),
                    }
                })
                .collect();
            out.sort();
            out.dedup();
            out
        };

        let coupled = [
            ("grid-cols-2", "splits the section into two columns"),
            ("text-left", "stops centring the text"),
            ("hidden", "hides the inline logo"),
            ("flex", "reveals the side logo"),
        ];

        let mut seen = Vec::new();
        for (suffix, role) in coupled {
            let prefixes = prefix_of(suffix);
            assert_eq!(
                prefixes.len(),
                1,
                "expected exactly one breakpoint for `{suffix}` ({role}), \
                 found {prefixes:?}. Either the markup changed shape or the \
                 parser broke, and a broken parser must not read as a pass."
            );
            seen.push((suffix, prefixes.into_iter().next().unwrap()));
        }

        let first = &seen[0].1;
        let disagree: Vec<String> = seen
            .iter()
            .filter(|(_, p)| p != first)
            .map(|(s, p)| format!("{p}:{s}"))
            .collect();
        assert!(
            disagree.is_empty(),
            "the hero's layout classes switch at different breakpoints, so \
             there is a width where it is half-stacked: `{}:{}` against {:?}. \
             All four have to move together.",
            first,
            seen[0].0,
            disagree
        );
    }
}

/// Renders the home page of the application.
#[component]
pub fn HomePage() -> impl IntoView {
    view! {
        <Title text="We Hodl BTC - Bitcoin Self-Custody Guides & Live Blockchain Analytics"/>
        <Meta name="description" content="Free Bitcoin self-custody guides for every level, from mobile wallets to desktop. Plus The Bitcoin Observatory: 77 interactive blockchain charts, live mempool Heartbeat, The Lookout, and Horizon powered by an archival Bitcoin Core node."/>
        <crate::extras::schema::SocialMeta
            title="We Hodl BTC — Bitcoin Self-Custody & Blockchain Analytics"
            description="Free Bitcoin self-custody guides and The Bitcoin Observatory: 77 interactive blockchain charts, live mempool Heartbeat, notable transaction archive, and Horizon consensus tracking."
            url="https://www.wehodlbtc.com/"
        />
        <Link rel="canonical" href="https://www.wehodlbtc.com/"/>
        <StaticJsonLd doc=static_docs::SITE/>

        // Hero
        // Two columns from `md`, not `lg`. The left column is a headline that
        // wraps to two lines anyway, a two-line subhead and a button; the right
        // is one logo. That fits well under 1024px, and switching there put the
        // hero and the navbar on the same breakpoint, so a reader at ~1030px
        // lost both to a 110% browser zoom at once.
        //
        // Padding grows with the breakpoint because `max-w-6xl` (1152px) cannot
        // be reached below ~1216px. Between `md` and there the section is
        // viewport-bound, so this padding is the whole gutter between a 5rem
        // headline and the window edge.
        //
        // `mb-20` is for the stacked case specifically. `md:my-24` starts at
        // 768px, so below that the hero had no bottom margin and the only
        // separation from the next section was its own `pt-8`. Stacked, that
        // put the button 32px from the next heading and the two sections read
        // as one block.
        <section aria-label="Hero" class="grid gap-2 mx-auto justify-items-center max-w-5xl mt-14 mb-20 px-6 opacity-0 animate-fadeinone md:grid-cols-2 lg:max-w-6xl md:my-24 md:px-10 lg:px-12">
            <div class="flex flex-col text-center text-white leading-normal md:text-left md:pt-0">
                <h1 class="text-4xl font-title font-normal tracking-tight sm:text-5xl md:text-6xl lg:text-[5rem]">
                    "Be your" <br/> "own bank"
                </h1>
                <div class="md:hidden flex flex-col justify-center pb-8 pt-5">
                    <div class="h-auto w-24 md:w-28 mx-auto">
                        <img src="/img/bitcoin_logo.png" alt="Bitcoin logo" width="112" height="112"/>
                    </div>
                </div>
                <p class="text-sm max-w-xl mb-6 sm:text-base md:text-lg lg:text-xl md:my-8 leading-relaxed">
                    "Opinionated guides that cut through the noise to help you easily self-custody your Bitcoin."
                </p>
                <a href="/guides">
                    <button
                        role="button"
                        class="inline-flex items-center justify-center gap-2 text-sm lg:text-base font-semibold text-[#f7931a] bg-[#f7931a]/10 border border-[#f7931a]/40 rounded-lg py-2.5 lg:py-3 px-6 hover:bg-[#f7931a]/20 hover:border-[#f7931a]/60 hover:-translate-y-px cursor-pointer transition-all duration-200"
                    >
                        <span>"Start Hodling"</span>
                    </button>
                </a>
            </div>
            <div class="hidden md:flex flex-col justify-center">
                <div class="h-auto w-28 md:w-40 lg:w-60 mx-auto">
                    <img src="/img/bitcoin_logo.png" alt="Bitcoin logo" width="208" height="208"/>
                </div>
            </div>
        </section>

        // Why Self-Custody
        <section aria-label="Why self-custody" class="max-w-5xl mx-auto px-6 lg:max-w-6xl pt-8 pb-24 lg:pb-28 lg:px-8">
            <div class="text-center mb-10">
                <h2 class="text-xl sm:text-2xl lg:text-3xl font-title text-white mb-2">"Why Self-Custody?"</h2>
                <div class="w-12 h-0.5 bg-[#f7931a] mx-auto mt-2"></div>
            </div>
            <div class="grid gap-4 md:grid-cols-3">
                <div class="bg-white/5 border border-white/10 rounded-xl p-5 opacity-0 animate-slideup" style="animation-delay: 100ms">
                    <div class="w-9 h-9 rounded-lg bg-[#f7931a]/10 flex items-center justify-center mb-3">
                        <svg class="w-5 h-5 text-[#f7931a]" fill="none" stroke="currentColor" viewBox="0 0 24 24">
                            <path stroke-linecap="round" stroke-linejoin="round" stroke-width="2" d="M12 15v2m-6 4h12a2 2 0 002-2v-6a2 2 0 00-2-2H6a2 2 0 00-2 2v6a2 2 0 002 2zm10-10V7a4 4 0 00-8 0v4h8z"/>
                        </svg>
                    </div>
                    <h3 class="text-base font-semibold text-white mb-1.5">"Your Keys, Your Coins"</h3>
                    <p class="text-sm text-white/60 leading-relaxed">
                        "When you hold your own keys, no exchange, bank, or third party can freeze, seize, or lose your bitcoin. True ownership means true control."
                    </p>
                </div>
                <div class="bg-white/5 border border-white/10 rounded-xl p-5 opacity-0 animate-slideup" style="animation-delay: 200ms">
                    <div class="w-9 h-9 rounded-lg bg-[#f7931a]/10 flex items-center justify-center mb-3">
                        <svg class="w-5 h-5 text-[#f7931a]" fill="none" stroke="currentColor" viewBox="0 0 24 24">
                            <path stroke-linecap="round" stroke-linejoin="round" stroke-width="2" d="M9 12l2 2 4-4m5.618-4.016A11.955 11.955 0 0112 2.944a11.955 11.955 0 01-8.618 3.04A12.02 12.02 0 003 9c0 5.591 3.824 10.29 9 11.622 5.176-1.332 9-6.03 9-11.622 0-1.042-.133-2.052-.382-3.016z"/>
                        </svg>
                    </div>
                    <h3 class="text-base font-semibold text-white mb-1.5">"Eliminate Counterparty Risk"</h3>
                    <p class="text-sm text-white/60 leading-relaxed">
                        "Exchanges get hacked. Companies go bankrupt. Trusted third parties are security holes. Self-custody removes the middleman entirely."
                    </p>
                </div>
                <div class="bg-white/5 border border-white/10 rounded-xl p-5 opacity-0 animate-slideup" style="animation-delay: 300ms">
                    <div class="w-9 h-9 rounded-lg bg-[#f7931a]/10 flex items-center justify-center mb-3">
                        <svg class="w-5 h-5 text-[#f7931a]" fill="none" stroke="currentColor" viewBox="0 0 24 24">
                            <path stroke-linecap="round" stroke-linejoin="round" stroke-width="2" d="M3.055 11H5a2 2 0 012 2v1a2 2 0 002 2 2 2 0 012 2v2.945M8 3.935V5.5A2.5 2.5 0 0010.5 8h.5a2 2 0 012 2 2 2 0 104 0 2 2 0 012-2h1.064M15 20.488V18a2 2 0 012-2h3.064M21 12a9 9 0 11-18 0 9 9 0 0118 0z"/>
                        </svg>
                    </div>
                    <h3 class="text-base font-semibold text-white mb-1.5">"Financial Sovereignty"</h3>
                    <p class="text-sm text-white/60 leading-relaxed">
                        "Send and receive bitcoin anywhere, anytime, without permission. No borders, no business hours, no gatekeepers."
                    </p>
                </div>
            </div>
        </section>

        // Guide levels preview
        <section aria-label="Guide levels" class="max-w-5xl mx-auto px-6 lg:max-w-6xl pb-28 lg:pb-32 lg:px-8">
            <div class="text-center mb-10">
                <h2 class="text-xl sm:text-2xl lg:text-3xl font-title text-white mb-2">"A Guide For Every Level"</h2>
                <div class="w-12 h-0.5 bg-[#f7931a] mx-auto mt-2 mb-4"></div>
                <p class="text-sm sm:text-[0.9rem] text-white/50 max-w-lg mx-auto text-balance">"Whether you're stacking your first sats or securing generational wealth."</p>
            </div>
            <div class="grid gap-4 md:grid-cols-3">
                <a href="/guides" class="block opacity-0 animate-slideup" style="animation-delay: 100ms">
                    <div class="group bg-white/5 border border-white/10 rounded-xl p-5 hover:bg-white/10 hover:border-white/20 hover:scale-[1.02] active:scale-[0.98] transition-all duration-200 h-full">
                        <div class="text-[#f7931a] text-xs font-semibold uppercase tracking-widest mb-2">"Basic"</div>
                        <h3 class="text-base font-semibold text-white mb-1.5 group-hover:text-[#f4a949] transition-colors">"Mobile & Desktop Wallets"</h3>
                        <p class="text-sm text-white/50 leading-relaxed">
                            "Get started with Cove, Nunchuk or Bull Bitcoin on your phone, or Sparrow on a desktop. Generate your keys and take possession of your bitcoin in minutes."
                        </p>
                    </div>
                </a>
                <a href="/guides" class="block opacity-0 animate-slideup" style="animation-delay: 200ms">
                    <div class="group bg-white/5 border border-white/10 rounded-xl p-5 hover:bg-white/10 hover:border-white/20 hover:scale-[1.02] active:scale-[0.98] transition-all duration-200 h-full">
                        <div class="flex items-center gap-2 mb-2">
                            <span class="text-[#f7931a] text-xs font-semibold uppercase tracking-widest">"Intermediate"</span>
                            <span class="text-[0.6rem] font-title uppercase tracking-widest text-[#ffce6b] bg-[#ffce6b]/10 border border-[#ffce6b]/25 rounded-full px-2 py-0.5">
                                "Offline"
                            </span>
                        </div>
                        <h3 class="text-base font-semibold text-white mb-1.5">"Hardware Wallet & Node"</h3>
                        <p class="text-sm text-white/50 leading-relaxed">
                            "Down while I rebuild it. It was built around one vendor, and that turned out to be a mistake."
                        </p>
                    </div>
                </a>
                <a href="/guides" class="block opacity-0 animate-slideup" style="animation-delay: 300ms">
                    <div class="group bg-white/5 border border-white/10 rounded-xl p-5 hover:bg-white/10 hover:border-white/20 hover:scale-[1.02] active:scale-[0.98] transition-all duration-200 h-full">
                        <div class="flex items-center gap-2 mb-2">
                            <span class="text-[#f7931a] text-xs font-semibold uppercase tracking-widest">"Advanced"</span>
                            <span class="text-[0.6rem] font-title uppercase tracking-widest text-[#ffce6b] bg-[#ffce6b]/10 border border-[#ffce6b]/25 rounded-full px-2 py-0.5">
                                "Offline"
                            </span>
                        </div>
                        <h3 class="text-base font-semibold text-white mb-1.5">"Multisig Setup"</h3>
                        <p class="text-sm text-white/50 leading-relaxed">
                            "2-of-3 multisig with multiple signing devices, steel seed backups, and geographic separation. Protect generational wealth."
                        </p>
                    </div>
                </a>
            </div>
        </section>

        // Observatory callout
        <section aria-label="The Bitcoin Observatory" class="max-w-5xl mx-auto px-6 lg:max-w-6xl pb-28 lg:pb-32 lg:px-8">
            <div class="text-center mb-10">
                <h2 class="text-xl sm:text-2xl lg:text-3xl font-title text-white mb-2">"Explore the Blockchain"</h2>
                <div class="w-12 h-0.5 bg-[#f7931a] mx-auto mt-2 mb-4"></div>
                <p class="text-sm sm:text-[0.9rem] text-white/55 max-w-lg mx-auto text-balance">
                    "Live telemetry, historical records, and full-chain analytics from my own Bitcoin Core node."
                </p>
            </div>

            // Split dome hero banner (matches /observatory's split dome branding)
            <a
                href="/observatory"
                class="group block opacity-0 animate-slideup mb-6 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 rounded-2xl"
                style="animation-delay: 100ms"
            >
                <div class="grid grid-cols-1 lg:grid-cols-[1.25fr_0.95fr] lg:min-h-[12.5rem] bg-[#0d2137] border border-white/10 group-hover:border-[#f7931a]/40 rounded-2xl overflow-hidden transition-all duration-200 group-hover:scale-[1.005] active:scale-[0.995]">
                    <div class="order-last lg:order-first -mt-5 lg:mt-0 px-5 pb-5 pt-0 sm:px-7 sm:pb-6 lg:px-8 lg:py-6 flex flex-col justify-center gap-2 relative z-10">
                        <h3 class="text-2xl sm:text-[1.75rem] lg:text-[2rem] font-title font-semibold tracking-wide text-white leading-[1.1] group-hover:text-[#f4a949] transition-colors">
                            "The Bitcoin Observatory"
                        </h3>
                        <p class="text-xs sm:text-sm text-white/70 leading-relaxed max-w-lg text-pretty">
                            "Live network readings, real-time mempool heartbeat, 77 interactive charts from genesis to today, notable transaction tracking, and consensus signaling."
                        </p>
                        <div class="pt-1">
                            <span class="inline-flex items-center gap-1.5 text-xs sm:text-sm font-semibold text-[#f7931a] bg-[#f7931a]/10 border border-[#f7931a]/35 group-hover:bg-[#f7931a]/20 group-hover:border-[#f7931a]/60 rounded-lg px-3.5 py-1.5 transition-colors">
                                "Enter The Observatory \u{2192}"
                            </span>
                        </div>
                    </div>
                    <div class="order-first lg:order-last relative h-[135px] sm:h-[170px] lg:h-auto bg-[#091526] overflow-hidden">
                        <img
                            src="/img/observatory_hero.png"
                            alt="The Bitcoin Observatory dome"
                            class="absolute inset-0 w-full h-full object-cover object-[center_45%]"
                            loading="lazy"
                        />
                        <div
                            class="hidden lg:block absolute inset-0 pointer-events-none"
                            style="background: linear-gradient(90deg, #0d2137 0%, rgba(13,33,55,0.58) 20%, rgba(13,33,55,0) 48%)"
                        ></div>
                        <div
                            class="lg:hidden absolute inset-0 pointer-events-none"
                            style="background: linear-gradient(180deg, rgba(13,33,55,0.06) 0%, rgba(13,33,55,0.48) 62%, #0d2137 100%)"
                        ></div>
                    </div>
                </div>
            </a>

            // Feature cards
            <div class="grid gap-4 sm:grid-cols-2 lg:grid-cols-4">
                <a href="/observatory/heartbeat" class="block opacity-0 animate-slideup" style="animation-delay: 200ms">
                    <div class="group bg-white/5 border border-white/10 rounded-xl p-4 hover:bg-white/10 hover:border-white/20 transition-all duration-200 h-full">
                        <div class="w-8 h-8 rounded-lg bg-[#f7931a]/10 flex items-center justify-center mb-2.5">
                            <svg class="w-4 h-4 text-[#f7931a]" fill="none" stroke="currentColor" viewBox="0 0 24 24" stroke-width="2">
                                <path stroke-linecap="round" stroke-linejoin="round" d="M3 12h4l2.5-6 4 12 2.5-6H21"/>
                            </svg>
                        </div>
                        <h4 class="text-sm font-semibold text-white mb-1 group-hover:text-[#f4a949] transition-colors">"Heartbeat"</h4>
                        <p class="text-xs text-white/65 leading-relaxed">
                            "Live mempool EKG, transaction arrival stream, fee queue, CPFP lineage trees, and RBF replacement timelines."
                        </p>
                    </div>
                </a>
                <a href="/observatory/charts/network" class="block opacity-0 animate-slideup" style="animation-delay: 300ms">
                    <div class="group bg-white/5 border border-white/10 rounded-xl p-4 hover:bg-white/10 hover:border-white/20 transition-all duration-200 h-full">
                        <div class="w-8 h-8 rounded-lg bg-[#f7931a]/10 flex items-center justify-center mb-2.5">
                            <svg class="w-4 h-4 text-[#f7931a]" fill="none" stroke="currentColor" viewBox="0 0 24 24" stroke-width="2">
                                <path stroke-linecap="round" stroke-linejoin="round" d="M7 12l3-3 3 3 4-4M8 21l4-4 4 4M3 4h18M4 4h16v12a1 1 0 01-1 1H5a1 1 0 01-1-1V4z"/>
                            </svg>
                        </div>
                        <h4 class="text-sm font-semibold text-white mb-1 group-hover:text-[#f4a949] transition-colors">"77 Charts"</h4>
                        <p class="text-xs text-white/65 leading-relaxed">
                            "Full-chain history from 2009 across network metrics, fees, mining pools, embedded data, and post-quantum exposure."
                        </p>
                    </div>
                </a>
                <a href="/observatory/lookout" class="block opacity-0 animate-slideup" style="animation-delay: 400ms">
                    <div class="group bg-white/5 border border-white/10 rounded-xl p-4 hover:bg-white/10 hover:border-white/20 transition-all duration-200 h-full">
                        <div class="w-8 h-8 rounded-lg bg-[#f7931a]/10 flex items-center justify-center mb-2.5">
                            <svg class="w-4 h-4 text-[#f7931a]" fill="none" stroke="currentColor" viewBox="0 0 24 24" stroke-width="2">
                                <path stroke-linecap="round" stroke-linejoin="round" d="M15 12a3 3 0 11-6 0 3 3 0 016 0z"/>
                                <path stroke-linecap="round" stroke-linejoin="round" d="M2.458 12C3.732 7.943 7.523 5 12 5c4.478 0 8.268 2.943 9.542 7-1.274 4.057-5.064 7-9.542 7-4.477 0-8.268-2.943-9.542-7z"/>
                            </svg>
                        </div>
                        <h4 class="text-sm font-semibold text-white mb-1 group-hover:text-[#f4a949] transition-colors">"The Lookout"</h4>
                        <p class="text-xs text-white/65 leading-relaxed">
                            "Notable on-chain transactions in real time and across history: whale moves, fee outliers, inscriptions, and OP_RETURN messages."
                        </p>
                    </div>
                </a>
                <a href="/observatory/horizon" class="block opacity-0 animate-slideup" style="animation-delay: 500ms">
                    <div class="group bg-white/5 border border-white/10 rounded-xl p-4 hover:bg-white/10 hover:border-white/20 transition-all duration-200 h-full">
                        <div class="w-8 h-8 rounded-lg bg-[#f7931a]/10 flex items-center justify-center mb-2.5">
                            <svg class="w-4 h-4 text-[#f7931a]" fill="none" stroke="currentColor" viewBox="0 0 24 24" stroke-width="2">
                                <path stroke-linecap="round" stroke-linejoin="round" d="M9 12l2 2 4-4m6 2a9 9 0 11-18 0 9 9 0 0118 0z"/>
                            </svg>
                        </div>
                        <h4 class="text-sm font-semibold text-white mb-1 group-hover:text-[#f4a949] transition-colors">"Horizon"</h4>
                        <p class="text-xs text-white/65 leading-relaxed">
                            "Active consensus proposals, live BIP signaling telemetry, and historical soft-fork activation curves."
                        </p>
                    </div>
                </a>
            </div>

            // Secondary Observatory destinations
            <div class="mt-5 flex flex-wrap items-center justify-center gap-x-4 gap-y-1.5 text-xs text-white/50">
                <span>"Also inside:"</span>
                <a href="/observatory" class="text-white/70 hover:text-[#f7931a] transition-colors">"Live Readings"</a>
                <span aria-hidden="true">"\u{b7}"</span>
                <a href="/observatory/logbook" class="text-white/70 hover:text-[#f7931a] transition-colors">"Logbook"</a>
                <span aria-hidden="true">"\u{b7}"</span>
                <a href="/observatory/almanac" class="text-white/70 hover:text-[#f7931a] transition-colors">"Almanac"</a>
                <span aria-hidden="true">"\u{b7}"</span>
                <a href="/observatory/archives" class="text-white/70 hover:text-[#f7931a] transition-colors">"The Archives"</a>
            </div>
        </section>
    }
}
