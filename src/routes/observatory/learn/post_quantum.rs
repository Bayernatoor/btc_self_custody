//! Post-Quantum Bitcoin, SHRINCS & the Cryptography Upgrade Debate.
//! Route: /observatory/learn/post-quantum
//!
//! Neutral, interactive technical reference structured as a 3x3 topic grid hub:
//! landing presents 9 scannable cards; clicking any card opens a dedicated
//! focused workspace with a 1-row quick-jump bar, `?topic=` URL syncing, and
//! Previous / Next stepping. All 9 panels remain in SSR HTML (`hidden` when
//! inactive) so search engines and LLMs can crawl the complete reference
//! without losing the uncluttered interactive experience.
//!
//! Topics:
//! 01. Start Here (Nov-Dec 2026 timeline, why this page exists, 4-term decoder)
//! 02. Threat Model & Addresses ("What Does the Chain See?" checker)
//! 03. P2MR Script Trees (Delving #3338 vs. Hashcover interactive diagram)
//! 04. Proposal Showdown (Delving #3338 vs. Hashcover vs. BIP-360 / BIP-361)
//! 05. SHRINCS Hybrid Key (unbalanced stateful checkbook + stateless parachute)
//! 06. Inside WOTS+C (32-chain x 16-step constant-sum matrix + reuse simulator)
//! 07. Scale & Block Space (true-to-scale bars + BIP-141 witness-discount math)
//! 08. Self-Custody Today (practical guidance + live Observatory node bridges)
//! 09. Primary Reading List (curated primary posts/papers for each side)
//!
//! All state and math run in pure Rust (SSR + hydrate), with zero inline
//! scripts and zero `innerHTML`.

use crate::extras::schema::{static_docs, StaticJsonLd};
use crate::stats::charts::utxo_snapshot_data as snap;
use leptos::prelude::*;
use leptos_meta::*;

// ---------------------------------------------------------------------------
// Formatting helper
// ---------------------------------------------------------------------------

fn thousands(n: u64) -> String {
    n.to_string()
        .as_bytes()
        .rchunks(3)
        .rev()
        .map(|c| String::from_utf8_lossy(c).to_string())
        .collect::<Vec<_>>()
        .join(",")
}

// ---------------------------------------------------------------------------
// 9-Topic Grid Hub State & URL Query Sync (?topic=...)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum PqTopic {
    StartHere,
    ThreatModel,
    P2mrTrees,
    Proposals,
    ShrincsKey,
    WotsMatrix,
    BlockSpace,
    SelfCustody,
    ReadingList,
}

#[derive(Clone, Copy)]
struct TopicMeta {
    id: PqTopic,
    num: &'static str,
    slug: &'static str,
    short_label: &'static str,
    title: &'static str,
    badge: &'static str,
    badge_cls: &'static str,
    teaser: &'static str,
    footer_tag: &'static str,
}

const TOPICS: &[TopicMeta] = &[
    TopicMeta {
        id: PqTopic::StartHere,
        num: "01",
        slug: "start-here",
        short_label: "Start Here",
        title: "Start Here: Why This Exists",
        badge: "Plain-English Intro",
        badge_cls: "bg-[#f7931a]/15 text-[#f7931a] border-[#f7931a]/35",
        teaser: "How Anthropic's Nov 30 papers, the Dec 2 NSA/White House advisories, and big-tech upgrades triggered Bitcoin's Dec 2026 proposals, plus a 4-term decoder.",
        footer_tag: "Timeline · 4 key terms",
    },
    TopicMeta {
        id: PqTopic::ThreatModel,
        num: "02",
        slug: "threat-model",
        short_label: "Threat Model",
        title: "Threat Model & Addresses",
        badge: "Interactive Checker",
        badge_cls: "bg-[#f7931a]/15 text-[#f7931a] border-[#f7931a]/35",
        teaser: "Separate quantum Shor exposure from the Dec 2026 classical debate, and inspect what the chain sees for every address prefix.",
        footer_tag: "6 address formats",
    },
    TopicMeta {
        id: PqTopic::P2mrTrees,
        num: "03",
        slug: "p2mr",
        short_label: "P2MR Trees",
        title: "P2MR Script Trees",
        badge: "Interactive Diagram",
        badge_cls: "bg-sky-400/15 text-sky-300 border-sky-400/35",
        teaser: "See how BIP-360 (bc1z...) removes Taproot's exposed key-path and compares Delving #3338 vs. Hashcover leaf designs.",
        footer_tag: "Delving #3338 vs Hashcover",
    },
    TopicMeta {
        id: PqTopic::Proposals,
        num: "04",
        slug: "proposals",
        short_label: "Proposals",
        title: "Proposal Showdown",
        badge: "Interactive Stress-Test",
        badge_cls: "bg-amber-400/15 text-amber-300 border-amber-400/35",
        teaser: "Neutral comparison of Delving #3338, Hashcover, BIP-360, and BIP-361 plus a 5-scenario stress-test of P-521, Tripwire, and split risk.",
        footer_tag: "4 proposals · 5 scenarios",
    },
    TopicMeta {
        id: PqTopic::ShrincsKey,
        num: "05",
        slug: "shrincs",
        short_label: "SHRINCS Key",
        title: "SHRINCS Hybrid Key",
        badge: "Interactive SVG Tree",
        badge_cls: "bg-sky-400/15 text-sky-300 border-sky-400/35",
        teaser: "Trace both worlds under one 48-byte key: the 548 B stateful FXMSS checkbook and the 5,777 B stateless SLH-DSA parachute.",
        footer_tag: "4 spend scenarios",
    },
    TopicMeta {
        id: PqTopic::WotsMatrix,
        num: "06",
        slug: "wots",
        short_label: "WOTS+C Matrix",
        title: "Inside WOTS+C (32x16)",
        badge: "Interactive Simulator",
        badge_cls: "bg-violet-400/15 text-violet-300 border-violet-400/35",
        teaser: "Explore 32 one-way SHA-256 hash chains, constant-sum grinding (Sum = 240), and why reusing a one-time leaf leaks secrets.",
        footer_tag: "32 chains x 16 steps",
    },
    TopicMeta {
        id: PqTopic::BlockSpace,
        num: "07",
        slug: "block-space",
        short_label: "Block Space",
        title: "Scale & Block Space",
        badge: "Interactive Calculator",
        badge_cls: "bg-emerald-400/15 text-emerald-300 border-emerald-400/35",
        teaser: "Compare true-to-scale signature sizes and run exact BIP-141 SegWit witness-discount math for 10M-UTXO migrations.",
        footer_tag: "BIP-141 weight math",
    },
    TopicMeta {
        id: PqTopic::SelfCustody,
        num: "08",
        slug: "self-custody",
        short_label: "Self-Custody",
        title: "Self-Custody Today",
        badge: "Practical Guide",
        badge_cls: "bg-emerald-400/15 text-emerald-300 border-emerald-400/35",
        teaser: "What cold-storage holders should (and should not) do right now, paired with live node-verified Observatory trackers.",
        footer_tag: "Live node bridges",
    },
    TopicMeta {
        id: PqTopic::ReadingList,
        num: "09",
        slug: "reading-list",
        short_label: "Reading List",
        title: "Primary Reading List",
        badge: "Read Both Sides",
        badge_cls: "bg-cyan-400/15 text-cyan-300 border-cyan-400/35",
        teaser: "Curated primary posts, Delving Bitcoin threads, prototype repos, and papers for each side so you can evaluate them directly.",
        footer_tag: "16 verified sources",
    },
];

impl PqTopic {
    pub(crate) fn from_slug(slug: &str) -> Option<Self> {
        match slug {
            "start-here" | "intro" | "overview" => Some(Self::StartHere),
            "threat-model" | "addresses" => Some(Self::ThreatModel),
            "p2mr" | "p2mr-output" => Some(Self::P2mrTrees),
            "shrincs" | "shrincs-map" => Some(Self::ShrincsKey),
            "wots" | "wots-matrix" => Some(Self::WotsMatrix),
            "block-space" | "scale" => Some(Self::BlockSpace),
            "proposals" | "proposal-showdown" => Some(Self::Proposals),
            "self-custody" => Some(Self::SelfCustody),
            "reading-list" | "sources" | "reading" => Some(Self::ReadingList),
            _ => None,
        }
    }

    pub(crate) fn from_search(search: &str) -> Option<Self> {
        let query = search.trim_start_matches('?');
        for pair in query.split('&') {
            if let Some(val) = pair.strip_prefix("topic=") {
                if let Some(t) = Self::from_slug(val) {
                    return Some(t);
                }
            }
        }
        None
    }

    fn meta(self) -> TopicMeta {
        TOPICS
            .iter()
            .find(|t| t.id == self)
            .copied()
            .unwrap_or(TOPICS[0])
    }

    fn index(self) -> usize {
        TOPICS.iter().position(|t| t.id == self).unwrap_or(0)
    }

    fn prev(self) -> Option<TopicMeta> {
        let i = self.index();
        if i > 0 {
            Some(TOPICS[i - 1])
        } else {
            None
        }
    }

    fn next(self) -> Option<TopicMeta> {
        let i = self.index();
        TOPICS.get(i + 1).copied()
    }

    #[cfg(feature = "hydrate")]
    fn sync_url(topic: Option<Self>) {
        if let Some(win) = leptos::web_sys::window() {
            let url = match topic {
                Some(t) => format!(
                    "/observatory/learn/post-quantum?topic={}",
                    t.meta().slug
                ),
                None => "/observatory/learn/post-quantum".to_string(),
            };
            if let Ok(hist) = win.history() {
                let _ = hist.replace_state_with_url(
                    &wasm_bindgen::JsValue::NULL,
                    "",
                    Some(&url),
                );
            }
        }
    }

    #[cfg(feature = "hydrate")]
    fn scroll_workspace_into_view() {
        if let Some(doc) = leptos::prelude::window().document() {
            if let Some(el) = doc.get_element_by_id("pq-workspace-anchor") {
                el.scroll_into_view();
            }
        }
    }
}

// ---------------------------------------------------------------------------
// 01: Interactive Address-Type Exposure Checker ("What Does the Chain See?")
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq)]
enum AddressFormat {
    P2pk,
    P2pkh,
    P2sh,
    SegwitV0,
    Taproot,
    P2mr,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct AddressFormatSpec {
    id: AddressFormat,
    prefix: &'static str,
    name: &'static str,
    era: &'static str,
    exposed_at_creation: bool,
    status_badge: &'static str,
    script_wire: &'static str,
    at_creation: &'static str,
    in_mempool: &'static str,
    if_reused: &'static str,
    why_it_matters: &'static str,
}

const ADDRESS_FORMATS: &[AddressFormatSpec] = &[
    AddressFormatSpec {
        id: AddressFormat::SegwitV0,
        prefix: "bc1q...",
        name: "Native SegWit v0 (P2WPKH / P2WSH)",
        era: "2017 · Current standard",
        exposed_at_creation: false,
        status_badge: "Hash-protected until spend",
        script_wire: "OP_0 <20-byte HASH160(pubkey)>  or  OP_0 <32-byte SHA256(script)>",
        at_creation: "Only a cryptographic hash sits in the UTXO set (20-byte HASH160 for single-sig P2WPKH, or 32-byte SHA-256 for multisig/script P2WSH). Your public key is never published while the coin sits idle.",
        in_mempool: "When you spend, the transaction reveals your raw public key in the witness field while waiting for a block (~10 minutes on average). Once confirmed and empty, the exposed key holds zero BTC.",
        if_reused: "If you receive new coins back to a bc1q... address you already spent from, the public key is now permanently recorded in an earlier block. Those new coins lose hash protection immediately.",
        why_it_matters: "For single-use cold storage today, Native SegWit v0 (especially 32-byte SHA-256 P2WSH multisig) keeps public keys off chain until you spend.",
    },
    AddressFormatSpec {
        id: AddressFormat::Taproot,
        prefix: "bc1p...",
        name: "Taproot (P2TR, SegWit v1)",
        era: "2021 · Block #709,632",
        exposed_at_creation: true,
        status_badge: "Key exposed at creation (by design)",
        script_wire: "OP_1 <32-byte x-only tweaked pubkey Q>",
        at_creation: "The output itself IS a 32-byte tweaked secp256k1 public key (Q = P + H(P || merkle_root) * G). Every unspent Taproot UTXO publishes a public key on chain the moment it is created.",
        in_mempool: "A cooperative key-path spend reveals only a compact 64-byte Schnorr signature against Q. A script-path spend reveals the internal key P and executed script leaf.",
        if_reused: "Already exposed from creation; reusing a Taproot address mainly harms financial privacy rather than changing its public-key exposure state.",
        why_it_matters: "Taproot's exposure is a structural tradeoff for compact 64-byte spends and script-tree privacy, not a bug. By UTXO count it is the largest key-publishing format, though it holds ~1% of total BTC supply.",
    },
    AddressFormatSpec {
        id: AddressFormat::P2mr,
        prefix: "bc1z...",
        name: "Pay-to-Merkle-Root (P2MR, BIP-360)",
        era: "Proposed · SegWit v2",
        exposed_at_creation: false,
        status_badge: "Hash-protected + Tapscript tree",
        script_wire: "OP_2 <32-byte Tapscript Merkle root>",
        at_creation: "Commits directly to a 32-byte SHA-256 Merkle root of spending scripts, dropping Taproot's exposed key-path tweak. No public key appears on chain while the coin sits unspent.",
        in_mempool: "Every spend uses a script-path leaf (adding at least 37 witness bytes compared to a Taproot key-path spend). If spent via a SHRINCS leaf, only hash-based proofs appear in the mempool.",
        if_reused: "Reusing an address with a classical ECC leaf exposes that leaf's public key after the first spend; using a fresh output per receive remains standard wallet hygiene.",
        why_it_matters: "Both Delving #3338 and Hashcover build on P2MR (BIP-360) as the clean SegWit v2 container that hides keys behind SHA-256 while hosting post-quantum signature leaves.",
    },
    AddressFormatSpec {
        id: AddressFormat::P2pkh,
        prefix: "1...",
        name: "Legacy Pay-to-PubKey-Hash (P2PKH)",
        era: "2009 · Original address format",
        exposed_at_creation: false,
        status_badge: "Hash-protected until spend",
        script_wire: "OP_DUP OP_HASH160 <20-byte HASH160(pubkey)> OP_EQUALVERIFY OP_CHECKSIG",
        at_creation: "Only the 20-byte RIPEMD-160(SHA-256(pubkey)) digest sits in the output script. No raw public key is visible on chain while the output stays unspent.",
        in_mempool: "Spending pushes the raw ECDSA signature and full 33- or 65-byte public key into scriptSig (no SegWit witness discount).",
        if_reused: "Any balance left on or sent later to a previously spent 1... address has its public key permanently visible on chain in the earlier spending transaction.",
        why_it_matters: "Early Bitcoin migrated from P2PK to P2PKH specifically to shorten addresses and add a hash layer. Unused P2PKH outputs remain hash-protected; reused ones do not.",
    },
    AddressFormatSpec {
        id: AddressFormat::P2sh,
        prefix: "3...",
        name: "Pay-to-Script-Hash (P2SH / Wrapped SegWit)",
        era: "2012 · BIP-16",
        exposed_at_creation: false,
        status_badge: "Hash-protected until spend",
        script_wire: "OP_HASH160 <20-byte HASH160(redeemScript)> OP_EQUAL",
        at_creation: "Publishes only a 20-byte hash of the redeemScript (covering legacy multisig, timelocks, or wrapped P2SH-P2WPKH). No public keys appear on chain until spend.",
        in_mempool: "Spending reveals the redeemScript and involved public key(s) in scriptSig / witness during the confirmation window.",
        if_reused: "Once spent from, every public key inside that redeemScript (including every cosigner key in a multisig quorum) is permanently recorded on chain.",
        why_it_matters: "Still widely used by older multisig setups and exchange deposits. Safe against long-exposure key scans as long as addresses are never reused.",
    },
    AddressFormatSpec {
        id: AddressFormat::P2pk,
        prefix: "Raw P2PK",
        name: "Pay-to-Public-Key (No Address Prefix)",
        era: "2009 to 2012 · Early coinbase era",
        exposed_at_creation: true,
        status_badge: "Raw key exposed at creation",
        script_wire: "<65-byte or 33-byte raw secp256k1 pubkey> OP_CHECKSIG",
        at_creation: "Places the raw secp256k1 public key straight into the output script with no hashing at all. Early Bitcoin miners received 50 BTC block rewards directly to P2PK outputs.",
        in_mempool: "Spending supplies only a signature because the public key was already published in the original output script.",
        if_reused: "Exposed from the moment the block was mined, whether it is ever spent or sits untouched for decades.",
        why_it_matters: "Roughly 1.71 million BTC still sit unspent in P2PK outputs (mostly created between 2009 and 2012): 88% of all key-exposed bitcoin by value across just 0.03% of UTXOs.",
    },
];

// ---------------------------------------------------------------------------
// 02: Interactive P2MR Output Architecture Compare
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq)]
enum ProposalArch {
    Delving3338,
    Hashcover,
}

// ---------------------------------------------------------------------------
// 03: Interactive SHRINCS Merkle Tree Path Tracer
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq)]
enum ShrincsTreeMode {
    Key0,
    Key1,
    Key3,
    Stateless,
}

struct AnatomySeg {
    label: &'static str,
    bytes: u32,
    bar_bg: &'static str,
    dot_bg: &'static str,
}

impl ShrincsTreeMode {
    fn title(self) -> &'static str {
        match self {
            Self::Key0 => "Signature Anatomy · Spend #1 (Key #0 Fast Path)",
            Self::Key1 => {
                "Signature Anatomy · Spend #2 (Key #1 after Key #0 Burned)"
            }
            Self::Key3 => {
                "Signature Anatomy · Spend #4 (Key #3 after 3 Prior Spends)"
            }
            Self::Stateless => {
                "Signature Anatomy · Stateless Parachute (Seed Restore / Unknown Counter)"
            }
        }
    }

    fn total_label(self) -> &'static str {
        match self {
            Self::Key0 => "548 bytes",
            Self::Key1 => "564 bytes (+16 B)",
            Self::Key3 => "596 bytes (+48 B)",
            Self::Stateless => "5,777 bytes (~10.5x fast path)",
        }
    }

    fn scenario_note(self) -> &'static str {
        match self {
            Self::Key0 => "Normal everyday spend from a wallet tracking its own state counter. Uses shallowest one-time leaf Key #0 (depth 1) plus one 16-byte Merkle sibling (H1), a 16-byte randomizer R, and 4 bytes of framing (1 B indicator + 1 B leaf index + 2 B grind counter). Because sl_root sits inside the 48-byte public key and is bound into the signed message, no cross-root sibling hash is needed.",
            Self::Key1 => "After Key #0 is used once (for example, an RBF fee bump or a reused output), the wallet increments its counter and signs with Key #1 (depth 2). Key #0 is permanently burned and now serves only as one of the two 16-byte Merkle siblings (Key #0 + H2).",
            Self::Key3 => "Because the unbalanced stateful tree (UXMSS) walks one level deeper per spend, Spend #4 (Key #3, depth 4) sends four 16-byte Merkle siblings (64 B total, +48 B vs. Spend #1). Signers that need thousands of spends can instead pick a balanced FXMSS tree (BXMSS, e.g. depth 16 = 65,536 spends at a constant 789 B).",
            Self::Stateless => "If you restore a 12/24-word seed phrase onto a new hardware wallet with no record of which checkbook keys were used, the signer never guesses a stateful index. Setting indicator byte 0xFF switches cleanly to the custom SLH-DSA hypertree (d = 5 layers of height 9 = 2^45 leaves, 2^40 signature budget) with zero state memory.",
        }
    }

    fn segments(self) -> &'static [AnatomySeg] {
        match self {
            Self::Key0 => &[
                AnatomySeg {
                    label: "WOTS+C (32 chains x 16 B)",
                    bytes: 512,
                    bar_bg: "bg-sky-400",
                    dot_bg: "bg-sky-400",
                },
                AnatomySeg {
                    label: "Auth Path: Sibling H1 (1 x 16 B)",
                    bytes: 16,
                    bar_bg: "bg-emerald-400",
                    dot_bg: "bg-emerald-400",
                },
                AnatomySeg {
                    label: "Randomizer R (16 B)",
                    bytes: 16,
                    bar_bg: "bg-violet-400",
                    dot_bg: "bg-violet-400",
                },
                AnatomySeg {
                    label: "Header: 1 B ind + 1 B idx + 2 B grind",
                    bytes: 4,
                    bar_bg: "bg-[#f7931a]",
                    dot_bg: "bg-[#f7931a]",
                },
            ],
            Self::Key1 => &[
                AnatomySeg {
                    label: "WOTS+C (32 chains x 16 B)",
                    bytes: 512,
                    bar_bg: "bg-sky-400",
                    dot_bg: "bg-sky-400",
                },
                AnatomySeg {
                    label: "Auth Path: Key#0 + H2 (2 x 16 B)",
                    bytes: 32,
                    bar_bg: "bg-emerald-400",
                    dot_bg: "bg-emerald-400",
                },
                AnatomySeg {
                    label: "Randomizer R (16 B)",
                    bytes: 16,
                    bar_bg: "bg-violet-400",
                    dot_bg: "bg-violet-400",
                },
                AnatomySeg {
                    label: "Header: 1 B ind + 1 B idx + 2 B grind",
                    bytes: 4,
                    bar_bg: "bg-[#f7931a]",
                    dot_bg: "bg-[#f7931a]",
                },
            ],
            Self::Key3 => &[
                AnatomySeg {
                    label: "WOTS+C (32 chains x 16 B)",
                    bytes: 512,
                    bar_bg: "bg-sky-400",
                    dot_bg: "bg-sky-400",
                },
                AnatomySeg {
                    label: "Auth Path: 4 Siblings (4 x 16 B)",
                    bytes: 64,
                    bar_bg: "bg-emerald-400",
                    dot_bg: "bg-emerald-400",
                },
                AnatomySeg {
                    label: "Randomizer R (16 B)",
                    bytes: 16,
                    bar_bg: "bg-violet-400",
                    dot_bg: "bg-violet-400",
                },
                AnatomySeg {
                    label: "Header: 1 B ind + 1 B idx + 2 B grind",
                    bytes: 4,
                    bar_bg: "bg-[#f7931a]",
                    dot_bg: "bg-[#f7931a]",
                },
            ],
            Self::Stateless => &[
                AnatomySeg {
                    label: "Hypertree: 5 layers x (35 WOTS-TW + 9 auth) x 16 B",
                    bytes: 3520,
                    bar_bg: "bg-violet-400",
                    dot_bg: "bg-violet-400",
                },
                AnatomySeg {
                    label: "FORS: 10 trees x (1 leaf + 13 auth) x 16 B",
                    bytes: 2240,
                    bar_bg: "bg-pink-400",
                    dot_bg: "bg-pink-400",
                },
                AnatomySeg {
                    label: "Indicator (1 B) + Randomizer R (16 B)",
                    bytes: 17,
                    bar_bg: "bg-sky-400",
                    dot_bg: "bg-sky-400",
                },
            ],
        }
    }

    fn is_stateless(self) -> bool {
        matches!(self, Self::Stateless)
    }
}

// ---------------------------------------------------------------------------
// 04: Pure-Rust WOTS+C 32 x 16 Constant-Sum Generator
// ---------------------------------------------------------------------------

const WOTS_CHAINS: usize = 32;
const WOTS_STEPS: u8 = 16;
const WOTS_TARGET_SUM: u16 = 240;

/// Deterministic LCG generating 32 base-16 digits (`0..=15`) whose exact sum
/// equals `240` (`32 * 7.5`), illustrating WOTS+C constant-sum message grinding.
pub(crate) fn make_constant_sum_digits(seed: u32) -> [u8; WOTS_CHAINS] {
    let mut s = seed;
    let mut next_u32 = || -> u32 {
        s = s.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        s
    };

    let mut arr = [0u8; WOTS_CHAINS];
    let mut sum: u16 = 0;
    for slot in &mut arr {
        let d = (next_u32() >> 28) as u8;
        *slot = d;
        sum += u16::from(d);
    }

    let mut guard = 0u32;
    while sum != WOTS_TARGET_SUM && guard < 4000 {
        let idx = ((next_u32() >> 27) as usize) % WOTS_CHAINS;
        if sum < WOTS_TARGET_SUM && arr[idx] < WOTS_STEPS - 1 {
            arr[idx] += 1;
            sum += 1;
        } else if sum > WOTS_TARGET_SUM && arr[idx] > 0 {
            arr[idx] -= 1;
            sum -= 1;
        }
        guard += 1;
    }

    if sum != WOTS_TARGET_SUM {
        for slot in &mut arr {
            while sum < WOTS_TARGET_SUM && *slot < WOTS_STEPS - 1 {
                *slot += 1;
                sum += 1;
            }
            while sum > WOTS_TARGET_SUM && *slot > 0 {
                *slot -= 1;
                sum -= 1;
            }
        }
    }

    arr
}

// ---------------------------------------------------------------------------
// 05: Witness-Discount Block-Space & Migration Throughput Estimator
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq)]
enum TxShape {
    StandardSpend,
    Consolidation,
}

impl TxShape {
    fn inputs(self) -> u32 {
        match self {
            Self::StandardSpend => 1,
            Self::Consolidation => 10,
        }
    }

    fn outputs(self) -> u32 {
        match self {
            Self::StandardSpend => 2,
            Self::Consolidation => 1,
        }
    }
}

struct SchemeThroughput {
    name: &'static str,
    tag: &'static str,
    sig_bytes: u32,
    witness_bytes_per_in: u32,
    bar_color: &'static str,
    quantum_safe: bool,
}

const THROUGHPUT_SCHEMES: &[SchemeThroughput] = &[
    SchemeThroughput {
        name: "Taproot Key-Path (secp256k1)",
        tag: "Today's baseline (64 B sig)",
        sig_bytes: 64,
        // 1 B stack count + 1 B push len + 64 B Schnorr sig
        witness_bytes_per_in: 66,
        bar_color: "bg-[#f7931a]",
        quantum_safe: false,
    },
    SchemeThroughput {
        name: "P2MR Depth-1 + NIST P-521",
        tag: "2-leaf P2MR (67 B pk + 33 B ctrl)",
        sig_bytes: 132,
        // 132 B sig + 69 B script (<67 B pk> OP_CHECK*) + 33 B depth-1 control block + 4 B framing
        witness_bytes_per_in: 238,
        bar_color: "bg-amber-300",
        quantum_safe: false,
    },
    SchemeThroughput {
        name: "P2MR Depth-1 + SHRINCS Fast (Key #0)",
        tag: "2-leaf P2MR (48 B pk + 33 B ctrl)",
        sig_bytes: 548,
        // 548 B sig + 50 B script (<48 B pk> OP_CHECK*) + 33 B depth-1 control block + 6 B framing
        witness_bytes_per_in: 637,
        bar_color: "bg-sky-400",
        quantum_safe: true,
    },
    SchemeThroughput {
        name: "P2MR Depth-1 + SHRINCS Parachute",
        tag: "2-leaf P2MR (stateless SLH-DSA)",
        sig_bytes: 5777,
        // 5,777 B sig + 50 B script (<48 B pk> OP_CHECK*) + 33 B depth-1 control block + 6 B framing
        witness_bytes_per_in: 5866,
        bar_color: "bg-violet-400",
        quantum_safe: true,
    },
];

/// Compute estimated virtual bytes (`vB`) for a SegWit/P2MR transaction using
/// exact BIP-141 weight math (non-witness bytes x 4 WU, witness bytes x 1 WU).
pub(crate) fn estimate_tx_vbytes(
    inputs: u32,
    outputs: u32,
    witness_bytes_per_in: u32,
) -> f64 {
    let base_bytes = 10 + (inputs * 41) + (outputs * 43);
    let witness_bytes = 2 + (inputs * witness_bytes_per_in);
    let weight_units = (base_bytes * 4) + witness_bytes;
    f64::from(weight_units) / 4.0
}

/// Estimated days of 100%-full 4M-WU blocks (144 blocks/day) to migrate 10M UTXOs.
pub(crate) fn estimate_days_for_10m_utxos(
    inputs: u32,
    outputs: u32,
    witness_bytes_per_in: u32,
) -> f64 {
    let tx_vb = estimate_tx_vbytes(inputs, outputs, witness_bytes_per_in);
    let txs_per_block = 1_000_000.0 / tx_vb;
    let utxos_per_block = txs_per_block * f64::from(inputs);
    let blocks_needed = 10_000_000.0 / utxos_per_block;
    blocks_needed / 144.0
}

// ---------------------------------------------------------------------------
// 06: Side-by-Side Proposal Matrix Data
// ---------------------------------------------------------------------------

struct ProposalRow {
    dimension: &'static str,
    delving_3338: &'static str,
    hashcover: &'static str,
    bip_360: &'static str,
    bip_361: &'static str,
}

const PROPOSAL_MATRIX: &[ProposalRow] = &[
    ProposalRow {
        dimension: "Status (Dec 2026)",
        delving_3338: "Pre-BIP design (10 devs)",
        hashcover: "Pre-BIP + SHRINCSnet signet",
        bip_360: "Draft BIP (SegWit v2)",
        bip_361: "Informational Draft BIP",
    },
    ProposalRow {
        dimension: "Output Format",
        delving_3338: "P2MR-style Merkle root",
        hashcover: "BIP-360 P2MR (bc1z...)",
        bip_360: "BIP-360 P2MR (bc1z...)",
        bip_361: "Depends on prior PQ fork",
    },
    ProposalRow {
        dimension: "PQ Signature",
        delving_3338: "SHRINCS (SHA-256)",
        hashcover: "SHRINCS (SHA-256)",
        bip_360: "None (container only)",
        bip_361: "Any deployed PQ scheme",
    },
    ProposalRow {
        dimension: "Elliptic Curve(s)",
        delving_3338: "NIST P-521 (+ optional secp256k1)",
        hashcover: "Existing secp256k1 only",
        bip_360: "Existing secp256k1 only",
        bip_361: "Sunsets ECDSA & Schnorr",
    },
    ProposalRow {
        dimension: "Disabling / Tripwire",
        delving_3338: "P-521 NUMS Tripwire forcing rule",
        hashcover: "None (opt-in only)",
        bip_360: "None (opt-in only)",
        bip_361: "Fixed ~3y / ~5y sunset phases",
    },
    ProposalRow {
        dimension: "BIP-32 HD xpubs",
        delving_3338: "Preserved via P-521 leaf",
        hashcover: "Preserved via secp256k1 leaf",
        bip_360: "Preserved via secp256k1",
        bip_361: "Requires new PQ derivation",
    },
    ProposalRow {
        dimension: "Hardware Signer Lift",
        delving_3338: "High (new P-521 + SHRINCS + state)",
        hashcover: "Moderate (SHRINCS on existing stack)",
        bip_360: "Low (script-path P2MR only)",
        bip_361: "Full ecosystem migration",
    },
    ProposalRow {
        dimension: "Normal / Fallback Sig",
        delving_3338: "132 B P-521 / 548 B or 5,777 B",
        hashcover: "64 B Schnorr / 548 B or 5,777 B",
        bip_360: "64 B Schnorr (+37 B script path)",
        bip_361: "PQ-only after Phase B",
    },
];

// ---------------------------------------------------------------------------
// 09: Primary Reading List Data (Numbered [1]..[16] for Inline Citations)
// ---------------------------------------------------------------------------

struct ReadingEntry {
    ref_num: u8,
    title: &'static str,
    author: &'static str,
    venue: &'static str,
    date: &'static str,
    summary: &'static str,
    url: &'static str,
}

const READING_DELVING_3338: &[ReadingEntry] = &[
    ReadingEntry {
        ref_num: 1,
        title: "Design for a Bitcoin cryptography upgrade",
        author: "Antoine Poinsot + 9 co-authors",
        venue: "Delving Bitcoin #3338",
        date: "2026-12-07",
        summary: "The 10-developer blueprint proposing a P2MR-style output combining SHRINCS hash-based signatures, transitional NIST P-521 leaves (optionally paired with secp256k1), and a consensus Tripwire, along with early developer discussion on migration speed, HD xpubs, and leaf scoping.",
        url: "https://delvingbitcoin.org/t/design-for-a-bitcoin-cryptography-upgrade/3338",
    },
    ReadingEntry {
        ref_num: 2,
        title: "The need for an expectation of ECC disabling in new output types",
        author: "Pieter Wuille (@sipa)",
        venue: "Delving Bitcoin #3485",
        date: "2026-12-10",
        summary: "Clarifies that the P-521 NUMS-point Tripwire is not an active anti-attacker kill-switch. Argues that without an explicit day-one consensus expectation that ECC leaves can be disabled, wallets will skip implementing and testing SHRINCS backup leaves until an emergency hits.",
        url: "https://delvingbitcoin.org/t/the-need-for-an-expectation-of-ecc-disabling-in-new-output-types/3485",
    },
    ReadingEntry {
        ref_num: 3,
        title: "Why Bitcoin needs to move off secp256k1 quickly",
        author: "Tim Ruffing (@real-or-random)",
        venue: "Delving Bitcoin #3588",
        date: "2026-12-12",
        summary: "Lays out the risk-management case for not relying indefinitely on 256-bit secp256k1 alone, and why adding a larger classical curve bridge alongside SHRINCS reduces exposure if classical or AI-assisted cryptanalysis accelerates.",
        url: "https://delvingbitcoin.org/t/why-bitcoin-needs-to-move-off-secp256k1-quickly/3588",
    },
];

const READING_HASHCOVER: &[ReadingEntry] = &[
    ReadingEntry {
        ref_num: 4,
        title: "Hashcover: safeguarding Bitcoin from an ECC break",
        author: "James O'Beirne, Brandon Black, Jon Atack, Rijndael et al.",
        venue: "hashcover.org",
        date: "2026-12",
        summary: "Primary specification and FAQ for the minimalist counter-proposal: BIP-360 P2MR plus SHRINCS while keeping secp256k1 directly, omitting both NIST P-521 and the consensus Tripwire to keep Soft Fork #1 narrow and opt-in.",
        url: "https://hashcover.org/",
    },
    ReadingEntry {
        ref_num: 5,
        title: "Hashcover: safeguard ECC break with minimal change",
        author: "James O'Beirne (@jamesob)",
        venue: "Delving Bitcoin #3559",
        date: "2026-12-11",
        summary: "Delving Bitcoin thread introducing Hashcover as a strict subset of Delving #3338, explaining why proponents omit P-521 and Tripwire. Also hosts Greg Maxwell's cross-cutting critique: rejecting a non-opt-in Tripwire and demanding hidden secp256k1 branches, while arguing P-521 (+ k1 hybrids) is essential for migration capacity and warning against inventing a new larger Koblitz curve.",
        url: "https://delvingbitcoin.org/t/hashcover-safeguard-ecc-break-with-mimimal-change/3559",
    },
    ReadingEntry {
        ref_num: 6,
        title: "Hashcover and beyond: a three-tier path with SHRINCS, bigger curves, and tripwires",
        author: "Brandon Black (@reardencode)",
        venue: "Delving Bitcoin #3567",
        date: "2026-12-11",
        summary: "Explores a staged roadmap: deploy minimal P2MR + SHRINCS first without blocking future discussion of larger classical curves or disabling rules if later evidence calls for them.",
        url: "https://delvingbitcoin.org/t/hashcover-and-beyond-a-three-tier-path-with-shrincs-bigger-curves-and-tripwires/3567",
    },
    ReadingEntry {
        ref_num: 7,
        title: "Bitcoin Core prototype branch (p2mr-checkshrincs)",
        author: "bitcoin-hashcover contributors",
        venue: "GitHub · SHRINCSnet",
        date: "2026-12",
        summary: "Working prototype code combining BIP-360 P2MR and SHRINCS signature verification running on the SHRINCSnet test signet.",
        url: "https://github.com/bitcoin-hashcover/bitcoin/tree/p2mr-checkshrincs",
    },
];

const READING_FOUNDATIONS: &[ReadingEntry] = &[
    ReadingEntry {
        ref_num: 8,
        title: "Hash-based Signature Schemes for Bitcoin",
        author: "Mikhail Kudinov & Jonas Nick (Blockstream Research)",
        venue: "IACR ePrint 2025/2203",
        date: "2025",
        summary: "The cryptographic research paper introducing SHRINCS, unbalanced XMSS trees, WOTS+C constant-sum grinding, and SPHINCS+C optimizations tailored to Bitcoin's block-space constraints.",
        url: "https://eprint.iacr.org/2025/2203",
    },
    ReadingEntry {
        ref_num: 9,
        title: "SHRINCS: 324-byte stateful post-quantum signatures with static backups",
        author: "Jonas Nick (@jonasnick)",
        venue: "Delving Bitcoin #2158",
        date: "2025-12-11",
        summary: "Original Delving Bitcoin design post explaining how SHRINCS combines a compact stateful tree with a stateless SLH-DSA fallback (later expanded to the 48-byte public key / 548 B to 5,777 B formal specification in SHRINCS.md).",
        url: "https://delvingbitcoin.org/t/shrincs-324-byte-stateful-post-quantum-signatures-with-static-backups/2158",
    },
    ReadingEntry {
        ref_num: 10,
        title: "SHRINCS Draft Specification (SHRINCS.md)",
        author: "SHRINCS authors",
        venue: "GitHub · SHRINCS/shrincs-bip",
        date: "2026",
        summary: "Formal specification detailing the 48-byte public key, FXMSS (UXMSS/BXMSS) stateful parameters (548 B to 4,619 B), and custom SLH-DSA stateless fallback (5,777 B, 2^40 budget).",
        url: "https://github.com/SHRINCS/shrincs-bip/blob/main/SHRINCS.md",
    },
    ReadingEntry {
        ref_num: 11,
        title: "BIP-360: Pay-to-Merkle-Root (P2MR)",
        author: "Hunter Beast, Ethan Heilman, Isabel Foxen Duke",
        venue: "bitcoin/bips",
        date: "Draft",
        summary: "Specification for SegWit version 2 (OP_2 <32-byte Merkle root>, bc1z... addresses), removing Taproot's exposed key-path spend while preserving Tapscript trees.",
        url: "https://github.com/bitcoin/bips/blob/master/bip-0360.mediawiki",
    },
    ReadingEntry {
        ref_num: 12,
        title: "BIP-361: Post-Quantum Migration & Legacy Signature Sunset",
        author: "Jameson Lopp, Christian Papathanasiou, Ian Smith, Joe Ross, Steve Vaile, Pierre-Luc Dallaire-Demers",
        venue: "bitcoin/bips",
        date: "Draft (Informational)",
        summary: "Informational roadmap proposing a two-phase sunset (Phase A output restriction, Phase B legacy spend restriction) once a post-quantum signature scheme is active.",
        url: "https://github.com/bitcoin/bips/blob/master/bip-0361.mediawiki",
    },
    ReadingEntry {
        ref_num: 13,
        title: "FIPS 205: Stateless Hash-Based Digital Signature Standard (SLH-DSA)",
        author: "NIST CSRC",
        venue: "FIPS 205 Final",
        date: "2024-08",
        summary: "Standardized stateless hash-based signature specification (derived from SPHINCS+) that underpins SHRINCS's stateless fallback parachute.",
        url: "https://csrc.nist.gov/pubs/fips/205/final",
    },
];

const READING_CATALYST: &[ReadingEntry] = &[
    ReadingEntry {
        ref_num: 14,
        title: "Joint statement from Anthropic and OpenAI on recent advances in cryptography",
        author: "Anthropic & OpenAI",
        venue: "anthropic.com",
        date: "2026-12-02",
        summary: "Joint AI-lab disclosure regarding frontier model evaluations touching classical cryptography, coordinated with U.S. government security agencies.",
        url: "https://www.anthropic.com/news/joint-statement-cryptography",
    },
    ReadingEntry {
        ref_num: 15,
        title: "Joint Statement on Recent Advances in Cryptographic and Cybersecurity Capabilities",
        author: "White House ONCD, NSA & CISA",
        venue: "cisa.gov",
        date: "2026-12-02",
        summary: "Official U.S. government advisory stating that recent AI-assisted cryptographic findings do not present an immediate, widespread threat while urging accelerated migration off legacy public-key cryptography.",
        url: "https://www.cisa.gov/news-events/news/joint-statement-recent-advances-cryptographic-and-cybersecurity-capabilities",
    },
    ReadingEntry {
        ref_num: 16,
        title: "Joint statement on transition to post-quantum cryptography",
        author: "Amazon, Anthropic, Apple, Cloudflare, Google, Meta, Microsoft, OpenAI & Oracle",
        venue: "anthropic.com",
        date: "2026-12-02",
        summary: "Coordinated technology-industry statement backing accelerated post-quantum cryptography migration timelines following the December 2 government advisories.",
        url: "https://www.anthropic.com/news/joint-statement-post-quantum-cryptography",
    },
];

fn find_reading_entry(num: u8) -> Option<&'static ReadingEntry> {
    READING_DELVING_3338
        .iter()
        .chain(READING_HASHCOVER.iter())
        .chain(READING_FOUNDATIONS.iter())
        .chain(READING_CATALYST.iter())
        .find(|e| e.ref_num == num)
}

// ---------------------------------------------------------------------------
// Main Page Component (Option A: 4x2 Bento Grid Hub -> Focused Workspace)
// ---------------------------------------------------------------------------

#[component]
pub fn PostQuantumLearnPage() -> impl IntoView {
    let exposed_btc_u64 = (snap::exposed_sats() / 100_000_000) as u64;
    let exposed_btc_str = format!("{} BTC", thousands(exposed_btc_u64));
    let exposed_utxos_m = format!("{:.1}M", snap::exposed_utxos() as f64 / 1e6);
    let exposed_pct =
        100.0 * snap::exposed_sats() as f64 / snap::TOTAL_SATS as f64;
    let snapshot_sub = format!(
        "{} UTXOs ({:.1}% supply · block #{})",
        exposed_utxos_m,
        exposed_pct,
        thousands(snap::BASE_HEIGHT)
    );

    // Initialize from `?topic=` so SSR and hydrate always agree.
    let location = leptos_router::hooks::use_location();
    let initial_topic = PqTopic::from_search(&location.search.get_untracked());
    let (active_topic, set_active_topic) = signal(initial_topic);
    let (highlighted_ref, set_highlighted_ref) = signal(Option::<u8>::None);
    let (return_topic, set_return_topic) = signal(Option::<PqTopic>::None);

    let open_topic = move |topic: Option<PqTopic>| {
        if topic != Some(PqTopic::ReadingList) {
            set_highlighted_ref.set(None);
            set_return_topic.set(None);
        }
        set_active_topic.set(topic);
        #[cfg(feature = "hydrate")]
        {
            PqTopic::sync_url(topic);
            if topic.is_some() {
                PqTopic::scroll_workspace_into_view();
            }
        }
    };

    let jump_to_ref = Callback::new(move |ref_num: u8| {
        let from = active_topic.get_untracked();
        if from != Some(PqTopic::ReadingList) {
            set_return_topic.set(from);
        }
        set_highlighted_ref.set(Some(ref_num));
        set_active_topic.set(Some(PqTopic::ReadingList));
        #[cfg(feature = "hydrate")]
        {
            PqTopic::sync_url(Some(PqTopic::ReadingList));
            request_animation_frame(move || {
                if let Some(doc) = leptos::prelude::window().document() {
                    if let Some(el) =
                        doc.get_element_by_id(&format!("ref-{ref_num}"))
                    {
                        el.scroll_into_view();
                    }
                }
            });
        }
    });

    view! {
        <Title text="Post-Quantum Bitcoin, SHRINCS & Cryptography Upgrade Guide | We Hodl BTC"/>
        <Meta
            name="description"
            content="Neutral, interactive technical reference on Bitcoin post-quantum security: address-type key exposure, P2MR script trees, SHRINCS hybrid signatures, WOTS+C key-reuse simulator, BIP-141 block-space math, Delving #3338 vs. Hashcover comparison, and a primary reading list for both sides."
        />
        <crate::extras::schema::SocialMeta
            title="Post-Quantum Bitcoin, SHRINCS & Cryptography Upgrade Guide | We Hodl BTC"
            description="Interactive SHRINCS Merkle map, WOTS+C simulator, address-exposure checker, neutral Delving #3338 vs. Hashcover breakdown, and primary reading list for both sides."
            url="https://www.wehodlbtc.com/observatory/learn/post-quantum"
        />
        <Link rel="canonical" href="https://www.wehodlbtc.com/observatory/learn/post-quantum"/>
        <StaticJsonLd doc=static_docs::ARTICLE_POST_QUANTUM/>

        <crate::routes::observatory::shared::ObservatoryPageHeader
            title="Post-Quantum Bitcoin & SHRINCS"
            description="Neutral interactive reference on hash-based signatures, what the chain exposes, and the December 2026 cryptography upgrade debate"
        />

        <div class="pb-16 space-y-6">

            // ── At-a-Glance Strip (Always visible, flush edge-to-edge) ──
            <div class="grid grid-cols-2 lg:grid-cols-4 gap-3">
                <SpecStat
                    label="Exposed at Creation"
                    value=exposed_btc_str
                    sub=snapshot_sub
                />
                <SpecStat
                    label="SHRINCS Fast Path"
                    value="548 B".to_string()
                    sub="Stateful WOTS+C (137 vB after SegWit discount)".to_string()
                />
                <SpecStat
                    label="Stateless Parachute"
                    value="5,777 B".to_string()
                    sub="SLH-DSA fallback (safe after seed-phrase restore)".to_string()
                />
                <SpecStat
                    label="Active Debate"
                    value="2 Designs".to_string()
                    sub="Delving #3338 & Hashcover · Pre-BIP (Dec 2026)".to_string()
                />
            </div>

            // Anchor for smooth scrolling when opening or stepping between topics
            <div id="pq-workspace-anchor" class="scroll-mt-20"></div>

            // =================================================================
            // STATE 1: 3x3 TOPIC GRID HUB (shown when active_topic is None)
            // =================================================================
            <div class=move || if active_topic.get().is_none() { "space-y-4" } else { "hidden" }>
                <div class="flex flex-col sm:flex-row sm:items-center justify-between gap-2.5">
                    <p class="text-sm text-white/80">
                        "New to the debate? Start at "
                        <span class="font-mono text-white">"01 · Start Here"</span>
                        " for the plain-English timeline, or open any card directly."
                    </p>
                    <button
                        type="button"
                        on:click=move |_| open_topic(Some(PqTopic::StartHere))
                        class="inline-flex items-center gap-1.5 self-start sm:self-auto px-3.5 py-2 rounded-lg bg-[#f7931a]/15 border border-[#f7931a]/45 text-[#f7931a] hover:bg-[#f7931a]/25 text-xs sm:text-sm font-semibold cursor-pointer focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 transition-colors shrink-0"
                    >
                        "Start Here (01) \u{2192}"
                    </button>
                </div>

                <div class="grid grid-cols-1 sm:grid-cols-2 lg:grid-cols-3 gap-4">
                    {TOPICS.iter().map(|t| {
                        let id = t.id;
                        view! {
                            <button
                                type="button"
                                data-topic=t.slug
                                on:click=move |_| open_topic(Some(id))
                                class="group text-left bg-[#0d2137] border border-white/10 hover:border-[#f7931a]/55 hover:bg-[#0f2640] rounded-2xl p-5 flex flex-col justify-between gap-4 cursor-pointer focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 transition-all"
                            >
                                <div class="space-y-2.5">
                                    <div class="flex items-center justify-between gap-2">
                                        <span class="font-mono text-xs font-bold text-[#f7931a] bg-[#f7931a]/12 border border-[#f7931a]/30 rounded-md px-2 py-0.5">
                                            {t.num}
                                        </span>
                                        <span class=format!("text-[11px] font-mono uppercase tracking-wider px-2 py-0.5 rounded-full border {}", t.badge_cls)>
                                            {t.badge}
                                        </span>
                                    </div>
                                    <h2 class="text-base sm:text-[17px] font-semibold text-white group-hover:text-[#f7931a] transition-colors leading-snug">
                                        {t.title}
                                    </h2>
                                    <p class="text-[13.5px] sm:text-sm text-white/80 leading-relaxed">
                                        {t.teaser}
                                    </p>
                                </div>
                                <div class="flex items-center justify-between gap-2 pt-3 border-t border-white/[0.08] text-xs">
                                    <span class="font-mono text-white/75">{t.footer_tag}</span>
                                    <span class="font-semibold text-[#f7931a] group-hover:translate-x-0.5 transition-transform">
                                        "Open \u{2192}"
                                    </span>
                                </div>
                            </button>
                        }
                    }).collect_view()}
                </div>

                // Compact live Observatory strip below the 3x3 hub
                <div class="bg-[#0d2137] border border-white/10 rounded-2xl px-4 sm:px-5 py-3.5 flex flex-wrap items-center justify-between gap-3 text-xs sm:text-sm">
                    <span class="text-white/80">
                        "Looking for live chain data or BIP-9 signaling?"
                    </span>
                    <div class="flex flex-wrap items-center gap-4">
                        <a href="/observatory/charts/post-quantum" class="font-medium text-[#f7931a] hover:text-[#f4a949] focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 rounded transition-colors">
                            "Live PQ Exposure Charts \u{2192}"
                        </a>
                        <a href="/observatory/horizon" class="font-medium text-white/85 hover:text-[#f7931a] focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 rounded transition-colors">
                            "Horizon Protocol Debate \u{2192}"
                        </a>
                        <a href="/observatory/lookout?type=quantum_safe&window=all" class="font-medium text-white/80 hover:text-white focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 rounded transition-colors">
                            "Observed PQ Spends \u{2192}"
                        </a>
                    </div>
                </div>
            </div>

            // =================================================================
            // STATE 2: FOCUSED TOPIC WORKSPACE BAR (shown when a topic is open)
            // =================================================================
            <div class=move || if active_topic.get().is_some() { "bg-[#0d2137] border border-white/10 rounded-2xl p-3 sm:px-4 sm:py-3 flex flex-col lg:flex-row lg:items-center justify-between gap-3" } else { "hidden" }>
                <button
                    type="button"
                    on:click=move |_| open_topic(None)
                    class="inline-flex items-center gap-1.5 self-start lg:self-auto px-3 py-1.5 rounded-lg bg-[#0a1a2e] border border-white/15 hover:border-[#f7931a]/55 text-xs font-semibold text-white/90 hover:text-[#f7931a] cursor-pointer focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 transition-colors shrink-0"
                >
                    "\u{2190} All 9 Topics"
                </button>

                <nav aria-label="Post-Quantum topics" class="flex items-center gap-1.5 overflow-x-auto scrollbar-hide pb-0.5 lg:pb-0">
                    {TOPICS.iter().map(|t| {
                        let id = t.id;
                        view! {
                            <button
                                type="button"
                                aria-current=move || if active_topic.get() == Some(id) { Some("page") } else { None }
                                on:click=move |_| open_topic(Some(id))
                                class=move || if active_topic.get() == Some(id) {
                                    "shrink-0 inline-flex items-center gap-1.5 px-2.5 py-1.5 rounded-lg text-xs font-semibold bg-[#f7931a] text-[#091829] border border-[#f7931a] cursor-pointer focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 transition-colors"
                                } else {
                                    "shrink-0 inline-flex items-center gap-1.5 px-2.5 py-1.5 rounded-lg text-xs font-medium bg-[#0a1a2e] text-white/75 border border-white/10 hover:border-[#f7931a]/45 hover:text-white cursor-pointer focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 transition-colors"
                                }
                            >
                                <span class="font-mono text-[10.5px] opacity-80">{t.num}</span>
                                <span>{t.short_label}</span>
                            </button>
                        }
                    }).collect_view()}
                </nav>
            </div>

            // =================================================================
            // ALL 9 TOPIC PANELS (kept in SSR DOM for SEO; only active shown)
            // =================================================================

            // ── 01: START HERE (WHY THIS PAGE EXISTS & PLAIN-ENGLISH INTRO) ──
            <section
                id="start-here"
                class=move || if active_topic.get() == Some(PqTopic::StartHere) { "bg-[#0d2137] border border-white/10 rounded-2xl p-5 sm:p-7 space-y-6" } else { "hidden" }
            >
                <div class="space-y-2.5">
                    <p class="text-xs font-mono uppercase tracking-wider text-[#f7931a]">
                        "01 · Start Here"
                    </p>
                    <h2 class="text-xl sm:text-2xl text-white font-semibold">
                        "Why Everyone Is Talking About This and Why This Page Exists"
                    </h2>
                    <p class="text-sm sm:text-[15px] text-white/85 leading-relaxed max-w-4xl">
                        <strong class="text-white">"Bitcoin's cryptography is not broken today,"</strong>
                        " no live attack has been published, and no consensus upgrade is signaling on mainnet. Between November 30 and mid-December 2026, AI lab disclosures, U.S. government advisories, and accelerated big-tech migration pledges prompted Bitcoin protocol developers to publish competing upgrade blueprints. Here is how that unfolded:"
                    </p>
                </div>

                <div class="grid grid-cols-1 md:grid-cols-2 gap-4">
                    <div class="bg-[#0a1a2e] border border-white/10 rounded-xl p-4 sm:p-5 space-y-2">
                        <span class="inline-block text-[11px] font-mono uppercase tracking-wider px-2.5 py-0.5 rounded-full bg-violet-400/15 text-violet-300 border border-violet-400/30">
                            "1 · Nov 30, 2026"
                        </span>
                        <h3 class="text-base font-semibold text-white">
                            "Anthropic & AI lab disclosures"
                        </h3>
                        <p class="text-sm text-white/80 leading-relaxed">
                            "Anthropic published four theoretical lattice-cryptography papers produced with an unreleased Claude model (verified by cryptographers as impractical today). Alongside them, disclosures from Anthropic and OpenAI raised concerns that frontier AI models could accelerate cryptanalysis against classical elliptic-curve cryptography."
                            <CiteRef num=14 on_jump=jump_to_ref/>
                        </p>
                    </div>

                    <div class="bg-[#0a1a2e] border border-white/10 rounded-xl p-4 sm:p-5 space-y-2">
                        <span class="inline-block text-[11px] font-mono uppercase tracking-wider px-2.5 py-0.5 rounded-full bg-amber-400/15 text-amber-300 border border-amber-400/30">
                            "2 · Dec 2, 2026"
                        </span>
                        <h3 class="text-base font-semibold text-white">
                            "NSA, White House & big tech act"
                        </h3>
                        <p class="text-sm text-white/80 leading-relaxed">
                            "The White House (ONCD), NSA, and CISA issued urgent advisories pushing faster migration away from legacy public-key crypto while stating there was no immediate, widespread threat"
                            <CiteRef num=15 on_jump=jump_to_ref/>
                            ". Major tech firms (Google, Microsoft, Apple, Cloudflare, Amazon, Anthropic, and OpenAI) jointly backed accelerated 2027 migration timelines."
                            <CiteRef num=16 on_jump=jump_to_ref/>
                        </p>
                    </div>

                    <div class="bg-[#0a1a2e] border border-white/10 rounded-xl p-4 sm:p-5 space-y-2">
                        <span class="inline-block text-[11px] font-mono uppercase tracking-wider px-2.5 py-0.5 rounded-full bg-[#f7931a]/15 text-[#f7931a] border border-[#f7931a]/30">
                            "3 · Dec 7 to 12, 2026"
                        </span>
                        <h3 class="text-base font-semibold text-white">
                            "Bitcoin developers respond"
                        </h3>
                        <p class="text-sm text-white/80 leading-relaxed">
                            "Because Bitcoin relies on 256-bit elliptic curves (secp256k1) and consensus upgrades take years, ten developers published Delving #3338 on Dec 7 (P2MR + SHRINCS + P-521 + Tripwire)"
                            <CiteRef num=1 on_jump=jump_to_ref/>
                            ". On Dec 11, another group published Hashcover (minimalist P2MR + SHRINCS on secp256k1)"
                            <CiteRef num=4 on_jump=jump_to_ref/>
                            <CiteRef num=5 on_jump=jump_to_ref/>
                            ", sparking an active debate over scope and consensus risk."
                        </p>
                    </div>

                    <div class="bg-[#0a1a2e] border border-white/10 rounded-xl p-4 sm:p-5 space-y-2">
                        <span class="inline-block text-[11px] font-mono uppercase tracking-wider px-2.5 py-0.5 rounded-full bg-emerald-400/15 text-emerald-300 border border-emerald-400/30">
                            "4 · Why This Guide Exists"
                        </span>
                        <h3 class="text-base font-semibold text-white">
                            "Neutral math & primary sources"
                        </h3>
                        <p class="text-sm text-white/80 leading-relaxed">
                            "Most proposals agree on hash-based signatures (SHRINCS) as the long-term destination, while disagreeing sharply on what else belongs in Soft Fork #1. This guide avoids timelines and takes no side: use it to inspect address exposure, understand the cryptography, stress-test both designs, and read the primary threads directly."
                        </p>
                    </div>
                </div>

                <div class="bg-[#0a1a2e] border border-white/10 rounded-xl p-4 sm:p-5 space-y-3.5">
                    <div class="flex flex-wrap items-center justify-between gap-2">
                        <h3 class="text-base font-semibold text-white">
                            "60-Second Plain-English Decoder"
                        </h3>
                        <span class="text-xs font-mono text-white/75">
                            "4 terms you will see throughout this guide"
                        </span>
                    </div>
                    <div class="grid grid-cols-1 md:grid-cols-2 gap-3.5 text-sm leading-relaxed">
                        <div class="bg-[#0d2137]/80 border border-white/[0.08] rounded-lg p-3.5 space-y-1.5">
                            <p class="font-mono font-semibold text-[#f7931a]">"secp256k1"</p>
                            <p class="text-white/80">"Bitcoin's current elliptic-curve signature math. Compact (64 B) and battle-tested since 2009, but theoretically breakable by a large quantum computer once a public key is visible."</p>
                        </div>
                        <div class="bg-[#0d2137]/80 border border-white/[0.08] rounded-lg p-3.5 space-y-1.5">
                            <p class="font-mono font-semibold text-sky-300">"P2MR (BIP-360)"</p>
                            <p class="text-white/80">"Pay-to-Merkle-Root (bc1z...). A Taproot-style output without Taproot's exposed key-path spend, hiding all spending scripts behind a SHA-256 hash until you spend."</p>
                        </div>
                        <div class="bg-[#0d2137]/80 border border-white/[0.08] rounded-lg p-3.5 space-y-1.5">
                            <p class="font-mono font-semibold text-violet-300">"SHRINCS"</p>
                            <p class="text-white/80">"Quantum-resistant signatures built solely from SHA-256 hashes. Combines a small everyday fast path (548 B) with a seed-phrase-recovery backup (5,777 B) under one 48 B key."</p>
                        </div>
                        <div class="bg-[#0d2137]/80 border border-white/[0.08] rounded-lg p-3.5 space-y-1.5">
                            <p class="font-mono font-semibold text-amber-300">"P-521 & Tripwire"</p>
                            <p class="text-white/80">"The two contested add-ons in Soft Fork #1: a larger 521-bit classical curve bridge for migration speed, and a consensus disabling trigger meant to push wallets to build SHRINCS backups."</p>
                        </div>
                    </div>
                </div>

                <div class="space-y-3">
                    <p class="text-xs font-mono uppercase tracking-wider text-white/75">
                        "How This Guide Is Structured (Jump Anywhere or Step Through in Order)"
                    </p>
                    <div class="grid grid-cols-1 md:grid-cols-3 gap-3.5">
                        <button
                            type="button"
                            on:click=move |_| open_topic(Some(PqTopic::ThreatModel))
                            class="text-left bg-[#0a1a2e] border border-white/10 hover:border-[#f7931a]/55 rounded-xl p-4 space-y-1.5 cursor-pointer focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 transition-colors group"
                        >
                            <p class="font-mono text-xs text-[#f7931a]">"Part I · Topics 02 to 04"</p>
                            <p class="text-sm sm:text-[15px] font-semibold text-white group-hover:text-[#f7931a] transition-colors">"The Risk, P2MR & The Debate \u{2192}"</p>
                            <p class="text-[13.5px] text-white/75 leading-relaxed">"Check what every address exposes, see how P2MR holds new leaves, and compare the competing proposals."</p>
                        </button>
                        <button
                            type="button"
                            on:click=move |_| open_topic(Some(PqTopic::ShrincsKey))
                            class="text-left bg-[#0a1a2e] border border-white/10 hover:border-sky-400/55 rounded-xl p-4 space-y-1.5 cursor-pointer focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 transition-colors group"
                        >
                            <p class="font-mono text-xs text-sky-300">"Part II · Topics 05 to 07"</p>
                            <p class="text-sm sm:text-[15px] font-semibold text-white group-hover:text-sky-300 transition-colors">"Under the Hood: SHRINCS & Math \u{2192}"</p>
                            <p class="text-[13.5px] text-white/75 leading-relaxed">"Trace SHRINCS Merkle paths, play with the 32x16 WOTS+C matrix, and run exact BIP-141 block-space math."</p>
                        </button>
                        <button
                            type="button"
                            on:click=move |_| open_topic(Some(PqTopic::SelfCustody))
                            class="text-left bg-[#0a1a2e] border border-white/10 hover:border-emerald-400/55 rounded-xl p-4 space-y-1.5 cursor-pointer focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 transition-colors group"
                        >
                            <p class="font-mono text-xs text-emerald-300">"Part III · Topics 08 to 09"</p>
                            <p class="text-sm sm:text-[15px] font-semibold text-white group-hover:text-emerald-300 transition-colors">"Self-Custody & Primary Sources \u{2192}"</p>
                            <p class="text-[13.5px] text-white/75 leading-relaxed">"Review practical cold-storage habits today, open live node trackers, and read both sides directly."</p>
                        </button>
                    </div>
                </div>
            </section>

            // ── 02: THREAT MODEL & ADDRESS EXPOSURE CHECKER ──────────
            <section
                id="threat-model"
                class=move || if active_topic.get() == Some(PqTopic::ThreatModel) { "bg-[#0d2137] border border-white/10 rounded-2xl p-5 sm:p-7 space-y-5" } else { "hidden" }
            >
                <div>
                    <p class="text-xs font-mono uppercase tracking-wider text-[#f7931a] mb-1">
                        "02 · Threat Model & Chain Visibility"
                    </p>
                    <h2 class="text-xl sm:text-2xl text-white font-semibold mb-2">
                        "The Cryptographic Threat Model and What Is Exposed on Chain"
                    </h2>
                    <p class="text-sm sm:text-[15px] text-white/85 leading-relaxed max-w-4xl">
                        "Bitcoin's post-quantum discussion is a question about "
                        <strong class="text-white">"public keys"</strong>
                        ", not addresses, and not timelines. Nothing on this page predicts when or whether elliptic-curve cryptography will break. Instead, it separates the exact cryptographic risks under debate and shows what every output type actually reveals on chain."
                    </p>
                </div>

                <div class="grid grid-cols-1 md:grid-cols-3 gap-3.5">
                    <div class="bg-[#0a1a2e] border border-white/10 rounded-xl p-4 space-y-2">
                        <span class="inline-block text-[11px] font-mono uppercase tracking-wider px-2 py-0.5 rounded-full bg-[#f7931a]/15 text-[#f7931a] border border-[#f7931a]/30">
                            "Threat A · Quantum (Shor)"
                        </span>
                        <h3 class="text-base font-semibold text-white">
                            "Recovers private keys from visible pubkeys"
                        </h3>
                        <p class="text-sm text-white/80 leading-relaxed">
                            "Shor's algorithm breaks elliptic-curve discrete logarithms (both secp256k1 and NIST P-521) whenever a public key is visible. Coins face either "
                            <strong class="text-white">"long exposure"</strong>
                            " (pubkey sitting on chain while unspent) or "
                            <strong class="text-white">"short exposure"</strong>
                            " (pubkey revealed in the mempool while a spend waits to confirm)."
                        </p>
                    </div>

                    <div class="bg-[#0a1a2e] border border-white/10 rounded-xl p-4 space-y-2">
                        <span class="inline-block text-[11px] font-mono uppercase tracking-wider px-2 py-0.5 rounded-full bg-amber-400/15 text-amber-300 border border-amber-400/30">
                            "Threat B · Dec 2026 Catalyst"
                        </span>
                        <h3 class="text-base font-semibold text-white">
                            "Classical / AI curve-weakening debate"
                        </h3>
                        <p class="text-sm text-white/80 leading-relaxed">
                            "Why did a 521-bit elliptic curve (NIST P-521) appear in December 2026 when P-521 is also broken by quantum computers? Because separate speculation around classical or AI-assisted attacks on 256-bit curves prompted some developers to propose a larger classical bridge alongside hash-based signatures."
                        </p>
                    </div>

                    <div class="bg-[#0a1a2e] border border-white/10 rounded-xl p-4 space-y-2">
                        <span class="inline-block text-[11px] font-mono uppercase tracking-wider px-2 py-0.5 rounded-full bg-emerald-400/15 text-emerald-300 border border-emerald-400/30">
                            "Why SHA-256 Survives"
                        </span>
                        <h3 class="text-base font-semibold text-white">
                            "Hash functions resist Shor's algorithm"
                        </h3>
                        <p class="text-sm text-white/80 leading-relaxed">
                            "Quantum computers do not break SHA-256 exponentially. Grover's algorithm only offers a quadratic search speedup (halving 256-bit preimage resistance to 128-bit security). That is why both major proposals converge on "
                            <strong class="text-white">"SHRINCS"</strong>
                            ": signatures built solely on SHA-256."
                        </p>
                    </div>
                </div>

                <AddressExposureChecker/>
            </section>

            // ── 03: INTERACTIVE P2MR SCRIPT-TREE COMPARE ─────────────
            <section
                id="p2mr-output"
                class=move || if active_topic.get() == Some(PqTopic::P2mrTrees) { "bg-[#0d2137] border border-white/10 rounded-2xl p-5 sm:p-7 space-y-4" } else { "hidden" }
            >
                <div>
                    <p class="text-xs font-mono uppercase tracking-wider text-[#f7931a] mb-1">
                        "03 · Output Architecture"
                    </p>
                    <h2 class="text-xl sm:text-2xl text-white font-semibold mb-2">
                        "How P2MR (BIP-360) Hosts Both Classical and Quantum-Safe Leaves"
                    </h2>
                    <p class="text-sm sm:text-[15px] text-white/85 leading-relaxed max-w-4xl">
                        "Both December 2026 upgrade designs agree on the outer container: a "
                        <strong class="text-white">"Pay-to-Merkle-Root (P2MR)"</strong>
                        <CiteRef num=11 on_jump=jump_to_ref/>
                        " output ("
                        <code class="text-white font-mono text-[13px]">"bc1z..."</code>
                        ") that commits to a SHA-256 Merkle tree of spending scripts without Taproot's exposed key-path spend. Where they split is what goes inside the leaves and whether consensus enforces a disabling trigger."
                    </p>
                </div>

                <P2mrArchitectureCompare/>
            </section>

            // ── 04: PROPOSAL SHOWDOWN (NEUTRAL, STEELMANNED) ─────────
            <section
                id="proposal-showdown"
                class=move || if active_topic.get() == Some(PqTopic::Proposals) { "bg-[#0d2137] border border-white/10 rounded-2xl p-5 sm:p-7 space-y-5" } else { "hidden" }
            >
                <div>
                    <p class="text-xs font-mono uppercase tracking-wider text-[#f7931a] mb-1">
                        "04 · Proposal Showdown (December 2026)"
                    </p>
                    <h2 class="text-xl sm:text-2xl text-white font-semibold mb-2">
                        "Delving #3338 vs. Hashcover vs. BIP-360 / BIP-361"
                    </h2>
                    <p class="text-sm sm:text-[15px] text-white/85 leading-relaxed max-w-4xl">
                        "Both major December 2026 upgrade designs agree on hash-committed outputs (P2MR) and SHA-256 signatures (SHRINCS). The real disagreement sits on two concrete choices: whether to add NIST P-521 as a classical bridge, and whether to wire a consensus Tripwire into Soft Fork #1."
                    </p>
                </div>

                <div class="overflow-x-auto -mx-2 px-2">
                    <table class="w-full text-xs sm:text-sm min-w-[680px]">
                        <thead>
                            <tr class="text-left text-white/70 text-xs font-mono uppercase tracking-wider border-b border-white/10">
                                <th class="pb-2.5 pr-3">"Dimension"</th>
                                <th class="pb-2.5 pr-3 text-[#f7931a]">"Delving #3338"</th>
                                <th class="pb-2.5 pr-3 text-emerald-300">"Hashcover"</th>
                                <th class="pb-2.5 pr-3">"BIP-360 (P2MR)"</th>
                                <th class="pb-2.5">"BIP-361 (Sunset)"</th>
                            </tr>
                        </thead>
                        <tbody class="divide-y divide-white/[0.06] text-white/75">
                            {PROPOSAL_MATRIX.iter().map(|row| view! {
                                <tr class="hover:bg-white/[0.025] transition-colors">
                                    <td class="py-2.5 pr-3 font-semibold text-white/90 whitespace-nowrap">{row.dimension}</td>
                                    <td class="py-2.5 pr-3">{row.delving_3338}</td>
                                    <td class="py-2.5 pr-3">{row.hashcover}</td>
                                    <td class="py-2.5 pr-3 text-white/75">{row.bip_360}</td>
                                    <td class="py-2.5 text-white/75">{row.bip_361}</td>
                                </tr>
                            }).collect_view()}
                        </tbody>
                    </table>
                </div>

                <div class="space-y-4 pt-2">
                    <div class="bg-[#0a1a2e] border border-white/10 rounded-xl p-4 sm:p-5 space-y-3">
                        <div class="flex flex-wrap items-center gap-2">
                            <span class="px-2 py-0.5 rounded-full text-[11px] font-mono font-bold uppercase tracking-wider bg-amber-400/15 text-amber-300 border border-amber-400/30">
                                "Fault Line 1"
                            </span>
                            <h3 class="text-base font-semibold text-white">
                                "Adding NIST P-521 vs. Staying on secp256k1"
                            </h3>
                        </div>
                        <div class="grid grid-cols-1 md:grid-cols-2 gap-3.5 text-sm leading-relaxed">
                            <div class="bg-[#0d2137]/80 border border-white/[0.08] rounded-lg p-4 space-y-2">
                                <p class="font-semibold text-[#f7931a] text-xs uppercase tracking-wider">
                                    "The Case for P-521 (Delving #3338 · Wuille, Maxwell, Poinsot, Ruffing et al.)"
                                </p>
                                <p class="text-white/80">
                                    "Greg Maxwell and the Delving #3338 authors argue that stateful SHRINCS needs mature HSM and hardware-wallet support before it is safe for everyday high-volume use (such as exchanges), meaning early real-world SHRINCS adoption will lean heavily on "
                                    <strong class="text-white">"stateless SHRINCS (5,777 B)"</strong>
                                    ", roughly 29x larger than P-521 alone or "
                                    <strong class="text-white">"~20x larger than a P-521 + secp256k1 hybrid"</strong>
                                    <CiteRef num=5 on_jump=jump_to_ref/>
                                    ". Without a compact bridge, migrating under congestion starves block space and prices out small UTXOs"
                                    <CiteRef num=1 on_jump=jump_to_ref/>
                                    <CiteRef num=3 on_jump=jump_to_ref/>
                                    ". Users skeptical of a NIST-standardized curve can hybridize P-521 with secp256k1 (requiring an attacker to break both) while keeping native BIP-32 HD xpubs. As a libsecp256k1 co-author, Maxwell also strongly advises against designing a new larger Koblitz curve: k1 curves carry extra algebraic structure that provably weakens generic security for a small ~20% speedup, and inventing new curves before recent cryptanalytic advances are fully digested is not conservative and introduces patent/IPR risk."
                                    <CiteRef num=5 on_jump=jump_to_ref/>
                                </p>
                            </div>
                            <div class="bg-[#0d2137]/80 border border-white/[0.08] rounded-lg p-4 space-y-2">
                                <p class="font-semibold text-emerald-300 text-xs uppercase tracking-wider">
                                    "The Case for Staying on secp256k1 (Hashcover · O'Beirne, Black, Atack, Rijndael)"
                                </p>
                                <p class="text-white/80">
                                    "Hashcover's authors point out that P-521 is still vulnerable to quantum Shor's algorithm, meaning it adds permanent consensus complexity and a brand-new NIST curve for a temporary bridge without public evidence that secp256k1 is weakened"
                                    <CiteRef num=4 on_jump=jump_to_ref/>
                                    ". Staying on secp256k1 avoids adding a government-standardized NIST curve to consensus, keeps battle-tested MuSig2, FROST, and BIP-32 hardware wallets untouched today, and leaves room to evaluate whether a larger classical curve is ever needed later if real math demands one."
                                    <CiteRef num=5 on_jump=jump_to_ref/>
                                    <CiteRef num=6 on_jump=jump_to_ref/>
                                </p>
                            </div>
                        </div>
                    </div>

                    <div class="bg-[#0a1a2e] border border-white/10 rounded-xl p-4 sm:p-5 space-y-3">
                        <div class="flex flex-wrap items-center gap-2">
                            <span class="px-2 py-0.5 rounded-full text-[11px] font-mono font-bold uppercase tracking-wider bg-sky-400/15 text-sky-300 border border-sky-400/30">
                                "Fault Line 2"
                            </span>
                            <h3 class="text-base font-semibold text-white">
                                "The Consensus Tripwire: Wallet Forcing Mechanism vs. Precedent Risk"
                            </h3>
                        </div>
                        <div class="grid grid-cols-1 md:grid-cols-2 gap-3.5 text-sm leading-relaxed">
                            <div class="bg-[#0d2137]/80 border border-white/[0.08] rounded-lg p-4 space-y-2">
                                <p class="font-semibold text-[#f7931a] text-xs uppercase tracking-wider">
                                    "The Case for Tripwire (Pieter Wuille · Delving #3485)"
                                </p>
                                <p class="text-white/80">
                                    "In Delving Bitcoin #3485, Pieter Wuille clarified that the P-521 NUMS-point Tripwire is "
                                    <strong class="text-white">"not meant to be an active security kill-switch against an attacker"</strong>
                                    <CiteRef num=2 on_jump=jump_to_ref/>
                                    ". Its real purpose is incentive alignment: without a day-one consensus expectation that ECC leaves can be disabled, wallet developers will ship ECC-only P2MR outputs and skip building and testing SHRINCS backup leaves until an emergency hits, turning any future ECC-disabling soft fork into a confiscatory fight. Delving #3338 explicitly scopes this to new outputs only and takes no stance on freezing legacy coins."
                                    <CiteRef num=1 on_jump=jump_to_ref/>
                                    <CiteRef num=2 on_jump=jump_to_ref/>
                                </p>
                            </div>
                            <div class="bg-[#0d2137]/80 border border-white/[0.08] rounded-lg p-4 space-y-2">
                                <p class="font-semibold text-emerald-300 text-xs uppercase tracking-wider">
                                    "The Case Against a Mandatory Tripwire (Hashcover · Greg Maxwell)"
                                </p>
                                <p class="text-white/80">
                                    "Opponents span both sides of the P-521 debate. Hashcover's authors and Greg Maxwell warn that a non-opt-in consensus Tripwire blurs into freeze/burn politics"
                                    <CiteRef num=4 on_jump=jump_to_ref/>
                                    <CiteRef num=12 on_jump=jump_to_ref/>
                                    ", delays shipping a secure option, and attempts anti-footgunning at the consensus layer when hardware-wallet safety belongs at the application layer. Maxwell also stresses keeping secp256k1 usable in a hidden branch so small UTXOs are not effectively lost to migration fee spikes before attacks are material, noting that any user who actually wants a tripwire could instead use an opt-in key flag bit without forcing it protocol-wide."
                                    <CiteRef num=5 on_jump=jump_to_ref/>
                                </p>
                            </div>
                        </div>
                    </div>

                    <div class="bg-[#0a1a2e] border border-white/10 rounded-xl p-4 sm:p-5 space-y-3">
                        <div class="flex flex-wrap items-center gap-2">
                            <span class="px-2 py-0.5 rounded-full text-[11px] font-mono font-bold uppercase tracking-wider bg-violet-400/15 text-violet-300 border border-violet-400/30">
                                "Not a Binary Split"
                            </span>
                            <h3 class="text-base font-semibold text-white">
                                "The Two Fault Lines Are Independent"
                            </h3>
                        </div>
                        <p class="text-sm text-white/80 leading-relaxed">
                            "Because P-521 and Tripwire solve different problems, developers do not fall neatly into two camps. Three distinct design stances are active in the December 2026 threads:"
                        </p>
                        <div class="grid grid-cols-1 md:grid-cols-3 gap-3.5 text-sm leading-relaxed">
                            <div class="bg-[#0d2137]/80 border border-[#f7931a]/25 rounded-lg p-3.5 space-y-1.5">
                                <p class="font-semibold text-[#f7931a]">
                                    "Delving #3338"
                                    <CiteRef num=1 on_jump=jump_to_ref/>
                                    <CiteRef num=2 on_jump=jump_to_ref/>
                                </p>
                                <p class="text-white/80">"P2MR + SHRINCS + P-521 (optional + k1) + mandatory Tripwire on ECC leaves."</p>
                            </div>
                            <div class="bg-[#0d2137]/80 border border-violet-400/25 rounded-lg p-3.5 space-y-1.5">
                                <p class="font-semibold text-violet-300">
                                    "Middle Ground (e.g. Greg Maxwell)"
                                    <CiteRef num=5 on_jump=jump_to_ref/>
                                </p>
                                <p class="text-white/80">"P2MR + SHRINCS + optional P-521 (+ k1 hybrid) + hidden k1 branch, with no mandatory Tripwire (opt-in flag bit at most)."</p>
                            </div>
                            <div class="bg-[#0d2137]/80 border border-emerald-400/25 rounded-lg p-3.5 space-y-1.5">
                                <p class="font-semibold text-emerald-300">
                                    "Hashcover"
                                    <CiteRef num=4 on_jump=jump_to_ref/>
                                    <CiteRef num=7 on_jump=jump_to_ref/>
                                </p>
                                <p class="text-white/80">"P2MR + SHRINCS + existing secp256k1 only. No P-521 and no Tripwire in Soft Fork #1."</p>
                            </div>
                        </div>
                    </div>
                </div>

                <ProposalScenarioStressTest/>

                <div class="flex flex-wrap items-center justify-between gap-2 bg-[#0a1a2e] border border-white/10 rounded-xl px-4 py-3 text-sm">
                    <span class="text-white/80">"Want to read the original developer threads and specs for both sides?"</span>
                    <button
                        type="button"
                        on:click=move |_| open_topic(Some(PqTopic::ReadingList))
                        class="font-semibold text-[#f7931a] hover:text-[#f4a949] cursor-pointer focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 rounded transition-colors"
                    >
                        "Open 09 · Primary Reading List \u{2192}"
                    </button>
                </div>
            </section>

            // ── 05: INTERACTIVE SHRINCS HYBRID KEY TREE ──────────────
            <section
                id="shrincs-map"
                class=move || if active_topic.get() == Some(PqTopic::ShrincsKey) { "bg-[#0d2137] border border-white/10 rounded-2xl p-5 sm:p-7 space-y-5" } else { "hidden" }
            >
                <div>
                    <p class="text-xs font-mono uppercase tracking-wider text-[#f7931a] mb-1">
                        "05 · Interactive SHRINCS Architecture"
                    </p>
                    <h2 class="text-xl sm:text-2xl text-white font-semibold mb-2">
                        "The Complete SHRINCS Key: Two Worlds Under One 48-Byte Public Key"
                    </h2>
                    <p class="text-sm sm:text-[15px] text-white/85 leading-relaxed max-w-4xl">
                        "Pure hash-based signatures have always faced a painful tradeoff: "
                        <strong class="text-white">"stateful"</strong>
                        " schemes (like XMSS) are small (~500 bytes) but break catastrophically if a wallet loses its spend counter after a seed-phrase restore, while "
                        <strong class="text-white">"stateless"</strong>
                        " schemes (like FIPS 205 SLH-DSA"
                        <CiteRef num=13 on_jump=jump_to_ref/>
                        ") need zero state tracking but swell to ~5.8 to 8 KB per signature. "
                        <strong class="text-white">"SHRINCS"</strong>
                        " (Shrunken SPHINCS, designed by Jonas Nick and Mikhail Kudinov"
                        <CiteRef num=8 on_jump=jump_to_ref/>
                        <CiteRef num=9 on_jump=jump_to_ref/>
                        <CiteRef num=10 on_jump=jump_to_ref/>
                        ") combines both worlds under one 48-byte public key ("
                        <code class="font-mono text-[13px] text-white">"pk_seed || sl_root || sf_root"</code>
                        ")."
                    </p>
                </div>

                <ShrincsMerkleExplorer on_zoom_wots=Callback::new(move |_| open_topic(Some(PqTopic::WotsMatrix)))/>
            </section>

            // ── 06: INTERACTIVE WOTS+C 32x16 MATRIX ──────────────────
            <section
                id="wots-matrix"
                class=move || if active_topic.get() == Some(PqTopic::WotsMatrix) { "bg-[#0d2137] border border-white/10 rounded-2xl p-5 sm:p-7 space-y-5" } else { "hidden" }
            >
                <div>
                    <p class="text-xs font-mono uppercase tracking-wider text-[#f7931a] mb-1">
                        "06 · Interactive One-Time Key Simulator"
                    </p>
                    <h2 class="text-xl sm:text-2xl text-white font-semibold mb-2">
                        "Inside ONE WOTS+C Leaf: 32 Hash Chains x 16 Steps"
                    </h2>
                    <p class="text-sm sm:text-[15px] text-white/85 leading-relaxed max-w-4xl">
                        "Every leaf in SHRINCS's stateful checkbook is a "
                        <strong class="text-white">"Winternitz One-Time Signature with Constant-Sum grinding (WOTS+C)"</strong>
                        <CiteRef num=8 on_jump=jump_to_ref/>
                        <CiteRef num=10 on_jump=jump_to_ref/>
                        ". Interact with all 32 SHA-256 chains below to see why signing once is unforgeable and why reusing the exact same leaf on a second transaction leaks secret steps."
                    </p>
                </div>

                <WotsMatrixExplorer/>
            </section>

            // ── 07: SCALE & BLOCK-SPACE MATH ─────────────────────────
            <section
                id="block-space"
                class=move || if active_topic.get() == Some(PqTopic::BlockSpace) { "bg-[#0d2137] border border-white/10 rounded-2xl p-5 sm:p-7 space-y-5" } else { "hidden" }
            >
                <div>
                    <p class="text-xs font-mono uppercase tracking-wider text-[#f7931a] mb-1">
                        "07 · Scale & Block-Space Math"
                    </p>
                    <h2 class="text-xl sm:text-2xl text-white font-semibold mb-2">
                        "True-to-Scale Footprint & the SegWit Witness Discount"
                    </h2>
                    <p class="text-sm sm:text-[15px] text-white/85 leading-relaxed max-w-4xl">
                        "Raw byte counts only tell half the story on Bitcoin. Because SegWit (including SegWit v2 / BIP-360 P2MR"
                        <CiteRef num=11 on_jump=jump_to_ref/>
                        ") places signatures in witness data, every witness byte costs "
                        <strong class="text-white">"1 weight unit (0.25 vB)"</strong>
                        " rather than 4 weight units. Compare both raw size and real block capacity below to see why stateful SHRINCS"
                        <CiteRef num=10 on_jump=jump_to_ref/>
                        " is practical for normal spends while stateless fallback drives the P-521 migration-speed debate."
                        <CiteRef num=5 on_jump=jump_to_ref/>
                    </p>
                </div>

                <FootprintAndBlockSpace/>
            </section>

            // ── 08: PRACTICAL SELF-CUSTODY TODAY + LIVE CHAIN BRIDGE ─
            <section
                id="self-custody"
                class=move || if active_topic.get() == Some(PqTopic::SelfCustody) { "bg-[#0d2137] border border-white/10 rounded-2xl p-5 sm:p-7 space-y-5" } else { "hidden" }
            >
                <div>
                    <p class="text-xs font-mono uppercase tracking-wider text-[#f7931a] mb-1">
                        "08 · Practical Self-Custody & Live Chain Reality"
                    </p>
                    <h2 class="text-xl sm:text-2xl text-white font-semibold mb-2">
                        "What Self-Custody Holders Should Do Today"
                    </h2>
                    <p class="text-sm sm:text-[15px] text-white/85 leading-relaxed max-w-4xl">
                        "Protocol debates move fast online while Bitcoin consensus moves deliberately on chain. Keeping your cold-storage habits clean already gives you the strongest posture available today."
                    </p>
                </div>

                <div class="grid grid-cols-1 md:grid-cols-3 gap-3.5 text-sm">
                    <div class="bg-[#0a1a2e] border border-white/10 rounded-xl p-4 sm:p-5 space-y-2">
                        <p class="text-base font-semibold text-white">"1. No emergency action today"</p>
                        <p class="text-white/80 leading-relaxed">
                            "Neither Delving #3338 nor Hashcover is activated or signaling on mainnet (no BIP-9 activation bit is assigned). Any service claiming you must rush-migrate your bitcoin to a proprietary wallet today is selling hype, not security."
                        </p>
                    </div>
                    <div class="bg-[#0a1a2e] border border-white/10 rounded-xl p-4 sm:p-5 space-y-2">
                        <p class="text-base font-semibold text-white">"2. Practice single-use address hygiene"</p>
                        <p class="text-white/80 leading-relaxed">
                            "Never reuse a receiving address. Fresh Native SegWit v0 outputs ("
                            <code class="text-white font-mono text-xs">"bc1q..."</code>
                            ", both P2WPKH and 32-byte SHA-256 P2WSH multisig) keep your public keys behind a hash until spend. Understand that Taproot ("
                            <code class="text-white font-mono text-xs">"bc1p..."</code>
                            ") publishes a tweaked public key at creation by design."
                        </p>
                    </div>
                    <div class="bg-[#0a1a2e] border border-white/10 rounded-xl p-4 sm:p-5 space-y-2">
                        <p class="text-base font-semibold text-white">"3. Verify from real chain data"</p>
                        <p class="text-white/80 leading-relaxed">
                            "My own archival node's full UTXO snapshot (block #"
                            {thousands(snap::BASE_HEIGHT)}
                            ") shows "
                            <strong class="text-white">{format!("{} BTC", thousands(exposed_btc_u64))}</strong>
                            " in key-publishing UTXOs, and 88% of it sits in 2009 to 2012 P2PK outputs. Track live changes directly in the Observatory rather than relying on recycled headlines."
                        </p>
                    </div>
                </div>

                <div class="grid grid-cols-1 sm:grid-cols-3 gap-3.5">
                    <a href="/observatory/charts/post-quantum" class="block bg-[#0a1a2e] border border-[#f7931a]/30 hover:border-[#f7931a]/70 rounded-xl p-4 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 transition-colors group">
                        <p class="text-[11px] font-mono uppercase tracking-wider text-[#f7931a]">"Live Node Charts"</p>
                        <p class="text-[15px] font-semibold text-white mt-1 group-hover:text-[#f7931a] transition-colors">"Post-Quantum Exposure \u{2192}"</p>
                        <p class="text-[13.5px] text-white/75 mt-1 leading-relaxed">"Unspent exposed BTC over time, creation-year cohorts, and same-tx address reuse."</p>
                    </a>
                    <a href="/observatory/horizon" class="block bg-[#0a1a2e] border border-white/10 hover:border-[#f7931a]/50 rounded-xl p-4 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 transition-colors group">
                        <p class="text-[11px] font-mono uppercase tracking-wider text-sky-300">"Consensus Tracker"</p>
                        <p class="text-[15px] font-semibold text-white mt-1 group-hover:text-[#f7931a] transition-colors">"Horizon Protocol Debate \u{2192}"</p>
                        <p class="text-[13.5px] text-white/75 mt-1 leading-relaxed">"Live BIP-9 version-bit signaling scanner, soft-fork history, and 11 proposal briefs."</p>
                    </a>
                    <a href="/observatory/lookout?type=quantum_safe&window=all" class="block bg-[#0a1a2e] border border-white/10 hover:border-[#f7931a]/50 rounded-xl p-4 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 transition-colors group">
                        <p class="text-[11px] font-mono uppercase tracking-wider text-cyan-300">"Live Forensics"</p>
                        <p class="text-[15px] font-semibold text-white mt-1 group-hover:text-[#f7931a] transition-colors">"Observed PQ Spends \u{2192}"</p>
                        <p class="text-[13.5px] text-white/75 mt-1 leading-relaxed">"Experimental Lamport and Winternitz hash-based script spends detected on mainnet."</p>
                    </a>
                </div>
            </section>

            // ── 09: PRIMARY READING LIST (BOTH SIDES + FOUNDATIONS) ──
            <section
                id="reading-list"
                class=move || if active_topic.get() == Some(PqTopic::ReadingList) { "bg-[#0d2137] border border-white/10 rounded-2xl p-5 sm:p-7 space-y-6" } else { "hidden" }
            >
                <div>
                    <p class="text-xs font-mono uppercase tracking-wider text-[#f7931a] mb-1">
                        "09 · Primary Reading List"
                    </p>
                    <h2 class="text-xl sm:text-2xl text-white font-semibold mb-2">
                        "Read Both Sides Directly"
                    </h2>
                    <p class="text-sm sm:text-[15px] text-white/85 leading-relaxed max-w-4xl">
                        "This debate is actively evolving as cryptographers and Bitcoin protocol developers publish new analysis. Rather than taking a side, this library organizes primary threads, specifications, papers, and catalyst statements by perspective so you can evaluate the arguments firsthand. Every numbered citation badge ([1] to [16]) in this guide links here."
                    </p>
                </div>

                {move || {
                    highlighted_ref.get().map(|num| {
                        let back = return_topic.get();
                        view! {
                            <div class="flex flex-wrap items-center justify-between gap-2.5 bg-[#f7931a]/12 border border-[#f7931a]/40 rounded-xl px-4 py-2.5 text-xs sm:text-sm">
                                <span class="text-white/90">
                                    "Showing source "
                                    <span class="font-mono font-bold text-[#f7931a]">{format!("[{num}]")}</span>
                                </span>
                                <div class="flex items-center gap-3">
                                    {back.map(|from_t| {
                                        let m = from_t.meta();
                                        view! {
                                            <button
                                                type="button"
                                                on:click=move |_| open_topic(Some(from_t))
                                                class="font-semibold text-[#f7931a] hover:text-[#f4a949] cursor-pointer focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 rounded transition-colors"
                                            >
                                                {format!("\u{2190} Return to {} · {}", m.num, m.short_label)}
                                            </button>
                                        }
                                    })}
                                    <button
                                        type="button"
                                        on:click=move |_| {
                                            set_highlighted_ref.set(None);
                                            set_return_topic.set(None);
                                        }
                                        class="text-white/65 hover:text-white cursor-pointer focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 rounded transition-colors"
                                    >
                                        "Clear"
                                    </button>
                                </div>
                            </div>
                        }
                    })
                }}

                // Two-column perspective split: Delving #3338 vs. Hashcover
                <div class="grid grid-cols-1 lg:grid-cols-2 gap-4">
                    <div class="bg-[#0a1a2e] border border-[#f7931a]/25 rounded-xl p-4 sm:p-5 space-y-3">
                        <div class="flex flex-wrap items-center justify-between gap-2 pb-2 border-b border-white/10">
                            <div>
                                <span class="text-[11px] font-mono uppercase tracking-wider text-[#f7931a]">"Perspective A · [1] to [3]"</span>
                                <h3 class="text-base font-semibold text-white">
                                    "Delving #3338 (P2MR + SHRINCS + P-521 + Tripwire)"
                                </h3>
                            </div>
                            <span class="text-xs font-mono text-white/70">
                                {format!("{} sources", READING_DELVING_3338.len())}
                            </span>
                        </div>
                        <div class="space-y-3">
                            {READING_DELVING_3338.iter().map(|entry| view! {
                                <ReadingCard entry=entry accent="text-[#f7931a]" highlighted_ref=highlighted_ref/>
                            }).collect_view()}
                        </div>
                    </div>

                    <div class="bg-[#0a1a2e] border border-emerald-400/25 rounded-xl p-4 sm:p-5 space-y-3">
                        <div class="flex flex-wrap items-center justify-between gap-2 pb-2 border-b border-white/10">
                            <div>
                                <span class="text-[11px] font-mono uppercase tracking-wider text-emerald-300">"Perspective B · [4] to [7]"</span>
                                <h3 class="text-base font-semibold text-white">
                                    "Hashcover & Cross-Cutting Critiques"
                                </h3>
                            </div>
                            <span class="text-xs font-mono text-white/70">
                                {format!("{} sources", READING_HASHCOVER.len())}
                            </span>
                        </div>
                        <div class="space-y-3">
                            {READING_HASHCOVER.iter().map(|entry| view! {
                                <ReadingCard entry=entry accent="text-emerald-300" highlighted_ref=highlighted_ref/>
                            }).collect_view()}
                        </div>
                    </div>
                </div>

                // Foundational Cryptography & BIP Specs
                <div class="bg-[#0a1a2e] border border-white/10 rounded-xl p-4 sm:p-5 space-y-3">
                    <div class="flex flex-wrap items-center justify-between gap-2 pb-2 border-b border-white/10">
                        <div>
                            <span class="text-[11px] font-mono uppercase tracking-wider text-sky-300">"Shared Foundations · [8] to [13]"</span>
                            <h3 class="text-base font-semibold text-white">
                                "SHRINCS Research, BIPs & Cryptographic Standards"
                            </h3>
                        </div>
                        <span class="text-xs font-mono text-white/70">
                            {format!("{} sources", READING_FOUNDATIONS.len())}
                        </span>
                    </div>
                    <div class="grid grid-cols-1 md:grid-cols-2 gap-3">
                        {READING_FOUNDATIONS.iter().map(|entry| view! {
                            <ReadingCard entry=entry accent="text-sky-300" highlighted_ref=highlighted_ref/>
                        }).collect_view()}
                    </div>
                </div>

                // Nov-Dec 2026 Catalyst Statements
                <div class="bg-[#0a1a2e] border border-violet-400/25 rounded-xl p-4 sm:p-5 space-y-3">
                    <div class="flex flex-wrap items-center justify-between gap-2 pb-2 border-b border-white/10">
                        <div>
                            <span class="text-[11px] font-mono uppercase tracking-wider text-violet-300">"Nov-Dec 2026 Catalyst · [14] to [16]"</span>
                            <h3 class="text-base font-semibold text-white">
                                "AI Lab, Government & Industry Joint Statements"
                            </h3>
                        </div>
                        <span class="text-xs font-mono text-white/70">
                            {format!("{} sources", READING_CATALYST.len())}
                        </span>
                    </div>
                    <div class="grid grid-cols-1 md:grid-cols-3 gap-3">
                        {READING_CATALYST.iter().map(|entry| view! {
                            <ReadingCard entry=entry accent="text-violet-300" highlighted_ref=highlighted_ref/>
                        }).collect_view()}
                    </div>
                </div>
            </section>

            // =================================================================
            // BOTTOM STEPPER BAR (shown when a topic is focused)
            // =================================================================
            {move || active_topic.get().map(|cur| {
                let prev = cur.prev();
                let next = cur.next();
                let idx_display = cur.index() + 1;
                view! {
                    <div class="bg-[#0d2137] border border-white/10 rounded-2xl p-3.5 sm:px-5 sm:py-4 flex flex-wrap items-center justify-between gap-3">
                        {match prev {
                            Some(p) => view! {
                                <button
                                    type="button"
                                    on:click=move |_| open_topic(Some(p.id))
                                    class="inline-flex items-center gap-2 px-3.5 py-2 rounded-xl bg-[#0a1a2e] border border-white/15 hover:border-[#f7931a]/55 text-xs sm:text-sm font-medium text-white/85 hover:text-white cursor-pointer focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 transition-colors"
                                >
                                    <span>{format!("\u{2190} {} · {}", p.num, p.short_label)}</span>
                                </button>
                            }.into_any(),
                            None => view! {
                                <button
                                    type="button"
                                    on:click=move |_| open_topic(None)
                                    class="inline-flex items-center gap-2 px-3.5 py-2 rounded-xl bg-[#0a1a2e] border border-white/15 hover:border-[#f7931a]/55 text-xs sm:text-sm font-medium text-white/85 hover:text-white cursor-pointer focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 transition-colors"
                                >
                                    "\u{2190} All 9 Topics"
                                </button>
                            }.into_any(),
                        }}

                        <span class="text-xs font-mono text-white/70">
                            {format!("Topic {} of {}", idx_display, TOPICS.len())}
                        </span>

                        {match next {
                            Some(n) => view! {
                                <button
                                    type="button"
                                    on:click=move |_| open_topic(Some(n.id))
                                    class="inline-flex items-center gap-2 px-4 py-2 rounded-xl bg-[#f7931a] hover:bg-[#f4a949] text-[#091829] text-xs sm:text-sm font-semibold cursor-pointer focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 transition-colors"
                                >
                                    <span>{format!("{} · {} \u{2192}", n.num, n.short_label)}</span>
                                </button>
                            }.into_any(),
                            None => view! {
                                <button
                                    type="button"
                                    on:click=move |_| open_topic(None)
                                    class="inline-flex items-center gap-2 px-4 py-2 rounded-xl bg-[#f7931a] hover:bg-[#f4a949] text-[#091829] text-xs sm:text-sm font-semibold cursor-pointer focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 transition-colors"
                                >
                                    "Back to All 9 Topics \u{2192}"
                                </button>
                            }.into_any(),
                        }}
                    </div>
                }
            })}

        </div>
    }
}

// ---------------------------------------------------------------------------
// Inline Citation Badge & Reading List Card Components
// ---------------------------------------------------------------------------

#[component]
fn CiteRef(num: u8, on_jump: Callback<u8>) -> impl IntoView {
    let tooltip = find_reading_entry(num)
        .map(|e| format!("[{}] {} ({})", e.ref_num, e.title, e.venue))
        .unwrap_or_else(|| format!("Reference [{num}]"));
    let aria = find_reading_entry(num)
        .map(|e| format!("Jump to source [{}]: {}", e.ref_num, e.title))
        .unwrap_or_else(|| format!("Jump to source [{num}]"));

    view! {
        <button
            type="button"
            title=tooltip
            aria-label=aria
            on:click=move |_| on_jump.run(num)
            class="inline-flex items-center px-1 py-0 ml-0.5 align-super text-[10.5px] leading-tight font-mono font-semibold text-[#f7931a] bg-[#f7931a]/12 hover:bg-[#f7931a]/25 border border-[#f7931a]/35 rounded cursor-pointer focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 transition-colors"
        >
            {format!("[{num}]")}
        </button>
    }
}

#[component]
fn ReadingCard(
    entry: &'static ReadingEntry,
    accent: &'static str,
    highlighted_ref: ReadSignal<Option<u8>>,
) -> impl IntoView {
    let ref_num = entry.ref_num;
    view! {
        <a
            id=format!("ref-{ref_num}")
            href=entry.url
            target="_blank"
            rel="noopener noreferrer"
            class=move || if highlighted_ref.get() == Some(ref_num) {
                "block scroll-mt-24 bg-[#102944] border border-[#f7931a] ring-2 ring-[#f7931a]/55 rounded-xl p-4 space-y-1.5 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 transition-all group"
            } else {
                "block scroll-mt-24 bg-[#0d2137] border border-white/[0.08] hover:border-[#f7931a]/45 rounded-xl p-4 space-y-1.5 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 transition-all group"
            }
        >
            <div class="flex flex-wrap items-center justify-between gap-2 text-xs font-mono">
                <div class="flex items-center gap-2 min-w-0">
                    <span class="px-1.5 py-0.5 rounded bg-[#f7931a]/15 border border-[#f7931a]/35 text-[#f7931a] font-bold shrink-0">
                        {format!("[{ref_num}]")}
                    </span>
                    <span class=accent>{entry.venue}</span>
                </div>
                <span class="text-white/70">{entry.date}</span>
            </div>
            <p class="text-sm sm:text-[15px] font-semibold text-white group-hover:text-[#f7931a] transition-colors leading-snug">
                {entry.title}
                <span class="inline-block ml-1 text-white/65 group-hover:text-[#f7931a]">"\u{2197}"</span>
            </p>
            <p class="text-xs text-white/75">{entry.author}</p>
            <p class="text-[13.5px] sm:text-sm text-white/80 leading-relaxed">{entry.summary}</p>
        </a>
    }
}

// ---------------------------------------------------------------------------
// Interactive Component 1: "What Does the Chain See?" Address Checker
// ---------------------------------------------------------------------------

#[component]
fn AddressExposureChecker() -> impl IntoView {
    let (selected, set_selected) = signal(AddressFormat::SegwitV0);

    let active_spec = Memo::new(move |_| {
        let cur = selected.get();
        ADDRESS_FORMATS
            .iter()
            .find(|f| f.id == cur)
            .copied()
            .unwrap_or(ADDRESS_FORMATS[0])
    });

    view! {
        <div class="bg-[#0a1a2e] border border-white/10 rounded-xl p-4 sm:p-5 space-y-4">
            <div>
                <h3 class="text-base font-semibold text-white">
                    "Interactive Check: What Does the Chain Actually See?"
                </h3>
                <p class="text-sm text-white/75 mt-0.5">
                    "Select any Bitcoin output format to see what is published at creation, while spending in the mempool, and if an address is reused."
                </p>
            </div>

            <div role="tablist" aria-label="Bitcoin address formats" class="flex flex-wrap gap-2">
                {ADDRESS_FORMATS.iter().map(|fmt| {
                    let id = fmt.id;
                    let prefix = fmt.prefix;
                    let exposed = fmt.exposed_at_creation;
                    view! {
                        <button
                            type="button"
                            role="tab"
                            aria-selected=move || if selected.get() == id { "true" } else { "false" }
                            on:click=move |_| set_selected.set(id)
                            class=move || {
                                if selected.get() == id {
                                    "inline-flex items-center gap-2 px-3 py-1.5 rounded-lg text-xs font-mono font-semibold bg-[#f7931a] text-[#091829] border border-[#f7931a] cursor-pointer focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 transition-colors"
                                } else {
                                    "inline-flex items-center gap-2 px-3 py-1.5 rounded-lg text-xs font-mono font-medium bg-[#0d2137] text-white/80 border border-white/15 hover:border-[#f7931a]/50 hover:text-white cursor-pointer focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 transition-colors"
                                }
                            }
                        >
                            <span class=move || {
                                if selected.get() == id {
                                    "w-2 h-2 rounded-full bg-[#091829]"
                                } else if exposed {
                                    "w-2 h-2 rounded-full bg-amber-400"
                                } else {
                                    "w-2 h-2 rounded-full bg-emerald-400"
                                }
                            }></span>
                            {prefix}
                        </button>
                    }
                }).collect_view()}
            </div>

            {move || {
                let spec = active_spec.get();
                let badge_cls = if spec.exposed_at_creation {
                    "bg-amber-400/15 text-amber-300 border-amber-400/35"
                } else {
                    "bg-emerald-400/15 text-emerald-300 border-emerald-400/35"
                };
                view! {
                    <div role="tabpanel" class="bg-[#0d2137] border border-white/10 rounded-xl p-4 space-y-3.5">
                        <div class="flex flex-wrap items-center justify-between gap-2">
                            <div class="flex flex-wrap items-center gap-2.5">
                                <span class="text-base font-semibold text-white">{spec.name}</span>
                                <span class="text-xs font-mono text-white/75">{spec.era}</span>
                            </div>
                            <span class=format!("px-2.5 py-0.5 rounded-full text-xs font-mono font-semibold border {}", badge_cls)>
                                {spec.status_badge}
                            </span>
                        </div>

                        <div class="bg-[#081525] border border-white/[0.08] rounded-lg px-3.5 py-2.5 font-mono text-xs text-sky-200 overflow-x-auto">
                            <span class="text-white/65 select-none">"scriptPubKey: "</span>
                            {spec.script_wire}
                        </div>

                        <div class="grid grid-cols-1 md:grid-cols-3 gap-3.5 text-[13.5px] sm:text-sm leading-relaxed">
                            <div class="bg-[#0a1a2e]/80 border border-white/[0.07] rounded-lg p-3.5 space-y-1.5">
                                <p class="font-mono text-xs uppercase tracking-wider text-white/75">"1. At Creation (UTXO Set)"</p>
                                <p class="text-white/85">{spec.at_creation}</p>
                            </div>
                            <div class="bg-[#0a1a2e]/80 border border-white/[0.07] rounded-lg p-3.5 space-y-1.5">
                                <p class="font-mono text-xs uppercase tracking-wider text-white/75">"2. While Spending (Mempool)"</p>
                                <p class="text-white/85">{spec.in_mempool}</p>
                            </div>
                            <div class="bg-[#0a1a2e]/80 border border-white/[0.07] rounded-lg p-3.5 space-y-1.5">
                                <p class="font-mono text-xs uppercase tracking-wider text-white/75">"3. If Address Reused"</p>
                                <p class="text-white/85">{spec.if_reused}</p>
                            </div>
                        </div>

                        <p class="text-sm text-white/80 leading-relaxed pt-2 border-t border-white/[0.07]">
                            <strong class="text-white">"Takeaway: "</strong>
                            {spec.why_it_matters}
                        </p>
                    </div>
                }
            }}
        </div>
    }
}

// ---------------------------------------------------------------------------
// Interactive Component 2: P2MR Script-Tree Compare (Delving #3338 vs Hashcover)
// ---------------------------------------------------------------------------

#[component]
fn P2mrArchitectureCompare() -> impl IntoView {
    let (arch, set_arch) = signal(ProposalArch::Hashcover);

    view! {
        <div class="bg-[#0a1a2e] border border-white/10 rounded-xl p-4 sm:p-5 space-y-4">
            <div class="flex flex-col sm:flex-row sm:items-center justify-between gap-2.5">
                <p class="text-sm text-white/80">
                    "Toggle between the two December 2026 P2MR script-tree designs:"
                </p>
                <div class="flex flex-wrap gap-2" role="tablist" aria-label="P2MR design comparison">
                    <button
                        type="button"
                        role="tab"
                        aria-selected=move || if arch.get() == ProposalArch::Hashcover { "true" } else { "false" }
                        on:click=move |_| set_arch.set(ProposalArch::Hashcover)
                        class=move || if arch.get() == ProposalArch::Hashcover {
                            "px-3 py-1.5 rounded-lg text-xs font-semibold bg-emerald-500/20 text-emerald-200 border border-emerald-400/50 cursor-pointer focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 transition-colors"
                        } else {
                            "px-3 py-1.5 rounded-lg text-xs font-medium bg-[#0d2137] text-white/70 border border-white/15 hover:text-white cursor-pointer focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 transition-colors"
                        }
                    >
                        "Hashcover (Minimalist)"
                    </button>
                    <button
                        type="button"
                        role="tab"
                        aria-selected=move || if arch.get() == ProposalArch::Delving3338 { "true" } else { "false" }
                        on:click=move |_| set_arch.set(ProposalArch::Delving3338)
                        class=move || if arch.get() == ProposalArch::Delving3338 {
                            "px-3 py-1.5 rounded-lg text-xs font-semibold bg-[#f7931a]/20 text-[#f7931a] border border-[#f7931a]/55 cursor-pointer focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 transition-colors"
                        } else {
                            "px-3 py-1.5 rounded-lg text-xs font-medium bg-[#0d2137] text-white/70 border border-white/15 hover:text-white cursor-pointer focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 transition-colors"
                        }
                    >
                        "Delving #3338 (10-Dev Design)"
                    </button>
                </div>
            </div>

            <div role="tabpanel" class="bg-[#081525] border border-white/[0.08] rounded-xl p-4 sm:p-5">
                <div class="max-w-lg mx-auto bg-[#0d2137] border border-sky-400/45 rounded-xl px-5 py-3.5 text-center">
                    <p class="text-xs font-mono uppercase tracking-wider text-sky-300">
                        "On-Chain Output (SegWit v2 · bc1z...)"
                    </p>
                    <p class="text-sm sm:text-base font-mono font-bold text-white mt-1">
                        "OP_2 <32-byte Tapscript Merkle Root>"
                    </p>
                    <p class="text-xs sm:text-sm font-medium text-white/85 mt-1">
                        "Zero raw public keys on chain while unspent"
                    </p>
                </div>

                <svg class="w-full max-w-lg mx-auto h-7 block" viewBox="0 0 400 28" preserveAspectRatio="none" aria-hidden="true">
                    <path d="M 200 0 L 200 13 L 96 13 L 96 28 M 200 13 L 304 13 L 304 28" fill="none" stroke="rgba(148,163,184,0.45)" stroke-width="1.5"/>
                </svg>

                {move || match arch.get() {
                    ProposalArch::Hashcover => view! {
                        <div class="space-y-3">
                            <div class="grid grid-cols-1 sm:grid-cols-2 gap-3.5 max-w-3xl mx-auto">
                                <div class="bg-[#0d2137] border border-sky-400/40 rounded-xl p-4 space-y-1.5">
                                    <div class="flex items-center justify-between gap-2">
                                        <span class="text-sm font-bold text-sky-300">"PQ Leaf (Quantum Parachute)"</span>
                                        <span class="text-xs font-mono text-white/75">"SHA-256 only"</span>
                                    </div>
                                    <p class="text-xs font-mono text-white">"SHRINCS verification"</p>
                                    <p class="text-[13.5px] text-white/80 leading-relaxed">
                                        "Opt-in hash-based signature leaf (548 B stateful fast path, 5,777 B stateless fallback). Always available if elliptic curves ever weaken."
                                    </p>
                                </div>
                                <div class="bg-[#0d2137] border border-emerald-400/40 rounded-xl p-4 space-y-1.5">
                                    <div class="flex items-center justify-between gap-2">
                                        <span class="text-sm font-bold text-emerald-300">"Classical Leaf (Everyday Spend)"</span>
                                        <span class="text-xs font-mono text-white/75">"64 B Schnorr"</span>
                                    </div>
                                    <p class="text-xs font-mono text-white">"Existing secp256k1"</p>
                                    <p class="text-[13.5px] text-white/80 leading-relaxed">
                                        "Keeps Bitcoin's battle-tested secp256k1 curve directly. Existing MuSig2, FROST, and BIP-32 hardware signers continue working with zero new curve code."
                                    </p>
                                </div>
                            </div>
                            <div class="max-w-3xl mx-auto bg-emerald-500/[0.08] border border-emerald-400/25 rounded-lg px-4 py-3 text-sm text-white/85 leading-relaxed">
                                <strong class="text-emerald-300">"Omitted by design: "</strong>
                                "No NIST P-521 curve and no consensus Tripwire. Strict subset of Delving #3338 aimed at a smaller, faster-to-review soft fork running on the SHRINCSnet test signet."
                            </div>
                        </div>
                    }.into_any(),
                    ProposalArch::Delving3338 => view! {
                        <div class="space-y-3">
                            <div class="grid grid-cols-1 sm:grid-cols-2 gap-3.5 max-w-3xl mx-auto">
                                <div class="bg-[#0d2137] border border-sky-400/40 rounded-xl p-4 space-y-1.5">
                                    <div class="flex items-center justify-between gap-2">
                                        <span class="text-sm font-bold text-sky-300">"PQC Leaf Version"</span>
                                        <span class="text-xs font-mono text-white/75">"Permanent"</span>
                                    </div>
                                    <p class="text-xs font-mono text-white">"SHRINCS | +P-521 | +P-521+secp256k1"</p>
                                    <p class="text-[13.5px] text-white/80 leading-relaxed">
                                        "Supports pure SHRINCS or hybrid combinations pairing SHRINCS with elliptic curves. Remains permanently spendable even if ECC leaves are later disabled."
                                    </p>
                                </div>
                                <div class="bg-[#0d2137] border border-[#f7931a]/45 rounded-xl p-4 space-y-1.5">
                                    <div class="flex items-center justify-between gap-2">
                                        <span class="text-sm font-bold text-[#f7931a]">"ECC Leaf Version"</span>
                                        <span class="text-xs font-mono text-white/75">"Transitional"</span>
                                    </div>
                                    <p class="text-xs font-mono text-white">"NIST P-521  or  P-521 + secp256k1"</p>
                                    <p class="text-[13.5px] text-white/80 leading-relaxed">
                                        "Excludes plain secp256k1-only leaves. Preserves compact ~132 B signatures and native BIP-32 HD xpubs while hedging against classical 256-bit weakening."
                                    </p>
                                </div>
                            </div>
                            <div class="max-w-3xl mx-auto bg-[#f7931a]/[0.09] border border-[#f7931a]/30 rounded-lg px-4 py-3 text-sm text-white/85 leading-relaxed">
                                <strong class="text-[#f7931a]">"Consensus Tripwire (Forcing Mechanism): "</strong>
                                "Pairs ECC leaves with a P-521 NUMS-point commitment setting an explicit day-one expectation that ECC leaves will be disabled if P-521 breaks, pressuring every wallet to implement and test SHRINCS backup leaves up front."
                            </div>
                        </div>
                    }.into_any(),
                }}
            </div>
        </div>
    }
}

// ---------------------------------------------------------------------------
// Interactive Component 3: SHRINCS Complete Key Merkle Path Tracer
// ---------------------------------------------------------------------------

#[component]
fn ShrincsMerkleExplorer(on_zoom_wots: Callback<()>) -> impl IntoView {
    let (mode, set_mode) = signal(ShrincsTreeMode::Key0);

    let edge_stroke = move |edge: &'static str| -> &'static str {
        let m = mode.get();
        let active = match m {
            ShrincsTreeMode::Key0 => matches!(edge, "root-l" | "l-k0"),
            ShrincsTreeMode::Key1 => {
                matches!(edge, "root-l" | "l-n1" | "n1-k1")
            }
            ShrincsTreeMode::Key3 => {
                matches!(edge, "root-l" | "l-n1" | "n1-n2" | "n2-more")
            }
            ShrincsTreeMode::Stateless => {
                matches!(edge, "root-r" | "r-t1" | "r-t2" | "r-fors")
            }
        };
        if !active {
            "rgba(148,163,184,0.28)"
        } else if m.is_stateless() {
            "#c084fc"
        } else {
            "#38bdf8"
        }
    };

    let edge_width = move |edge: &'static str| -> &'static str {
        let m = mode.get();
        let active = match m {
            ShrincsTreeMode::Key0 => matches!(edge, "root-l" | "l-k0"),
            ShrincsTreeMode::Key1 => {
                matches!(edge, "root-l" | "l-n1" | "n1-k1")
            }
            ShrincsTreeMode::Key3 => {
                matches!(edge, "root-l" | "l-n1" | "n1-n2" | "n2-more")
            }
            ShrincsTreeMode::Stateless => {
                matches!(edge, "root-r" | "r-t1" | "r-t2" | "r-fors")
            }
        };
        if active {
            "2.6"
        } else {
            "1.4"
        }
    };

    let node_style = move |node: &'static str| -> (
        &'static str,
        &'static str,
        &'static str,
        &'static str,
    ) {
        let m = mode.get();
        let (is_active, is_sibling, is_burned) = match m {
            ShrincsTreeMode::Key0 => (
                matches!(node, "root" | "fast-root" | "key0"),
                node == "node1",
                false,
            ),
            ShrincsTreeMode::Key1 => (
                matches!(node, "root" | "fast-root" | "node1" | "key1"),
                node == "node2",
                node == "key0",
            ),
            ShrincsTreeMode::Key3 => (
                matches!(
                    node,
                    "root" | "fast-root" | "node1" | "node2" | "more"
                ),
                false,
                matches!(node, "key0" | "key1" | "key2"),
            ),
            ShrincsTreeMode::Stateless => (
                matches!(
                    node,
                    "root" | "slh-root" | "slh-t1" | "slh-t2" | "slh-fors"
                ),
                false,
                false,
            ),
        };

        if is_burned {
            ("#fb7185", "rgba(244,63,94,0.16)", "3 2", "1")
        } else if is_active {
            if m.is_stateless() {
                ("#c084fc", "rgba(168,85,247,0.16)", "none", "1")
            } else {
                ("#38bdf8", "rgba(56,189,248,0.15)", "none", "1")
            }
        } else if is_sibling {
            ("#f7931a", "rgba(247,147,26,0.15)", "4 2", "1")
        } else {
            ("rgba(148,163,184,0.28)", "#0d2137", "none", "0.52")
        }
    };

    view! {
        <div class="bg-[#0a1a2e] border border-white/10 rounded-xl p-4 sm:p-5 space-y-4">
            <div class="flex flex-wrap items-center justify-between gap-2.5">
                <div class="flex flex-wrap gap-2" role="tablist" aria-label="SHRINCS signing scenarios">
                    { [
                        (ShrincsTreeMode::Key0, "Spend #1 · Key #0 (548 B)"),
                        (ShrincsTreeMode::Key1, "Spend #2 · Key #1 (564 B)"),
                        (ShrincsTreeMode::Key3, "Spend #4 · Key #3 (596 B)"),
                        (ShrincsTreeMode::Stateless, "Lost State · Parachute (5,777 B)"),
                    ].into_iter().map(|(m, label)| {
                        view! {
                            <button
                                type="button"
                                role="tab"
                                aria-selected=move || if mode.get() == m { "true" } else { "false" }
                                on:click=move |_| set_mode.set(m)
                                class=move || {
                                    if mode.get() == m {
                                        if m.is_stateless() {
                                            "px-3 py-1.5 rounded-lg text-xs font-semibold bg-violet-500/25 text-violet-200 border border-violet-400/60 cursor-pointer focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 transition-colors"
                                        } else {
                                            "px-3 py-1.5 rounded-lg text-xs font-semibold bg-sky-500/25 text-sky-200 border border-sky-400/60 cursor-pointer focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 transition-colors"
                                        }
                                    } else {
                                        "px-3 py-1.5 rounded-lg text-xs font-medium bg-[#0d2137] text-white/75 border border-white/15 hover:border-white/35 hover:text-white cursor-pointer focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 transition-colors"
                                    }
                                }
                            >
                                {label}
                            </button>
                        }
                    }).collect_view() }
                </div>

                <button
                    type="button"
                    on:click=move |_| on_zoom_wots.run(())
                    class="text-xs font-semibold text-sky-300 hover:text-[#f7931a] cursor-pointer focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 rounded transition-colors"
                >
                    "Zoom inside a WOTS+C leaf (06) \u{2192}"
                </button>
            </div>

            <div role="tabpanel" class="space-y-4">
                <div class="rounded-xl bg-[#071220] border border-white/[0.08] p-2.5 sm:p-3.5 overflow-x-auto">
                <svg class="w-full max-w-4xl mx-auto min-w-[560px] h-auto block" viewBox="0 0 680 318" xmlns="http://www.w3.org/2000/svg" role="img" aria-label="SHRINCS hybrid Merkle tree showing stateful fast path on the left and stateless SLH-DSA parachute on the right">
                    <rect x="10" y="72" width="322" height="236" rx="8" fill="rgba(56,189,248,0.05)" stroke="rgba(56,189,248,0.38)" stroke-dasharray="4 3" stroke-width="1.2"/>
                    <text x="22" y="89" fill="#38bdf8" font-size="9.5" font-weight="700" font-family="system-ui, sans-serif">"STATEFUL FAST PATH (FXMSS / UXMSS CHECKBOOK)"</text>

                    <rect x="348" y="72" width="322" height="236" rx="8" fill="rgba(192,132,252,0.05)" stroke="rgba(192,132,252,0.38)" stroke-dasharray="4 3" stroke-width="1.2"/>
                    <text x="360" y="89" fill="#c084fc" font-size="9.5" font-weight="700" font-family="system-ui, sans-serif">"STATELESS PARACHUTE (SLH-DSA · 2^45 LEAVES)"</text>

                    <path d="M 340 50 L 340 62 L 172 62 L 172 102" fill="none" stroke=move || edge_stroke("root-l") stroke-width=move || edge_width("root-l")/>
                    <path d="M 340 50 L 340 62 L 508 62 L 508 102" fill="none" stroke=move || edge_stroke("root-r") stroke-width=move || edge_width("root-r")/>

                    <path d="M 172 134 L 172 146 L 86 146 L 86 164" fill="none" stroke=move || edge_stroke("l-k0") stroke-width=move || edge_width("l-k0")/>
                    <path d="M 172 134 L 172 146 L 238 146 L 238 164" fill="none" stroke=move || edge_stroke("l-n1") stroke-width=move || edge_width("l-n1")/>
                    <path d="M 238 194 L 238 206 L 170 206 L 170 220" fill="none" stroke=move || edge_stroke("n1-k1") stroke-width=move || edge_width("n1-k1")/>
                    <path d="M 238 194 L 238 206 L 284 206 L 284 220" fill="none" stroke=move || edge_stroke("n1-n2") stroke-width=move || edge_width("n1-n2")/>
                    <path d="M 284 248 L 284 260 L 242 260 L 242 270" fill="none" stroke="rgba(148,163,184,0.28)" stroke-width="1.4"/>
                    <path d="M 284 248 L 284 260 L 304 260 L 304 270" fill="none" stroke=move || edge_stroke("n2-more") stroke-width=move || edge_width("n2-more")/>

                    <path d="M 508 134 L 508 152" fill="none" stroke=move || edge_stroke("r-t1") stroke-width=move || edge_width("r-t1")/>
                    <path d="M 508 186 L 508 206" fill="none" stroke=move || edge_stroke("r-t2") stroke-width=move || edge_width("r-t2")/>
                    <path d="M 508 240 L 508 258" fill="none" stroke=move || edge_stroke("r-fors") stroke-width=move || edge_width("r-fors")/>

                    <path d="M 464 134 L 404 156 M 552 134 L 614 156 M 464 186 L 392 212 M 552 186 L 626 212 M 464 240 L 384 268 M 552 240 L 634 268" fill="none" stroke="rgba(148,163,184,0.22)" stroke-dasharray="2 2" stroke-width="1.1"/>

                    <g opacity=move || node_style("root").3>
                        <rect x="156" y="8" width="368" height="42" rx="7" fill=move || node_style("root").1 stroke=move || node_style("root").0 stroke-width="2"/>
                        <text x="340" y="25" text-anchor="middle" font-size="11.5" font-weight="700" fill="#f8fafc" font-family="system-ui, sans-serif">"ONE 48-Byte SHRINCS Public Key"</text>
                        <text x="340" y="40" text-anchor="middle" font-size="9.2" fill="#cbd5e1" font-family="ui-monospace, monospace">"pk_seed (16 B) || sl_root (16 B) || sf_root (16 B)"</text>
                    </g>

                    <g opacity=move || node_style("fast-root").3>
                        <rect x="100" y="102" width="144" height="32" rx="6" fill=move || node_style("fast-root").1 stroke=move || node_style("fast-root").0 stroke-dasharray=move || node_style("fast-root").2 stroke-width="1.8"/>
                        <text x="172" y="116" text-anchor="middle" font-size="10.5" font-weight="700" fill="#f8fafc" font-family="system-ui, sans-serif">"sf_root (Stateful)"</text>
                        <text x="172" y="128" text-anchor="middle" font-size="8.6" fill="#94a3b8" font-family="ui-monospace, monospace">"16 B inside pubkey"</text>
                    </g>

                    <g opacity=move || node_style("key0").3>
                        <rect x="24" y="164" width="124" height="52" rx="6" fill=move || node_style("key0").1 stroke=move || node_style("key0").0 stroke-dasharray=move || node_style("key0").2 stroke-width="1.8"/>
                        <text x="86" y="180" text-anchor="middle" font-size="10.2" font-weight="700" fill="#f8fafc" font-family="system-ui, sans-serif">"Key #0 · WOTS+C"</text>
                        <text x="86" y="194" text-anchor="middle" font-size="8.8" fill="#94a3b8" font-family="ui-monospace, monospace">"Depth 1 · 1st Spend"</text>
                        <text x="86" y="208" text-anchor="middle" font-size="8.8" font-weight="700" font-family="ui-monospace, monospace" fill=move || if matches!(mode.get(), ShrincsTreeMode::Key1 | ShrincsTreeMode::Key3) { "#fb7185" } else { "#38bdf8" }>
                            {move || if matches!(mode.get(), ShrincsTreeMode::Key1 | ShrincsTreeMode::Key3) { "BURNED (16 B sibling)" } else { "548 B total" }}
                        </text>
                    </g>

                    <g opacity=move || node_style("node1").3>
                        <rect x="178" y="164" width="120" height="30" rx="6" fill=move || node_style("node1").1 stroke=move || node_style("node1").0 stroke-dasharray=move || node_style("node1").2 stroke-width="1.8"/>
                        <text x="238" y="178" text-anchor="middle" font-size="9.5" font-weight="700" fill="#f8fafc" font-family="system-ui, sans-serif">"Node H1 (16 B)"</text>
                        <text x="238" y="189" text-anchor="middle" font-size="8.2" fill="#94a3b8" font-family="system-ui, sans-serif">"sibling of Key #0"</text>
                    </g>

                    <g opacity=move || node_style("key1").3>
                        <rect x="116" y="220" width="108" height="44" rx="6" fill=move || node_style("key1").1 stroke=move || node_style("key1").0 stroke-dasharray=move || node_style("key1").2 stroke-width="1.8"/>
                        <text x="170" y="236" text-anchor="middle" font-size="9.8" font-weight="700" fill="#f8fafc" font-family="system-ui, sans-serif">"Key #1 · WOTS+C"</text>
                        <text x="170" y="249" text-anchor="middle" font-size="8.4" font-family="ui-monospace, monospace" fill=move || if mode.get() == ShrincsTreeMode::Key3 { "#fb7185" } else { "#94a3b8" }>
                            {move || if mode.get() == ShrincsTreeMode::Key3 { "BURNED (sibling)" } else { "Depth 2 · 564 B" }}
                        </text>
                        <text x="170" y="259" text-anchor="middle" font-size="7.8" fill="#94a3b8" font-family="system-ui, sans-serif">"(e.g. 1 RBF bump)"</text>
                    </g>

                    <g opacity=move || node_style("node2").3>
                        <rect x="242" y="220" width="82" height="28" rx="6" fill=move || node_style("node2").1 stroke=move || node_style("node2").0 stroke-dasharray=move || node_style("node2").2 stroke-width="1.8"/>
                        <text x="283" y="237" text-anchor="middle" font-size="9.5" font-weight="700" fill="#f8fafc" font-family="system-ui, sans-serif">"Node H2"</text>
                    </g>

                    <g opacity=move || node_style("key2").3>
                        <rect x="204" y="270" width="72" height="28" rx="5" fill=move || node_style("key2").1 stroke=move || node_style("key2").0 stroke-dasharray=move || node_style("key2").2 stroke-width="1.6"/>
                        <text x="240" y="283" text-anchor="middle" font-size="8.8" font-weight="700" fill="#f8fafc" font-family="system-ui, sans-serif">"Key #2"</text>
                        <text x="240" y="293" text-anchor="middle" font-size="7.8" fill=move || if mode.get() == ShrincsTreeMode::Key3 { "#fb7185" } else { "#94a3b8" } font-family="ui-monospace, monospace">
                            {move || if mode.get() == ShrincsTreeMode::Key3 { "BURNED" } else { "580 B" }}
                        </text>
                    </g>
                    <g opacity=move || node_style("more").3>
                        <rect x="282" y="270" width="44" height="28" rx="5" fill=move || node_style("more").1 stroke=move || node_style("more").0 stroke-dasharray=move || if mode.get() == ShrincsTreeMode::Key3 { "none" } else { "2 2" } stroke-width="1.6"/>
                        <text x="304" y="283" text-anchor="middle" font-size="8.8" font-weight="700" fill="#f8fafc" font-family="ui-monospace, monospace">"#3.."</text>
                        <text x="304" y="293" text-anchor="middle" font-size="7.6" fill="#38bdf8" font-family="ui-monospace, monospace">"596 B"</text>
                    </g>

                    <text x="22" y="280" font-size="9" font-weight="700" fill="#38bdf8" font-family="system-ui, sans-serif">"\u{2191} Each leaf = 32-chain WOTS+C"</text>
                    <text x="22" y="294" font-size="8.4" fill="#94a3b8" font-family="system-ui, sans-serif">"(explored in Topic 06)"</text>

                    <g opacity=move || node_style("slh-root").3>
                        <rect x="430" y="102" width="156" height="32" rx="6" fill=move || node_style("slh-root").1 stroke=move || node_style("slh-root").0 stroke-dasharray=move || node_style("slh-root").2 stroke-width="1.8"/>
                        <text x="508" y="116" text-anchor="middle" font-size="10.5" font-weight="700" fill="#f8fafc" font-family="system-ui, sans-serif">"sl_root (Stateless)"</text>
                        <text x="508" y="128" text-anchor="middle" font-size="8.6" fill="#94a3b8" font-family="ui-monospace, monospace">"16 B inside pubkey"</text>
                    </g>

                    <g opacity="0.42">
                        <rect x="364" y="156" width="54" height="24" rx="4" fill="#0d2137" stroke="rgba(148,163,184,0.28)" stroke-width="1"/>
                        <text x="391" y="171" text-anchor="middle" font-size="8.2" fill="#94a3b8" font-family="ui-monospace, monospace">"Tree.."</text>
                        <rect x="598" y="156" width="54" height="24" rx="4" fill="#0d2137" stroke="rgba(148,163,184,0.28)" stroke-width="1"/>
                        <text x="625" y="171" text-anchor="middle" font-size="8.2" fill="#94a3b8" font-family="ui-monospace, monospace">"Tree.."</text>
                        <rect x="358" y="212" width="50" height="24" rx="4" fill="#0d2137" stroke="rgba(148,163,184,0.28)" stroke-width="1"/>
                        <text x="383" y="227" text-anchor="middle" font-size="8.2" fill="#94a3b8" font-family="ui-monospace, monospace">"2^18.."</text>
                        <rect x="608" y="212" width="50" height="24" rx="4" fill="#0d2137" stroke="rgba(148,163,184,0.28)" stroke-width="1"/>
                        <text x="633" y="227" text-anchor="middle" font-size="8.2" fill="#94a3b8" font-family="ui-monospace, monospace">"2^18.."</text>
                        <rect x="356" y="266" width="46" height="24" rx="4" fill="#0d2137" stroke="rgba(148,163,184,0.28)" stroke-width="1"/>
                        <text x="379" y="281" text-anchor="middle" font-size="7.8" fill="#94a3b8" font-family="ui-monospace, monospace">"FORS"</text>
                        <rect x="614" y="266" width="46" height="24" rx="4" fill="#0d2137" stroke="rgba(148,163,184,0.28)" stroke-width="1"/>
                        <text x="637" y="281" text-anchor="middle" font-size="7.8" fill="#94a3b8" font-family="ui-monospace, monospace">"FORS"</text>
                    </g>

                    <g opacity=move || node_style("slh-t1").3>
                        <rect x="424" y="152" width="168" height="34" rx="6" fill=move || node_style("slh-t1").1 stroke=move || node_style("slh-t1").0 stroke-width="1.8"/>
                        <text x="508" y="167" text-anchor="middle" font-size="9.8" font-weight="700" fill="#f8fafc" font-family="system-ui, sans-serif">"Hypertree · 5 Layers (h'=9)"</text>
                        <text x="508" y="179" text-anchor="middle" font-size="8.2" fill="#94a3b8" font-family="ui-monospace, monospace">"WOTS-TW signs child roots"</text>
                    </g>

                    <g opacity=move || node_style("slh-t2").3>
                        <rect x="424" y="206" width="168" height="34" rx="6" fill=move || node_style("slh-t2").1 stroke=move || node_style("slh-t2").0 stroke-width="1.8"/>
                        <text x="508" y="221" text-anchor="middle" font-size="9.8" font-weight="700" fill="#f8fafc" font-family="system-ui, sans-serif">"Hypertree · Bottom Layer"</text>
                        <text x="508" y="233" text-anchor="middle" font-size="8.2" fill="#94a3b8" font-family="ui-monospace, monospace">"2^45 leaves (~35.2T · 2^40 cap)"</text>
                    </g>

                    <g opacity=move || node_style("slh-fors").3>
                        <rect x="414" y="258" width="188" height="40" rx="6" fill=move || node_style("slh-fors").1 stroke=move || node_style("slh-fors").0 stroke-width="1.8"/>
                        <text x="508" y="274" text-anchor="middle" font-size="9.8" font-weight="700" fill="#f8fafc" font-family="system-ui, sans-serif">"FORS (10 trees x height 13)"</text>
                        <text x="508" y="288" text-anchor="middle" font-size="8.4" fill="#c084fc" font-family="ui-monospace, monospace">"Zero state needed · 5,777 B"</text>
                    </g>
                </svg>

                <div class="flex flex-wrap items-center justify-center gap-x-4 gap-y-1.5 pt-2.5 text-xs text-white/75">
                    <span class="inline-flex items-center gap-1.5"><span class="w-2.5 h-2.5 rounded-sm bg-sky-400"></span>"Active signing path"</span>
                    <span class="inline-flex items-center gap-1.5"><span class="w-2.5 h-2.5 rounded-sm bg-[#f7931a]/25 border border-dashed border-[#f7931a]"></span>"Sibling hash in Merkle proof"</span>
                    <span class="inline-flex items-center gap-1.5"><span class="w-2.5 h-2.5 rounded-sm bg-rose-500/25 border border-dashed border-rose-400"></span>"Burned one-time key"</span>
                    <span class="inline-flex items-center gap-1.5"><span class="w-2.5 h-2.5 rounded-sm bg-violet-400"></span>"Stateless parachute"</span>
                </div>
            </div>

            {move || {
                let m = mode.get();
                let segs = m.segments();
                let total: u32 = segs.iter().map(|s| s.bytes).sum();
                view! {
                    <div class="bg-[#0d2137] border border-white/10 rounded-xl p-3.5 sm:p-4 space-y-2.5">
                        <div class="flex flex-wrap items-baseline justify-between gap-2">
                            <span class="text-xs sm:text-sm font-semibold text-white">{m.title()}</span>
                            <span class="font-mono text-xs sm:text-sm font-bold text-[#f7931a]">{m.total_label()}</span>
                        </div>
                        <div class="flex w-full h-4 rounded overflow-hidden gap-0.5 bg-[#071220]">
                            {segs.iter().map(|seg| {
                                let pct = ((f64::from(seg.bytes) / f64::from(total)) * 100.0).max(1.8);
                                let title = format!("{}: {} B", seg.label, seg.bytes);
                                view! {
                                    <div
                                        class=format!("h-full transition-all duration-200 {}", seg.bar_bg)
                                        style=format!("width: {:.2}%;", pct)
                                        title=title
                                    ></div>
                                }
                            }).collect_view()}
                        </div>
                        <div class="flex flex-wrap gap-x-4 gap-y-1.5 text-[11px] text-white/70">
                            {segs.iter().map(|seg| view! {
                                <span class="inline-flex items-center gap-1.5">
                                    <span class=format!("w-2.5 h-2.5 rounded-sm shrink-0 {}", seg.dot_bg)></span>
                                    <span>{seg.label}</span>
                                </span>
                            }).collect_view()}
                        </div>
                        <p class="text-sm text-white/80 leading-relaxed pt-2 border-t border-white/[0.08]">
                            {m.scenario_note()}
                        </p>
                    </div>
                }
            }}
            </div>

            <p class="text-xs text-white/75 leading-relaxed">
                <strong class="text-white/90">"Spec & parameter note: "</strong>
                "All byte counts above follow the formal SHRINCS draft specification ("
                <code class="font-mono text-white/75">"SHRINCS/shrincs-bip"</code>
                ": 48 B pubkey, 548 B to 4,619 B FXMSS stateful range, 5,777 B custom SLH-DSA stateless fallback with 2^40 budget vs. standardized FIPS 205's 2^64 budget). An earlier December 2025 research sketch (Delving #2158) illustrated a 324 B single-signature variant before the formal FXMSS header and randomizer were finalized."
            </p>
        </div>
    }
}

// ---------------------------------------------------------------------------
// Interactive Component 4: WOTS+C 32 Chains x 16 Hash Steps Matrix
// ---------------------------------------------------------------------------

#[component]
fn WotsMatrixExplorer() -> impl IntoView {
    let (seed, set_seed) = signal(42u32);
    let (reuse_mode, set_reuse_mode) = signal(false);
    let (selected_chain, set_selected_chain) = signal(Some(0usize));

    let tx1 = Memo::new(move |_| make_constant_sum_digits(seed.get()));
    let tx2 = Memo::new(move |_| {
        make_constant_sum_digits(seed.get().wrapping_add(777))
    });

    let reuse_stats = Memo::new(move |_| {
        let a = tx1.get();
        let b = tx2.get();
        let mut deeper_leaks = 0usize;
        let mut floor_sum = 0u16;
        for i in 0..WOTS_CHAINS {
            if b[i] < a[i] {
                deeper_leaks += 1;
            }
            floor_sum += u16::from(a[i].min(b[i]));
        }
        (
            deeper_leaks,
            floor_sum,
            WOTS_TARGET_SUM.saturating_sub(floor_sum),
        )
    });

    view! {
        <div class="bg-[#0a1a2e] border border-white/10 rounded-xl p-4 sm:p-5 space-y-4">
            <div class="flex flex-col md:flex-row md:items-center justify-between gap-3">
                <p class="text-sm text-white/80">
                    "Each column is a one-way SHA-256 hash chain (step 0 = secret, step 15 = public tip). All 32 tips hash into a single 16-byte leaf."
                </p>

                <div class="flex flex-wrap gap-2 shrink-0">
                    <button
                        type="button"
                        aria-pressed=move || if !reuse_mode.get() { "true" } else { "false" }
                        on:click=move |_| set_reuse_mode.set(false)
                        class=move || if !reuse_mode.get() {
                            "px-3 py-1.5 rounded-lg text-xs font-semibold bg-sky-500/25 text-sky-200 border border-sky-400/60 cursor-pointer focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 transition-colors"
                        } else {
                            "px-3 py-1.5 rounded-lg text-xs font-medium bg-[#0d2137] text-white/75 border border-white/15 hover:text-white cursor-pointer focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 transition-colors"
                        }
                    >
                        "Sign Tx #1"
                    </button>
                    <button
                        type="button"
                        on:click=move |_| set_seed.update(|s| *s = s.wrapping_add(131))
                        class="px-3 py-1.5 rounded-lg text-xs font-medium bg-[#0d2137] text-white/80 border border-white/15 hover:border-[#f7931a]/50 hover:text-white cursor-pointer focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 transition-colors"
                    >
                        "New Tx Hash"
                    </button>
                    <button
                        type="button"
                        aria-pressed=move || if reuse_mode.get() { "true" } else { "false" }
                        on:click=move |_| set_reuse_mode.update(|r| *r = !*r)
                        class=move || if reuse_mode.get() {
                            "px-3 py-1.5 rounded-lg text-xs font-semibold bg-rose-500/25 text-rose-200 border border-rose-400/65 cursor-pointer focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 transition-colors"
                        } else {
                            "px-3 py-1.5 rounded-lg text-xs font-medium bg-[#0d2137] text-rose-300/90 border border-rose-400/35 hover:border-rose-400/70 cursor-pointer focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 transition-colors"
                        }
                    >
                        "Reuse Key on Tx #2 (Danger!)"
                    </button>
                </div>
            </div>

            {move || {
                if !reuse_mode.get() {
                    let sum1: u16 = tx1.get().iter().map(|&d| u16::from(d)).sum();
                    view! {
                        <div class="flex flex-wrap items-center justify-between gap-2 px-3.5 py-2.5 rounded-lg bg-[#0d2137] border border-sky-400/30 text-xs text-white/85">
                            <span>
                                <strong class="text-sky-300">"SAFE (1 Spend): "</strong>
                                "Tx #1 reveals 1 link per chain (32 x 16 B = 512 B). Because the message digits always sum to 240, pushing any chain forward forces another backward, which is impossible with one-way SHA-256."
                            </span>
                            <span class="font-mono font-bold text-sky-300 whitespace-nowrap">
                                {format!("Sum = {} / {} \u{2713}", sum1, WOTS_TARGET_SUM)}
                            </span>
                        </div>
                    }.into_any()
                } else {
                    let (leaks, floor_sum, slack) = reuse_stats.get();
                    view! {
                        <div class="flex flex-wrap items-center justify-between gap-2 px-3.5 py-2.5 rounded-lg bg-rose-500/15 border border-rose-400/50 text-xs text-white/90">
                            <span>
                                <strong class="text-rose-300">"KEY BROKEN (2 Spends on Same Leaf): "</strong>
                                {format!("Tx #2 exposed deeper secrets on {}/32 chains, giving an attacker {} steps of slack below 240 to grind and forge a theft transaction.", leaks, slack)}
                            </span>
                            <span class="font-mono font-bold text-rose-300 whitespace-nowrap">
                                {format!("Floor = {} < {} \u{2717}", floor_sum, WOTS_TARGET_SUM)}
                            </span>
                        </div>
                    }.into_any()
                }
            }}

            <div class="flex flex-col items-center">
                <div class="inline-flex items-center gap-2 px-3 py-1 rounded-full bg-[#0d2137] border border-sky-400/45 font-mono text-[11px] font-semibold text-white">
                    "ONE 16-Byte Leaf \u{2192} plugs into Key #0 in the SHRINCS Tree (Topic 05)"
                </div>
                <svg class="w-[94%] h-3.5 block" viewBox="0 0 660 16" preserveAspectRatio="none" aria-hidden="true">
                    <path d="M 6 15 L 6 8 L 330 8 L 330 1 M 654 15 L 654 8 L 330 8" fill="none" stroke="rgba(56,189,248,0.65)" stroke-width="1.4"/>
                </svg>
            </div>

            <div class="flex gap-2 items-stretch bg-[#071220] border border-white/[0.08] rounded-xl p-2.5 sm:p-3 overflow-x-auto">
                <div class="flex flex-col justify-between items-end pr-1 pb-4 font-mono text-[9px] text-white/70 shrink-0 select-none">
                    <span>"15 · Tip"</span>
                    <span>"10"</span>
                    <span>"5"</span>
                    <span>"0 · Secret"</span>
                </div>
                <div class="grid grid-cols-[repeat(32,minmax(0,1fr))] gap-[2px] sm:gap-[3px] flex-1 min-w-[340px]">
                    {(0..WOTS_CHAINS).map(|c| {
                        view! {
                            <div
                                role="button"
                                tabindex="0"
                                aria-label=format!("Inspect hash chain {}", c)
                                on:mouseenter=move |_| set_selected_chain.set(Some(c))
                                on:click=move |_| set_selected_chain.set(Some(c))
                                on:keydown=move |ev: leptos::ev::KeyboardEvent| {
                                    if matches!(ev.key().as_str(), "Enter" | " ") {
                                        ev.prevent_default();
                                        set_selected_chain.set(Some(c));
                                    }
                                }
                                class=move || {
                                    if selected_chain.get() == Some(c) {
                                        "flex flex-col gap-[2px] cursor-pointer rounded-[3px] p-[1px] ring-1 ring-[#f7931a] bg-white/[0.04] focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]"
                                    } else {
                                        "flex flex-col gap-[2px] cursor-pointer rounded-[3px] p-[1px] hover:ring-1 hover:ring-sky-400/70 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]"
                                    }
                                }
                            >
                                {(0..WOTS_STEPS).rev().map(|step| {
                                    view! {
                                        <div class=move || {
                                            let d1 = tx1.get()[c];
                                            let d2 = tx2.get()[c];
                                            let reuse = reuse_mode.get();
                                            if !reuse {
                                                if step == d1 {
                                                    "h-[9px] rounded-[2px] bg-sky-400 border border-sky-300"
                                                } else if step > d1 {
                                                    "h-[9px] rounded-[2px] bg-sky-400/35 border border-sky-400/45"
                                                } else {
                                                    "h-[9px] rounded-[2px] bg-white/[0.06] border border-white/[0.08]"
                                                }
                                            } else if step == d1 && step == d2 {
                                                "h-[9px] rounded-[2px] bg-[#f7931a] border border-amber-300"
                                            } else if step == d2 && d2 < d1 {
                                                "h-[9px] rounded-[2px] bg-rose-500 border border-rose-300"
                                            } else if step == d1 {
                                                "h-[9px] rounded-[2px] bg-sky-400 border border-sky-300"
                                            } else if step == d2 && d2 > d1 {
                                                "h-[9px] rounded-[2px] bg-slate-300/65 border border-slate-200/80"
                                            } else if d2 < d1 && step > d2 && step < d1 {
                                                "h-[9px] rounded-[2px] bg-rose-500/40 border border-rose-400/50"
                                            } else if step > d1 {
                                                "h-[9px] rounded-[2px] bg-sky-400/35 border border-sky-400/45"
                                            } else {
                                                "h-[9px] rounded-[2px] bg-white/[0.06] border border-white/[0.08]"
                                            }
                                        }></div>
                                    }
                                }).collect_view()}
                                <div class="font-mono text-[8.5px] text-center text-white/70 mt-0.5 leading-none h-2.5">
                                    {if c % 4 == 0 { c.to_string() } else { String::new() }}
                                </div>
                            </div>
                        }
                    }).collect_view()}
                </div>
            </div>

            <div class="flex flex-col sm:flex-row sm:items-center justify-between gap-2.5 text-[11px] text-white/70">
                <div class="flex flex-wrap items-center gap-x-3.5 gap-y-1.5">
                    <span class="inline-flex items-center gap-1.5"><span class="w-2.5 h-2.5 rounded-sm bg-sky-400"></span>"Revealed in Tx #1"</span>
                    <span class="inline-flex items-center gap-1.5"><span class="w-2.5 h-2.5 rounded-sm bg-sky-400/35 border border-sky-400/55"></span>"Verifier hashes forward -> Tip"</span>
                    <span class="inline-flex items-center gap-1.5"><span class="w-2.5 h-2.5 rounded-sm bg-white/[0.08] border border-white/15"></span>"Hidden secret"</span>
                    <span class=move || if reuse_mode.get() { "inline-flex items-center gap-1.5 text-rose-300" } else { "hidden" }>
                        <span class="w-2.5 h-2.5 rounded-sm bg-rose-500"></span>"Tx #2 leaks deeper secret"
                    </span>
                    <span class=move || if reuse_mode.get() { "inline-flex items-center gap-1.5 text-slate-200" } else { "hidden" }>
                        <span class="w-2.5 h-2.5 rounded-sm bg-slate-300/65 border border-slate-200/80"></span>"Tx #2 shallower (no extra leak)"
                    </span>
                    <span class=move || if reuse_mode.get() { "inline-flex items-center gap-1.5 text-amber-300" } else { "hidden" }>
                        <span class="w-2.5 h-2.5 rounded-sm bg-[#f7931a]"></span>"Same step"
                    </span>
                </div>

                <div class="flex items-center gap-2 shrink-0">
                    <button
                        type="button"
                        aria-label="Previous chain"
                        on:click=move |_| {
                            set_selected_chain.update(|c| {
                                let cur = c.unwrap_or(0);
                                *c = Some((cur + WOTS_CHAINS - 1) % WOTS_CHAINS);
                            });
                        }
                        class="px-2 py-0.5 rounded bg-[#0d2137] border border-white/15 hover:border-[#f7931a]/50 text-white/80 font-mono cursor-pointer focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70"
                    >
                        "\u{2190}"
                    </button>
                    <button
                        type="button"
                        aria-label="Next chain"
                        on:click=move |_| {
                            set_selected_chain.update(|c| {
                                let cur = c.unwrap_or(0);
                                *c = Some((cur + 1) % WOTS_CHAINS);
                            });
                        }
                        class="px-2 py-0.5 rounded bg-[#0d2137] border border-white/15 hover:border-[#f7931a]/50 text-white/80 font-mono cursor-pointer focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70"
                    >
                        "\u{2192}"
                    </button>
                </div>
            </div>

            <div class="bg-[#0d2137] border border-white/10 rounded-lg px-3.5 py-2 font-mono text-[11.5px] text-white/85">
                {move || {
                    let idx = selected_chain.get().unwrap_or(0);
                    let d1 = tx1.get()[idx];
                    let fwd1 = (WOTS_STEPS - 1) - d1;
                    if !reuse_mode.get() {
                        let secret_range = if d1 > 0 {
                            format!("steps 0..{} stay unreachable", d1 - 1)
                        } else {
                            "step 0 revealed directly".to_string()
                        };
                        format!(
                            "Chain #{idx:02}: Tx #1 reveals step {d1} -> verifier hashes {fwd1}x forward to public tip · {secret_range}"
                        )
                    } else {
                        let d2 = tx2.get()[idx];
                        let min_d = d1.min(d2);
                        let delta = if d2 < d1 {
                            format!("LEAKED {} deeper steps", d1 - d2)
                        } else if d2 > d1 {
                            "Tx #1 already deeper".to_string()
                        } else {
                            "same step".to_string()
                        };
                        format!(
                            "Chain #{idx:02}: Tx #1 = {d1}, Tx #2 = {d2} · attacker holds down to step {min_d} ({delta})"
                        )
                    }
                }}
            </div>

            <p class="text-xs text-white/70 leading-relaxed pt-1.5 border-t border-white/[0.08]">
                <strong class="text-white/90">"Why 32 chains: "</strong>
                "SHRINCS targets NIST security category 1: "
                <strong class="text-white/90">"128-bit classical and 64-bit quantum security"</strong>
                " ("
                <code class="font-mono text-white/75">"n = 16 B"</code>
                " truncated SHA-256 outputs, "
                <code class="font-mono text-white/75">"w = 16"</code>
                "). That cuts message chains from 64 down to 32 (classic 128-bit WOTS-TW uses 35 chains: 32 message + 3 checksum = 560 B, versus 67 chains for 256-bit WOTS+). Grinding a 2-byte counter until all 32 nibbles sum to 240 removes those 3 checksum chains too, bringing the WOTS+C chain data down to 32 x 16 B = 512 B."
            </p>
        </div>
    }
}

// ---------------------------------------------------------------------------
// Interactive Component 5: True-to-Scale Footprint & Witness-Discount Estimator
// ---------------------------------------------------------------------------

#[component]
fn FootprintAndBlockSpace() -> impl IntoView {
    let (shape, set_shape) = signal(TxShape::StandardSpend);

    view! {
        <div class="space-y-4">
            <div class="bg-[#0a1a2e] border border-white/10 rounded-xl p-4 sm:p-5 space-y-3">
                <div class="flex flex-wrap items-baseline justify-between gap-2">
                    <h3 class="text-sm font-semibold text-white">
                        "Raw Signature Size (True-to-Scale · Relative to 5,777 B)"
                    </h3>
                    <span class="text-xs font-mono text-white/70">"witness bytes before 1/4 discount"</span>
                </div>

                <div class="space-y-2.5">
                    { [
                        ("secp256k1 Schnorr", "Bitcoin today (quantum-vulnerable)", 64u32, "1x baseline", "bg-[#f7931a]", None),
                        ("NIST P-521", "Classical bridge (still quantum-vulnerable)", 132u32, "2.1x Schnorr (~200 B w/ pk)", "bg-amber-300", None),
                        ("SHRINCS · Key #0", "Stateful 1st spend (fast path)", 548u32, "8.6x Schnorr", "bg-sky-400", None),
                        ("SHRINCS · Key #3", "Stateful 4th spend (+48 B auth path)", 596u32, "9.3x Schnorr", "bg-emerald-400", None),
                        ("SHRINCS · Parachute", "Stateless SLH-DSA (zero wallet state)", 5777u32, "90x Schnorr / 10.5x fast", "bg-violet-400/35", Some("2^45 leaves (2^40 budget) · safe after seed restore")),
                    ].into_iter().map(|(label, sub, bytes, ratio, bg, track_note)| {
                        let width_pct = ((f64::from(bytes) / 5777.0) * 100.0).max(1.2);
                        view! {
                            <div class="grid grid-cols-1 md:grid-cols-[240px_1fr_185px] items-center gap-1.5 md:gap-4">
                                <div class="min-w-0">
                                    <p class="text-[13px] font-semibold text-white">{label}</p>
                                    <p class="text-[11px] text-white/70">{sub}</p>
                                </div>
                                <div class="h-5 bg-[#071220] border border-white/10 rounded overflow-hidden relative">
                                    <div class=format!("h-full rounded-sm {}", bg) style=format!("width: {:.2}%;", width_pct)></div>
                                    {track_note.map(|note| view! {
                                        <span class="absolute inset-0 flex items-center pl-2.5 font-mono text-[10.5px] font-semibold text-white/95 pointer-events-none truncate">
                                            {note}
                                        </span>
                                    })}
                                </div>
                                <div class="md:text-right font-mono whitespace-nowrap">
                                    <span class="text-[13px] font-bold text-white">{format!("{} B", thousands(u64::from(bytes)))}</span>
                                    <span class="block text-[11px] text-white/70">{ratio}</span>
                                </div>
                            </div>
                        }
                    }).collect_view() }
                </div>
            </div>

            <div class="bg-[#0a1a2e] border border-white/10 rounded-xl p-4 sm:p-5 space-y-4">
                <div class="flex flex-col sm:flex-row sm:items-center justify-between gap-2.5">
                    <div>
                        <h3 class="text-sm sm:text-base font-semibold text-white">
                            "Interactive Block-Space & Migration Throughput Estimator"
                        </h3>
                        <p class="text-sm text-white/75 mt-0.5">
                            "Applies exact BIP-141 SegWit weight math (4 WU/base byte, 1 WU/witness byte) across a full 4M-WU (1M vB) block."
                        </p>
                    </div>
                    <div class="flex gap-2 shrink-0" role="tablist" aria-label="Transaction shape">
                        <button
                            type="button"
                            role="tab"
                            aria-selected=move || if shape.get() == TxShape::StandardSpend { "true" } else { "false" }
                            on:click=move |_| set_shape.set(TxShape::StandardSpend)
                            class=move || if shape.get() == TxShape::StandardSpend {
                                "px-3 py-1.5 rounded-lg text-xs font-semibold bg-[#f7931a] text-[#091829] border border-[#f7931a] cursor-pointer focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 transition-colors"
                            } else {
                                "px-3 py-1.5 rounded-lg text-xs font-medium bg-[#0d2137] text-white/75 border border-white/15 hover:text-white cursor-pointer focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 transition-colors"
                            }
                        >
                            "1-in / 2-out Spend"
                        </button>
                        <button
                            type="button"
                            role="tab"
                            aria-selected=move || if shape.get() == TxShape::Consolidation { "true" } else { "false" }
                            on:click=move |_| set_shape.set(TxShape::Consolidation)
                            class=move || if shape.get() == TxShape::Consolidation {
                                "px-3 py-1.5 rounded-lg text-xs font-semibold bg-[#f7931a] text-[#091829] border border-[#f7931a] cursor-pointer focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 transition-colors"
                            } else {
                                "px-3 py-1.5 rounded-lg text-xs font-medium bg-[#0d2137] text-white/75 border border-white/15 hover:text-white cursor-pointer focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 transition-colors"
                            }
                        >
                            "10-in / 1-out Consolidation"
                        </button>
                    </div>
                </div>

                {move || {
                    let s = shape.get();
                    let ins = s.inputs();
                    let outs = s.outputs();
                    let base_vb = estimate_tx_vbytes(ins, outs, THROUGHPUT_SCHEMES[0].witness_bytes_per_in);
                    view! {
                        <div role="tabpanel" class="overflow-x-auto -mx-1 px-1">
                            <table class="w-full text-xs sm:text-[13px] min-w-[600px]">
                                <thead>
                                    <tr class="text-left text-white/70 text-[11px] font-mono uppercase tracking-wider border-b border-white/10">
                                        <th class="pb-2 pr-3">"Spend Path"</th>
                                        <th class="pb-2 pr-3 text-right">"Sig / Input Witness"</th>
                                        <th class="pb-2 pr-3 text-right">"Est. Tx Size"</th>
                                        <th class="pb-2 pr-3 text-right">"Max Txs / Block"</th>
                                        <th class="pb-2 pr-3 text-right">"vs. Schnorr"</th>
                                        <th class="pb-2 text-right">"Days per 10M UTXOs*"</th>
                                    </tr>
                                </thead>
                                <tbody class="divide-y divide-white/[0.06] text-white/80 font-mono">
                                    {THROUGHPUT_SCHEMES.iter().map(|sch| {
                                        let tx_vb = estimate_tx_vbytes(ins, outs, sch.witness_bytes_per_in);
                                        let txs_per_block = (1_000_000.0 / tx_vb).floor() as u64;
                                        let ratio = tx_vb / base_vb;
                                        let days = estimate_days_for_10m_utxos(ins, outs, sch.witness_bytes_per_in);
                                        let pq_pill = if sch.quantum_safe {
                                            "bg-sky-400/15 text-sky-300 border-sky-400/30"
                                        } else {
                                            "bg-white/10 text-white/75 border-white/20"
                                        };
                                        view! {
                                            <tr class="hover:bg-white/[0.025]">
                                                <td class="py-2.5 pr-3 font-sans">
                                                    <div class="flex items-center gap-2">
                                                        <span class=format!("w-2 h-2 rounded-full shrink-0 {}", sch.bar_color)></span>
                                                        <span class="font-semibold text-white">{sch.name}</span>
                                                    </div>
                                                    <div class="flex items-center gap-2 mt-0.5 pl-4">
                                                        <span class="text-[11px] text-white/70">{sch.tag}</span>
                                                        <span class=format!("text-[9.5px] font-mono px-1.5 py-0.5 rounded border {}", pq_pill)>
                                                            {if sch.quantum_safe { "PQ" } else { "ECC" }}
                                                        </span>
                                                    </div>
                                                </td>
                                                <td class="py-2.5 pr-3 text-right whitespace-nowrap text-white/75">
                                                    {format!("{} B / {:.1} vB", thousands(u64::from(sch.sig_bytes)), f64::from(sch.witness_bytes_per_in) / 4.0)}
                                                </td>
                                                <td class="py-2.5 pr-3 text-right whitespace-nowrap font-semibold text-white">
                                                    {format!("{} vB", thousands(tx_vb.round() as u64))}
                                                </td>
                                                <td class="py-2.5 pr-3 text-right whitespace-nowrap text-white/85">
                                                    {thousands(txs_per_block)}
                                                </td>
                                                <td class="py-2.5 pr-3 text-right whitespace-nowrap text-[#f7931a]">
                                                    {format!("{:.1}x", ratio)}
                                                </td>
                                                <td class="py-2.5 text-right whitespace-nowrap font-semibold text-white">
                                                    {format!("{:.1} d", days)}
                                                </td>
                                            </tr>
                                        }
                                    }).collect_view()}
                                </tbody>
                            </table>
                        </div>
                    }
                }}

                <p class="text-xs text-white/70 leading-relaxed">
                    "*Assumes 100% of every 4M-WU block (144 blocks/day) is dedicated to migration transactions using a depth-1 (2-leaf) P2MR tree (33 B control block). Notice the split: stateful SHRINCS (548 B sig / 159.3 vB input witness) roughly doubles a 1-in/2-out spend, whereas stateless SHRINCS (5,777 B sig / 1,466.5 vB input witness) slows 10-in consolidation by ~14x vs. P-521 and ~24x vs. Schnorr, which is the core math behind Greg Maxwell's P-521 argument."
                </p>
            </div>

            <div class="grid grid-cols-1 md:grid-cols-2 gap-3.5">
                <div class="bg-[#0a1a2e] border border-white/10 rounded-xl p-4 sm:p-5 space-y-2">
                    <h4 class="text-sm sm:text-base font-semibold text-white flex items-center gap-2">
                        <span class="w-2.5 h-2.5 rounded-sm bg-[#f7931a]"></span>
                        "ECC (Schnorr / ECDSA / P-521)"
                    </h4>
                    <p class="text-sm text-white/80 leading-relaxed">
                        <strong class="text-white">"One sleek mathematical lock"</strong>
                        " you can sign with a billion times without wearing it out: tiny 64 to 132 B signatures and native BIP-32 xpubs, but a quantum computer running Shor's algorithm can derive the private key directly from an exposed public key."
                    </p>
                </div>
                <div class="bg-[#0a1a2e] border border-white/10 rounded-xl p-4 sm:p-5 space-y-2">
                    <h4 class="text-sm sm:text-base font-semibold text-white flex items-center gap-2">
                        <span class="w-2.5 h-2.5 rounded-sm bg-sky-400"></span>
                        "SHRINCS (Hybrid Hash-Based)"
                    </h4>
                    <p class="text-sm text-white/80 leading-relaxed">
                        <strong class="text-white">"A checkbook plus a giant forest of disposable tickets"</strong>
                        " under one 48 B public key. Nobody can counterfeit a SHA-256 hash chain: spend cheaply from the checkbook when your wallet knows its counter, or pull the 5,777 B stateless parachute whenever state is uncertain."
                    </p>
                </div>
            </div>
        </div>
    }
}

// ---------------------------------------------------------------------------
// Interactive Component 6: Neutral Future-Scenario Stress-Test
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq)]
enum FutureScenario {
    StatusQuo,
    Classical256,
    WalletInertia,
    QuantumCrqc,
    ContentiousSplit,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct ScenarioSpec {
    id: FutureScenario,
    label: &'static str,
    premise: &'static str,
    delving_outcome: &'static str,
    delving_tag: &'static str,
    hashcover_outcome: &'static str,
    hashcover_tag: &'static str,
    core_tradeoff: &'static str,
}

const SCENARIOS: &[ScenarioSpec] = &[
    ScenarioSpec {
        id: FutureScenario::StatusQuo,
        label: "1. No ECC Break (10+ Years)",
        premise: "Neither classical cryptanalysis nor quantum hardware breaks 256-bit secp256k1 over the next decade.",
        delving_outcome: "Everyday spends use P-521 (132 B sig, ~238 B raw / ~59.5 vB input witness after the 1/4 SegWit discount) with native BIP-32 HD xpubs and pre-tested SHRINCS backups. The cost paid up front is a heavier soft fork and full ecosystem migration onto a new NIST curve across hardware signers and wallets.",
        delving_tag: "Higher upfront lift",
        hashcover_outcome: "Everyday spends stay on secp256k1 (64 B Schnorr), keeping MuSig2, FROST, and existing BIP-32 hardware signers untouched while SHRINCS backup leaves sit quietly ready inside P2MR trees.",
        hashcover_tag: "Minimal disruption",
        core_tradeoff: "Lower near-term engineering and consensus surface (Hashcover) vs. moving off 256-bit ECC early while conditions are calm (Delving #3338).",
    },
    ScenarioSpec {
        id: FutureScenario::Classical256,
        label: "2. Classical / AI Weakens 256-Bit ECC",
        premise: "A non-quantum mathematical or AI-assisted attack weakens 256-bit curves (secp256k1) while 521-bit curves (P-521) remain secure.",
        delving_outcome: "Outputs on P-521 (or P-521 + SHRINCS) keep transacting safely at 132 B sig (~59.5 vB discounted witness per input under BIP-141 SegWit v2) with native BIP-32 HD xpubs, avoiding the ~14x to 24x migration bottleneck of stateless hash-based signatures.",
        delving_tag: "Compact classical bridge",
        hashcover_outcome: "Users must abandon secp256k1 leaves and spend via SHRINCS (548 B sig / ~159 vB discounted witness if wallet state is intact, or 5,777 B sig / ~1,467 vB discounted witness stateless fallback after seed restore), creating steep fee pressure during mass migration unless a follow-up soft fork adds a larger curve.",
        hashcover_tag: "Heavy witness fallback",
        core_tradeoff: "Pre-deployed classical bandwidth and HD ergonomics (Delving #3338) vs. relying solely on SHA-256 without adding a NIST curve before proof exists (Hashcover).",
    },
    ScenarioSpec {
        id: FutureScenario::WalletInertia,
        label: "3. Wallets Ship ECC-Only & Skip SHRINCS",
        premise: "Wallet vendors adopt the new bc1z... format but defer building and testing stateful SHRINCS backup leaves to save engineering effort.",
        delving_outcome: "The P-521 NUMS-point Tripwire enshrines ECC disabling as an explicit day-one consensus expectation, creating strong pressure on wallet developers to implement and test SHRINCS backups up front rather than waiting for an emergency.",
        delving_tag: "Consensus forcing function",
        hashcover_outcome: "With no consensus disabling trigger, wallet adoption of SHRINCS leaves depends entirely on voluntary wallet standards, open-source tooling, and user demand.",
        hashcover_tag: "Voluntary adoption",
        core_tradeoff: "Protocol-level incentive alignment against wallet inertia (Delving #3338) vs. keeping consensus strictly opt-in without introducing disabling-trigger precedents (Hashcover).",
    },
    ScenarioSpec {
        id: FutureScenario::QuantumCrqc,
        label: "4. Quantum Computer Breaks All ECC",
        premise: "A cryptographically relevant quantum computer (CRQC) running Shor's algorithm breaks both secp256k1 and NIST P-521 alike.",
        delving_outcome: "P-521 leaves are disabled (via Tripwire / soft fork) and funds spend solely through their permanent SHA-256 SHRINCS leaves (548 B stateful / 5,777 B stateless). Historical P-521 verification code remains in consensus permanently.",
        delving_tag: "Converges on SHRINCS",
        hashcover_outcome: "secp256k1 leaves are abandoned and funds spend solely through the exact same SHA-256 SHRINCS leaves (548 B stateful / 5,777 B stateless), with zero unused NIST curve code left in consensus.",
        hashcover_tag: "Converges on SHRINCS",
        core_tradeoff: "Both proposals arrive at the exact same SHA-256 end-state; the difference is whether Bitcoin carried P-521 and Tripwire during the transition.",
    },
    ScenarioSpec {
        id: FutureScenario::ContentiousSplit,
        label: "5. Activation Deadlock or Chain Split",
        premise: "Both proposals are designed as backward-compatible soft forks, yet a bitter consensus fight or rushed activation can still trigger multi-year deadlock or a contentious split between miners, nodes, and economic users.",
        delving_outcome: "Bundles P2MR + SHRINCS + P-521 + Tripwire into one upgrade. Supporters argue doing it once avoids a second contentious migration under crisis conditions; critics argue the broader scope and Tripwire raise consensus friction and increase the risk of deadlock or a fractured activation.",
        delving_tag: "Higher consensus bar",
        hashcover_outcome: "Scopes Soft Fork #1 strictly to opt-in P2MR + SHRINCS with no new curve and no disabling rules. Supporters argue a minimal subset maximizes rough consensus and avoids split risk; critics warn an under-scoped first fork could force an emergency second fork later if secp256k1 weakens.",
        hashcover_tag: "Narrower soft-fork scope",
        core_tradeoff: "Minimizing consensus friction and chain-split risk on Soft Fork #1 (Hashcover) vs. attempting to settle the full transition architecture in a single activation (Delving #3338).",
    },
];

#[component]
fn ProposalScenarioStressTest() -> impl IntoView {
    let (scenario, set_scenario) = signal(FutureScenario::Classical256);

    let active_spec = Memo::new(move |_| {
        let cur = scenario.get();
        SCENARIOS
            .iter()
            .find(|s| s.id == cur)
            .copied()
            .unwrap_or(SCENARIOS[0])
    });

    view! {
        <div class="bg-[#0a1a2e] border border-white/10 rounded-xl p-4 sm:p-5 space-y-4">
            <div>
                <div class="flex flex-wrap items-center gap-2 mb-1">
                    <span class="px-2 py-0.5 rounded-full text-[10px] font-mono font-bold uppercase tracking-wider bg-violet-400/15 text-violet-300 border border-violet-400/30">
                        "Interactive Stress-Test"
                    </span>
                    <h3 class="text-base font-semibold text-white">
                        "How Each Proposal Behaves Across Five Possible Futures"
                    </h3>
                </div>
                <p class="text-sm text-white/75">
                    "Pick a scenario below to see where each design gains an advantage and where it pays a cost. No scenario probability is assumed."
                </p>
            </div>

            <div role="tablist" aria-label="Future cryptography scenarios" class="flex flex-wrap gap-2">
                {SCENARIOS.iter().map(|s| {
                    let id = s.id;
                    let label = s.label;
                    view! {
                        <button
                            type="button"
                            role="tab"
                            aria-selected=move || if scenario.get() == id { "true" } else { "false" }
                            on:click=move |_| set_scenario.set(id)
                            class=move || if scenario.get() == id {
                                "px-3 py-1.5 rounded-lg text-xs font-semibold bg-[#f7931a] text-[#091829] border border-[#f7931a] cursor-pointer focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 transition-colors"
                            } else {
                                "px-3 py-1.5 rounded-lg text-xs font-medium bg-[#0d2137] text-white/75 border border-white/15 hover:border-[#f7931a]/50 hover:text-white cursor-pointer focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 transition-colors"
                            }
                        >
                            {label}
                        </button>
                    }
                }).collect_view()}
            </div>

            {move || {
                let spec = active_spec.get();
                view! {
                    <div role="tabpanel" class="bg-[#0d2137] border border-white/10 rounded-xl p-4 sm:p-5 space-y-4">
                        <p class="text-sm text-white/90 leading-relaxed">
                            <strong class="text-white">"Premise: "</strong>
                            {spec.premise}
                        </p>

                        <div class="grid grid-cols-1 md:grid-cols-2 gap-3.5 text-sm leading-relaxed">
                            <div class="bg-[#0a1a2e]/90 border border-[#f7931a]/30 rounded-lg p-4 space-y-2">
                                <div class="flex flex-wrap items-center justify-between gap-2">
                                    <span class="font-semibold text-[#f7931a] text-xs uppercase tracking-wider">
                                        "Delving #3338 (P-521 + Tripwire)"
                                    </span>
                                    <span class="text-[11px] font-mono px-2 py-0.5 rounded-full bg-[#f7931a]/15 text-[#f7931a] border border-[#f7931a]/30">
                                        {spec.delving_tag}
                                    </span>
                                </div>
                                <p class="text-white/80">{spec.delving_outcome}</p>
                            </div>

                            <div class="bg-[#0a1a2e]/90 border border-emerald-400/30 rounded-lg p-4 space-y-2">
                                <div class="flex flex-wrap items-center justify-between gap-2">
                                    <span class="font-semibold text-emerald-300 text-xs uppercase tracking-wider">
                                        "Hashcover (secp256k1 + SHRINCS)"
                                    </span>
                                    <span class="text-[11px] font-mono px-2 py-0.5 rounded-full bg-emerald-400/15 text-emerald-300 border border-emerald-400/30">
                                        {spec.hashcover_tag}
                                    </span>
                                </div>
                                <p class="text-white/80">{spec.hashcover_outcome}</p>
                            </div>
                        </div>

                        <p class="text-sm text-white/80 leading-relaxed pt-2.5 border-t border-white/[0.08]">
                            <strong class="text-white">"Core Tradeoff: "</strong>
                            {spec.core_tradeoff}
                        </p>
                    </div>
                }
            }}
        </div>
    }
}

// ---------------------------------------------------------------------------
// Shared At-a-Glance Stat Card
// ---------------------------------------------------------------------------

#[component]
fn SpecStat(label: &'static str, value: String, sub: String) -> impl IntoView {
    view! {
        <div class="bg-[#0d2137] border border-white/10 rounded-xl p-3.5 sm:p-4">
            <p class="text-xs font-semibold uppercase tracking-wider text-white/75">{label}</p>
            <p class="text-lg sm:text-xl font-semibold text-white font-mono tabular-nums mt-0.5">{value}</p>
            <p class="text-xs text-white/75 mt-1 leading-snug">{sub}</p>
        </div>
    }
}

// ---------------------------------------------------------------------------
// Unit tests (Topic routing, WOTS+C invariants & BIP-141 math)
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn topic_query_routing_round_trips_all_nine_cards() {
        assert_eq!(TOPICS.len(), 9);
        assert_eq!(PqTopic::from_search(""), None);
        for meta in TOPICS {
            let query = format!("?topic={}", meta.slug);
            assert_eq!(PqTopic::from_search(&query), Some(meta.id));
        }
    }

    #[test]
    fn wots_constant_sum_holds_across_seeds() {
        for seed in [0u32, 1, 42, 173, 777, 819, 99_999, u32::MAX] {
            let digits = make_constant_sum_digits(seed);
            let sum: u16 = digits.iter().map(|&d| u16::from(d)).sum();
            assert_eq!(
                sum, WOTS_TARGET_SUM,
                "seed {seed} produced sum {sum} != {WOTS_TARGET_SUM}"
            );
            assert!(
                digits.iter().all(|&d| d < WOTS_STEPS),
                "seed {seed} produced out-of-range digit"
            );
        }
    }

    #[test]
    fn wots_two_different_seeds_differ_and_leak_slack() {
        let tx1 = make_constant_sum_digits(42);
        let tx2 = make_constant_sum_digits(42 + 777);
        assert_ne!(tx1, tx2);
        let floor_sum: u16 = tx1
            .iter()
            .zip(tx2.iter())
            .map(|(&a, &b)| u16::from(a.min(b)))
            .sum();
        assert!(
            floor_sum < WOTS_TARGET_SUM,
            "reusing one-time key on two distinct hashes must leak slack"
        );
    }

    #[test]
    fn witness_discount_estimator_is_monotonic_and_accurate() {
        let schnorr_1 = estimate_tx_vbytes(1, 2, 66);
        assert!((schnorr_1 - 154.0).abs() < 1e-9);

        let p521_1 = estimate_tx_vbytes(1, 2, 238);
        let fast_1 = estimate_tx_vbytes(1, 2, 637);
        let stateless_1 = estimate_tx_vbytes(1, 2, 5866);

        assert!(schnorr_1 < p521_1);
        assert!(p521_1 < fast_1);
        assert!(fast_1 < stateless_1);

        let days_p521 = estimate_days_for_10m_utxos(10, 1, 238);
        let days_stateless = estimate_days_for_10m_utxos(10, 1, 5866);
        assert!(
            days_stateless / days_p521 > 12.0,
            "stateless consolidation should be >12x slower than P-521 (got {:.2}x)",
            days_stateless / days_p521
        );
    }

    #[test]
    fn shrincs_anatomy_segments_sum_to_exact_signature_bytes() {
        let sum = |m: ShrincsTreeMode| -> u32 {
            m.segments().iter().map(|s| s.bytes).sum()
        };
        assert_eq!(sum(ShrincsTreeMode::Key0), 548);
        assert_eq!(sum(ShrincsTreeMode::Key1), 564);
        assert_eq!(sum(ShrincsTreeMode::Key3), 596);
        assert_eq!(sum(ShrincsTreeMode::Stateless), 5777);
        assert_eq!(SCENARIOS.len(), 5);
    }

    #[test]
    fn reading_references_are_contiguous_and_resolvable() {
        let total = READING_DELVING_3338.len()
            + READING_HASHCOVER.len()
            + READING_FOUNDATIONS.len()
            + READING_CATALYST.len();
        assert_eq!(total, 16);
        for n in 1..=(total as u8) {
            let entry = find_reading_entry(n)
                .unwrap_or_else(|| panic!("missing reading entry [{n}]"));
            assert_eq!(entry.ref_num, n);
            assert!(entry.url.starts_with("https://"));
        }
        assert!(find_reading_entry(0).is_none());
        assert!(find_reading_entry((total + 1) as u8).is_none());
    }
}
