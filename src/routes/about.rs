use leptos::prelude::*;
use leptos_meta::*;

/// Lightning Address for donations. Offered as both a `lightning:` link, a
/// scannable LUD-06 LNURL-pay QR (`/img/lightning_qr.png`), and a one-click copy.
const LIGHTNING_ADDRESS: &str = "bayer@primal.net";

/// BIP-352 Silent Payment donation address. Clicking copies the address rather
/// than firing a URI scheme, and pairs with `/img/silent_payment_qr.png`.
const SILENT_PAYMENT_ADDRESS: &str = "sp1qqwg9sgfvqw6u9ppjl5kkuxpxlzrhcyvvyfguut2ejnfqld4xneuazq6wzcqqxyv9wpku8l322s59p6xgr4sqpys2078f5lrtk736yj02dg9sv0v7";

/// BIP-47 payment code behind the PayNym (`+questionablebrother85`). Offered
/// alongside the friendly handle because the handle depends on paynym.rs,
/// whereas the raw payment code and QR (`/img/paynym_qr.png`) work directly in
/// any BIP-47 wallet with no server involved.
const PAYNYM_HANDLE: &str = "+questionablebrother85";
#[allow(dead_code)] // only read inside the hydrate clipboard handler
const PAYNYM_CODE: &str = "PM8TJVCNSQmaTZddhwNYhbdNXcxGqY8fPCC7Sab6SZDa9nar1z5JBaSMKtTLTeNHsjVyRocXgH35jCxs6roFMChDKTUTXatjud4XGvewzJcS1Gg5ogSS";

/// Renders the About page of the application.
#[allow(unused_variables)] // clipboard setters only used in the hydrate feature
#[component]
pub fn AboutPage() -> impl IntoView {
    let (ln_copied, set_ln_copied) = signal(false);
    let (sp_copied, set_sp_copied) = signal(false);
    let (pn_copied, set_pn_copied) = signal(false);

    view! {
        <Title text="About We Hodl BTC | Bitcoin Observatory & Guides"/>
        <Meta name="description" content="We Hodl BTC is an open-source Bitcoin education project: free self-custody guides and The Bitcoin Observatory powered by an archival node."/>
        <crate::extras::schema::SocialMeta
            title="About We Hodl BTC | Bitcoin Observatory & Guides"
            description="We Hodl BTC is an open-source Bitcoin education project: free self-custody guides and The Bitcoin Observatory powered by an archival node."
            url="https://www.wehodlbtc.com/about"
        />
        <Link rel="canonical" href="https://www.wehodlbtc.com/about"/>
        <crate::extras::schema::StaticJsonLd doc=crate::extras::schema::static_docs::ABOUT/>
        <div class="max-w-5xl mx-auto mt-14 mb-24 px-6 opacity-0 animate-fadeinone lg:max-w-6xl lg:px-8 md:my-24">

            // Header (matches FAQ / Home styling)
            <header class="text-center mb-12">
                <h1 class="text-3xl text-[#f7931a] font-semibold leading-tight font-title lg:text-4xl">
                    "We Hodl BTC"
                </h1>
                <div class="w-16 h-0.5 bg-[#f7931a] mx-auto mt-3 mb-5"></div>
                <p class="text-base text-white/80 max-w-2xl mx-auto leading-relaxed lg:text-lg">
                    "We Hodl BTC is a free, open-source Bitcoin education project. From step-by-step self-custody guides to live mempool telemetry and full-chain charts powered by my own archival node, everything here is built to help you understand Bitcoin and verify it for yourself."
                </p>
            </header>

            // Row 1: About + Contribute (equal-height 2-column row)
            <div class="grid gap-5 md:grid-cols-2 mb-5">

                // About card
                <div class="bg-white/5 border border-white/10 rounded-xl p-6 flex flex-col justify-between gap-5 h-full">
                    <div>
                        <h2 class="text-base text-[#f7931a] font-semibold mb-3">"About"</h2>
                        <p class="text-sm text-white/75 lg:text-[0.95rem] leading-relaxed">
                            "I go by Bayer. I'm a Bitcoiner who believes bitcoin is the most significant discovery of our time. In a world conditioned to spend endlessly, bitcoin rewards those who embrace saving. It fosters low time preference and incentivizes long-term thinking."
                        </p>
                    </div>
                    <div class="grid gap-2 sm:grid-cols-3 text-sm">
                        <a
                            class="flex items-center justify-between px-3.5 py-2.5 rounded-xl bg-white/[0.04] border border-white/10 text-white/80 hover:text-white hover:bg-white/10 hover:border-white/20 transition-all duration-200"
                            href="/docs/public_key.asc"
                            target="_blank"
                            rel="noopener noreferrer"
                        >
                            <span class="inline-flex items-center gap-2">
                                <svg class="w-4 h-4 text-[#f7931a] shrink-0" fill="none" stroke="currentColor" viewBox="0 0 24 24">
                                    <path stroke-linecap="round" stroke-linejoin="round" stroke-width="2" d="M12 15v2m-6 4h12a2 2 0 002-2v-6a2 2 0 00-2-2H6a2 2 0 00-2 2v6a2 2 0 002 2zm10-10V7a4 4 0 00-8 0v4h8z"/>
                                </svg>
                                "PGP Key"
                            </span>
                            <span class="text-white/40 text-xs">"\u{2197}"</span>
                        </a>
                        <a
                            class="flex items-center justify-between px-3.5 py-2.5 rounded-xl bg-white/[0.04] border border-white/10 text-white/80 hover:text-white hover:bg-white/10 hover:border-white/20 transition-all duration-200"
                            href="https://primal.net/bayer"
                            target="_blank"
                            rel="noopener noreferrer"
                        >
                            <span class="inline-flex items-center gap-2">
                                <svg class="w-4 h-4 text-[#f7931a] shrink-0" fill="currentColor" viewBox="0 0 512 512">
                                    <path d="M278.5 215.6 23 471c-9.4 9.4-9.4 24.6 0 33.9s24.6 9.4 33.9 0l57-57h68c49.7 0 97.9-14.4 139-41 11.1-7.2 5.5-23-7.8-23-5.1 0-9.2-4.1-9.2-9.2 0-4.1 2.7-7.6 6.5-8.8l81-24.3c2.5-.8 4.8-2.1 6.7-4l22.4-22.4c10.1-10.1 2.9-27.3-11.3-27.3H377c-5.1 0-9.2-4.1-9.2-9.2 0-4.1 2.7-7.6 6.5-8.8l112-33.6c4-1.2 7.4-3.9 9.3-7.7 10.8-21 16.4-44.5 16.4-68.6 0-41-16.3-80.3-45.3-109.3l-5.5-5.5C432.3 16.3 393 0 352 0s-80.3 16.3-109.3 45.3L139 149c-48 48-75 113.1-75 181v55.3l189.6-189.5c6.2-6.2 16.4-6.2 22.6 0 5.4 5.4 6.1 13.6 2.2 19.8z"/>
                                </svg>
                                "Nostr"
                            </span>
                            <span class="text-white/40 text-xs">"\u{2197}"</span>
                        </a>
                        <a
                            class="flex items-center justify-between px-3.5 py-2.5 rounded-xl bg-white/[0.04] border border-white/10 text-white/80 hover:text-white hover:bg-white/10 hover:border-white/20 transition-all duration-200"
                            href="https://github.com/Bayernatoor"
                            target="_blank"
                            rel="noopener noreferrer"
                        >
                            <span class="inline-flex items-center gap-2">
                                <svg class="w-4 h-4 text-[#f7931a] shrink-0" fill="currentColor" viewBox="0 0 496 512">
                                    <path d="M165.9 397.4c0 2-2.3 3.6-5.2 3.6-3.3.3-5.6-1.3-5.6-3.6 0-2 2.3-3.6 5.2-3.6 3-.3 5.6 1.3 5.6 3.6zm-31.1-4.5c-.7 2 1.3 4.3 4.3 4.9 2.6 1 5.6 0 6.2-2s-1.3-4.3-4.3-5.2c-2.6-.7-5.5.3-6.2 2.3zm44.2-1.7c-2.9.7-4.9 2.6-4.6 4.9.3 2 2.9 3.3 5.9 2.6 2.9-.7 4.9-2.6 4.6-4.6-.3-1.9-3-3.2-5.9-2.9zM244.8 8C106.1 8 0 113.3 0 252c0 110.9 69.8 205.8 169.5 239.2 12.8 2.3 17.3-5.6 17.3-12.1 0-6.2-.3-40.4-.3-61.4 0 0-70 15-84.7-29.8 0 0-11.4-29.1-27.8-36.6 0 0-22.9-15.7 1.6-15.4 0 0 24.9 2 38.6 25.8 21.9 38.6 58.6 27.5 72.9 20.9 2.3-16 8.8-27.1 16-33.7-55.9-6.2-112.3-14.3-112.3-110.5 0-27.5 7.6-41.3 23.6-58.9-2.6-6.5-11.1-33.3 2.6-67.9 20.9-6.5 69 27 69 27 20-5.6 41.5-8.5 62.8-8.5s42.8 2.9 62.8 8.5c0 0 48.1-33.6 69-27 13.7 34.7 5.2 61.4 2.6 67.9 16 17.7 25.8 31.5 25.8 58.9 0 96.5-58.9 104.2-114.8 110.5 9.2 7.9 17 22.9 17 46.4 0 33.7-.3 75.4-.3 83.6 0 6.5 4.6 14.4 17.3 12.1C428.2 457.8 496 362.9 496 252 496 113.3 383.5 8 244.8 8z"/>
                                </svg>
                                "GitHub"
                            </span>
                            <span class="text-white/40 text-xs">"\u{2197}"</span>
                        </a>
                    </div>
                </div>

                // Contribute card
                <div class="bg-white/5 border border-white/10 rounded-xl p-6 flex flex-col justify-between gap-5 h-full">
                    <div>
                        <h2 class="text-base text-[#f7931a] font-semibold mb-3">"Contribute"</h2>
                        <p class="text-sm text-white/75 lg:text-[0.95rem] leading-relaxed">
                            "This project is entirely free and open-source under the GNU GPLv3 license. Bug reports, chart ideas, and guide improvements are always welcome. Reach out on GitHub, Nostr, or email."
                        </p>
                    </div>
                    <div class="grid gap-2 sm:grid-cols-2 text-sm">
                        <a
                            class="flex items-center justify-between px-3.5 py-2.5 rounded-xl bg-white/[0.04] border border-white/10 text-white/80 hover:text-white hover:bg-white/10 hover:border-white/20 transition-all duration-200"
                            href="https://github.com/Bayernatoor/btc_self_custody/issues"
                            target="_blank"
                            rel="noopener noreferrer"
                        >
                            <span>"Open a GitHub Issue"</span>
                            <span class="text-white/40 text-xs">"\u{2197}"</span>
                        </a>
                        <a
                            class="flex items-center justify-between px-3.5 py-2.5 rounded-xl bg-white/[0.04] border border-white/10 text-white/80 hover:text-white hover:bg-white/10 hover:border-white/20 transition-all duration-200"
                            href="mailto:wehodlbtc@pm.me"
                        >
                            <span class="truncate">"wehodlbtc@pm.me"</span>
                            <span class="text-white/40 text-xs shrink-0 ml-2">"email"</span>
                        </a>
                    </div>
                </div>

            </div>

            // Row 2: Full-width Donate card with 3 symmetrical QR columns
            <div class="bg-white/5 border border-white/10 rounded-xl p-6">
                <div class="flex flex-col sm:flex-row sm:items-baseline justify-between gap-2 mb-5">
                    <h2 class="text-base text-[#f7931a] font-semibold">"Donate"</h2>
                    <p class="text-sm text-white/70">
                        "No ads, no tracking, no sponsors. Your sats help keep the project, guides, and node running."
                    </p>
                </div>

                <div class="grid gap-4 lg:grid-cols-3">
                    // 1. Lightning (LNURL-pay QR)
                    <div class="rounded-xl bg-white/[0.04] border border-white/10 p-4 flex flex-col justify-between gap-3.5">
                        <div class="space-y-2">
                            <div class="flex items-center justify-between gap-2">
                                <span class="inline-flex items-center gap-1.5 text-xs font-semibold uppercase tracking-wide text-white/70">
                                    <svg class="w-3.5 h-3.5 text-[#f7931a]" fill="currentColor" viewBox="0 0 24 24">
                                        <path d="M13 2L3 14h7l-1 8 10-12h-7l1-8z"/>
                                    </svg>
                                    "Lightning"
                                </span>
                                <button
                                    type="button"
                                    class=move || if ln_copied.get() {
                                        "px-2.5 py-1 rounded-lg text-xs font-medium bg-safe-tint/10 text-safe-text border border-safe-tint/25 cursor-pointer transition-all duration-200"
                                    } else {
                                        "px-2.5 py-1 rounded-lg text-xs font-medium text-[#f7931a] bg-[#f7931a]/10 border border-[#f7931a]/40 hover:bg-[#f7931a]/20 hover:border-[#f7931a]/60 cursor-pointer transition-all duration-200"
                                    }
                                    on:click=move |_| {
                                        #[cfg(feature = "hydrate")]
                                        {
                                            let _ = leptos::prelude::window()
                                                .navigator()
                                                .clipboard()
                                                .write_text(LIGHTNING_ADDRESS);
                                            set_ln_copied.set(true);
                                            leptos::prelude::set_timeout(
                                                move || set_ln_copied.set(false),
                                                std::time::Duration::from_secs(2),
                                            );
                                        }
                                    }
                                >
                                    {move || if ln_copied.get() { "\u{2713} Copied" } else { "Copy" }}
                                </button>
                            </div>
                            <p class="text-xs text-white/60 leading-relaxed">
                                "Instant low-fee sats via LNURL-pay. Scan with any Lightning wallet or click below."
                            </p>
                        </div>

                        <div class="flex justify-center py-1">
                            <div class="bg-white p-2 rounded-lg shadow">
                                <img
                                    class="w-32 h-32 block"
                                    src="/img/lightning_qr.png"
                                    alt="Lightning LNURL-pay donation QR code for bayer@primal.net"
                                />
                            </div>
                        </div>

                        <a
                            class="block w-full text-center font-mono text-xs text-white/85 hover:text-[#f7931a] bg-white/[0.03] hover:bg-white/[0.08] border border-white/10 rounded-lg px-3 py-2.5 transition-colors break-all"
                            href=format!("lightning:{LIGHTNING_ADDRESS}")
                        >
                            {LIGHTNING_ADDRESS}
                        </a>
                    </div>

                    // 2. Silent Payments (BIP-352)
                    <div class="rounded-xl bg-white/[0.04] border border-white/10 p-4 flex flex-col justify-between gap-3.5">
                        <div class="space-y-2">
                            <div class="flex items-center justify-between gap-2">
                                <div class="inline-flex items-center gap-2">
                                    <span class="text-xs font-semibold uppercase tracking-wide text-white/70">
                                        "Silent Payments"
                                    </span>
                                    <span class="px-2 py-0.5 rounded-full text-[10px] font-medium bg-[#f7931a]/10 text-[#f7931a] border border-[#f7931a]/30">
                                        "BIP-352"
                                    </span>
                                </div>
                                <button
                                    type="button"
                                    class=move || if sp_copied.get() {
                                        "px-2.5 py-1 rounded-lg text-xs font-medium bg-safe-tint/10 text-safe-text border border-safe-tint/25 cursor-pointer transition-all duration-200"
                                    } else {
                                        "px-2.5 py-1 rounded-lg text-xs font-medium text-[#f7931a] bg-[#f7931a]/10 border border-[#f7931a]/40 hover:bg-[#f7931a]/20 hover:border-[#f7931a]/60 cursor-pointer transition-all duration-200"
                                    }
                                    on:click=move |_| {
                                        #[cfg(feature = "hydrate")]
                                        {
                                            let _ = leptos::prelude::window()
                                                .navigator()
                                                .clipboard()
                                                .write_text(SILENT_PAYMENT_ADDRESS);
                                            set_sp_copied.set(true);
                                            leptos::prelude::set_timeout(
                                                move || set_sp_copied.set(false),
                                                std::time::Duration::from_secs(2),
                                            );
                                        }
                                    }
                                >
                                    {move || if sp_copied.get() { "\u{2713} Copied" } else { "Copy" }}
                                </button>
                            </div>
                            <p class="text-xs text-white/60 leading-relaxed">
                                "Private reusable on-chain address. Wallets derive a unique address automatically."
                            </p>
                        </div>

                        <div class="flex justify-center py-1">
                            <div class="bg-white p-2 rounded-lg shadow">
                                <img
                                    class="w-32 h-32 block"
                                    src="/img/silent_payment_qr.png"
                                    alt="BIP-352 Silent Payment bitcoin donation QR code"
                                />
                            </div>
                        </div>

                        <button
                            type="button"
                            class="w-full text-left font-mono text-[10.5px] leading-snug text-white/85 hover:text-[#f7931a] bg-white/[0.03] hover:bg-white/[0.08] border border-white/10 rounded-lg px-2.5 py-2 break-all cursor-pointer transition-colors"
                            title="Click to copy Silent Payment address"
                            on:click=move |_| {
                                #[cfg(feature = "hydrate")]
                                {
                                    let _ = leptos::prelude::window()
                                        .navigator()
                                        .clipboard()
                                        .write_text(SILENT_PAYMENT_ADDRESS);
                                    set_sp_copied.set(true);
                                    leptos::prelude::set_timeout(
                                        move || set_sp_copied.set(false),
                                        std::time::Duration::from_secs(2),
                                    );
                                }
                            }
                        >
                            {SILENT_PAYMENT_ADDRESS}
                        </button>
                    </div>

                    // 3. PayNym (BIP-47)
                    <div class="rounded-xl bg-white/[0.04] border border-white/10 p-4 flex flex-col justify-between gap-3.5">
                        <div class="space-y-2">
                            <div class="flex items-center justify-between gap-2">
                                <div class="inline-flex items-center gap-2">
                                    <span class="text-xs font-semibold uppercase tracking-wide text-white/70">
                                        "PayNym"
                                    </span>
                                    <span class="px-2 py-0.5 rounded-full text-[10px] font-medium bg-[#f7931a]/10 text-[#f7931a] border border-[#f7931a]/30">
                                        "BIP-47"
                                    </span>
                                </div>
                                <button
                                    type="button"
                                    class=move || if pn_copied.get() {
                                        "px-2.5 py-1 rounded-lg text-xs font-medium bg-safe-tint/10 text-safe-text border border-safe-tint/25 cursor-pointer transition-all duration-200"
                                    } else {
                                        "px-2.5 py-1 rounded-lg text-xs font-medium text-[#f7931a] bg-[#f7931a]/10 border border-[#f7931a]/40 hover:bg-[#f7931a]/20 hover:border-[#f7931a]/60 cursor-pointer transition-all duration-200"
                                    }
                                    on:click=move |_| {
                                        #[cfg(feature = "hydrate")]
                                        {
                                            let _ = leptos::prelude::window()
                                                .navigator()
                                                .clipboard()
                                                .write_text(PAYNYM_CODE);
                                            set_pn_copied.set(true);
                                            leptos::prelude::set_timeout(
                                                move || set_pn_copied.set(false),
                                                std::time::Duration::from_secs(2),
                                            );
                                        }
                                    }
                                >
                                    {move || if pn_copied.get() { "\u{2713} Copied" } else { "Copy code" }}
                                </button>
                            </div>
                            <p class="text-xs text-white/60 leading-relaxed">
                                "Reusable BIP-47 payment code for Sparrow, Ashigaru, and compatible wallets."
                            </p>
                        </div>

                        <div class="flex justify-center py-1">
                            <div class="bg-white p-2 rounded-lg shadow">
                                <img
                                    class="w-32 h-32 block"
                                    src="/img/paynym_qr.png"
                                    alt="BIP-47 PayNym payment code QR for +questionablebrother85"
                                />
                            </div>
                        </div>

                        <a
                            class="block w-full text-center font-mono text-xs text-white/85 hover:text-[#f7931a] bg-white/[0.03] hover:bg-white/[0.08] border border-white/10 rounded-lg px-3 py-2.5 transition-colors"
                            href="https://paynym.rs/+questionablebrother85"
                            target="_blank"
                            rel="noopener noreferrer"
                        >
                            {format!("{PAYNYM_HANDLE} \u{2197}")}
                        </a>
                    </div>
                </div>
            </div>

            // Quiet doorway row matching Home page cards
            <div class="mt-8 grid gap-4 sm:grid-cols-3">
                <a
                    href="/guides"
                    class="group bg-white/5 border border-white/10 hover:bg-white/10 hover:border-white/20 rounded-xl px-5 py-4 transition-all duration-200"
                >
                    <div class="flex items-center justify-between gap-2 mb-1">
                        <span class="text-[#f7931a] text-xs font-semibold uppercase tracking-widest">"Self-Custody"</span>
                        <span class="text-[10px] font-medium uppercase tracking-wider text-safe-text bg-safe-tint/10 border border-safe-tint/25 rounded-full px-2 py-0.5">
                            "Basic Live"
                        </span>
                    </div>
                    <div class="text-sm font-semibold text-white group-hover:text-[#f4a949] transition-colors">"Wallet Guides \u{2192}"</div>
                    <p class="text-xs text-white/60 mt-1">"Mobile and desktop guides are live; hardware & multisig guides are currently under maintenance."</p>
                </a>
                <a
                    href="/observatory"
                    class="group bg-white/5 border border-white/10 hover:bg-white/10 hover:border-white/20 rounded-xl px-5 py-4 transition-all duration-200"
                >
                    <div class="text-[#f7931a] text-xs font-semibold uppercase tracking-widest mb-1">"Live Data"</div>
                    <div class="text-sm font-semibold text-white group-hover:text-[#f4a949] transition-colors">"The Observatory \u{2192}"</div>
                    <p class="text-xs text-white/60 mt-1">"Real-time mempool heartbeat, lookout feed, and full-chain charts."</p>
                </a>
                <a
                    href="/faq"
                    class="group bg-white/5 border border-white/10 hover:bg-white/10 hover:border-white/20 rounded-xl px-5 py-4 transition-all duration-200"
                >
                    <div class="text-[#f7931a] text-xs font-semibold uppercase tracking-widest mb-1">"Reference"</div>
                    <div class="text-sm font-semibold text-white group-hover:text-[#f4a949] transition-colors">"Bitcoin FAQs \u{2192}"</div>
                    <p class="text-xs text-white/60 mt-1">"Plain-English answers on backups, fees, UTXOs, and security."</p>
                </a>
            </div>
        </div>
    }
}
