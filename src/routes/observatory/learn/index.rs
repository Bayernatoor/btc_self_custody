//! Learn index page: hub linking to all educational articles.
//! Route: /observatory/learn

use leptos::prelude::*;
use leptos_meta::*;

struct Article {
    title: &'static str,
    description: &'static str,
    href: &'static str,
    icon: &'static str,
}

/// Rendered in declaration order. Post-Quantum & SHRINCS leads while the
/// December 2026 cryptography upgrade debate is active, followed by Data
/// Methodology and the Protocol Guide.
const ARTICLES: &[Article] = &[
    Article {
        title: "Post-Quantum Bitcoin & SHRINCS",
        description: "Interactive 9-topic technical reference covering the Nov-Dec 2026 upgrade timeline, BIP-363 SHRINCS hash-based signatures and WOTS+C, what each Bitcoin address format exposes on chain, SegWit witness-discount block-space math, Waystone (#3789) vs. Hashstone (#3835) vs. Hashcover, and 25 primary reading links across perspectives.",
        href: "/observatory/learn/post-quantum",
        icon: r#"<path stroke-linecap="round" stroke-linejoin="round" d="M9 12.75 11.25 15 15 9.75m-3-7.036A11.959 11.959 0 0 1 3.598 6 11.99 11.99 0 0 0 3 9.749c0 5.592 3.824 10.29 9 11.623 5.176-1.332 9-6.03 9-11.622 0-1.31-.21-2.571-.598-3.751h-.152c-3.196 0-6.1-1.248-8.25-3.285Z"/>"#,
    },
    Article {
        title: "Data Methodology",
        description: "Technical specification of how The Bitcoin Observatory sources raw Bitcoin Core data, computes vbyte-weighted fees, classifies scripts and embedded protocols, runs Lookout v3 forensics, and tracks Post-Quantum UTXO exposure.",
        href: "/observatory/learn/methodology",
        icon: r#"<path stroke-linecap="round" stroke-linejoin="round" d="M9.75 3.104v5.714a2.25 2.25 0 0 1-.659 1.591L5 14.5M9.75 3.104c-.251.023-.501.05-.75.082m.75-.082a24.301 24.301 0 0 1 4.5 0m0 0v5.714c0 .597.237 1.17.659 1.591L19.8 15.3M14.25 3.104c.251.023.501.05.75.082M19.8 15.3l-1.57.393A9.065 9.065 0 0 1 12 15a9.065 9.065 0 0 0-6.23.693L5 14.5m14.8.8 1.402 1.402c1.232 1.232.65 3.318-1.067 3.611A48.309 48.309 0 0 1 12 21c-2.773 0-5.491-.235-8.135-.687-1.718-.293-2.3-2.379-1.067-3.61L5 14.5"/>"#,
    },
    Article {
        title: "Protocol Guide",
        description: "Technical comparison of Bitcoin data embedding protocols: Omni Layer, Counterparty, Ordinals, BRC-20, Bitcoin Stamps / SRC-20, and Runes, covering encoding rules, weight costs, and UTXO impact.",
        href: "/observatory/learn/protocols",
        icon: r#"<path stroke-linecap="round" stroke-linejoin="round" d="M19.5 14.25v-2.625a3.375 3.375 0 0 0-3.375-3.375h-1.5A1.125 1.125 0 0 1 13.5 7.125v-1.5a3.375 3.375 0 0 0-3.375-3.375H8.25m0 12.75h7.5m-7.5 3H12M10.5 2.25H5.625c-.621 0-1.125.504-1.125 1.125v17.25c0 .621.504 1.125 1.125 1.125h12.75c.621 0 1.125-.504 1.125-1.125V11.25a9 9 0 0 0-9-9Z"/>"#,
    },
];

#[component]
pub fn LearnIndexPage() -> impl IntoView {
    view! {
        <Title text="Observatory Learn: Bitcoin Research & Guides | We Hodl BTC"/>
        <Meta name="description" content="Technical Bitcoin guides and interactive references: post-quantum security and SHRINCS, embedding protocol specs, and Observatory methodology."/>
        <crate::extras::schema::SocialMeta
            title="Observatory Learn: Bitcoin Research & Guides | We Hodl BTC"
            description="Educational technical guides on Bitcoin post-quantum signatures (SHRINCS, P2MR), embedding protocols, and Observatory data methodology."
            url="https://www.wehodlbtc.com/observatory/learn"
            image="https://www.wehodlbtc.com/api/stats/og/page/learn.png"
        />
        <Link rel="canonical" href="https://www.wehodlbtc.com/observatory/learn"/>
        <crate::extras::schema::StaticJsonLd doc=crate::extras::schema::static_docs::LEARN/>
        <crate::extras::schema::JsonLd data=crate::extras::schema::observatory_breadcrumbs(&[("Learn", "")])/>

        <crate::routes::observatory::shared::ObservatoryPageHeader
            title="Learn"
            description="Educational articles about Bitcoin data analysis and the methodology behind the observatory"
        />

        <div class="space-y-8 pb-16">
            <div class="grid gap-4 lg:grid-cols-3">
                {ARTICLES.iter().map(|article| {
                    view! {
                        <a
                            href=article.href
                            class="block bg-[#0d2137] border border-white/10 rounded-2xl p-4 sm:p-6 hover:border-[#f7931a]/45 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 transition-colors group h-full"
                        >
                            <div class="flex items-start gap-3.5 sm:gap-4">
                                <div class="w-10 h-10 rounded-lg bg-[#f7931a]/10 flex items-center justify-center shrink-0 group-hover:bg-[#f7931a]/20 transition-colors">
                                    <svg class="w-5 h-5 text-[#f7931a]" fill="none" stroke="currentColor" viewBox="0 0 24 24" stroke-width="1.5" inner_html=article.icon></svg>
                                </div>
                                <div>
                                    <h2 class="text-base sm:text-lg text-white font-semibold group-hover:text-[#f7931a] transition-colors">
                                        {article.title}
                                    </h2>
                                    <p class="text-xs sm:text-sm text-white/75 mt-1 leading-relaxed">
                                        {article.description}
                                    </p>
                                </div>
                            </div>
                        </a>
                    }
                }).collect::<Vec<_>>()}
            </div>

            <div class="pt-4 border-t border-white/10">
                <h2 class="text-xs font-semibold uppercase tracking-widest text-[#a3b5c7] mb-3">
                    "Practical Self-Custody"
                </h2>
                <div class="grid gap-4 sm:grid-cols-2">
                    <a
                        href="/guides"
                        class="block bg-[#0d2137] border border-white/10 rounded-2xl p-4 sm:p-5 hover:border-[#f7931a]/45 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 transition-colors group"
                    >
                        <h3 class="text-sm sm:text-base text-white font-semibold group-hover:text-[#f7931a] transition-colors">
                            "Self-Custody Guides \u{2192}"
                        </h3>
                        <p class="text-xs sm:text-sm text-white/70 mt-1 leading-relaxed">
                            "Step-by-step walkthroughs for Bitcoin-only mobile and desktop wallets, backups, and fee control."
                        </p>
                    </a>
                    <a
                        href="/faq"
                        class="block bg-[#0d2137] border border-white/10 rounded-2xl p-4 sm:p-5 hover:border-[#f7931a]/45 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 transition-colors group"
                    >
                        <h3 class="text-sm sm:text-base text-white font-semibold group-hover:text-[#f7931a] transition-colors">
                            "The Bitcoin Help Desk (FAQ) \u{2192}"
                        </h3>
                        <p class="text-xs sm:text-sm text-white/70 mt-1 leading-relaxed">
                            "Plain-English answers on seed phrases, address types, UTXOs, fees, RBF, and running a node."
                        </p>
                    </a>
                </div>
            </div>
        </div>
    }
}
