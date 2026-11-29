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
                <p class="text-sm sm:text-[0.9rem] text-white/50 max-w-lg mx-auto">"Whether you're stacking your first sats or securing generational wealth."</p>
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
                <p class="text-sm sm:text-[0.9rem] text-white/50 max-w-lg mx-auto">"Live analytics from a self-hosted full Bitcoin node with full transaction index."</p>
            </div>

            // Hero banner
            <a href="/observatory" class="block opacity-0 animate-slideup" style="animation-delay: 100ms">
                <div class="group relative rounded-2xl overflow-hidden mb-6 hover:scale-[1.01] active:scale-[0.99] transition-transform duration-200">
                    <img
                        src="/img/observatory_hero.png"
                        alt="The Bitcoin Observatory"
                        class="w-full h-[140px] sm:h-[180px] lg:h-[220px] object-cover object-center"
                        loading="lazy"
                    />
                    <div class="absolute inset-0 bg-gradient-to-t from-[#123c64] via-[#123c64]/50 to-transparent"></div>
                    // items-center centres each child box but not the text inside it, so the
                    // subtitle needs text-center. px-6 keeps both lines off the card edge.
                    <div class="absolute inset-0 flex flex-col items-center justify-end px-6 pb-4 text-center sm:pb-6">
                        <h3 class="text-lg sm:text-xl lg:text-2xl font-title text-white mb-1 drop-shadow-lg group-hover:text-[#f4a949] transition-colors">"The Bitcoin Observatory"</h3>
                        // max-w-xs wraps to two lines on mobile; text-balance keeps them even.
                        <p class="text-xs sm:text-sm text-white/70 drop-shadow max-w-xs text-balance sm:max-w-none">
                            "77 interactive charts, live mempool Heartbeat, The Lookout, and Horizon consensus tracking"
                        </p>
                    </div>
                </div>
            </a>

            // Feature cards
            <div class="grid gap-4 sm:grid-cols-2 lg:grid-cols-4">
                <a href="/observatory" class="block opacity-0 animate-slideup" style="animation-delay: 200ms">
                    <div class="group bg-white/5 border border-white/10 rounded-xl p-4 hover:bg-white/10 hover:border-white/20 transition-all duration-200 h-full">
                        <div class="w-8 h-8 rounded-lg bg-[#f7931a]/10 flex items-center justify-center mb-2.5">
                            <svg class="w-4 h-4 text-[#f7931a]" fill="none" stroke="currentColor" viewBox="0 0 24 24" stroke-width="2">
                                <path stroke-linecap="round" stroke-linejoin="round" d="M13 10V3L4 14h7v7l9-11h-7z"/>
                            </svg>
                        </div>
                        <h4 class="text-sm font-semibold text-white mb-1 group-hover:text-[#f4a949] transition-colors">"Live Readings"</h4>
                        <p class="text-xs text-white/40 leading-relaxed">"Real-time block height, difficulty, mempool, hashrate, and halving countdown."</p>
                    </div>
                </a>
                <a href="/observatory/charts/network" class="block opacity-0 animate-slideup" style="animation-delay: 300ms">
                    <div class="group bg-white/5 border border-white/10 rounded-xl p-4 hover:bg-white/10 hover:border-white/20 transition-all duration-200 h-full">
                        <div class="w-8 h-8 rounded-lg bg-[#f7931a]/10 flex items-center justify-center mb-2.5">
                            <svg class="w-4 h-4 text-[#f7931a]" fill="none" stroke="currentColor" viewBox="0 0 24 24" stroke-width="2">
                                <path stroke-linecap="round" stroke-linejoin="round" d="M7 12l3-3 3 3 4-4M8 21l4-4 4 4M3 4h18M4 4h16v12a1 1 0 01-1 1H5a1 1 0 01-1-1V4z"/>
                            </svg>
                        </div>
                        <h4 class="text-sm font-semibold text-white mb-1 group-hover:text-[#f4a949] transition-colors">"50+ Charts"</h4>
                        <p class="text-xs text-white/40 leading-relaxed">"Block metrics, fee analysis, SegWit and Taproot adoption, mining pools, and transaction trends."</p>
                    </div>
                </a>
                <a href="/observatory/charts/embedded" class="block opacity-0 animate-slideup" style="animation-delay: 400ms">
                    <div class="group bg-white/5 border border-white/10 rounded-xl p-4 hover:bg-white/10 hover:border-white/20 transition-all duration-200 h-full">
                        <div class="w-8 h-8 rounded-lg bg-[#f7931a]/10 flex items-center justify-center mb-2.5">
                            <svg class="w-4 h-4 text-[#f7931a]" fill="none" stroke="currentColor" viewBox="0 0 24 24" stroke-width="2">
                                <path stroke-linecap="round" stroke-linejoin="round" d="M4 7v10c0 2.21 3.582 4 8 4s8-1.79 8-4V7M4 7c0 2.21 3.582 4 8 4s8-1.79 8-4M4 7c0-2.21 3.582-4 8-4s8 1.79 8 4"/>
                            </svg>
                        </div>
                        <h4 class="text-sm font-semibold text-white mb-1 group-hover:text-[#f4a949] transition-colors">"Embedded Data"</h4>
                        <p class="text-xs text-white/40 leading-relaxed">"Runes, Ordinals, BRC-20, OP_RETURN protocols, inscription fees, and miner coinbase messages."</p>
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
                        <p class="text-xs text-white/65 leading-relaxed">"Consensus proposals, live BIP signaling telemetry, and historical soft-fork activation curves."</p>
                    </div>
                </a>
            </div>
        </section>
    }
}
