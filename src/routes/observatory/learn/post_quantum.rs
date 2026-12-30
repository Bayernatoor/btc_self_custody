//! Post-Quantum Bitcoin, SHRINCS & the Cryptography Upgrade Debate.
//! Route: /observatory/learn/post-quantum
//!
//! Interactive technical reference structured as a 3x3 topic grid hub:
//! landing presents 9 scannable cards; clicking any card opens a dedicated
//! focused workspace with a 1-row quick-jump bar, `?topic=` URL syncing, and
//! Previous / Next stepping. All 9 panels remain in SSR HTML (`hidden` when
//! inactive) so search engines and LLMs can crawl the complete reference
//! without losing the uncluttered interactive experience.
//!
//! Topics:
//! 01. Start Here (Nov-Dec 2026 timeline, editorial scope, 4-term decoder)
//! 02. Threat Model & Addresses ("What Does the Chain See?" checker)
//! 03. P2MR Script Trees (Waystone #3789 vs. Hashstone #3835 interactive diagram)
//! 04. Proposal Showdown (Waystone #3789 vs. Hashstone #3835 vs. Hashcover)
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
use crate::stats::horizon_data;
use leptos::prelude::*;
use leptos_meta::*;

/// Date all external specifications, Delving threads, and primary sources on
/// this page were last verified against live upstream records.
const LAST_VERIFIED: &str = "30 Dec 2026";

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
    teaser: &'static str,
    footer_tag: &'static str,
}

const TOPICS: &[TopicMeta] = &[
    TopicMeta {
        id: PqTopic::StartHere,
        num: "01",
        slug: "start-here",
        short_label: "Start Here",
        title: "Start Here: Context & Timeline",
        badge: "Overview",
        teaser: "How late-2026 AI disclosures, Dec 2 U.S. government advisories, and big-tech PQC pledges triggered Bitcoin's competing December proposals, plus a 4-term decoder.",
        footer_tag: "Timeline · 4 key terms",
    },
    TopicMeta {
        id: PqTopic::ThreatModel,
        num: "02",
        slug: "threat-model",
        short_label: "Threat Model",
        title: "Threat Model & Addresses",
        badge: "Interactive",
        teaser: "Separate quantum Shor exposure from the Dec 2026 classical debate, and inspect what the chain sees for every address prefix.",
        footer_tag: "6 address formats",
    },
    TopicMeta {
        id: PqTopic::P2mrTrees,
        num: "03",
        slug: "p2mr",
        short_label: "P2MR Trees",
        title: "P2MR Script Trees",
        badge: "Architecture",
        teaser: "See how BIP-360 (bc1z...) removes Taproot's exposed key-path and compares Waystone (#3789) vs. Hashstone (#3835) leaf scripts.",
        footer_tag: "Waystone vs Hashstone",
    },
    TopicMeta {
        id: PqTopic::Proposals,
        num: "04",
        slug: "proposals",
        short_label: "Proposals",
        title: "Proposal Showdown",
        badge: "Stress-Test",
        teaser: "Side-by-side matrix of Waystone (#3789), Hashstone (#3835), and predecessor Hashcover, plus a 5-scenario stress-test of standalone secp256k1, script design, and split risk.",
        footer_tag: "3 proposals · 5 scenarios",
    },
    TopicMeta {
        id: PqTopic::ShrincsKey,
        num: "05",
        slug: "shrincs",
        short_label: "SHRINCS Key",
        title: "SHRINCS Hybrid Key",
        badge: "Interactive Tree",
        teaser: "Trace both worlds under one 48-byte key: the 548 B stateful FXMSS checkbook and the 5,777 B stateless SLH-DSA parachute.",
        footer_tag: "Plain English + SVG tree",
    },
    TopicMeta {
        id: PqTopic::WotsMatrix,
        num: "06",
        slug: "wots",
        short_label: "WOTS+C Matrix",
        title: "Inside WOTS+C (32x16)",
        badge: "Simulator",
        teaser: "Explore 32 one-way SHA-256 hash chains, constant-sum grinding (Sum = 240), and why reusing a one-time leaf leaks secrets.",
        footer_tag: "2-ladder guide + 32x16 matrix",
    },
    TopicMeta {
        id: PqTopic::BlockSpace,
        num: "07",
        slug: "block-space",
        short_label: "Block Space",
        title: "Scale & Block Space",
        badge: "Calculator",
        teaser: "Compare true-to-scale signature sizes and run exact BIP-141 SegWit witness-discount math for 10M-UTXO migrations.",
        footer_tag: "BIP-141 weight math",
    },
    TopicMeta {
        id: PqTopic::SelfCustody,
        num: "08",
        slug: "self-custody",
        short_label: "Self-Custody",
        title: "Self-Custody Today",
        badge: "Guidance",
        teaser: "What cold-storage holders should (and should not) do right now, paired with live node-verified Observatory trackers.",
        footer_tag: "Live node bridges",
    },
    TopicMeta {
        id: PqTopic::ReadingList,
        num: "09",
        slug: "reading-list",
        short_label: "Reading List",
        title: "Primary Reading List",
        badge: "Sources",
        teaser: "Curated primary posts, Delving Bitcoin threads, prototype repos, and papers for each perspective so you can evaluate them directly.",
        footer_tag: "25 verified sources",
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
// 02: Interactive Address-Type Exposure Checker ("What Does the Chain See?")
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
        why_it_matters: "Taproot's exposure is a structural tradeoff for compact 64-byte spends and script-tree privacy, not a bug. By UTXO count it is the largest key-publishing format (52.9M outputs), though it holds ~1.1% of total BTC supply (~221K BTC).",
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
        why_it_matters: "Waystone (Delving #3789), Hashstone (Delving #3835), and earlier Hashcover all build on P2MR (BIP-360) as the clean SegWit v2 container that hides keys behind SHA-256 while hosting post-quantum signature leaves.",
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
        why_it_matters: "Roughly 1.71 million BTC still sit unspent in P2PK outputs (mostly created between 2009 and 2012): ~88.6% of all key-exposed bitcoin by value across just 0.03% of all UTXOs (44,513 outputs).",
    },
];

// ---------------------------------------------------------------------------
// 03: Interactive P2MR Output Architecture Compare
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq)]
enum ProposalArch {
    Waystone,
    Hashstone,
}

// ---------------------------------------------------------------------------
// 05: Interactive SHRINCS Merkle Tree Path Tracer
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
                    bar_bg: "bg-info/85",
                    dot_bg: "bg-info/85",
                },
                AnatomySeg {
                    label: "Auth Path: Sibling H1 (1 x 16 B)",
                    bytes: 16,
                    bar_bg: "bg-slate-300/80",
                    dot_bg: "bg-slate-300/80",
                },
                AnatomySeg {
                    label: "Randomizer R (16 B)",
                    bytes: 16,
                    bar_bg: "bg-info-text/65",
                    dot_bg: "bg-info-text/65",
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
                    bar_bg: "bg-info/85",
                    dot_bg: "bg-info/85",
                },
                AnatomySeg {
                    label: "Auth Path: Key#0 + H2 (2 x 16 B)",
                    bytes: 32,
                    bar_bg: "bg-slate-300/80",
                    dot_bg: "bg-slate-300/80",
                },
                AnatomySeg {
                    label: "Randomizer R (16 B)",
                    bytes: 16,
                    bar_bg: "bg-info-text/65",
                    dot_bg: "bg-info-text/65",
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
                    bar_bg: "bg-info/85",
                    dot_bg: "bg-info/85",
                },
                AnatomySeg {
                    label: "Auth Path: 4 Siblings (4 x 16 B)",
                    bytes: 64,
                    bar_bg: "bg-slate-300/80",
                    dot_bg: "bg-slate-300/80",
                },
                AnatomySeg {
                    label: "Randomizer R (16 B)",
                    bytes: 16,
                    bar_bg: "bg-info-text/65",
                    dot_bg: "bg-info-text/65",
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
                    bar_bg: "bg-[#f7931a]/85",
                    dot_bg: "bg-[#f7931a]/85",
                },
                AnatomySeg {
                    label: "FORS: 10 trees x (1 leaf + 13 auth) x 16 B",
                    bytes: 2240,
                    bar_bg: "bg-slate-300/75",
                    dot_bg: "bg-slate-300/75",
                },
                AnatomySeg {
                    label: "Indicator (1 B) + Randomizer R (16 B)",
                    bytes: 17,
                    bar_bg: "bg-info/85",
                    dot_bg: "bg-info/85",
                },
            ],
        }
    }

    fn is_stateless(self) -> bool {
        matches!(self, Self::Stateless)
    }
}

// ---------------------------------------------------------------------------
// 06: Pure-Rust WOTS+C 32 x 16 Constant-Sum Generator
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
// 07: Witness-Discount Block-Space & Migration Throughput Estimator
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
        tag: "2-leaf P2MR (66 B pk · 131 B Waystone / 132 B Hashstone)",
        sig_bytes: 131,
        // Waystone: 131 B sig + 69 B script (1 B prefix + 66 B pk + push + CHECKSIG) + 33 B ctrl + 4 B framing = 237 B
        // Hashstone (0xc2): 132 B sig + 68 B script (66 B pk + push + CHECKSIG, no prefix) + 33 B ctrl + 4 B framing = 237 B
        witness_bytes_per_in: 237,
        bar_color: "bg-slate-300/80",
        quantum_safe: false,
    },
    SchemeThroughput {
        name: "P2MR Depth-1 + SHRINCS Fast (Key #0)",
        tag: "2-leaf P2MR (48 B pk + 33 B ctrl)",
        sig_bytes: 548,
        // 548 B sig + 50 B script (<48 B pk> OP_CHECK*) + 33 B depth-1 control block + 6 B framing
        witness_bytes_per_in: 637,
        bar_color: "bg-info/85",
        quantum_safe: true,
    },
    SchemeThroughput {
        name: "P2MR Depth-1 + SHRINCS Parachute",
        tag: "2-leaf P2MR (stateless SLH-DSA)",
        sig_bytes: 5777,
        // 5,777 B sig + 50 B script (<48 B pk> OP_CHECK*) + 33 B depth-1 control block + 6 B framing
        witness_bytes_per_in: 5866,
        bar_color: "bg-slate-400/65",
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
// 04: Side-by-Side Proposal Matrix Data
// ---------------------------------------------------------------------------

struct ProposalRow {
    dimension: &'static str,
    waystone: &'static str,
    hashstone: &'static str,
    hashcover: &'static str,
}

const PROPOSAL_MATRIX: &[ProposalRow] = &[
    ProposalRow {
        dimension: "Status (Dec 2026)",
        waystone: "Active · Pre-BIP design (evolved from #3338)",
        hashstone: "Active · Draft BIPs & Core/rbitcoin impls (Dec 22–28)",
        hashcover: "Superseded by Hashstone (Dec 19; SHRINCSnet)",
    },
    ProposalRow {
        dimension: "Output Scope",
        waystone: "BIP-360 P2MR (bc1z...) only",
        hashstone: "BIP-360 P2MR (bc1z...) + P2TR (leaf 0xc2)",
        hashcover: "BIP-360 P2MR (bc1z...) + P2TR Tapscript",
    },
    ProposalRow {
        dimension: "Script Integration",
        waystone: "New BIP-342-like leaf + 1 B key prefix (6 blessed types)",
        hashstone:
            "Leaf 0xc2: CHECKSIG* length dispatch (32/48/66 B, 0 new ops)",
        hashcover: "Tapscript 0xc0 + OP_CHECKSHRINCS* only",
    },
    ProposalRow {
        dimension: "PQ Signature",
        waystone: "BIP-363 SHRINCS (SHA-256)",
        hashstone: "BIP-363 SHRINCS (SHA-256)",
        hashcover: "BIP-363 SHRINCS (SHA-256)",
    },
    ProposalRow {
        dimension: "Elliptic Curve(s)",
        waystone: "P-521 Schnorr (+ optional k1 hybrid; no standalone k1)",
        hashstone: "P-521 Schnorr + standalone secp256k1 allowed",
        hashcover: "Existing secp256k1 only (no P-521; standalone allowed)",
    },
    ProposalRow {
        dimension: "Hybrid Composition",
        waystone: "Native prefixed keys (SHRINCS covers P-521 sig)",
        hashstone: "Composed in Script (CHECKSIGVERIFY + CHECKSIG)",
        hashcover: "Composed in Script (k1 + SHRINCS only)",
    },
    ProposalRow {
        dimension: "Disabling / Tripwire",
        waystone: "Dropped (opt-in left for future work)",
        hashstone: "None (opt-in only)",
        hashcover: "None (opt-in only)",
    },
    ProposalRow {
        dimension: "BIP-32 HD xpubs",
        waystone: "Adapted BIP-32 via P-521 (66 B scalar)",
        hashstone: "Existing k1 xpubs + adapted P-521 xpubs",
        hashcover: "Preserved via secp256k1 leaf",
    },
    ProposalRow {
        dimension: "Hardware Signer Lift",
        waystone: "High (P-521 Schnorr + SHRINCS + state)",
        hashstone: "Phased (k1 works day 1; P-521 + SHRINCS optional)",
        hashcover: "Moderate (SHRINCS on existing k1 stack)",
    },
    ProposalRow {
        dimension: "Normal / Fallback Sig",
        waystone: "131 B P-521 / 548 B or 5,777 B SHRINCS",
        hashstone: "64 B k1 or 132 B P-521 / 548 B or 5,777 B",
        hashcover: "64 B k1 / 548 B or 5,777 B SHRINCS",
    },
];

// ---------------------------------------------------------------------------
// 09: Primary Reading List Data (Numbered [1]..[25] for Inline Citations)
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

const READING_WAYSTONE: &[ReadingEntry] = &[
    ReadingEntry {
        ref_num: 1,
        title: "Waystone: Bitcoin cryptography upgrade proposal",
        author: "Pieter Wuille (@sipa) & co-authors",
        venue: "Delving Bitcoin #3789",
        date: "2026-12-17",
        summary: "Revised cryptography upgrade proposal superseding Delving #3338. Drops Tripwire and mandatory SHRINCS backup leaves, unifies script leaves into one BIP-342-like leaf type with CHECKSIGMUX-style key prefixes supporting 6 key combinations (P-521 Schnorr 66 B pk / 131 B sig, SHRINCS, P-521+SHRINCS, and each hybridized with BIP-340 secp256k1), excludes standalone secp256k1 and ECDSA, and defers opt-in disabling (separate leaf, Miner Lockdown, or SCRAM) to possible future consensus work.",
        url: "https://delvingbitcoin.org/t/waystone-bitcoin-cryptography-upgrade-proposal/3789",
    },
    ReadingEntry {
        ref_num: 2,
        title: "Design for a Bitcoin cryptography upgrade (superseded by Waystone)",
        author: "Antoine Poinsot + 9 co-authors",
        venue: "Delving Bitcoin #3338",
        date: "2026-12-07",
        summary: "Earlier 10-developer blueprint proposing a two-leaf P2MR output combining SHRINCS, transitional NIST P-521 leaves, and a mandatory consensus Tripwire. Following community pushback on the Tripwire, the authors evolved this design into Waystone (Delving #3789) on Dec 17.",
        url: "https://delvingbitcoin.org/t/design-for-a-bitcoin-cryptography-upgrade/3338",
    },
    ReadingEntry {
        ref_num: 3,
        title: "The need for an expectation of ECC disabling in new output types",
        author: "Pieter Wuille (@sipa)",
        venue: "Delving Bitcoin #3485",
        date: "2026-12-10",
        summary: "Clarified that the original P-521 NUMS-point Tripwire was intended as an incentive-alignment rule rather than an active anti-attacker kill-switch. Also hosts Anthony Towns's pushback and the SCRAM trigger-UTXO idea; community feedback here directly led Waystone to drop mandatory Tripwire.",
        url: "https://delvingbitcoin.org/t/the-need-for-an-expectation-of-ecc-disabling-in-new-output-types/3485",
    },
    ReadingEntry {
        ref_num: 4,
        title: "Why Bitcoin needs to move off secp256k1 quickly",
        author: "Tim Ruffing (@real-or-random)",
        venue: "Delving Bitcoin #3588",
        date: "2026-12-12",
        summary: "Lays out the risk-management case for not relying indefinitely on 256-bit secp256k1 alone, and why adding a larger classical curve bridge alongside SHRINCS reduces exposure if classical or AI-assisted cryptanalysis accelerates.",
        url: "https://delvingbitcoin.org/t/why-bitcoin-needs-to-move-off-secp256k1-quickly/3588",
    },
    ReadingEntry {
        ref_num: 5,
        title: "Exploring P-521 for Bitcoin: BIP 32, Schnorr, and MuSig2",
        author: "Olaoluwa Osuntokun (@roasbeef)",
        venue: "Delving Bitcoin #3723",
        date: "2026-12-16",
        summary: "Introduces the experimental libp521 Go implementation and Lean formalizations, detailing why P-521's 66-byte scalars exceed BIP-32's 64-byte HMAC split and require adapted specifications for HD derivation, BIP-340 Schnorr, and MuSig2.",
        url: "https://delvingbitcoin.org/t/exploring-p-521-for-bitcoin-bip-32-schnorr-and-musig2/3723",
    },
];

const READING_HASHSTONE: &[ReadingEntry] = &[
    ReadingEntry {
        ref_num: 6,
        title: "Hashstone: safeguarding Bitcoin from an ECC break",
        author: "James O'Beirne, Brandon Black, Jon Atack, Francis Pouliot, Ben Carman, Evan Kaloudis et al.",
        venue: "hashstone.org",
        date: "2026-12-27",
        summary: "Primary specification and FAQ for Hashstone ('Hashcover + 521r'), updated Dec 27 for leaf version 0xc2: BIP-360 P2MR, BIP-363 SHRINCS, and Schnorr-based secp521r1 (66 B pk / 132 B sig) dispatched by public-key length (32/48/66 B) on OP_CHECKSIG* with zero new opcodes across both P2MR and P2TR, leaving 0xc0 untouched, keeping standalone secp256k1, and omitting any consensus Tripwire.",
        url: "https://hashstone.org/",
    },
    ReadingEntry {
        ref_num: 7,
        title: "Hashstone: Hashcover + P-521",
        author: "James O'Beirne (@jamesob)",
        venue: "Delving Bitcoin #3835",
        date: "2026-12-19",
        summary: "Delving Bitcoin thread introducing Hashstone after community demand for P-521 alongside standalone secp256k1. Hosts the active debate between Hashstone supporters and Waystone contributors (including Matt Corallo and Jonas Schnelli) over pubkey secrecy, xpub privacy, and whether bc1z... should enforce a security floor above 256-bit ECC.",
        url: "https://delvingbitcoin.org/t/hashstone-hashcover-p-521/3835",
    },
    ReadingEntry {
        ref_num: 8,
        title: "Hashcover: safeguarding Bitcoin from an ECC break (superseded by Hashstone)",
        author: "James O'Beirne, Brandon Black, Jon Atack, Rijndael et al.",
        venue: "hashcover.org",
        date: "2026-12-10",
        summary: "Original minimalist counter-proposal (BIP-360 P2MR + BIP-363 SHRINCS + standalone secp256k1 only, omitting both P-521 and Tripwire; originally tested on SHRINCSnet). Now carries a banner pointing readers to Hashstone after P-521 was added on Dec 19.",
        url: "https://hashcover.org/",
    },
    ReadingEntry {
        ref_num: 9,
        title: "Hashcover: safeguard ECC break with minimal change",
        author: "James O'Beirne (@jamesob)",
        venue: "Delving Bitcoin #3559",
        date: "2026-12-11",
        summary: "Delving Bitcoin thread introducing Hashcover as a minimal P2MR + SHRINCS soft fork. Also hosts Greg Maxwell's cross-cutting critique: rejecting a non-opt-in Tripwire and wanting standalone secp256k1 branches, while arguing P-521 (+ k1 hybrids) is essential for migration capacity and warning against inventing a new larger Koblitz curve.",
        url: "https://delvingbitcoin.org/t/hashcover-safeguard-ecc-break-with-mimimal-change/3559",
    },
    ReadingEntry {
        ref_num: 10,
        title: "Hashcover and beyond: a three-tier path with SHRINCS, bigger curves, and tripwires",
        author: "Brandon Black (@reardencode)",
        venue: "Delving Bitcoin #3567",
        date: "2026-12-11",
        summary: "Explores a staged roadmap: deploy minimal P2MR + SHRINCS first without blocking future discussion of larger classical curves or disabling rules if later evidence calls for them.",
        url: "https://delvingbitcoin.org/t/hashcover-and-beyond-a-three-tier-path-with-shrincs-bigger-curves-and-tripwires/3567",
    },
    ReadingEntry {
        ref_num: 11,
        title: "Hashstone Draft BIPs (bip-tapscript-c2 & bip-p521-schnorr)",
        author: "bitcoin-hashstone contributors",
        venue: "GitHub · bitcoin-hashstone/bips#4",
        date: "2026-12-28",
        summary: "Draft BIPs (bip-tapscript-c2.md, bip-p521-schnorr.md, 200 test vectors) specifying BIP-360 P2MR + Tapscript leaf version 0xc2 (6,000 B stack items, 250/1,000 SHRINCS sigops charges) and P-521 Schnorr; paired with implementations in bitcoin-hashstone/bitcoin (hashstone branch), rbitcoin, libsecp521r1, and libbitcoin-system#2278.",
        url: "https://github.com/bitcoin-hashstone/bips/pull/4",
    },
];

const READING_FOUNDATIONS: &[ReadingEntry] = &[
    ReadingEntry {
        ref_num: 12,
        title: "Hash-based Signature Schemes for Bitcoin",
        author: "Mikhail Kudinov & Jonas Nick (Blockstream Research)",
        venue: "IACR ePrint 2025/2203",
        date: "2025",
        summary: "The cryptographic research paper introducing SHRINCS, unbalanced XMSS trees, WOTS+C constant-sum grinding, and SPHINCS+C optimizations tailored to Bitcoin's block-space constraints.",
        url: "https://eprint.iacr.org/2025/2203",
    },
    ReadingEntry {
        ref_num: 13,
        title: "SHRINCS: 324-byte stateful post-quantum signatures with static backups",
        author: "Jonas Nick (@jonasnick)",
        venue: "Delving Bitcoin #2158",
        date: "2025-12-11",
        summary: "Original Delving Bitcoin design post explaining how SHRINCS combines a compact stateful tree with a stateless SLH-DSA fallback (later expanded to the 48-byte public key / 548 B to 5,777 B formal specification in BIP-363).",
        url: "https://delvingbitcoin.org/t/shrincs-324-byte-stateful-post-quantum-signatures-with-static-backups/2158",
    },
    ReadingEntry {
        ref_num: 14,
        title: "BIP-363: SHRINCS Draft Specification (SHRINCS.md & bips#2407)",
        author: "conduition, Ethan Heilman, Mikhail Kudinov, Oleksandr Kurbatov, Jonas Nick, remix7531",
        venue: "GitHub · BIP-363 (bips PR #2407)",
        date: "2026-12-15",
        summary: "Assigned BIP-363 on Dec 15, 2026 (open Draft PR #2407, Applications layer, v0.2.0; unmerged, no consensus activation). Specifies the 48-byte public key, 32-bit FXMSS stateful range (548 B to 4,615 B), and custom SLH-DSA stateless fallback (5,777 B, 2^40 budget), with open public review also running at shrincs.review.",
        url: "https://github.com/SHRINCS/shrincs-bip/blob/main/SHRINCS.md",
    },
    ReadingEntry {
        ref_num: 15,
        title: "SHRINCS: subaccounts for stateful signatures after a seed restore",
        author: "Sjors Provoost (@sjors)",
        venue: "Delving Bitcoin #3666",
        date: "2026-12-14",
        summary: "Proposes random 62-bit hardened subaccounts (m/360'/coin_type'/account'/g1'/g2'/...) backed up on chain via a masked 12-byte OP_RETURN, letting a restored device sign statelessly only for older coins while resuming compact 548 B stateful signing for new funds on the same seed.",
        url: "https://delvingbitcoin.org/t/shrincs-subaccounts-for-stateful-signatures-after-a-seed-restore/3666",
    },
    ReadingEntry {
        ref_num: 16,
        title: "CHECKSIGMUX: Multiple signature schemes via leaf version 0xc2",
        author: "conduition, Ethan Heilman, Mikhail Kudinov, notmike",
        venue: "GitHub · pqc-workgroup",
        date: "2026-12",
        summary: "Draft Tapscript multiplexer (leaf version 0xc2) prefixing public keys with a 1-byte scheme flag and raising the stack element cap to 6,000 B. Waystone adopts this 1-byte key-prefix multiplexing pattern, while Hashstone's Dec 22 bip-tapscript-c2 draft reuses CHECKSIGMUX's 0xc2 number and 6,000 B cap but drops its prefix byte for key-length dispatch (only one proposal can claim leaf 0xc2 if multiple advance).",
        url: "https://github.com/pqc-workgroup/CHECKSIGMUX/blob/main/leaf-version-0xc2.mediawiki",
    },
    ReadingEntry {
        ref_num: 17,
        title: "BIP-360: Pay-to-Merkle-Root (P2MR)",
        author: "Hunter Beast, Ethan Heilman, Isabel Foxen Duke",
        venue: "bitcoin/bips",
        date: "Draft",
        summary: "Specification for SegWit version 2 (OP_2 <32-byte Merkle root>, bc1z... addresses), removing Taproot's exposed key-path spend while preserving Tapscript trees.",
        url: "https://github.com/bitcoin/bips/blob/master/bip-0360.mediawiki",
    },
    ReadingEntry {
        ref_num: 18,
        title: "BIP-361: Post-Quantum Migration & Legacy Signature Sunset",
        author: "Jameson Lopp, Christian Papathanasiou, Ian Smith, Joe Ross, Steve Vaile, Pierre-Luc Dallaire-Demers",
        venue: "bitcoin/bips",
        date: "Draft (Informational)",
        summary: "Informational roadmap proposing a two-phase sunset (Phase A output restriction, Phase B legacy spend restriction) once a post-quantum signature scheme is active.",
        url: "https://github.com/bitcoin/bips/blob/master/bip-0361.mediawiki",
    },
    ReadingEntry {
        ref_num: 19,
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
        ref_num: 20,
        title: "Joint Statement on Recent Advances in Cryptographic and Cybersecurity Capabilities",
        author: "White House ONCD, NSA & CISA",
        venue: "cisa.gov",
        date: "2026-12-02",
        summary: "Official U.S. government advisory stating that recent AI-assisted cryptographic findings do not present an immediate, widespread threat while urging accelerated migration off legacy public-key cryptography.",
        url: "https://www.cisa.gov/news-events/news/joint-statement-recent-advances-cryptographic-and-cybersecurity-capabilities",
    },
    ReadingEntry {
        ref_num: 21,
        title: "Joint statement on transition to post-quantum cryptography",
        author: "Amazon, Anthropic, Apple, Cloudflare, Google, Meta, Microsoft, OpenAI & Oracle",
        venue: "anthropic.com",
        date: "2026-12-02",
        summary: "Coordinated nine-company statement strongly supporting U.S. government guidance to migrate to NIST post-quantum cryptography (PQC) standards and accelerate the transition across the internet as soon as possible.",
        url: "https://www.anthropic.com/news/joint-statement-post-quantum-cryptography",
    },
    ReadingEntry {
        ref_num: 22,
        title: "Joint statement on post-quantum signature prioritization",
        author: "Antoine Poinsot, Cory Fields, Greg Sanders, Jonas Nick, Matt Corallo, Michael Ford, Murch, Pieter Wuille & Tim Ruffing",
        venue: "Delving Bitcoin #3166",
        date: "2026-12-03",
        summary: "Nine Bitcoin developers elevated post-quantum signatures to top priority, noting no concrete attack or non-public knowledge while committing to draft proposals (signature scheme, Script integration, and output type) by end of January 2027.",
        url: "https://delvingbitcoin.org/t/joint-statement-on-post-quantum-signature-prioritization/3166",
    },
    ReadingEntry {
        ref_num: 23,
        title: "Joint statement from Anthropic and OpenAI on recent advances in cryptography",
        author: "Anthropic & OpenAI",
        venue: "anthropic.com",
        date: "2026-12-05",
        summary: "Confirms that testing of unreleased models found underlying mathematical weaknesses in some internet cryptography (unrelated to Anthropic's lattice papers and not affecting NIST PQC standards), notes no immediate public threat, and pulls both labs' own migrations forward to the first half of 2027.",
        url: "https://www.anthropic.com/news/joint-statement-cryptography",
    },
    ReadingEntry {
        ref_num: 24,
        title: "Elliptic Curve Discrete Logarithms in L[1/2] Time (Unreviewed AI Preprints)",
        author: "Kaiyi Zhang (Dec 15) & Eike Kiltz (Dec 16, hexagon:2612.03048v1)",
        venue: "Hexagon · 2612.02490v1",
        date: "2026-12-15",
        summary: "Unreviewed, primarily AI-generated asymptotic preprints (marked \"Human understanding: no parts\") claiming classical L[1/2] worst-case ECDLP bounds, with Kiltz tightening Zhang's constant from sqrt(12) to 2. Independent audits have flagged proof gaps, and massive hidden constants keep them purely theoretical.",
        url: "https://hexagonmath.org/2612.02490v1",
    },
    ReadingEntry {
        ref_num: 25,
        title: "Elliptic Curve Discrete Logarithms in L[1/2, sqrt(6)] Time and Why Bitcoin Is Still 100% Safe",
        author: "Raullen Chai & Xinxin Fan",
        venue: "GitHub · Concrete Analysis",
        date: "2026-12-16",
        summary: "Concrete cost audit of Zhang's L[1/2] framework on 256-bit secp256k1: shows hidden overhead inflates true runtime to ~2^7,971 operations (~2^1,490 even after GLV compression, with a proved floor far above Pollard's rho at ~2^126.5), confirming zero practical impact on Bitcoin.",
        url: "https://github.com/raullenchai/open-research/tree/main/secp256k1-lhalf",
    },
];

fn find_reading_entry(num: u8) -> Option<&'static ReadingEntry> {
    READING_WAYSTONE
        .iter()
        .chain(READING_HASHSTONE.iter())
        .chain(READING_FOUNDATIONS.iter())
        .chain(READING_CATALYST.iter())
        .find(|e| e.ref_num == num)
}

// ---------------------------------------------------------------------------
// Main Page Component (3x3 Topic Grid Hub -> Focused Workspace)
// ---------------------------------------------------------------------------

#[component]
pub fn PostQuantumLearnPage() -> impl IntoView {
    let exposed_btc_u64 = (snap::exposed_sats() / 100_000_000) as u64;
    let exposed_btc_str = format!("{} BTC", thousands(exposed_btc_u64));
    let exposed_utxos_m = format!("{:.1}M", snap::exposed_utxos() as f64 / 1e6);
    let exposed_pct =
        100.0 * snap::exposed_sats() as f64 / snap::TOTAL_SATS as f64;
    let snapshot_sub = format!(
        "{} UTXOs ({:.1}% supply) · excl. reused addresses",
        exposed_utxos_m, exposed_pct
    );
    let total_sources = READING_WAYSTONE.len()
        + READING_HASHSTONE.len()
        + READING_FOUNDATIONS.len()
        + READING_CATALYST.len();
    let horizon_proposal_count = horizon_data::PROPOSALS.len();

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
        <Title text="Post-Quantum Bitcoin & SHRINCS Guide | We Hodl BTC"/>
        <Meta
            name="description"
            content="Interactive technical guide to Bitcoin post-quantum security: key exposure, P2MR, BIP-363 SHRINCS signatures, WOTS+C simulator, and upgrade proposals."
        />
        <crate::extras::schema::SocialMeta
            title="Post-Quantum Bitcoin & SHRINCS Guide | We Hodl BTC"
            description="Interactive BIP-363 SHRINCS Merkle map, WOTS+C simulator, address-exposure checker, Waystone (#3789) vs. Hashstone (#3835), and 25 primary sources."
            url="https://www.wehodlbtc.com/observatory/learn/post-quantum"
            image="https://www.wehodlbtc.com/api/stats/og/page/learn-post-quantum.png"
            og_type="article"
        />
        <Link rel="canonical" href="https://www.wehodlbtc.com/observatory/learn/post-quantum"/>
        <StaticJsonLd doc=static_docs::ARTICLE_POST_QUANTUM/>
        <crate::extras::schema::JsonLd data=crate::extras::schema::observatory_breadcrumbs(&[
            ("Learn", "/observatory/learn"),
            ("Post-Quantum Bitcoin & SHRINCS", ""),
        ])/>

        <crate::routes::observatory::shared::ObservatoryPageHeader
            title="Post-Quantum Bitcoin & SHRINCS"
            description="Interactive technical reference on hash-based signatures, on-chain key exposure, and the December 2026 cryptography upgrade proposals"
        />

        <div class="pb-16 space-y-6">

            // ── At-a-Glance Strip + Authoritative Provenance Bar ─────
            <div class="space-y-3">
                <div class="grid grid-cols-2 lg:grid-cols-4 gap-2.5 sm:gap-3">
                    <SpecStat
                        label="Exposed at Creation"
                        value=exposed_btc_str
                        sub=snapshot_sub
                    />
                    <SpecStat
                        label="SHRINCS Fast Path"
                        value="548 B".to_string()
                        sub="Stateful WOTS+C (137 vB sig · 159 vB P2MR input)".to_string()
                    />
                    <SpecStat
                        label="Stateless Parachute"
                        value="5,777 B".to_string()
                        sub="SLH-DSA fallback (1,444 vB sig · 1,467 vB input)".to_string()
                    />
                    <SpecStat
                        label="Active Proposals"
                        value="2 Designs".to_string()
                        sub="Waystone (#3789) & Hashstone (#3835) · BIP-363 Draft".to_string()
                    />
                </div>

                <div class="bg-[#0d2137] border border-white/10 rounded-xl px-3.5 sm:px-4 py-2.5 flex flex-wrap items-center justify-between gap-x-4 gap-y-1.5 text-xs">
                    <div class="flex flex-wrap items-center gap-x-3 sm:gap-x-4 gap-y-1 text-white/75 font-mono">
                        <span class="inline-flex items-center gap-1.5">
                            <span class="w-1.5 h-1.5 rounded-full bg-safe" aria-hidden="true"></span>
                            <span class="text-white/55">"Verified:"</span>
                            <span class="text-white/90">{LAST_VERIFIED}</span>
                        </span>
                        <span class="hidden sm:inline text-white/25">"|"</span>
                        <span>
                            <span class="text-white/55">"Snapshot: "</span>
                            <span class="text-white/90">{format!("#{} ({})", thousands(snap::BASE_HEIGHT), snap::taken_short())}</span>
                        </span>
                        <span class="hidden sm:inline text-white/25">"|"</span>
                        <span>
                            <span class="text-white/55">"Signaling: "</span>
                            <span class="text-white/90">"None"</span>
                        </span>
                    </div>
                    <button
                        type="button"
                        on:click=move |_| open_topic(Some(PqTopic::ReadingList))
                        class="font-mono text-xs font-semibold text-[#f7931a] hover:text-[#f4a949] py-0.5 cursor-pointer focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 rounded transition-colors shrink-0"
                    >
                        {format!("{total_sources} Primary Sources \u{2192}")}
                    </button>
                </div>
            </div>

            // Anchor for smooth scrolling when opening or stepping between topics
            <div id="pq-workspace-anchor" class="scroll-mt-20"></div>

            // =================================================================
            // STATE 1: 3x3 TOPIC GRID HUB (shown when active_topic is None)
            // =================================================================
            <div class=move || if active_topic.get().is_none() { "space-y-4" } else { "hidden" }>
                <div class="flex flex-col sm:flex-row sm:items-center justify-between gap-3">
                    <p class="text-sm text-white/80">
                        "New to the December 2026 debate? Begin with "
                        <span class="font-mono text-white">"01 · Start Here"</span>
                        " for the verified timeline and 4-term decoder, or open any section directly."
                    </p>
                    <button
                        type="button"
                        on:click=move |_| open_topic(Some(PqTopic::StartHere))
                        class="w-full sm:w-auto inline-flex items-center justify-center gap-1.5 px-4 py-2.5 sm:py-2 rounded-lg bg-[#f7931a] hover:bg-[#f4a949] text-[#091829] text-sm font-semibold cursor-pointer focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 transition-colors shrink-0"
                    >
                        "Begin at 01 · Start Here \u{2192}"
                    </button>
                </div>

                <div class="grid grid-cols-1 sm:grid-cols-2 lg:grid-cols-3 gap-4">
                    {TOPICS.iter().map(|t| {
                        let id = t.id;
                        let is_start = id == PqTopic::StartHere;
                        let card_cls = if is_start {
                            "group text-left bg-[#0d2137] border border-[#f7931a]/35 hover:border-[#f7931a]/75 hover:bg-[#102742] rounded-2xl p-5 flex flex-col justify-between gap-4 cursor-pointer focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 transition-all"
                        } else {
                            "group text-left bg-[#0d2137] border border-white/10 hover:border-[#f7931a]/55 hover:bg-[#102742] rounded-2xl p-5 flex flex-col justify-between gap-4 cursor-pointer focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 transition-all"
                        };
                        view! {
                            <button
                                type="button"
                                data-topic=t.slug
                                on:click=move |_| open_topic(Some(id))
                                class=card_cls
                            >
                                <div class="space-y-3">
                                    <div class="flex items-center justify-between gap-2">
                                        <span class="font-mono text-xs font-bold tabular-nums text-[#f7931a] bg-[#f7931a]/10 border border-[#f7931a]/25 rounded-md px-2 py-0.5">
                                            {t.num}
                                        </span>
                                        <span class="text-xs font-mono tracking-wide px-2.5 py-0.5 rounded-md bg-white/[0.04] text-white/70 border border-white/10 group-hover:border-white/20 group-hover:text-white/85 transition-colors">
                                            {t.badge}
                                        </span>
                                    </div>
                                    <h2 class="text-base sm:text-[17px] font-semibold text-white group-hover:text-[#f7931a] transition-colors leading-snug">
                                        {t.title}
                                    </h2>
                                    <p class="text-[13.5px] sm:text-sm text-white/75 leading-relaxed">
                                        {t.teaser}
                                    </p>
                                </div>
                                <div class="flex items-center justify-between gap-2 pt-3 border-t border-white/[0.08] text-xs">
                                    <span class="font-mono text-white/65">{t.footer_tag}</span>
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
                    <span class="text-white/75">
                        "Looking for live chain data or BIP-9 version-bit signaling?"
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
            <div class=move || if active_topic.get().is_some() { "bg-[#0d2137] border border-white/10 rounded-2xl p-3 sm:px-4 sm:py-3 flex flex-col lg:flex-row lg:items-center justify-between gap-2.5 sm:gap-3" } else { "hidden" }>
                <div class="flex items-center justify-between gap-2 shrink-0">
                    <button
                        type="button"
                        on:click=move |_| open_topic(None)
                        class="inline-flex items-center gap-1.5 px-3 py-2 sm:py-1.5 rounded-lg bg-[#081525] border border-white/15 hover:border-[#f7931a]/55 text-xs font-semibold text-white/90 hover:text-[#f7931a] cursor-pointer focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 transition-colors shrink-0"
                    >
                        "\u{2190} All 9 Topics"
                    </button>
                    <span class="lg:hidden text-[11px] font-mono text-white/50">
                        "Swipe topics \u{2192}"
                    </span>
                </div>

                <nav aria-label="Post-Quantum topics" class="flex items-center gap-1 p-1 rounded-xl bg-[#081525] border border-white/[0.08] overflow-x-auto scrollbar-hide">
                    {TOPICS.iter().map(|t| {
                        let id = t.id;
                        view! {
                            <button
                                type="button"
                                aria-current=move || if active_topic.get() == Some(id) { Some("page") } else { None }
                                on:click=move |_| open_topic(Some(id))
                                class=move || if active_topic.get() == Some(id) {
                                    "shrink-0 inline-flex items-center gap-1.5 px-3 sm:px-2.5 py-2 sm:py-1.5 rounded-lg text-xs font-semibold bg-[#f7931a] text-[#091829] cursor-pointer focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 transition-colors"
                                } else {
                                    "shrink-0 inline-flex items-center gap-1.5 px-3 sm:px-2.5 py-2 sm:py-1.5 rounded-lg text-xs font-medium text-white/75 hover:bg-white/[0.06] hover:text-white cursor-pointer focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 transition-colors"
                                }
                            >
                                <span class="font-mono text-xs opacity-80">{t.num}</span>
                                <span>{t.short_label}</span>
                            </button>
                        }
                    }).collect_view()}
                </nav>
            </div>

            // =================================================================
            // ALL 9 TOPIC PANELS (kept in SSR DOM for SEO; only active shown)
            // =================================================================

            // ── 01: START HERE (CHRONOLOGICAL TIMELINE & EDITORIAL SCOPE) ────
            <section
                id="start-here"
                class=move || if active_topic.get() == Some(PqTopic::StartHere) { "bg-[#0d2137] border border-white/10 rounded-2xl p-4 sm:p-7 space-y-5 sm:space-y-6" } else { "hidden" }
            >
                <div class="space-y-2.5">
                    <p class="text-xs font-mono uppercase tracking-wider text-[#f7931a]">
                        "01 · Start Here"
                    </p>
                    <h2 class="text-xl sm:text-2xl text-white font-semibold tracking-tight">
                        "Why This Debate Accelerated in December 2026"
                    </h2>
                    <p class="text-sm sm:text-[15px] text-white/85 leading-relaxed max-w-4xl">
                        <strong class="text-white">"Bitcoin's cryptography is not broken today,"</strong>
                        " no practical attack against secp256k1 exists, and no consensus upgrade is signaling on mainnet. Between November 30 and December 28, 2026, a sequence of AI-lab disclosures, U.S. government advisories, big-tech PQC pledges, unreviewed theoretical cryptanalysis papers, and rapid community iteration shaped Bitcoin's competing upgrade blueprints into Waystone (Delving #3789) and Hashstone (Delving #3835, evolving Hashcover and consolidating into Tapscript leaf 0xc2)."
                    </p>
                </div>

                // Connected 3-Stage Chronological Timeline
                <div class="relative">
                    <div class="hidden lg:block absolute top-5 left-12 right-12 h-px bg-white/15" aria-hidden="true"></div>
                    <div class="grid grid-cols-1 lg:grid-cols-3 gap-4">
                        <div class="relative bg-[#0a1a2e] border border-white/10 rounded-xl p-5 space-y-2.5">
                            <div class="flex items-center gap-2.5">
                                <span class="relative z-10 w-6 h-6 rounded-full bg-[#081525] border border-white/25 text-xs font-mono font-bold text-white/90 flex items-center justify-center shrink-0">
                                    "1"
                                </span>
                                <span class="text-xs font-mono uppercase tracking-wider text-white/70">
                                    "Nov 30, 2026"
                                </span>
                            </div>
                            <h3 class="text-base font-semibold text-white">
                                "Anthropic publishes theoretical lattice papers"
                            </h3>
                            <p class="relative text-sm text-white/80 leading-relaxed">
                                "Anthropic released four theoretical "
                                <TermTip label="lattice-cryptography" tip="A family of post-quantum math problems based on high-dimensional grids (used in NIST's ML-KEM and ML-DSA standards, distinct from Bitcoin's elliptic curves and SHA-256)."/>
                                " papers produced with an unreleased Claude model. Independent cryptographers evaluated the published results as impractical against deployed schemes, though the release drew immediate scrutiny to AI-assisted cryptanalysis."
                            </p>
                        </div>

                        <div class="relative bg-[#0a1a2e] border border-white/10 rounded-xl p-4 sm:p-5 space-y-2.5">
                            <div class="flex items-center gap-2.5">
                                <span class="relative z-10 w-6 h-6 rounded-full bg-[#081525] border border-white/25 text-xs font-mono font-bold text-white/90 flex items-center justify-center shrink-0">
                                    "2"
                                </span>
                                <span class="text-xs font-mono uppercase tracking-wider text-white/70">
                                    "Dec 2 to 5, 2026"
                                </span>
                            </div>
                            <h3 class="text-base font-semibold text-white">
                                "U.S. advisories, industry pledges & dev commitment"
                            </h3>
                            <p class="relative text-sm text-white/80 leading-relaxed">
                                "On Dec 2, the White House (ONCD), NSA, and CISA noted no immediate, widespread threat while urging faster migration off legacy public-key crypto"
                                <CiteRef num=20 on_jump=jump_to_ref/>
                                ", backed by nine major tech firms pushing NIST "
                                <TermTip label="PQC" tip="Post-Quantum Cryptography: encryption and signature algorithms designed to resist both classical computers and large quantum computers."/>
                                " adoption"
                                <CiteRef num=21 on_jump=jump_to_ref/>
                                ". On Dec 3, nine Bitcoin developers elevated post-quantum signatures to top priority, targeting draft proposals by end of January 2027"
                                <CiteRef num=22 on_jump=jump_to_ref/>
                                ". On Dec 5, Anthropic and OpenAI confirmed unreleased models found weaknesses in some internet cryptography (not affecting NIST PQC) and pulled their own migrations to H1 2027."
                                <CiteRef num=23 on_jump=jump_to_ref/>
                            </p>
                        </div>

                        <div class="relative bg-[#0a1a2e] border border-white/10 rounded-xl p-4 sm:p-5 space-y-2.5">
                            <div class="flex items-center gap-2.5">
                                <span class="relative z-10 w-6 h-6 rounded-full bg-[#081525] border border-[#f7931a]/60 text-xs font-mono font-bold text-[#f7931a] flex items-center justify-center shrink-0">
                                    "3"
                                </span>
                                <span class="text-xs font-mono uppercase tracking-wider text-[#f7931a]">
                                    "Dec 7 to 28, 2026"
                                </span>
                            </div>
                            <h3 class="text-base font-semibold text-white">
                                "Waystone, Hashstone (0xc2), BIP-363 & preprints"
                            </h3>
                            <p class="relative text-sm text-white/80 leading-relaxed">
                                "Because "
                                <TermTip label="soft forks" tip="Backward-compatible Bitcoin consensus upgrades that tighten rules so existing nodes stay on the same chain without splitting the network." align_right=true/>
                                " need multi-year review, ten devs published Delving #3338 on Dec 7"
                                <CiteRef num=2 on_jump=jump_to_ref/>
                                ", Hashcover launched on Dec 11 (minimalist P2MR + SHRINCS on secp256k1)"
                                <CiteRef num=8 on_jump=jump_to_ref/>
                                <CiteRef num=9 on_jump=jump_to_ref/>
                                ", and SHRINCS was assigned draft BIP-363 on Dec 15"
                                <CiteRef num=14 on_jump=jump_to_ref/>
                                ". On Dec 15–16, unreviewed AI-assisted L[1/2] ECDLP preprints appeared"
                                <CiteRef num=24 on_jump=jump_to_ref/>
                                " that concrete audits showed remain astronomically impractical against secp256k1"
                                <CiteRef num=25 on_jump=jump_to_ref/>
                                ". On Dec 17, Pieter Wuille published "
                                <strong class="text-white">"Waystone (#3789)"</strong>
                                <CiteRef num=1 on_jump=jump_to_ref/>
                                " (dropping Tripwire). On Dec 19 James O'Beirne and contributors launched "
                                <strong class="text-white">"Hashstone (#3835)"</strong>
                                <CiteRef num=6 on_jump=jump_to_ref/>
                                <CiteRef num=7 on_jump=jump_to_ref/>
                                ", evolving Hashcover with NIST P-521 Schnorr while retaining standalone secp256k1, and on Dec 22–28 published draft BIPs consolidating Hashstone onto Tapscript leaf 0xc2 with zero new opcodes"
                                <CiteRef num=11 on_jump=jump_to_ref/>
                                "."
                            </p>
                        </div>
                    </div>
                </div>

                // Editorial Scope Bar (separated cleanly from chronological timeline)
                <div class="bg-[#081525]/85 border border-white/10 border-l-2 border-l-[#f7931a] rounded-xl px-4 sm:px-5 py-3.5 text-sm text-white/85 leading-relaxed">
                    <span class="font-mono text-xs font-bold uppercase tracking-wider text-[#f7931a] mr-2">
                        "Scope of This Reference:"
                    </span>
                    "Both active proposals now converge on P2MR outputs, NIST P-521 Schnorr, and hash-based SHRINCS signatures with no consensus Tripwire, while diverging on standalone secp256k1 and script-opcode integration. Everything here separates verifiable cryptography, BIP-141 math, and node-measured chain data from unresolved consensus tradeoffs, without forecasting timelines or advocating for a single proposal."
                </div>

                <div class="bg-[#0a1a2e] border border-white/10 rounded-xl p-5 space-y-4">
                    <div class="flex flex-wrap items-center justify-between gap-2 pb-2.5 border-b border-white/[0.08]">
                        <h3 class="text-base font-semibold text-white">
                            "60-Second Plain-English Decoder"
                        </h3>
                        <span class="text-xs font-mono text-white/65">
                            "4 terms used throughout this reference"
                        </span>
                    </div>
                    <div class="grid grid-cols-1 md:grid-cols-2 gap-3.5 text-sm leading-relaxed">
                        <div class="bg-[#0d2137]/80 border border-white/[0.08] rounded-lg p-3.5 space-y-1.5">
                            <p class="font-mono text-xs font-bold uppercase tracking-wider text-[#f7931a]">"secp256k1"</p>
                            <p class="text-white/80">"Bitcoin's current elliptic-curve signature math. Compact (64 B) and battle-tested since 2009, but breakable by a large quantum computer once a public key is visible."</p>
                        </div>
                        <div class="bg-[#0d2137]/80 border border-white/[0.08] rounded-lg p-3.5 space-y-1.5">
                            <p class="font-mono text-xs font-bold uppercase tracking-wider text-[#f7931a]">"P2MR (BIP-360)"</p>
                            <p class="text-white/80">"Pay-to-Merkle-Root (bc1z...). A Taproot-style output without Taproot's exposed key-path spend, hiding all spending scripts behind a SHA-256 hash until you spend."</p>
                        </div>
                        <div class="bg-[#0d2137]/80 border border-white/[0.08] rounded-lg p-3.5 space-y-1.5">
                            <p class="font-mono text-xs font-bold uppercase tracking-wider text-[#f7931a]">"SHRINCS"</p>
                            <p class="text-white/80">"Quantum-resistant signatures built solely from SHA-256 hashes. Combines a compact everyday fast path (548 B) with a seed-phrase-recovery backup (5,777 B) under one 48 B key."</p>
                        </div>
                        <div class="bg-[#0d2137]/80 border border-white/[0.08] rounded-lg p-3.5 space-y-1.5">
                            <p class="font-mono text-xs font-bold uppercase tracking-wider text-[#f7931a]">"Standalone k1 & Script Design"</p>
                            <p class="text-white/80">"The two live fault lines after Hashstone added NIST P-521 (66 B pk / 131–132 B sig) and moved to leaf 0xc2: whether bc1z... should allow standalone secp256k1 leaves, and whether to use 6 prefixed key types (Waystone) or key-length-dispatched CHECKSIG* in leaf 0xc2 (Hashstone)."</p>
                        </div>
                    </div>
                </div>

                <div class="space-y-3">
                    <p class="text-xs font-mono uppercase tracking-wider text-white/65">
                        "Reading Path (Jump Anywhere or Step Through in Order)"
                    </p>
                    <div class="grid grid-cols-1 md:grid-cols-3 gap-3.5">
                        <button
                            type="button"
                            on:click=move |_| open_topic(Some(PqTopic::ThreatModel))
                            class="text-left bg-[#0a1a2e] border border-white/10 hover:border-[#f7931a]/55 rounded-xl p-4 space-y-1.5 cursor-pointer focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 transition-colors group"
                        >
                            <p class="font-mono text-xs text-[#f7931a]">"Part I · Topics 02 to 04"</p>
                            <p class="text-sm sm:text-[15px] font-semibold text-white group-hover:text-[#f7931a] transition-colors">"The Risk, P2MR & The Debate \u{2192}"</p>
                            <p class="text-[13.5px] text-white/75 leading-relaxed">"Check what every address exposes, compare P2MR leaf scripts, and stress-test the competing proposals."</p>
                        </button>
                        <button
                            type="button"
                            on:click=move |_| open_topic(Some(PqTopic::ShrincsKey))
                            class="text-left bg-[#0a1a2e] border border-white/10 hover:border-[#f7931a]/55 rounded-xl p-4 space-y-1.5 cursor-pointer focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 transition-colors group"
                        >
                            <p class="font-mono text-xs text-[#f7931a]">"Part II · Topics 05 to 07"</p>
                            <p class="text-sm sm:text-[15px] font-semibold text-white group-hover:text-[#f7931a] transition-colors">"Under the Hood: SHRINCS & Math \u{2192}"</p>
                            <p class="text-[13.5px] text-white/75 leading-relaxed">"Trace SHRINCS Merkle paths, explore the 32x16 WOTS+C matrix, and run exact BIP-141 block-space math."</p>
                        </button>
                        <button
                            type="button"
                            on:click=move |_| open_topic(Some(PqTopic::SelfCustody))
                            class="text-left bg-[#0a1a2e] border border-white/10 hover:border-[#f7931a]/55 rounded-xl p-4 space-y-1.5 cursor-pointer focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 transition-colors group"
                        >
                            <p class="font-mono text-xs text-[#f7931a]">"Part III · Topics 08 to 09"</p>
                            <p class="text-sm sm:text-[15px] font-semibold text-white group-hover:text-[#f7931a] transition-colors">"Self-Custody & Primary Sources \u{2192}"</p>
                            <p class="text-[13.5px] text-white/75 leading-relaxed">"Review practical cold-storage habits today, open live node trackers, and inspect all 25 primary sources."</p>
                        </button>
                    </div>
                </div>
            </section>

            // ── 02: THREAT MODEL & ADDRESS EXPOSURE CHECKER ──────────
            <section
                id="threat-model"
                class=move || if active_topic.get() == Some(PqTopic::ThreatModel) { "bg-[#0d2137] border border-white/10 rounded-2xl p-4 sm:p-7 space-y-5" } else { "hidden" }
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

                <PlainEnglishBox text="Think of a Bitcoin address as a locked safe deposit box and a public key as showing the shape of the lock. If you never reuse a Native SegWit (bc1q...) address, the lock stays hidden behind a one-way fingerprint (a hash) until the moment you spend. Older P2PK coins, reused addresses, and Taproot (bc1p...) outputs show the lock publicly while sitting still, which is why the debate starts with which outputs expose a public key on chain."/>

                <div class="grid grid-cols-1 md:grid-cols-3 gap-3.5">
                    <div class="bg-[#0a1a2e] border border-white/10 rounded-xl p-4 sm:p-5 space-y-2">
                        <p class="text-xs font-mono uppercase tracking-wider text-white/60">
                            "Threat A · Quantum (Shor)"
                        </p>
                        <h3 class="text-base font-semibold text-white">
                            "Recovers private keys from visible pubkeys"
                        </h3>
                        <p class="relative text-sm text-white/80 leading-relaxed">
                            <TermTip label="Shor's algorithm" tip="A quantum algorithm that recovers an elliptic-curve private key directly from a visible public key, breaking both secp256k1 and NIST P-521."/>
                            " breaks elliptic-curve discrete logarithms (both "
                            <TermTip label="secp256k1" tip="Bitcoin's 256-bit elliptic curve used since 2009 for compact 64-byte Schnorr / ECDSA signatures and BIP-32 xpubs." mono=true/>
                            " and "
                            <TermTip label="NIST P-521" tip="A larger 521-bit classical elliptic curve standardized by NIST. Keeps compact Schnorr signatures (131–132 B) and adapted xpubs, though still broken by a quantum computer."/>
                            ") whenever a public key is visible. Coins face either "
                            <strong class="text-white">"long exposure"</strong>
                            " (pubkey sitting on chain while unspent) or "
                            <strong class="text-white">"short exposure"</strong>
                            " (pubkey revealed in the mempool while a spend waits to confirm)."
                        </p>
                    </div>

                    <div class="bg-[#0a1a2e] border border-white/10 rounded-xl p-4 sm:p-5 space-y-2">
                        <p class="text-xs font-mono uppercase tracking-wider text-white/60">
                            "Threat B · Dec 2026 Catalyst"
                        </p>
                        <h3 class="text-base font-semibold text-white">
                            "Classical / AI curve-weakening debate"
                        </h3>
                        <p class="text-sm text-white/80 leading-relaxed">
                            "Why did a 521-bit elliptic curve (NIST P-521) appear in December 2026 when P-521 is also broken by quantum computers? Because AI-lab advisories and mid-December unreviewed AI-assisted theoretical L[1/2] ECDLP preprints"
                            <CiteRef num=24 on_jump=jump_to_ref/>
                            " (even though concrete overhead keeps them astronomically slower than Pollard's rho on 256-bit secp256k1"
                            <CiteRef num=25 on_jump=jump_to_ref/>
                            ") prompted both Waystone and Hashstone to include a larger classical bridge alongside hash-based signatures."
                        </p>
                    </div>

                    <div class="bg-[#0a1a2e] border border-white/10 rounded-xl p-4 sm:p-5 space-y-2">
                        <p class="text-xs font-mono uppercase tracking-wider text-white/60">
                            "Why SHA-256 Survives"
                        </p>
                        <h3 class="text-base font-semibold text-white">
                            "Hash functions resist Shor's algorithm"
                        </h3>
                        <p class="relative text-sm text-white/80 leading-relaxed">
                            "Quantum computers do not break SHA-256 exponentially. "
                            <TermTip label="Grover's algorithm" tip="A quantum search algorithm that only gives a square-root speedup, reducing 256-bit SHA-256 preimage security to 128-bit (still unbreakable)." align_right=true/>
                            " only offers a quadratic search speedup (halving 256-bit preimage resistance to 128-bit security). That is why both major proposals converge on "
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
                class=move || if active_topic.get() == Some(PqTopic::P2mrTrees) { "bg-[#0d2137] border border-white/10 rounded-2xl p-4 sm:p-7 space-y-4" } else { "hidden" }
            >
                <div>
                    <p class="text-xs font-mono uppercase tracking-wider text-[#f7931a] mb-1">
                        "03 · Output Architecture"
                    </p>
                    <h2 class="text-xl sm:text-2xl text-white font-semibold mb-2">
                        "How P2MR (BIP-360) Hosts Both Classical and Quantum-Safe Leaves"
                    </h2>
                    <p class="text-sm sm:text-[15px] text-white/85 leading-relaxed max-w-4xl">
                        "Both active December 2026 upgrade designs agree on the outer container: a "
                        <strong class="text-white">"Pay-to-Merkle-Root (P2MR)"</strong>
                        <CiteRef num=17 on_jump=jump_to_ref/>
                        " output ("
                        <code class="text-white font-mono text-[13px]">"bc1z..."</code>
                        ") that commits to a SHA-256 Merkle tree of spending scripts without Taproot's exposed key-path spend. After Waystone dropped Tripwire (Dec 17) and Hashstone added P-521 and moved to leaf version 0xc2 (Dec 19–28), the leaf-script split centers on 6 prefixed key types excluding standalone secp256k1 (Waystone) vs. key-length-dispatched CHECKSIG* in leaf 0xc2 keeping standalone secp256k1 (Hashstone)."
                    </p>
                </div>

                <PlainEnglishBox text="P2MR is a sealed folder (bc1z...) that can hold multiple ways to unlock your bitcoin without showing any of them until you spend. A wallet can keep a small everyday key on one sheet and a quantum-safe backup key on another (or require both together). Nobody watching the blockchain can see which keys are inside until you open the folder to spend."/>

                <P2mrArchitectureCompare on_jump=jump_to_ref/>
            </section>

            // ── 04: PROPOSAL SHOWDOWN (NEUTRAL, STEELMANNED) ─────────
            <section
                id="proposal-showdown"
                class=move || if active_topic.get() == Some(PqTopic::Proposals) { "bg-[#0d2137] border border-white/10 rounded-2xl p-4 sm:p-7 space-y-5" } else { "hidden" }
            >
                <div>
                    <p class="text-xs font-mono uppercase tracking-wider text-[#f7931a] mb-1">
                        "04 · Proposal Showdown (December 2026)"
                    </p>
                    <h2 class="text-xl sm:text-2xl text-white font-semibold mb-2">
                        "Waystone (#3789) vs. Hashstone (#3835) vs. Hashcover"
                    </h2>
                    <p class="text-sm sm:text-[15px] text-white/85 leading-relaxed max-w-4xl">
                        "On Dec 17, the Delving #3338 authors published "
                        <strong class="text-white">"Waystone (Delving #3789)"</strong>
                        <CiteRef num=1 on_jump=jump_to_ref/>
                        ", dropping the mandatory Tripwire and forced SHRINCS backup leaf. Two days later on Dec 19, Hashcover's authors launched "
                        <strong class="text-white">"Hashstone (Delving #3835)"</strong>
                        <CiteRef num=6 on_jump=jump_to_ref/>
                        <CiteRef num=7 on_jump=jump_to_ref/>
                        ", superseding Hashcover"
                        <CiteRef num=8 on_jump=jump_to_ref/>
                        " by adding NIST P-521 Schnorr while preserving standalone secp256k1. Both active designs now include P2MR, P-521 Schnorr, and SHRINCS with no Tripwire; Hashcover remains in the table below for direct contrast."
                    </p>
                </div>

                <PlainEnglishBox text="Both active proposals now agree on the sealed folder (P2MR), the bigger classical key (NIST P-521 Schnorr), the SHA-256 quantum backup (SHRINCS), and leaving mandatory disabling triggers out of Soft Fork #1. The remaining disagreement is over two choices: Waystone excludes standalone secp256k1 and bundles 6 explicit prefixed key types so bc1z... always signals protection beyond 256-bit ECC, while Hashstone (evolving curve-free Hashcover into Tapscript leaf 0xc2) keeps standalone secp256k1 and dispatches 32 B k1, 48 B SHRINCS, and 66 B P-521 directly on familiar CHECKSIG* opcodes with zero new opcodes."/>

                <p class="sm:hidden text-[11px] font-mono text-white/55 text-right -mb-3">
                    "Swipe table \u{2192}"
                </p>
                <div class="rounded-xl border border-white/10 bg-[#081525]/55 overflow-hidden">
                    <div class="overflow-x-auto">
                        <table class="w-full text-xs sm:text-sm min-w-[600px]">
                            <thead class="bg-[#081525] border-b border-white/10">
                                <tr class="text-left text-white/70 text-xs font-mono uppercase tracking-wider">
                                    <th class="py-3 px-4">"Dimension"</th>
                                    <th class="py-3 px-4 text-[#f7931a]">"Waystone (#3789)"</th>
                                    <th class="py-3 px-4 text-info-text">"Hashstone (#3835)"</th>
                                    <th class="py-3 px-4 text-white/75">"Hashcover (predecessor)"</th>
                                </tr>
                            </thead>
                            <tbody class="divide-y divide-white/[0.06] text-white/80 tabular-nums">
                                {PROPOSAL_MATRIX.iter().map(|row| view! {
                                    <tr class="hover:bg-white/[0.03] transition-colors">
                                        <td class="py-3 px-4 font-semibold text-white/95 whitespace-nowrap">{row.dimension}</td>
                                        <td class="py-3 px-4">{row.waystone}</td>
                                        <td class="py-3 px-4">{row.hashstone}</td>
                                        <td class="py-3 px-4 text-white/70">{row.hashcover}</td>
                                    </tr>
                                }).collect_view()}
                            </tbody>
                        </table>
                    </div>
                </div>

                <p class="text-xs text-white/75 leading-relaxed bg-[#0a1a2e]/70 border border-white/[0.08] rounded-xl px-4 py-2.5">
                    <strong class="text-white/90">"Separate layers not shown as competing columns: "</strong>
                    "BIP-360 (Pay-to-Merkle-Root / P2MR)"
                    <CiteRef num=17 on_jump=jump_to_ref/>
                    " is the shared "
                    <code class="font-mono text-white/85">"bc1z..."</code>
                    " output container all three proposals build on rather than a standalone signature package, while BIP-361"
                    <CiteRef num=18 on_jump=jump_to_ref/>
                    " is an informational roadmap for a later two-phase (~3y / ~5y) legacy-signature sunset. Both have dedicated briefs in "
                    <a href="/observatory/horizon" class="font-medium text-[#f7931a] hover:text-[#f4a949] transition-colors">
                        "Horizon \u{2192}"
                    </a>
                </p>

                <div class="space-y-4 pt-1">
                    <div class="bg-[#0a1a2e] border border-white/10 rounded-xl p-5 space-y-3.5">
                        <div class="space-y-1">
                            <p class="text-xs font-mono uppercase tracking-wider text-[#f7931a]">
                                "Fault Line 01 · Primary Live Split"
                            </p>
                            <h3 class="text-base font-semibold text-white">
                                "Standalone secp256k1 in bc1z... (Waystone vs. Hashstone)"
                            </h3>
                        </div>
                        <div class="grid grid-cols-1 md:grid-cols-2 gap-3.5 text-sm leading-relaxed">
                            <div class="bg-[#0d2137]/80 border border-white/[0.08] border-l-2 border-l-[#f7931a]/55 rounded-lg p-4 space-y-2">
                                <p class="font-semibold text-[#f7931a] text-xs uppercase tracking-wider">
                                    "Why Waystone Excludes Standalone secp256k1 (Wuille, Corallo, Schnelli et al.)"
                                </p>
                                <p class="relative text-white/80">
                                    "After dropping the mandatory "
                                    <TermTip label="Tripwire" tip="Earlier #3338 rule tied to a Nothing-Up-My-Sleeve key that would disable ECC leaves if broken. Dropped in Waystone; opt-in variants like a separate leaf, Miner Lockdown, or SCRAM remain possible future work."/>
                                    " and forced SHRINCS backup leaf"
                                    <CiteRef num=3 on_jump=jump_to_ref/>
                                    ", Waystone excludes standalone secp256k1 (allowing k1 only when hybridized with P-521 or SHRINCS)"
                                    <CiteRef num=1 on_jump=jump_to_ref/>
                                    ". Supporters argue a proposal aimed at reducing reliance on 256-bit ECC fails if broad "
                                    <code class="text-white font-mono text-xs">"bc1z..."</code>
                                    " adoption stays on standalone k1, and warn that spend-time optionality breaks down whenever xpubs, cosigners, or address reuse expose public keys prior to spending"
                                    <CiteRef num=7 on_jump=jump_to_ref/>
                                    "."
                                </p>
                            </div>
                            <div class="bg-[#0d2137]/80 border border-white/[0.08] border-l-2 border-l-info/45 rounded-lg p-4 space-y-2">
                                <p class="font-semibold text-info-text text-xs uppercase tracking-wider">
                                    "Why Hashstone Keeps Standalone secp256k1 (O'Beirne, Black, Atack, Pouliot et al.)"
                                </p>
                                <p class="relative text-white/80">
                                    "Hashstone lets wallets place a standalone secp256k1 leaf (64 B Schnorr, full "
                                    <TermTip label="MuSig2" tip="Schnorr multisignature protocol that combines multiple signers into one single 64-byte signature, saving block space and improving privacy."/>
                                    ", "
                                    <TermTip label="FROST" tip="Flexible Round-Optimized Schnorr Threshold signatures: lets M-of-N signers (like 2-of-3) produce a single standard 64-byte signature." align_right=true/>
                                    ", and L2 compatibility) beside hidden P-521 and/or SHRINCS fallback leaves in one P2MR tree"
                                    <CiteRef num=6 on_jump=jump_to_ref/>
                                    <CiteRef num=7 on_jump=jump_to_ref/>
                                    ". Provided keys are never reused or leaked, users can spend cheaply today and switch branches at spend time if k1 ever weakens, avoiding a split anonymity set or future pressure to freeze \"old\" output types (critics also note a wallet on Waystone could still emulate standalone k1 with a publicly known dummy P-521 key"
                                    <CiteRef num=1 on_jump=jump_to_ref/>
                                    ")."
                                </p>
                            </div>
                        </div>
                    </div>

                    <div class="bg-[#0a1a2e] border border-white/10 rounded-xl p-5 space-y-3.5">
                        <div class="space-y-1">
                            <p class="text-xs font-mono uppercase tracking-wider text-[#f7931a]">
                                "Fault Line 02 · Script Integration & Hybrids"
                            </p>
                            <h3 class="text-base font-semibold text-white">
                                "6 Blessed Prefixed Key Types (Waystone) vs. Leaf 0xc2 Length Dispatch (Hashstone)"
                            </h3>
                        </div>
                        <div class="grid grid-cols-1 md:grid-cols-2 gap-3.5 text-sm leading-relaxed">
                            <div class="bg-[#0d2137]/80 border border-white/[0.08] border-l-2 border-l-[#f7931a]/55 rounded-lg p-4 space-y-2">
                                <p class="font-semibold text-[#f7931a] text-xs uppercase tracking-wider">
                                    "Waystone's Unified Leaf + Prefixed Keys (Delving #3789)"
                                </p>
                                <p class="text-white/80">
                                    "Introduces one new BIP-342-like P2MR leaf type where every public key carries a 1-byte CHECKSIGMUX-style prefix selecting from 6 blessed combinations (P-521 at 131 B bit-packed sig, SHRINCS, P-521+SHRINCS, and each paired with secp256k1)"
                                    <CiteRef num=1 on_jump=jump_to_ref/>
                                    <CiteRef num=16 on_jump=jump_to_ref/>
                                    ". In the native P-521+SHRINCS hybrid, SHRINCS covers the P-521 signature to prevent malleability and gives wallets a uniform singlesig-like interface."
                                </p>
                            </div>
                            <div class="bg-[#0d2137]/80 border border-white/[0.08] border-l-2 border-l-info/45 rounded-lg p-4 space-y-2">
                                <p class="font-semibold text-info-text text-xs uppercase tracking-wider">
                                    "Hashstone's Tapscript Leaf 0xc2 Dispatch (Delving #3835 · Dec 22–28 BIPs)"
                                </p>
                                <p class="text-white/80">
                                    "Leaves Tapscript 0xc0 untouched and defines leaf version 0xc2 across both P2MR and P2TR with zero new opcodes: OP_CHECKSIG* dispatches by public-key byte length (32 B = secp256k1, 48 B = SHRINCS, 66 B = P-521 with 132 B sig) and raises the stack-item limit to 6,000 B"
                                    <CiteRef num=6 on_jump=jump_to_ref/>
                                    <CiteRef num=11 on_jump=jump_to_ref/>
                                    ". Hybrids are composed directly in Script (e.g., OP_CHECKSIGVERIFY + OP_CHECKSIG) rather than hardcoding 6 combined key types."
                                </p>
                            </div>
                        </div>
                    </div>

                    <div class="bg-[#0a1a2e] border border-white/10 rounded-xl p-5 space-y-3.5">
                        <div class="space-y-1">
                            <p class="text-xs font-mono uppercase tracking-wider text-white/65">
                                "Fault Line 03 · Hashcover -> Hashstone Evolution"
                            </p>
                            <h3 class="text-base font-semibold text-white">
                                "Why Both Active Proposals Now Include NIST P-521 (vs. Earlier Hashcover)"
                            </h3>
                        </div>
                        <div class="grid grid-cols-1 md:grid-cols-2 gap-3.5 text-sm leading-relaxed">
                            <div class="bg-[#0d2137]/80 border border-white/[0.08] border-l-2 border-l-[#f7931a]/55 rounded-lg p-4 space-y-2">
                                <p class="font-semibold text-[#f7931a] text-xs uppercase tracking-wider">
                                    "Why P-521 Won Broad Support (Waystone & Hashstone)"
                                </p>
                                <p class="relative text-white/80">
                                    "Greg Maxwell, Tim Ruffing, and Waystone's authors argued that because stateful SHRINCS needs mature "
                                    <TermTip label="HSM" tip="Hardware Security Module: dedicated enterprise signing hardware used by exchanges and custodians to protect high-volume keys."/>
                                    " and hardware-wallet support first, early adoption will lean heavily on "
                                    <strong class="text-white">"stateless SHRINCS (5,777 B)"</strong>
                                    ", roughly ~20x–29x heavier than P-521"
                                    <CiteRef num=4 on_jump=jump_to_ref/>
                                    <CiteRef num=9 on_jump=jump_to_ref/>
                                    ". Prototype libp521 / libsecp521r1 libraries already adapt "
                                    <TermTip label="BIP-32 HD xpubs" tip="Extended public keys that let watch-only wallets, exchanges, and merchant servers generate unlimited fresh receiving addresses without holding private keys. Because P-521 uses 66-byte scalars vs. BIP-32's 64-byte HMAC split, P-521 needs adapted BIP-32, Schnorr, and MuSig2 specs."/>
                                    ", Schnorr, and MuSig2"
                                    <CiteRef num=5 on_jump=jump_to_ref/>
                                    ", and Maxwell warned against inventing a new larger "
                                    <TermTip label="Koblitz curve" tip="A special family of elliptic curves (like secp256k1) with extra algebraic symmetry that speeds up verification slightly (~20%) at the cost of extra structure."/>
                                    ". Strong community demand for that classical bridge led Hashcover's contributors to launch Hashstone on Dec 19"
                                    <CiteRef num=6 on_jump=jump_to_ref/>
                                    <CiteRef num=7 on_jump=jump_to_ref/>
                                    "."
                                </p>
                            </div>
                            <div class="bg-[#0d2137]/80 border border-white/[0.08] border-l-2 border-l-white/30 rounded-lg p-4 space-y-2">
                                <p class="font-semibold text-white/80 text-xs uppercase tracking-wider">
                                    "Hashcover's Original Minimalist Case (Predecessor · Dec 10–18)"
                                </p>
                                <p class="text-white/80">
                                    "Original Hashcover omitted P-521 because P-521 is still vulnerable to quantum Shor's algorithm, adding permanent consensus complexity and a NIST curve for a transitional bridge without public evidence that secp256k1 is practically weakened"
                                    <CiteRef num=8 on_jump=jump_to_ref/>
                                    <CiteRef num=10 on_jump=jump_to_ref/>
                                    ". Keeping Hashcover in view highlights the tradeoff both active proposals accepted: wider consensus scope today in exchange for compact ~131–132 B classical migration capacity."
                                </p>
                            </div>
                        </div>
                    </div>

                    <div class="bg-[#0a1a2e] border border-white/10 rounded-xl p-5 space-y-3.5">
                        <div class="space-y-1">
                            <p class="text-xs font-mono uppercase tracking-wider text-white/65">
                                "Design Spectrum · Converging Through Late Dec"
                            </p>
                            <h3 class="text-base font-semibold text-white">
                                "How the December 2026 Designs Converged"
                            </h3>
                        </div>
                        <p class="text-sm text-white/80 leading-relaxed">
                            "Waystone dropping Tripwire (Dec 17) and Hashcover evolving into Hashstone with P-521 (Dec 19) and a dedicated leaf version 0xc2 (Dec 22–28) narrowed the field to two closely related active designs plus Hashcover's curve-free baseline:"
                        </p>
                        <div class="grid grid-cols-1 md:grid-cols-3 gap-3.5 text-sm leading-relaxed">
                            <div class="bg-[#0d2137]/80 border border-white/[0.08] rounded-lg p-4 space-y-1.5">
                                <p class="font-semibold text-[#f7931a]">
                                    "Waystone (Delving #3789)"
                                    <CiteRef num=1 on_jump=jump_to_ref/>
                                </p>
                                <p class="text-white/80">"Active. P2MR + 1 prefixed leaf + P-521 (131 B) + SHRINCS + 6 blessed hybrids. No standalone k1 and no Tripwire."</p>
                            </div>
                            <div class="bg-[#0d2137]/80 border border-white/[0.08] rounded-lg p-4 space-y-1.5">
                                <p class="font-semibold text-info-text">
                                    "Hashstone (Delving #3835)"
                                    <CiteRef num=6 on_jump=jump_to_ref/>
                                    <CiteRef num=7 on_jump=jump_to_ref/>
                                </p>
                                <p class="text-white/80">"Active. P2MR + P2TR leaf 0xc2: CHECKSIG* length dispatch (32 B standalone k1 / 48 B SHRINCS / 66 B P-521, 0 new opcodes). No Tripwire."</p>
                            </div>
                            <div class="bg-[#0d2137]/80 border border-white/[0.08] rounded-lg p-4 space-y-1.5">
                                <p class="font-semibold text-white/75">
                                    "Hashcover (Predecessor)"
                                    <CiteRef num=8 on_jump=jump_to_ref/>
                                    <CiteRef num=9 on_jump=jump_to_ref/>
                                </p>
                                <p class="text-white/75">"Superseded Dec 19 by Hashstone. P2MR + OP_CHECKSHRINCS* + standalone k1 only, omitting both P-521 and Tripwire."</p>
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
                class=move || if active_topic.get() == Some(PqTopic::ShrincsKey) { "bg-[#0d2137] border border-white/10 rounded-2xl p-4 sm:p-7 space-y-5" } else { "hidden" }
            >
                <div>
                    <p class="text-xs font-mono uppercase tracking-wider text-[#f7931a] mb-1">
                        "05 · Interactive SHRINCS Architecture"
                    </p>
                    <h2 class="text-xl sm:text-2xl text-white font-semibold mb-2">
                        "The Complete SHRINCS Key: Two Worlds Under One 48-Byte Public Key"
                    </h2>
                    <p class="relative text-sm sm:text-[15px] text-white/85 leading-relaxed max-w-4xl">
                        "Pure hash-based signatures have always faced a painful tradeoff: "
                        <strong class="text-white">"stateful"</strong>
                        " schemes (like "
                        <TermTip label="XMSS" tip="eXtended Merkle Signature Scheme: a Merkle tree of one-time hash keys. Small signatures, but your wallet must remember which keys were already spent."/>
                        ") are small (~500 bytes) but break catastrophically if a wallet loses its spend counter after a seed-phrase restore, while "
                        <strong class="text-white">"stateless"</strong>
                        " schemes (like "
                        <TermTip label="FIPS 205 SLH-DSA" tip="NIST's standardized Stateless Hash-Based Digital Signature Algorithm (derived from SPHINCS+): pure SHA-256 signatures needing zero state tracking."/>
                        <CiteRef num=19 on_jump=jump_to_ref/>
                        ") need zero state tracking but swell to ~5.8 to 8 KB per signature. "
                        <strong class="text-white">"SHRINCS"</strong>
                        " (Shrunken SPHINCS, assigned draft BIP-363, designed by Jonas Nick, Mikhail Kudinov et al."
                        <CiteRef num=12 on_jump=jump_to_ref/>
                        <CiteRef num=13 on_jump=jump_to_ref/>
                        <CiteRef num=14 on_jump=jump_to_ref/>
                        ") combines both worlds under one 48-byte public key ("
                        <TermTip label="pk_seed" tip="Public 16-byte salt unique to this key, mixed into every SHA-256 hash so attackers cannot crack millions of users' keys in parallel." mono=true/>
                        <span class="font-mono text-[13px] text-white/60">" || "</span>
                        <TermTip label="sl_root" tip="StateLess root (16 B): top Merkle hash of the giant 2^45-leaf SLH-DSA emergency backup used after a seed-phrase restore." mono=true/>
                        <span class="font-mono text-[13px] text-white/60">" || "</span>
                        <TermTip label="sf_root" tip="StateFul root (16 B): top Merkle hash of your small FXMSS checkbook of 548 B one-time keys (Key #0, Key #1, ...)." mono=true align_right=true/>
                        ")."
                    </p>
                </div>

                <ShrincsTopicTabs
                    on_zoom_wots=Callback::new(move |_| open_topic(Some(PqTopic::WotsMatrix)))
                    on_jump=jump_to_ref
                />
            </section>

            // ── 06: INTERACTIVE WOTS+C 32x16 MATRIX ──────────────────
            <section
                id="wots-matrix"
                class=move || if active_topic.get() == Some(PqTopic::WotsMatrix) { "bg-[#0d2137] border border-white/10 rounded-2xl p-4 sm:p-7 space-y-5" } else { "hidden" }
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
                        <CiteRef num=12 on_jump=jump_to_ref/>
                        <CiteRef num=14 on_jump=jump_to_ref/>
                        ". Start with the 2-ladder walkthrough in Step 1, then switch to Step 2 to test the live 32-chain simulator."
                    </p>
                </div>

                <WotsTopicTabs/>
            </section>

            // ── 07: SCALE & BLOCK-SPACE MATH ─────────────────────────
            <section
                id="block-space"
                class=move || if active_topic.get() == Some(PqTopic::BlockSpace) { "bg-[#0d2137] border border-white/10 rounded-2xl p-4 sm:p-7 space-y-5" } else { "hidden" }
            >
                <div>
                    <p class="text-xs font-mono uppercase tracking-wider text-[#f7931a] mb-1">
                        "07 · Scale & Block-Space Math"
                    </p>
                    <h2 class="text-xl sm:text-2xl text-white font-semibold mb-2">
                        "True-to-Scale Footprint & the SegWit Witness Discount"
                    </h2>
                    <p class="relative text-sm sm:text-[15px] text-white/85 leading-relaxed max-w-4xl">
                        "Raw byte counts only tell half the story on Bitcoin. Because "
                        <TermTip label="SegWit" tip="Segregated Witness (BIP-141): moves transaction signatures into a separate witness section priced at 1/4 the block-space weight of normal bytes."/>
                        " (including SegWit v2 / BIP-360 P2MR"
                        <CiteRef num=17 on_jump=jump_to_ref/>
                        ") places signatures in witness data, every witness byte costs "
                        <TermTip label="1 weight unit (0.25 vB)" tip="A Bitcoin block holds 4,000,000 weight units (1,000,000 virtual bytes). Normal bytes cost 4 WU each; witness bytes cost 1 WU (0.25 vB)."/>
                        " rather than 4 weight units. Compare both raw size and real block capacity below to see why stateful SHRINCS"
                        <CiteRef num=14 on_jump=jump_to_ref/>
                        " is practical for normal spends while stateless fallback drove both active proposals to include P-521."
                        <CiteRef num=9 on_jump=jump_to_ref/>
                    </p>
                </div>

                <PlainEnglishBox text="Bigger signatures mean fewer transactions fit in each 10-minute Bitcoin block, pushing fees up when the network is busy. Bitcoin's SegWit discount charges signatures only 1/4 the normal block-space cost, making everyday stateful SHRINCS (~159 vB witness) reasonable for normal spending, while the stateless seed-restore fallback (~1,467 vB witness) is roughly 9x heavier. That block-space gap during a mass migration is the main engineering reason both Waystone and Hashstone include P-521 as a compact bridge."/>

                <FootprintAndBlockSpace/>
            </section>

            // ── 08: PRACTICAL SELF-CUSTODY TODAY + LIVE CHAIN BRIDGE ─
            <section
                id="self-custody"
                class=move || if active_topic.get() == Some(PqTopic::SelfCustody) { "bg-[#0d2137] border border-white/10 rounded-2xl p-4 sm:p-7 space-y-5" } else { "hidden" }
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
                        <p class="relative text-white/80 leading-relaxed">
                            "Neither Waystone nor Hashstone is activated or signaling on mainnet (no "
                            <TermTip label="BIP-9 activation bit" tip="A signaling bit miners set in Bitcoin block headers to show readiness before a consensus soft fork can lock in and activate."/>
                            " is assigned). Any service claiming you must rush-migrate your bitcoin to a proprietary wallet today is selling hype, not security."
                        </p>
                    </div>
                    <div class="bg-[#0a1a2e] border border-white/10 rounded-xl p-4 sm:p-5 space-y-2">
                        <p class="text-base font-semibold text-white">"2. Practice single-use address hygiene"</p>
                        <p class="relative text-white/80 leading-relaxed">
                            "Never reuse a receiving address. Fresh Native SegWit v0 outputs ("
                            <code class="text-white font-mono text-xs">"bc1q..."</code>
                            ", both "
                            <TermTip label="P2WPKH" tip="Pay-to-Witness-PubKey-Hash: standard single-signature bc1q... address that hides your public key behind a 20-byte hash until you spend." mono=true/>
                            " and 32-byte SHA-256 "
                            <TermTip label="P2WSH" tip="Pay-to-Witness-Script-Hash: multisig or script bc1q... address that hides your keys behind a full 32-byte SHA-256 hash until you spend." mono=true/>
                            " multisig) keep your public keys behind a hash until spend. Understand that "
                            <TermTip label="Taproot" tip="SegWit v1 (bc1p...): embeds a tweaked secp256k1 public key directly in the output script so cooperative spends stay compact at 64 bytes."/>
                            " ("
                            <code class="text-white font-mono text-xs">"bc1p..."</code>
                            ") publishes a tweaked public key at creation by design."
                        </p>
                    </div>
                    <div class="bg-[#0a1a2e] border border-white/10 rounded-xl p-4 sm:p-5 space-y-2">
                        <p class="text-base font-semibold text-white">"3. Verify from real chain data"</p>
                        <p class="relative text-white/80 leading-relaxed">
                            "My own archival node's full "
                            <TermTip label="UTXO snapshot" tip="A complete point-in-time inventory of every unspent Bitcoin output (dumptxoutset), reconciled to the exact satoshi against Bitcoin Core."/>
                            " (block #"
                            {thousands(snap::BASE_HEIGHT)}
                            ") shows "
                            <strong class="text-white">{format!("{} BTC", thousands(exposed_btc_u64))}</strong>
                            " in key-publishing UTXOs (excluding reused hash addresses), and 88.5% of it sits in 2009 to 2012 "
                            <TermTip label="P2PK" tip="Pay-to-Public-Key: Bitcoin's original 2009-2012 mining output format that placed raw public keys directly on chain with no hash layer." mono=true align_right=true/>
                            " outputs. Track live changes directly in the Observatory rather than relying on recycled headlines."
                        </p>
                    </div>
                </div>

                <div class="grid grid-cols-1 sm:grid-cols-3 gap-3.5">
                    <a href="/observatory/charts/post-quantum" class="block bg-[#0a1a2e] border border-white/10 hover:border-[#f7931a]/55 rounded-xl p-4 sm:p-5 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 transition-colors group">
                        <p class="text-xs font-mono uppercase tracking-wider text-white/55">"Live Node Charts"</p>
                        <p class="text-[15px] font-semibold text-white mt-1.5 group-hover:text-[#f7931a] transition-colors">"Post-Quantum Exposure \u{2192}"</p>
                        <p class="text-[13.5px] text-white/75 mt-1 leading-relaxed">"Unspent exposed BTC over time, creation-year cohorts, and same-tx address reuse."</p>
                    </a>
                    <a href="/observatory/horizon" class="block bg-[#0a1a2e] border border-white/10 hover:border-[#f7931a]/55 rounded-xl p-4 sm:p-5 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 transition-colors group">
                        <p class="text-xs font-mono uppercase tracking-wider text-white/55">"Consensus Tracker"</p>
                        <p class="text-[15px] font-semibold text-white mt-1.5 group-hover:text-[#f7931a] transition-colors">"Horizon Protocol Debate \u{2192}"</p>
                        <p class="text-[13.5px] text-white/75 mt-1 leading-relaxed">
                            {format!("Live BIP-9 version-bit signaling scanner, soft-fork history, and {horizon_proposal_count} proposal briefs.")}
                        </p>
                    </a>
                    <a href="/observatory/lookout?type=quantum_safe&window=all" class="block bg-[#0a1a2e] border border-white/10 hover:border-[#f7931a]/55 rounded-xl p-4 sm:p-5 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 transition-colors group">
                        <p class="text-xs font-mono uppercase tracking-wider text-white/55">"Live Forensics"</p>
                        <p class="text-[15px] font-semibold text-white mt-1.5 group-hover:text-[#f7931a] transition-colors">"Observed PQ Spends \u{2192}"</p>
                        <p class="text-[13.5px] text-white/75 mt-1 leading-relaxed">"Experimental Lamport and Winternitz hash-based script spends detected on mainnet."</p>
                    </a>
                </div>
            </section>

            // ── 09: PRIMARY READING LIST (BOTH SIDES + FOUNDATIONS) ──
            <section
                id="reading-list"
                class=move || if active_topic.get() == Some(PqTopic::ReadingList) { "bg-[#0d2137] border border-white/10 rounded-2xl p-4 sm:p-7 space-y-6" } else { "hidden" }
            >
                <div>
                    <p class="text-xs font-mono uppercase tracking-wider text-[#f7931a] mb-1">
                        "09 · Primary Reading List"
                    </p>
                    <h2 class="text-xl sm:text-2xl text-white font-semibold mb-2">
                        "Read Both Sides Directly"
                    </h2>
                    <p class="text-sm sm:text-[15px] text-white/85 leading-relaxed max-w-4xl">
                        "This debate is actively evolving as cryptographers and Bitcoin protocol developers publish new analysis. This library organizes primary threads, specifications, papers, and catalyst statements by perspective so you can evaluate the arguments firsthand. Every numbered citation badge ([1] to [25]) in this guide links here."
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

                // Two-column perspective split: Waystone (#3789) vs. Hashstone (#3835) & Hashcover
                <div class="grid grid-cols-1 lg:grid-cols-2 gap-4">
                    <div class="bg-[#0a1a2e] border border-white/10 rounded-xl p-5 space-y-3.5">
                        <div class="flex flex-wrap items-center justify-between gap-2 pb-2.5 border-b border-white/10">
                            <div>
                                <span class="text-xs font-mono uppercase tracking-wider text-[#f7931a]">"Perspective A · [1] to [5]"</span>
                                <h3 class="text-base font-semibold text-white mt-0.5">
                                    "Waystone (#3789, evolved from #3338)"
                                </h3>
                            </div>
                            <span class="text-xs font-mono text-white/65">
                                {format!("{} sources", READING_WAYSTONE.len())}
                            </span>
                        </div>
                        <div class="space-y-3">
                            {READING_WAYSTONE.iter().map(|entry| view! {
                                <ReadingCard entry=entry accent="text-white/65" highlighted_ref=highlighted_ref/>
                            }).collect_view()}
                        </div>
                    </div>

                    <div class="bg-[#0a1a2e] border border-white/10 rounded-xl p-5 space-y-3.5">
                        <div class="flex flex-wrap items-center justify-between gap-2 pb-2.5 border-b border-white/10">
                            <div>
                                <span class="text-xs font-mono uppercase tracking-wider text-info-text">"Perspective B · [6] to [11]"</span>
                                <h3 class="text-base font-semibold text-white mt-0.5">
                                    "Hashstone (#3835), Hashcover & Critiques"
                                </h3>
                            </div>
                            <span class="text-xs font-mono text-white/65">
                                {format!("{} sources", READING_HASHSTONE.len())}
                            </span>
                        </div>
                        <div class="space-y-3">
                            {READING_HASHSTONE.iter().map(|entry| view! {
                                <ReadingCard entry=entry accent="text-white/65" highlighted_ref=highlighted_ref/>
                            }).collect_view()}
                        </div>
                    </div>
                </div>

                // Foundational Cryptography & BIP Specs
                <div class="bg-[#0a1a2e] border border-white/10 rounded-xl p-5 space-y-3.5">
                    <div class="flex flex-wrap items-center justify-between gap-2 pb-2.5 border-b border-white/10">
                        <div>
                            <span class="text-xs font-mono uppercase tracking-wider text-white/60">"Shared Foundations · [12] to [19]"</span>
                            <h3 class="text-base font-semibold text-white mt-0.5">
                                "BIP-363 SHRINCS, Script Integration, Wallet Recovery & Standards"
                            </h3>
                        </div>
                        <span class="text-xs font-mono text-white/65">
                            {format!("{} sources", READING_FOUNDATIONS.len())}
                        </span>
                    </div>
                    <div class="grid grid-cols-1 md:grid-cols-2 gap-3">
                        {READING_FOUNDATIONS.iter().map(|entry| view! {
                            <ReadingCard entry=entry accent="text-white/65" highlighted_ref=highlighted_ref/>
                        }).collect_view()}
                    </div>
                </div>

                // Nov-Dec 2026 Catalyst Statements & Cryptanalysis Context
                <div class="bg-[#0a1a2e] border border-white/10 rounded-xl p-5 space-y-3.5">
                    <div class="flex flex-wrap items-center justify-between gap-2 pb-2.5 border-b border-white/10">
                        <div>
                            <span class="text-xs font-mono uppercase tracking-wider text-white/60">"Nov-Dec 2026 Catalyst & Cryptanalysis · [20] to [25]"</span>
                            <h3 class="text-base font-semibold text-white mt-0.5">
                                "Joint Statements, Developer Commitments & L[1/2] Audits"
                            </h3>
                        </div>
                        <span class="text-xs font-mono text-white/65">
                            {format!("{} sources", READING_CATALYST.len())}
                        </span>
                    </div>
                    <div class="grid grid-cols-1 md:grid-cols-3 gap-3">
                        {READING_CATALYST.iter().map(|entry| view! {
                            <ReadingCard entry=entry accent="text-white/65" highlighted_ref=highlighted_ref/>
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
                    <div class="bg-[#0d2137] border border-white/10 rounded-2xl p-3.5 sm:px-5 sm:py-4 flex flex-col sm:flex-row sm:items-center justify-between gap-2.5 sm:gap-3">
                        <span class="sm:hidden text-xs font-mono text-white/65 text-center">
                            {format!("Topic {} of {}", idx_display, TOPICS.len())}
                        </span>
                        <div class="grid grid-cols-2 sm:contents gap-2.5">
                            {match prev {
                                Some(p) => view! {
                                    <button
                                        type="button"
                                        on:click=move |_| open_topic(Some(p.id))
                                        class="inline-flex items-center justify-center gap-2 px-3 sm:px-3.5 py-2.5 sm:py-2 rounded-xl bg-[#0a1a2e] border border-white/15 hover:border-[#f7931a]/55 text-xs sm:text-sm font-medium text-white/85 hover:text-white cursor-pointer focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 transition-colors"
                                    >
                                        <span class="truncate">{format!("\u{2190} {} · {}", p.num, p.short_label)}</span>
                                    </button>
                                }.into_any(),
                                None => view! {
                                    <button
                                        type="button"
                                        on:click=move |_| open_topic(None)
                                        class="inline-flex items-center justify-center gap-2 px-3 sm:px-3.5 py-2.5 sm:py-2 rounded-xl bg-[#0a1a2e] border border-white/15 hover:border-[#f7931a]/55 text-xs sm:text-sm font-medium text-white/85 hover:text-white cursor-pointer focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 transition-colors"
                                    >
                                        "\u{2190} All 9 Topics"
                                    </button>
                                }.into_any(),
                            }}

                            <span class="hidden sm:inline text-xs font-mono text-white/70">
                                {format!("Topic {} of {}", idx_display, TOPICS.len())}
                            </span>

                            {match next {
                                Some(n) => view! {
                                    <button
                                        type="button"
                                        on:click=move |_| open_topic(Some(n.id))
                                        class="inline-flex items-center justify-center gap-2 px-3 sm:px-4 py-2.5 sm:py-2 rounded-xl bg-[#f7931a] hover:bg-[#f4a949] text-[#091829] text-xs sm:text-sm font-semibold cursor-pointer focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 transition-colors"
                                    >
                                        <span class="truncate">{format!("{} · {} \u{2192}", n.num, n.short_label)}</span>
                                    </button>
                                }.into_any(),
                                None => view! {
                                    <button
                                        type="button"
                                        on:click=move |_| open_topic(None)
                                        class="inline-flex items-center justify-center gap-2 px-3 sm:px-4 py-2.5 sm:py-2 rounded-xl bg-[#f7931a] hover:bg-[#f4a949] text-[#091829] text-xs sm:text-sm font-semibold cursor-pointer focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 transition-colors"
                                    >
                                        "All 9 Topics \u{2192}"
                                    </button>
                                }.into_any(),
                            }}
                        </div>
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
            class="inline-flex items-center px-1 py-0 ml-0.5 align-super text-[10.5px] leading-tight font-mono font-semibold text-[#f7931a]/90 bg-[#f7931a]/10 hover:bg-[#f7931a]/20 border border-[#f7931a]/25 rounded cursor-pointer focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 transition-colors"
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

            <div role="tablist" aria-label="Bitcoin address formats" class="flex sm:inline-flex flex-wrap gap-1.5 sm:gap-1 p-1.5 sm:p-1 rounded-xl bg-[#081525] border border-white/10">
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
                                    "inline-flex items-center gap-2 px-3 py-2 sm:py-1.5 rounded-lg text-xs font-mono font-semibold bg-[#f7931a] text-[#091829] cursor-pointer focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 transition-colors"
                                } else {
                                    "inline-flex items-center gap-2 px-3 py-2 sm:py-1.5 rounded-lg text-xs font-mono font-medium text-white/75 hover:bg-white/[0.06] hover:text-white cursor-pointer focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 transition-colors"
                                }
                            }
                        >
                            <span class=move || {
                                if selected.get() == id {
                                    "w-2 h-2 rounded-full bg-[#091829]"
                                } else if exposed {
                                    "w-2 h-2 rounded-full bg-caution"
                                } else {
                                    "w-2 h-2 rounded-full bg-safe"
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
                    "bg-caution-tint/10 text-caution-text border-caution-tint/25"
                } else {
                    "bg-safe-tint/10 text-safe-text border-safe-tint/25"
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

                        <div class="bg-[#081525] border border-white/[0.08] rounded-lg px-3.5 py-2.5 font-mono text-xs text-white/90 overflow-x-auto">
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
// Interactive Component 2: P2MR Script-Tree Compare (Waystone #3789 vs Hashstone #3835)
// ---------------------------------------------------------------------------

#[component]
fn P2mrArchitectureCompare(on_jump: Callback<u8>) -> impl IntoView {
    let (arch, set_arch) = signal(ProposalArch::Waystone);

    view! {
        <div class="bg-[#0a1a2e] border border-white/10 rounded-xl p-4 sm:p-5 space-y-4">
            <div class="flex flex-col sm:flex-row sm:items-center justify-between gap-2.5">
                <p class="text-sm text-white/80">
                    "Toggle between the two active December 2026 P2MR script-tree designs:"
                </p>
                <div class="grid grid-cols-2 sm:inline-flex gap-1 p-1 rounded-xl bg-[#081525] border border-white/10 w-full sm:w-auto" role="tablist" aria-label="P2MR design comparison">
                    <button
                        type="button"
                        role="tab"
                        aria-selected=move || if arch.get() == ProposalArch::Waystone { "true" } else { "false" }
                        on:click=move |_| set_arch.set(ProposalArch::Waystone)
                        class=move || if arch.get() == ProposalArch::Waystone {
                            "px-3 py-2 sm:py-1.5 rounded-lg text-xs font-semibold text-center bg-[#f7931a] text-[#091829] cursor-pointer focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 transition-colors"
                        } else {
                            "px-3 py-2 sm:py-1.5 rounded-lg text-xs font-medium text-center text-white/75 hover:bg-white/[0.06] hover:text-white cursor-pointer focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 transition-colors"
                        }
                    >
                        "Waystone (#3789)"
                    </button>
                    <button
                        type="button"
                        role="tab"
                        aria-selected=move || if arch.get() == ProposalArch::Hashstone { "true" } else { "false" }
                        on:click=move |_| set_arch.set(ProposalArch::Hashstone)
                        class=move || if arch.get() == ProposalArch::Hashstone {
                            "px-3 py-2 sm:py-1.5 rounded-lg text-xs font-semibold text-center bg-[#f7931a] text-[#091829] cursor-pointer focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 transition-colors"
                        } else {
                            "px-3 py-2 sm:py-1.5 rounded-lg text-xs font-medium text-center text-white/75 hover:bg-white/[0.06] hover:text-white cursor-pointer focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 transition-colors"
                        }
                    >
                        "Hashstone (#3835)"
                    </button>
                </div>
            </div>

            <div role="tabpanel" class="bg-[#081525] border border-white/[0.08] rounded-xl p-3.5 sm:p-5">
                <div class="max-w-lg mx-auto bg-[#0d2137] border border-white/20 rounded-xl px-4 sm:px-5 py-3.5 text-center">
                    <p class="text-xs font-mono uppercase tracking-wider text-[#f7931a]">
                        "On-Chain Output (SegWit v2 · bc1z...)"
                    </p>
                    <p class="text-sm sm:text-base font-mono font-bold text-white mt-1 break-words">
                        "OP_2 <32-byte Tapscript Merkle Root>"
                    </p>
                    <p class="text-xs sm:text-sm font-medium text-white/85 mt-1">
                        "Zero raw public keys on chain while unspent"
                    </p>
                </div>

                {move || match arch.get() {
                    ProposalArch::Hashstone => view! {
                        <div>
                            <div class="md:hidden mx-auto w-px h-5 bg-slate-400/45" aria-hidden="true"></div>
                            <svg class="hidden md:block w-full max-w-2xl mx-auto h-7" viewBox="0 0 400 28" preserveAspectRatio="none" aria-hidden="true">
                                <path d="M 200 0 L 200 28 M 66 13 L 334 13 M 66 13 L 66 28 M 334 13 L 334 28" fill="none" stroke="rgba(148,163,184,0.45)" stroke-width="1.5"/>
                            </svg>
                        </div>
                    }.into_any(),
                    ProposalArch::Waystone => view! {
                        <div>
                            <div class="sm:hidden mx-auto w-px h-5 bg-slate-400/45" aria-hidden="true"></div>
                            <svg class="hidden sm:block w-full max-w-2xl mx-auto h-7" viewBox="0 0 400 28" preserveAspectRatio="none" aria-hidden="true">
                                <path d="M 200 0 L 200 13 L 96 13 L 96 28 M 200 13 L 304 13 L 304 28" fill="none" stroke="rgba(148,163,184,0.45)" stroke-width="1.5"/>
                            </svg>
                        </div>
                    }.into_any(),
                }}

                {move || match arch.get() {
                    ProposalArch::Hashstone => view! {
                        <div class="space-y-3">
                            <div class="grid grid-cols-1 md:grid-cols-3 gap-3.5 max-w-4xl mx-auto">
                                <div class="bg-[#0d2137] border border-white/12 rounded-xl p-4 space-y-2">
                                    <div class="flex items-center justify-between gap-2">
                                        <span class="text-sm font-semibold text-white">"Pure PQ Leaf"</span>
                                        <span class="text-[11px] font-mono text-info-text">"48 B Key (0xc2)"</span>
                                    </div>
                                    <div class="bg-[#081525] border border-white/10 rounded-lg px-2.5 py-2 font-mono text-[11.5px] text-white/90 overflow-x-auto">
                                        "<48 B shrincs_pk> OP_CHECKSIG"
                                    </div>
                                    <p class="text-[13px] text-white/80 leading-relaxed">
                                        "Pure SHA-256 spending path (548 B stateful fast path, 5,777 B stateless fallback). Dispatched by 48-byte pubkey length in leaf 0xc2 (6,000 B stack cap, zero new opcodes)."
                                    </p>
                                </div>
                                <div class="bg-[#0d2137] border border-white/12 rounded-xl p-4 space-y-2">
                                    <div class="flex items-center justify-between gap-2">
                                        <span class="text-sm font-semibold text-white">"P-521 Leaf (521r)"</span>
                                        <span class="text-[11px] font-mono text-white/60">"66 B Key (132 B Sig)"</span>
                                    </div>
                                    <div class="bg-[#081525] border border-white/10 rounded-lg px-2.5 py-2 font-mono text-[11.5px] text-white/90 overflow-x-auto">
                                        "<66 B p521_pk> OP_CHECKSIG"
                                    </div>
                                    <p class="text-[13px] text-white/80 leading-relaxed">
                                        "Dispatches 66-byte public keys in leaf 0xc2 to P-521 Schnorr (libp521/v4 packed66, 132 B sig). Wallets compose hybrids directly in Script (e.g. CHECKSIGVERIFY + CHECKSIG)."
                                    </p>
                                </div>
                                <div class="bg-[#0d2137] border border-white/12 rounded-xl p-4 space-y-2">
                                    <div class="flex items-center justify-between gap-2">
                                        <span class="text-sm font-semibold text-white">"Standalone secp256k1"</span>
                                        <span class="text-[11px] font-mono text-white/60">"32 B Key (64 B Sig)"</span>
                                    </div>
                                    <div class="bg-[#081525] border border-white/10 rounded-lg px-2.5 py-2 font-mono text-[11.5px] text-white/90 overflow-x-auto">
                                        "<32 B k1_pk> OP_CHECKSIG"
                                    </div>
                                    <p class="text-[13px] text-white/80 leading-relaxed">
                                        "Keeps standalone secp256k1 directly for MuSig2, FROST, L2s, and BIP-32 HD wallets alongside hidden P-521 or SHRINCS fallback leaves."
                                    </p>
                                </div>
                            </div>
                            <div class="relative max-w-4xl mx-auto bg-[#0d2137]/80 border border-white/10 border-l-2 border-l-info/50 rounded-lg px-3.5 sm:px-4 py-3 text-sm text-white/85 leading-relaxed">
                                <strong class="text-white">"Tapscript leaf 0xc2, zero new opcodes, standalone secp256k1 allowed: "</strong>
                                "Hashstone's Dec 22–28 draft ("
                                <TermTip label="bip-tapscript-c2" tip="Defines Tapscript leaf version 0xc2 for both P2MR and P2TR, leaving BIP-342 leaf 0xc0 untouched while raising the stack element cap to 6,000 bytes (5,778 B witness relay policy) and charging 250/1,000 sigops for stateful/stateless SHRINCS. Note: BIP-441 and CHECKSIGMUX also propose leaf 0xc2 under different rules; only one can claim it if multiple advance." mono=true/>
                                ") overloads OP_CHECKSIG / CHECKSIGVERIFY / CHECKSIGADD by public-key byte length (32 B = BIP-340 secp256k1, 48 B = BIP-363 SHRINCS, 66 B = P-521 Schnorr at 132 B sig)"
                                <CiteRef num=6 on_jump=on_jump/>
                                <CiteRef num=11 on_jump=on_jump/>
                                ". Works in both P2MR and P2TR script paths with no 6 hardcoded hybrid key types and no Tripwire, letting watch-only wallets pair fresh "
                                <TermTip label="BIP-32 xpub" tip="Extended public key that lets a watch-only wallet or merchant server generate unlimited fresh addresses offline without private keys."/>
                                " secp256k1 (or P-521) leaves with hidden SHRINCS backups."
                            </div>
                        </div>
                    }.into_any(),
                    ProposalArch::Waystone => view! {
                        <div class="space-y-3">
                            <div class="grid grid-cols-1 sm:grid-cols-2 gap-3.5 max-w-4xl mx-auto">
                                <div class="bg-[#0d2137] border border-white/12 rounded-xl p-4 space-y-2.5">
                                    <div class="flex items-center justify-between gap-2">
                                        <span class="text-sm font-semibold text-white">"Step 1: Base Key Choice (Pick One)"</span>
                                        <span class="text-xs font-mono text-[#f7931a]">"1 Unified Leaf Type"</span>
                                    </div>
                                    <div class="bg-[#081525] border border-white/10 rounded-lg p-2.5 space-y-1 font-mono text-[12px] text-white/90">
                                        <p>"1. secp521r1  (P-521 Schnorr · 66 B pk / 131 B sig)"</p>
                                        <p>"2. SHRINCS  (BIP-363 · 48 B pk / 548 B or 5,777 B)"</p>
                                        <p>"3. secp521r1 + SHRINCS  (non-malleable hybrid)"</p>
                                    </div>
                                    <p class="text-[13.5px] text-white/80 leading-relaxed">
                                        "Waystone replaces #3338's two leaf versions with one BIP-342-like leaf using a CHECKSIGMUX-style key prefix byte"
                                        <CiteRef num=1 on_jump=on_jump/>
                                        <CiteRef num=16 on_jump=on_jump/>
                                        ". In the explicit P-521 + SHRINCS hybrid, the SHRINCS signature also covers the P-521 signature to prevent malleability."
                                    </p>
                                </div>
                                <div class="bg-[#0d2137] border border-white/12 rounded-xl p-4 space-y-2.5">
                                    <div class="flex items-center justify-between gap-2">
                                        <span class="text-sm font-semibold text-white">"Step 2: Optional + secp256k1"</span>
                                        <span class="text-xs font-mono text-info-text">"6 Total Key Types"</span>
                                    </div>
                                    <div class="bg-[#081525] border border-white/10 rounded-lg p-2.5 space-y-1 font-mono text-[12px] text-white/90">
                                        <p>"4. secp521r1 + secp256k1  (BIP-340 additive)"</p>
                                        <p>"5. SHRINCS + secp256k1  (BIP-340 additive)"</p>
                                        <p>"6. secp521r1 + SHRINCS + secp256k1  (triple)"</p>
                                        <p class="text-alert-text">"x  No standalone secp256k1 · No ECDSA"</p>
                                    </div>
                                    <p class="text-[13.5px] text-white/80 leading-relaxed">
                                        "Each key inside any leaf chooses independently from the 6 prefixed types; for any hybrid key, every component signature must verify."
                                    </p>
                                </div>
                            </div>
                            <div class="relative max-w-4xl mx-auto bg-[#0d2137]/80 border border-white/10 border-l-2 border-l-[#f7931a]/60 rounded-lg px-3.5 sm:px-4 py-3 text-sm text-white/85 leading-relaxed">
                                <strong class="text-white">"Tripwire dropped, standalone secp256k1 excluded: "</strong>
                                "Unlike earlier Delving #3338, Waystone drops the consensus Tripwire and does not require a SHRINCS backup leaf (deferring opt-in disabling such as a separate leaf, Miner Lockdown, or SCRAM to potential future work). Wallets can still pair a fresh "
                                <TermTip label="BIP-32 xpub" tip="Extended public key that lets a watch-only wallet or merchant server generate unlimited fresh addresses offline without private keys."/>
                                " P-521 leaf with a SHRINCS backup leaf, while excluding standalone secp256k1 keeps bc1z... meaning \"protected beyond 256-bit ECC\" on chain."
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
            "#f7931a"
        } else {
            "#6897b8"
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
            ("#d47878", "rgba(212,120,120,0.12)", "3 2", "1")
        } else if is_active {
            if m.is_stateless() {
                ("#f7931a", "rgba(247,147,26,0.12)", "none", "1")
            } else {
                ("#6897b8", "rgba(122,168,200,0.12)", "none", "1")
            }
        } else if is_sibling {
            ("#cbd5e1", "rgba(203,213,225,0.10)", "4 2", "1")
        } else {
            ("rgba(148,163,184,0.28)", "#0d2137", "none", "0.52")
        }
    };

    view! {
        <div class="bg-[#0a1a2e] border border-white/10 rounded-xl p-4 sm:p-5 space-y-4">
            <div class="flex flex-wrap items-center justify-between gap-2.5">
                <div class="flex sm:inline-flex flex-wrap gap-1.5 sm:gap-1 p-1.5 sm:p-1 rounded-xl bg-[#081525] border border-white/10 w-full sm:w-auto" role="tablist" aria-label="SHRINCS signing scenarios">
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
                                        "px-3 py-2 sm:py-1.5 rounded-lg text-xs font-semibold bg-[#f7931a] text-[#091829] cursor-pointer focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 transition-colors"
                                    } else {
                                        "px-3 py-2 sm:py-1.5 rounded-lg text-xs font-medium text-white/75 hover:bg-white/[0.06] hover:text-white cursor-pointer focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 transition-colors"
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
                    class="text-xs font-semibold text-white/75 hover:text-[#f7931a] cursor-pointer focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 rounded transition-colors"
                >
                    "Zoom inside a WOTS+C leaf (06) \u{2192}"
                </button>
            </div>

            <div role="tabpanel" class="space-y-4">
                <p class="sm:hidden text-[11px] font-mono text-white/55 text-right -mb-2.5">
                    "Swipe diagram \u{2192}"
                </p>
                <div class="rounded-xl bg-[#071220] border border-white/[0.08] p-2.5 sm:p-3.5 overflow-x-auto">
                <svg class="w-full max-w-4xl mx-auto min-w-[560px] h-auto block" viewBox="0 0 680 318" xmlns="http://www.w3.org/2000/svg" role="img" aria-label="SHRINCS hybrid Merkle tree showing stateful fast path on the left and stateless SLH-DSA parachute on the right">
                    <rect x="10" y="72" width="322" height="236" rx="8" fill="rgba(122,168,200,0.04)" stroke="rgba(122,168,200,0.34)" stroke-dasharray="4 3" stroke-width="1.2"/>
                    <text x="22" y="89" fill="#a0c4de" font-size="9.5" font-weight="700" font-family="system-ui, sans-serif">"STATEFUL FAST PATH (FXMSS / UXMSS CHECKBOOK)"</text>

                    <rect x="348" y="72" width="322" height="236" rx="8" fill="rgba(247,147,26,0.03)" stroke="rgba(247,147,26,0.32)" stroke-dasharray="4 3" stroke-width="1.2"/>
                    <text x="360" y="89" fill="#f7931a" font-size="9.5" font-weight="700" font-family="system-ui, sans-serif">"STATELESS PARACHUTE (SLH-DSA · 2^45 LEAVES)"</text>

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
                        <text x="86" y="208" text-anchor="middle" font-size="8.8" font-weight="700" font-family="ui-monospace, monospace" fill=move || if matches!(mode.get(), ShrincsTreeMode::Key1 | ShrincsTreeMode::Key3) { "#ebb0b0" } else { "#a0c4de" }>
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
                        <text x="170" y="249" text-anchor="middle" font-size="8.4" font-family="ui-monospace, monospace" fill=move || if mode.get() == ShrincsTreeMode::Key3 { "#ebb0b0" } else { "#94a3b8" }>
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
                        <text x="240" y="293" text-anchor="middle" font-size="7.8" fill=move || if mode.get() == ShrincsTreeMode::Key3 { "#ebb0b0" } else { "#94a3b8" } font-family="ui-monospace, monospace">
                            {move || if mode.get() == ShrincsTreeMode::Key3 { "BURNED" } else { "580 B" }}
                        </text>
                    </g>
                    <g opacity=move || node_style("more").3>
                        <rect x="282" y="270" width="44" height="28" rx="5" fill=move || node_style("more").1 stroke=move || node_style("more").0 stroke-dasharray=move || if mode.get() == ShrincsTreeMode::Key3 { "none" } else { "2 2" } stroke-width="1.6"/>
                        <text x="304" y="283" text-anchor="middle" font-size="8.8" font-weight="700" fill="#f8fafc" font-family="ui-monospace, monospace">"#3.."</text>
                        <text x="304" y="293" text-anchor="middle" font-size="7.6" fill="#a0c4de" font-family="ui-monospace, monospace">"596 B"</text>
                    </g>

                    <text x="22" y="280" font-size="9" font-weight="700" fill="#a0c4de" font-family="system-ui, sans-serif">"\u{2191} Each leaf = 32-chain WOTS+C"</text>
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
                        <text x="508" y="288" text-anchor="middle" font-size="8.4" fill="#f7931a" font-family="ui-monospace, monospace">"Zero state needed · 5,777 B"</text>
                    </g>
                </svg>

                <div class="flex flex-wrap items-center justify-center gap-x-4 gap-y-1.5 pt-2.5 text-xs text-white/75">
                    <span class="inline-flex items-center gap-1.5"><span class="w-2.5 h-2.5 rounded-sm bg-info/85"></span>"Active signing path"</span>
                    <span class="inline-flex items-center gap-1.5"><span class="w-2.5 h-2.5 rounded-sm bg-slate-300/20 border border-dashed border-slate-300"></span>"Sibling hash in Merkle proof"</span>
                    <span class="inline-flex items-center gap-1.5"><span class="w-2.5 h-2.5 rounded-sm bg-alert-tint/20 border border-dashed border-alert"></span>"Burned one-time key"</span>
                    <span class="inline-flex items-center gap-1.5"><span class="w-2.5 h-2.5 rounded-sm bg-[#f7931a]"></span>"Stateless parachute"</span>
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
                        <div class="flex flex-wrap gap-x-4 gap-y-1.5 text-xs text-white/75">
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

            <p class="relative text-xs text-white/75 leading-relaxed">
                <strong class="text-white/90">"Spec & parameter note: "</strong>
                "All byte counts above follow the formal BIP-363 SHRINCS draft specification ("
                <code class="font-mono text-white/75">"SHRINCS/shrincs-bip"</code>
                ", bips PR #2407: 48 B pubkey, 548 B to 4,615 B "
                <TermTip label="FXMSS" tip="Flexible XMSS: lets a wallet choose an unbalanced tree (UXMSS, smallest first spends) or balanced tree (BXMSS, thousands of equal-sized spends)." mono=true/>
                " stateful range with 32-bit leaf indices, 5,777 B custom "
                <TermTip label="SLH-DSA" tip="Stateless Hash-Based Digital Signature Algorithm (FIPS 205). SHRINCS trims the budget from 2^64 to 2^40 to shrink stateless signatures from 7,856 B to 5,777 B." mono=true/>
                " stateless fallback with 2^40 budget vs. standardized FIPS 205's 2^64 budget). An earlier December 2025 research sketch (Delving #2158) illustrated a 324 B single-signature variant before the formal FXMSS header and randomizer were finalized."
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

                <div class="flex sm:inline-flex flex-wrap gap-1.5 sm:gap-1 p-1.5 sm:p-1 rounded-xl bg-[#081525] border border-white/10 w-full sm:w-auto shrink-0">
                    <button
                        type="button"
                        aria-pressed=move || if !reuse_mode.get() { "true" } else { "false" }
                        on:click=move |_| set_reuse_mode.set(false)
                        class=move || if !reuse_mode.get() {
                            "flex-1 sm:flex-none px-3 py-2 sm:py-1.5 rounded-lg text-xs font-semibold bg-[#f7931a] text-[#091829] cursor-pointer focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 transition-colors"
                        } else {
                            "flex-1 sm:flex-none px-3 py-2 sm:py-1.5 rounded-lg text-xs font-medium text-white/75 hover:bg-white/[0.06] hover:text-white cursor-pointer focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 transition-colors"
                        }
                    >
                        "Sign Tx #1"
                    </button>
                    <button
                        type="button"
                        on:click=move |_| set_seed.update(|s| *s = s.wrapping_add(131))
                        class="flex-1 sm:flex-none px-3 py-2 sm:py-1.5 rounded-lg text-xs font-medium text-white/80 hover:bg-white/[0.06] hover:text-white cursor-pointer focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 transition-colors"
                    >
                        "New Tx Hash"
                    </button>
                    <button
                        type="button"
                        aria-pressed=move || if reuse_mode.get() { "true" } else { "false" }
                        on:click=move |_| set_reuse_mode.update(|r| *r = !*r)
                        class=move || if reuse_mode.get() {
                            "w-full sm:w-auto px-3 py-2 sm:py-1.5 rounded-lg text-xs font-semibold bg-alert-tint/20 text-alert-text border border-alert-tint/45 cursor-pointer focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 transition-colors"
                        } else {
                            "w-full sm:w-auto px-3 py-2 sm:py-1.5 rounded-lg text-xs font-medium text-alert-text border border-transparent hover:bg-alert-tint/10 hover:text-white cursor-pointer focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 transition-colors"
                        }
                    >
                        "Reuse Key on Tx #2"
                    </button>
                </div>
            </div>

            {move || {
                if !reuse_mode.get() {
                    let sum1: u16 = tx1.get().iter().map(|&d| u16::from(d)).sum();
                    view! {
                        <div class="flex flex-wrap items-center justify-between gap-2 px-3.5 py-2.5 rounded-lg bg-[#0d2137] border border-white/12 text-xs text-white/85">
                            <span>
                                <strong class="text-white">"SAFE (1 Spend): "</strong>
                                "Tx #1 reveals 1 link per chain (32 x 16 B = 512 B). Because the message digits always sum to 240, pushing any chain forward forces another backward, which is impossible with one-way SHA-256."
                            </span>
                            <span class="font-mono font-bold text-safe-text whitespace-nowrap">
                                {format!("Sum = {} / {} \u{2713}", sum1, WOTS_TARGET_SUM)}
                            </span>
                        </div>
                    }.into_any()
                } else {
                    let (leaks, floor_sum, slack) = reuse_stats.get();
                    view! {
                        <div class="flex flex-wrap items-center justify-between gap-2 px-3.5 py-2.5 rounded-lg bg-alert-tint/10 border border-alert-tint/35 text-xs text-white/90">
                            <span>
                                <strong class="text-alert-text">"KEY BROKEN (2 Spends on Same Leaf): "</strong>
                                {format!("Tx #2 exposed deeper secrets on {}/32 chains, giving an attacker {} steps of slack below 240 to grind and forge a theft transaction.", leaks, slack)}
                            </span>
                            <span class="font-mono font-bold text-alert-text whitespace-nowrap">
                                {format!("Floor = {} < {} \u{2717}", floor_sum, WOTS_TARGET_SUM)}
                            </span>
                        </div>
                    }.into_any()
                }
            }}

            <div class="flex flex-col items-center">
                <div class="inline-flex items-center gap-2 px-3 py-1 rounded-full bg-[#0d2137] border border-white/15 font-mono text-[11px] font-semibold text-white/90">
                    "ONE 16-Byte Leaf \u{2192} plugs into Key #0 in the SHRINCS Tree (Topic 05)"
                </div>
                <svg class="w-[94%] h-3.5 block" viewBox="0 0 660 16" preserveAspectRatio="none" aria-hidden="true">
                    <path d="M 6 15 L 6 8 L 330 8 L 330 1 M 654 15 L 654 8 L 330 8" fill="none" stroke="rgba(148,163,184,0.45)" stroke-width="1.4"/>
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
                                        "flex flex-col gap-[2px] cursor-pointer rounded-[3px] p-[1px] hover:ring-1 hover:ring-info/70 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]"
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
                                                    "h-[9px] rounded-[2px] bg-info border border-info-text/70"
                                                } else if step > d1 {
                                                    "h-[9px] rounded-[2px] bg-info/35 border border-info/45"
                                                } else {
                                                    "h-[9px] rounded-[2px] bg-white/[0.06] border border-white/[0.08]"
                                                }
                                            } else if step == d1 && step == d2 {
                                                "h-[9px] rounded-[2px] bg-[#f7931a] border border-caution-text"
                                            } else if step == d2 && d2 < d1 {
                                                "h-[9px] rounded-[2px] bg-alert border border-alert-text/80"
                                            } else if step == d1 {
                                                "h-[9px] rounded-[2px] bg-info border border-info-text/70"
                                            } else if step == d2 && d2 > d1 {
                                                "h-[9px] rounded-[2px] bg-slate-300/65 border border-slate-200/80"
                                            } else if d2 < d1 && step > d2 && step < d1 {
                                                "h-[9px] rounded-[2px] bg-alert/40 border border-alert/55"
                                            } else if step > d1 {
                                                "h-[9px] rounded-[2px] bg-info/35 border border-info/45"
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

            <div class="flex flex-col sm:flex-row sm:items-center justify-between gap-2.5 text-xs text-white/75">
                <div class="flex flex-wrap items-center gap-x-3.5 gap-y-1.5">
                    <span class="inline-flex items-center gap-1.5"><span class="w-2.5 h-2.5 rounded-sm bg-info"></span>"Revealed in Tx #1"</span>
                    <span class="inline-flex items-center gap-1.5"><span class="w-2.5 h-2.5 rounded-sm bg-info/35 border border-info/55"></span>"Verifier hashes forward -> Tip"</span>
                    <span class="inline-flex items-center gap-1.5"><span class="w-2.5 h-2.5 rounded-sm bg-white/[0.08] border border-white/15"></span>"Hidden secret"</span>
                    <span class=move || if reuse_mode.get() { "inline-flex items-center gap-1.5 text-alert-text" } else { "hidden" }>
                        <span class="w-2.5 h-2.5 rounded-sm bg-alert"></span>"Tx #2 leaks deeper secret"
                    </span>
                    <span class=move || if reuse_mode.get() { "inline-flex items-center gap-1.5 text-slate-200" } else { "hidden" }>
                        <span class="w-2.5 h-2.5 rounded-sm bg-slate-300/65 border border-slate-200/80"></span>"Tx #2 shallower (no extra leak)"
                    </span>
                    <span class=move || if reuse_mode.get() { "inline-flex items-center gap-1.5 text-caution-text" } else { "hidden" }>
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

            <p class="relative text-xs text-white/70 leading-relaxed pt-1.5 border-t border-white/[0.08]">
                <strong class="text-white/90">"Why 32 chains: "</strong>
                "SHRINCS targets NIST security category 1: "
                <strong class="text-white/90">"128-bit classical and 64-bit quantum security"</strong>
                " ("
                <TermTip label="n = 16 B" tip="Each hash value in a chain is truncated to 16 bytes (128 bits), halving signature size compared to 32-byte hashes while maintaining 128-bit classical security." mono=true/>
                " truncated SHA-256 outputs, "
                <TermTip label="w = 16" tip="Winternitz parameter (16 rungs per ladder, 0..15): encodes 4 message bits per chain, balancing chain count against verification work." mono=true/>
                "). That cuts message chains from 64 down to 32 (classic 128-bit "
                <TermTip label="WOTS-TW" tip="Tweakable Winternitz One-Time Signature: standard WOTS used inside SLH-DSA that adds 3 extra checksum chains (35 chains total = 560 B)." mono=true/>
                " uses 35 chains: 32 message + 3 checksum = 560 B, versus 67 chains for 256-bit WOTS+). "
                <TermTip label="Grinding" tip="Trying a tiny 2-byte counter until the message hash's 32 digits naturally sum to 240, eliminating the 3 extra checksum chains (saving 48 bytes)."/>
                " a 2-byte counter until all 32 nibbles sum to 240 removes those 3 checksum chains too, bringing the WOTS+C chain data down to 32 x 16 B = 512 B."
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
                        ("NIST P-521", "Classical bridge (131 B Waystone / 132 B Hashstone)", 132u32, "2.1x Schnorr (~198 B w/ pk)", "bg-slate-300/80", None),
                        ("SHRINCS · Key #0", "Stateful 1st spend (fast path)", 548u32, "8.6x Schnorr", "bg-info/85", None),
                        ("SHRINCS · Key #3", "Stateful 4th spend (+48 B auth path)", 596u32, "9.3x Schnorr", "bg-info/55", None),
                        ("SHRINCS · Parachute", "Stateless SLH-DSA (zero wallet state)", 5777u32, "90x Schnorr / 10.5x fast", "bg-slate-400/40", Some("2^45 leaves (2^40 budget) · safe after seed restore")),
                    ].into_iter().map(|(label, sub, bytes, ratio, bg, track_note)| {
                        let width_pct = ((f64::from(bytes) / 5777.0) * 100.0).max(1.2);
                        view! {
                            <div class="grid grid-cols-1 md:grid-cols-[240px_1fr_185px] items-center gap-1.5 md:gap-4">
                                <div class="min-w-0">
                                    <p class="text-[13.5px] font-semibold text-white">{label}</p>
                                    <p class="text-xs text-white/70">{sub}</p>
                                </div>
                                <div class="h-5 bg-[#071220] border border-white/10 rounded overflow-hidden relative">
                                    <div class=format!("h-full rounded-sm {}", bg) style=format!("width: {:.2}%;", width_pct)></div>
                                    {track_note.map(|note| view! {
                                        <span class="absolute inset-0 flex items-center pl-2.5 font-mono text-[11px] font-semibold text-white/95 pointer-events-none truncate">
                                            {note}
                                        </span>
                                    })}
                                </div>
                                <div class="md:text-right font-mono tabular-nums whitespace-nowrap">
                                    <span class="text-[13.5px] font-bold text-white">{format!("{} B", thousands(u64::from(bytes)))}</span>
                                    <span class="block text-xs text-white/70">{ratio}</span>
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
                    <div class="grid grid-cols-2 sm:inline-flex gap-1 p-1 rounded-xl bg-[#081525] border border-white/10 w-full sm:w-auto shrink-0" role="tablist" aria-label="Transaction shape">
                        <button
                            type="button"
                            role="tab"
                            aria-selected=move || if shape.get() == TxShape::StandardSpend { "true" } else { "false" }
                            on:click=move |_| set_shape.set(TxShape::StandardSpend)
                            class=move || if shape.get() == TxShape::StandardSpend {
                                "px-3 py-2 sm:py-1.5 rounded-lg text-xs font-semibold text-center bg-[#f7931a] text-[#091829] cursor-pointer focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 transition-colors"
                            } else {
                                "px-3 py-2 sm:py-1.5 rounded-lg text-xs font-medium text-center text-white/75 hover:bg-white/[0.06] hover:text-white cursor-pointer focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 transition-colors"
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
                                "px-3 py-2 sm:py-1.5 rounded-lg text-xs font-semibold text-center bg-[#f7931a] text-[#091829] cursor-pointer focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 transition-colors"
                            } else {
                                "px-3 py-2 sm:py-1.5 rounded-lg text-xs font-medium text-center text-white/75 hover:bg-white/[0.06] hover:text-white cursor-pointer focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 transition-colors"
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
                        <div role="tabpanel" class="space-y-1.5">
                        <p class="sm:hidden text-[11px] font-mono text-white/55 text-right">
                            "Swipe table \u{2192}"
                        </p>
                        <div class="rounded-xl border border-white/10 bg-[#081525]/55 overflow-hidden">
                            <div class="overflow-x-auto">
                                <table class="w-full text-xs sm:text-[13px] min-w-[620px]">
                                    <thead class="bg-[#081525] border-b border-white/10">
                                        <tr class="text-left text-white/70 text-xs font-mono uppercase tracking-wider">
                                            <th class="py-3 px-4">"Spend Path"</th>
                                            <th class="py-3 px-3 text-right">"Sig / Input Witness"</th>
                                            <th class="py-3 px-3 text-right">"Est. Tx Size"</th>
                                            <th class="py-3 px-3 text-right">"Max Txs / Block"</th>
                                            <th class="py-3 px-3 text-right">"vs. Schnorr"</th>
                                            <th class="py-3 px-4 text-right">"Days per 10M UTXOs*"</th>
                                        </tr>
                                    </thead>
                                    <tbody class="divide-y divide-white/[0.06] text-white/80 font-mono tabular-nums">
                                        {THROUGHPUT_SCHEMES.iter().map(|sch| {
                                            let tx_vb = estimate_tx_vbytes(ins, outs, sch.witness_bytes_per_in);
                                            let txs_per_block = (1_000_000.0 / tx_vb).floor() as u64;
                                            let ratio = tx_vb / base_vb;
                                            let days = estimate_days_for_10m_utxos(ins, outs, sch.witness_bytes_per_in);
                                            let pq_pill = if sch.quantum_safe {
                                                "bg-info-tint/10 text-info-text border-info-tint/25"
                                            } else {
                                                "bg-white/[0.05] text-white/65 border-white/15"
                                            };
                                            view! {
                                                <tr class="hover:bg-white/[0.03] transition-colors">
                                                    <td class="py-3 px-4 font-sans">
                                                        <div class="flex items-center gap-2">
                                                            <span class=format!("w-2 h-2 rounded-full shrink-0 {}", sch.bar_color)></span>
                                                            <span class="font-semibold text-white">{sch.name}</span>
                                                        </div>
                                                        <div class="flex items-center gap-2 mt-0.5 pl-4">
                                                            <span class="text-xs text-white/70">{sch.tag}</span>
                                                            <span class=format!("text-[11px] font-mono px-1.5 py-0 rounded border {}", pq_pill)>
                                                                {if sch.quantum_safe { "PQ" } else { "ECC" }}
                                                            </span>
                                                        </div>
                                                    </td>
                                                    <td class="py-3 px-3 text-right whitespace-nowrap text-white/75">
                                                        {format!("{} B / {:.1} vB", thousands(u64::from(sch.sig_bytes)), f64::from(sch.witness_bytes_per_in) / 4.0)}
                                                    </td>
                                                    <td class="py-3 px-3 text-right whitespace-nowrap font-semibold text-white">
                                                        {format!("{} vB", thousands(tx_vb.round() as u64))}
                                                    </td>
                                                    <td class="py-3 px-3 text-right whitespace-nowrap text-white/85">
                                                        {thousands(txs_per_block)}
                                                    </td>
                                                    <td class="py-3 px-3 text-right whitespace-nowrap text-[#f7931a]">
                                                        {format!("{:.1}x", ratio)}
                                                    </td>
                                                    <td class="py-3 px-4 text-right whitespace-nowrap font-semibold text-white">
                                                        {format!("{:.1} d", days)}
                                                    </td>
                                                </tr>
                                            }
                                        }).collect_view()}
                                    </tbody>
                                </table>
                            </div>
                        </div>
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
                        " you can sign with a billion times without wearing it out: tiny 64 to 132 B signatures and BIP-32 xpubs, but a quantum computer running Shor's algorithm can derive the private key directly from an exposed public key."
                    </p>
                </div>
                <div class="bg-[#0a1a2e] border border-white/10 rounded-xl p-4 sm:p-5 space-y-2">
                    <h4 class="text-sm sm:text-base font-semibold text-white flex items-center gap-2">
                        <span class="w-2.5 h-2.5 rounded-sm bg-info"></span>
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
    waystone_outcome: &'static str,
    waystone_tag: &'static str,
    hashstone_outcome: &'static str,
    hashstone_tag: &'static str,
    core_tradeoff: &'static str,
}

const SCENARIOS: &[ScenarioSpec] = &[
    ScenarioSpec {
        id: FutureScenario::StatusQuo,
        label: "1. No ECC Break (10+ Years)",
        premise: "Neither classical cryptanalysis nor quantum hardware breaks 256-bit secp256k1 over the next decade.",
        waystone_outcome: "If nothing breaks, Bitcoin pays the upfront cost of adding NIST P-521 Schnorr and 6 prefixed key types to consensus, upgrading wallet and hardware signers, and spending larger everyday witnesses (~59 vB vs. ~16.5 vB Taproot key-path) for every bc1z... spend. Without Tripwire, consensus avoids disabling politics, and migrated users are already off standalone 256-bit curves.",
        waystone_tag: "Higher upfront lift",
        hashstone_outcome: "Hashstone also adds NIST P-521 verification to consensus, but lets everyday spends stay on 64 B standalone secp256k1 inside P2MR, keeping MuSig2, FROST, L2s, and existing BIP-32 hardware signers frictionless while P-521 and SHRINCS leaves sit ready opt-in. The downside is that without urgency, many wallets may defer building and battle-testing P-521 or SHRINCS.",
        hashstone_tag: "Lower day-1 friction",
        core_tradeoff: "Enforcing an immediate move off standalone 256-bit ECC for every bc1z... spend (Waystone) vs. keeping lean 64 B secp256k1 spends intact inside P2MR while relying on voluntary P-521 and SHRINCS adoption (Hashstone).",
    },
    ScenarioSpec {
        id: FutureScenario::Classical256,
        label: "2. Classical / AI Weakens 256-Bit ECC",
        premise: "A non-quantum mathematical or AI-assisted attack weakens 256-bit curves (secp256k1) while 521-bit curves (P-521) remain secure.",
        waystone_outcome: "Outputs already on P-521 Schnorr (or P-521 + SHRINCS) keep transacting normally at 131 B sig (~59 vB discounted witness per input under BIP-141 SegWit v2) without touching secp256k1 or depending on pubkey secrecy. Remaining legacy k1 coins can migrate into P-521 without hitting a ~14x to 24x stateless-SHRINCS throughput wall.",
        waystone_tag: "Already off 256-bit ECC",
        hashstone_outcome: "Unlike earlier curve-free Hashcover (which would have hit the stateless-SHRINCS throughput wall), Hashstone also has P-521 (132 B sig) pre-deployed. Users in multi-leaf P2MR trees whose standalone k1 keys were never reused or leaked can switch at spend time to their hidden P-521 or SHRINCS leaf; however, any bc1z... output whose k1 key leaked via an xpub, cosigner, or reuse is exposed until swept.",
        hashstone_tag: "P-521 bridge + secrecy risk",
        core_tradeoff: "Guaranteeing migrated bc1z... outputs never expose a standalone k1 spending path even if xpubs leak (Waystone) vs. allowing cheap k1 spends with a pre-deployed P-521 / SHRINCS exit for unexposed keys (Hashstone).",
    },
    ScenarioSpec {
        id: FutureScenario::WalletInertia,
        label: "3. Wallets Ship ECC-Only & Skip SHRINCS",
        premise: "Wallet vendors adopt the new bc1z... format but defer building and testing stateful SHRINCS backup leaves to save engineering effort, and a quantum or broader ECC break later hits.",
        waystone_outcome: "Because Waystone dropped the mandatory Tripwire and forced SHRINCS leaf, wallets can ship P-521-only bc1z... outputs without a SHRINCS fallback. That moves users off 256-bit secp256k1 quickly, but relies on user and market demand (or a later opt-in disabling leaf like Miner Lockdown / SCRAM) rather than consensus rules to ensure SHRINCS backups are actually built.",
        waystone_tag: "Post-256b, optional PQ",
        hashstone_outcome: "With no consensus forcing rule and standalone secp256k1 allowed, vendors can ship k1-only P2MR outputs and postpone both P-521 and stateful SHRINCS engineering indefinitely. If an ECC break then arrives while most wallets still lack tested fallback leaves, unready coins face the exact same migration crunch.",
        hashstone_tag: "Voluntary readiness",
        core_tradeoff: "Both proposals rely on wallet demand rather than consensus coercion for SHRINCS backups; Waystone guarantees bc1z... moves beyond standalone 256-bit ECC, while Hashstone relies on voluntary adoption for both P-521 and SHRINCS.",
    },
    ScenarioSpec {
        id: FutureScenario::QuantumCrqc,
        label: "4. Quantum Computer Breaks All ECC",
        premise: "A cryptographically relevant quantum computer (CRQC) running Shor's algorithm breaks both secp256k1 and NIST P-521 alike.",
        waystone_outcome: "P-521 breaks alongside secp256k1. Every output that already includes a hidden, tested SHRINCS leaf spends purely on SHA-256 (548 B stateful / 5,777 B stateless) without revealing its P-521 key, while P-521 verification code remains in consensus permanently and P-521-only or legacy outputs still face a separate crisis.",
        waystone_tag: "Converges on SHRINCS",
        hashstone_outcome: "Both secp256k1 and P-521 leaves are abandoned, and every output with a hidden, tested SHRINCS leaf survives on the exact same SHA-256 fallback (548 B stateful / 5,777 B stateless). Like Waystone (and unlike earlier Hashcover), P-521 verification code remains in consensus permanently, and ECC-only or legacy coins face the same separate crisis.",
        hashstone_tag: "Converges on SHRINCS",
        core_tradeoff: "Both active designs carry P-521 through the transition and converge on the exact same SHA-256 end-state for migrated coins with SHRINCS leaves; outcomes depend on how widely wallets deployed tested SHRINCS backups beforehand.",
    },
    ScenarioSpec {
        id: FutureScenario::ContentiousSplit,
        label: "5. Activation Deadlock or Chain Split",
        premise: "Both proposals are designed as backward-compatible soft forks, yet a bitter consensus fight or rushed activation can still trigger multi-year deadlock or a contentious chain split between miners, nodes, exchanges, and users.",
        waystone_outcome: "Dropping Tripwire removed the single biggest consensus blocker from earlier #3338. Remaining friction centers on banning standalone secp256k1 inside bc1z... and introducing 6 prefixed hybrid key types. Supporters argue this already captures broad consensus with a clear security floor; critics argue excluding standalone k1 blocks L2 and wallet holdouts.",
        waystone_tag: "Strict bc1z floor",
        hashstone_outcome: "Adding P-521 resolved the main throughput objection to earlier Hashcover, and moving to leaf 0xc2 left 0xc0 untouched while keeping standalone secp256k1 and familiar CHECKSIG* opcodes. Supporters argue this superset maximizes rough consensus without forcing migration rules; critics warn allowing standalone k1 weakens bc1z... clarity and risks leaving users on 256-bit ECC.",
        hashstone_tag: "Superset optionality",
        core_tradeoff: "Enforcing a post-256-bit security floor in bc1z... (Waystone) vs. offering maximum spend-time optionality inside leaf 0xc2 (Hashstone), knowing that a chain split damages Bitcoin regardless of which side wins majority hashrate.",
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
        <div class="bg-[#0a1a2e] border border-white/10 rounded-xl p-5 space-y-4">
            <div class="space-y-1">
                <p class="text-xs font-mono uppercase tracking-wider text-[#f7931a]">
                    "Interactive Stress-Test"
                </p>
                <h3 class="text-base font-semibold text-white">
                    "How Each Proposal Behaves Across Five Possible Futures"
                </h3>
                <p class="text-sm text-white/75">
                    "Select a scenario to inspect where each design gains an advantage and where it pays a cost. No scenario probability is assumed."
                </p>
            </div>

            <div role="tablist" aria-label="Future cryptography scenarios" class="flex sm:inline-flex flex-wrap gap-1.5 sm:gap-1 p-1.5 sm:p-1 rounded-xl bg-[#081525] border border-white/10 w-full sm:w-auto">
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
                                "px-3 py-2 sm:py-1.5 rounded-lg text-xs font-semibold text-left sm:text-center bg-[#f7931a] text-[#091829] cursor-pointer focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 transition-colors"
                            } else {
                                "px-3 py-2 sm:py-1.5 rounded-lg text-xs font-medium text-left sm:text-center text-white/75 hover:bg-white/[0.06] hover:text-white cursor-pointer focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 transition-colors"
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
                            <div class="bg-[#0a1a2e]/90 border border-white/10 border-l-2 border-l-[#f7931a]/55 rounded-lg p-4 space-y-2">
                                <div class="flex flex-wrap items-center justify-between gap-2">
                                    <span class="font-semibold text-[#f7931a] text-xs uppercase tracking-wider">
                                        "Waystone (#3789 · P-521 + SHRINCS)"
                                    </span>
                                    <span class="text-xs font-mono px-2 py-0.5 rounded-md bg-white/[0.05] text-white/75 border border-white/12">
                                        {spec.waystone_tag}
                                    </span>
                                </div>
                                <p class="text-white/80">{spec.waystone_outcome}</p>
                            </div>

                            <div class="bg-[#0a1a2e]/90 border border-white/10 border-l-2 border-l-info/45 rounded-lg p-4 space-y-2">
                                <div class="flex flex-wrap items-center justify-between gap-2">
                                    <span class="font-semibold text-info-text text-xs uppercase tracking-wider">
                                        "Hashstone (#3835 · k1 + P-521 + SHRINCS)"
                                    </span>
                                    <span class="text-xs font-mono px-2 py-0.5 rounded-md bg-white/[0.05] text-white/75 border border-white/12">
                                        {spec.hashstone_tag}
                                    </span>
                                </div>
                                <p class="text-white/80">{spec.hashstone_outcome}</p>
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
// 2-Tab Progressive Disclosure Wrappers for Topics 05 (SHRINCS) & 06 (WOTS+C)
// ---------------------------------------------------------------------------

#[component]
fn ShrincsTopicTabs(
    on_zoom_wots: Callback<()>,
    on_jump: Callback<u8>,
) -> impl IntoView {
    let (deep_dive, set_deep_dive) = signal(false);

    view! {
        <div class="space-y-4">
            <div class="border-b border-white/10">
                <div role="tablist" aria-label="SHRINCS depth level" class="flex items-center gap-6 overflow-x-auto scrollbar-hide -mb-px">
                    <button
                        type="button"
                        role="tab"
                        aria-selected=move || if !deep_dive.get() { "true" } else { "false" }
                        on:click=move |_| set_deep_dive.set(false)
                        class=move || if !deep_dive.get() {
                            "shrink-0 pb-3 border-b-2 border-[#f7931a] text-sm font-semibold text-white cursor-pointer focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 transition-colors"
                        } else {
                            "shrink-0 pb-3 border-b-2 border-transparent text-sm font-medium text-white/65 hover:text-white/90 hover:border-white/25 cursor-pointer focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 transition-colors"
                        }
                    >
                        <span class="font-mono text-xs text-[#f7931a] mr-1.5">"01"</span>
                        "Plain English"
                    </button>
                    <button
                        type="button"
                        role="tab"
                        aria-selected=move || if deep_dive.get() { "true" } else { "false" }
                        on:click=move |_| set_deep_dive.set(true)
                        class=move || if deep_dive.get() {
                            "shrink-0 pb-3 border-b-2 border-[#f7931a] text-sm font-semibold text-white cursor-pointer focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 transition-colors"
                        } else {
                            "shrink-0 pb-3 border-b-2 border-transparent text-sm font-medium text-white/65 hover:text-white/90 hover:border-white/25 cursor-pointer focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 transition-colors"
                        }
                    >
                        <span class="font-mono text-xs text-[#f7931a] mr-1.5">"02"</span>
                        "Technical Deep Dive (Interactive Tree)"
                    </button>
                </div>
            </div>

            {move || if !deep_dive.get() {
                view! {
                    <div role="tabpanel" class="bg-[#0a1a2e] border border-white/10 rounded-xl p-4 sm:p-6 space-y-5">
                        <div class="space-y-1.5">
                            <span class="inline-block text-xs font-mono font-bold uppercase tracking-wider text-[#f7931a]">
                                "Mental Model · Tear-Off Tickets + Emergency Backup"
                            </span>
                            <p class="text-sm sm:text-[15px] text-white/90 leading-relaxed max-w-3xl">
                                "Think of a single 48-byte SHRINCS public key as "
                                <strong class="text-white">"a small book of single-use tear-off tickets stapled to a heavy emergency backup key"</strong>
                                ". Your wallet uses the tiny tickets for normal spending and only falls back to the heavy backup if you lose track of which tickets were already used."
                            </p>
                        </div>

                        <div class="grid grid-cols-1 md:grid-cols-3 gap-3.5 text-sm leading-relaxed">
                            <div class="bg-[#0d2137] border border-white/10 rounded-xl p-4 space-y-2">
                                <p class="text-xs font-mono uppercase tracking-wider text-white/60">
                                    "Normal Spend · 548 B"
                                </p>
                                <h3 class="text-base font-semibold text-white">"1. Tear off Ticket #0"</h3>
                                <p class="relative text-white/80">
                                    "Most Bitcoin "
                                    <TermTip label="UTXOs" tip="Unspent Transaction Outputs: individual coins sitting on the Bitcoin blockchain waiting to be spent."/>
                                    " are only spent once. Your wallet tears off the very first one-time ticket (Key #0), producing a compact 548-byte SHA-256 signature."
                                </p>
                            </div>
                            <div class="bg-[#0d2137] border border-white/10 rounded-xl p-4 space-y-2">
                                <p class="text-xs font-mono uppercase tracking-wider text-white/60">
                                    "Fee Bump (RBF) · 564 B"
                                </p>
                                <h3 class="text-base font-semibold text-white">"2. Tear off Ticket #1"</h3>
                                <p class="relative text-white/80">
                                    "Need an "
                                    <TermTip label="RBF" tip="Replace-By-Fee: broadcasting a higher-fee replacement for an unconfirmed transaction to speed up confirmation."/>
                                    " fee bump on an unconfirmed spend? You must never reuse Ticket #0, so your wallet tears off Ticket #1 instead (+16 bytes, still tiny)."
                                </p>
                            </div>
                            <div class="bg-[#0d2137] border border-white/10 rounded-xl p-4 space-y-2">
                                <p class="text-xs font-mono uppercase tracking-wider text-white/60">
                                    "Seed Restore · 5,777 B"
                                </p>
                                <h3 class="text-base font-semibold text-white">"3. Emergency Backup Key"</h3>
                                <p class="relative text-white/80">
                                    "Lost your hardware wallet and restored from a 12/24-word seed? Your new device has no memory of which tickets were torn out, so it automatically switches to the bulky "
                                    <TermTip label="stateless" tip="Needs zero memory of past spends. Safe to use immediately after restoring a seed phrase on a brand-new device." align_right=true/>
                                    " backup."
                                </p>
                            </div>
                        </div>

                        // 48-byte public key breakdown + Seed Phrase vs. Watch-Only xpub callout
                        <div class="bg-[#081525] border border-white/10 rounded-xl p-4 sm:p-5 space-y-4">
                            <div class="relative flex flex-wrap items-baseline justify-between gap-2 pb-2.5 border-b border-white/[0.08]">
                                <h3 class="text-sm sm:text-base font-semibold text-white">
                                    "Wallets, Seed Phrases & Watch-Only xpubs"
                                </h3>
                                <span class="text-xs font-mono text-white/65">
                                    "48 B pubkey = "
                                    <TermTip label="pk_seed" tip="Public 16-byte salt unique to this key, mixed into every SHA-256 step so attackers cannot crack millions of keys in parallel." mono=true/>
                                    " || "
                                    <TermTip label="sl_root" tip="StateLess root (16 B): top Merkle hash of the giant 2^45-leaf SLH-DSA backup used after a seed restore." mono=true/>
                                    " || "
                                    <TermTip label="sf_root" tip="StateFul root (16 B): top Merkle hash of your small FXMSS checkbook of 548 B one-time keys (Key #0, Key #1, ...)." mono=true align_right=true/>
                                </span>
                            </div>

                            <div class="grid grid-cols-1 md:grid-cols-2 gap-3.5 text-sm leading-relaxed">
                                <div class="bg-[#0d2137]/80 border border-white/[0.08] rounded-lg p-3.5 space-y-1.5">
                                    <p class="text-xs font-mono font-bold uppercase tracking-wider text-white/90">
                                        "12/24-Word Seed Phrase · "
                                        <span class="text-safe-text">"Still Works"</span>
                                    </p>
                                    <p class="relative text-white/80">
                                        "You still back up one single seed phrase. Your signer uses "
                                        <TermTip label="hardened derivation" tip="Derives each child key directly from your secret master seed using SHA-256/HKDF, so one seed still recreates every keypair on recovery."/>
                                        " (HKDF-SHA256) to deterministically derive each address's 48-byte SHRINCS keypair ("
                                        <code class="font-mono text-xs text-white/90">"pk_seed || sl_root || sf_root"</code>
                                        "). After a restore, draft wallet proposals (such as Sjors Provoost's random hardened subaccounts backed up via a masked 12-byte OP_RETURN"
                                        <CiteRef num=15 on_jump=on_jump/>
                                        ") let the new device sign statelessly only for older coins while resuming compact 548 B stateful spends for new funds on the same seed."
                                    </p>
                                </div>
                                <div class="bg-[#0d2137]/80 border border-white/[0.08] rounded-lg p-3.5 space-y-1.5">
                                    <p class="text-xs font-mono font-bold uppercase tracking-wider text-white/90">
                                        "Watch-Only BIP-32 xpub · "
                                        <span class="text-caution-text">"Not Native"</span>
                                    </p>
                                    <p class="relative text-white/80">
                                        "Elliptic curves let a watch-only phone, Sparrow, or BTCPay Server derive unlimited fresh addresses from one "
                                        <TermTip label="xpub" tip="Extended public key (BIP-32): lets watch-only software generate unlimited fresh receiving addresses without ever touching your private keys." mono=true/>
                                        " without private keys. Hash trees cannot be tweaked publicly, so pure SHRINCS needs either a pre-generated keypool exported by your signer, or a P2MR tree pairing an xpub ECC leaf with a SHRINCS backup leaf."
                                    </p>
                                </div>
                            </div>
                        </div>

                        <div class="flex flex-col sm:flex-row sm:items-center justify-between gap-3 pt-3 border-t border-white/10">
                            <p class="text-xs sm:text-sm text-white/75">
                                <strong class="text-white">"Bottom line: "</strong>
                                "Compact everyday signatures without the catastrophic seed-restore failure mode of older stateful schemes."
                            </p>
                            <button
                                type="button"
                                on:click=move |_| set_deep_dive.set(true)
                                class="w-full sm:w-auto text-center px-4 py-2.5 sm:py-2 rounded-xl bg-[#f7931a] hover:bg-[#f4a949] text-[#091829] text-sm font-semibold cursor-pointer focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 transition-colors shrink-0"
                            >
                                "Continue to 02 · Interactive Merkle Tree \u{2192}"
                            </button>
                        </div>
                    </div>
                }.into_any()
            } else {
                view! {
                    <div role="tabpanel">
                        <ShrincsMerkleExplorer on_zoom_wots=on_zoom_wots/>
                    </div>
                }.into_any()
            }}
        </div>
    }
}

#[component]
fn WotsTopicTabs() -> impl IntoView {
    let (deep_dive, set_deep_dive) = signal(false);

    view! {
        <div class="space-y-4">
            <div class="border-b border-white/10">
                <div role="tablist" aria-label="WOTS+C depth level" class="flex items-center gap-6 overflow-x-auto scrollbar-hide -mb-px">
                    <button
                        type="button"
                        role="tab"
                        aria-selected=move || if !deep_dive.get() { "true" } else { "false" }
                        on:click=move |_| set_deep_dive.set(false)
                        class=move || if !deep_dive.get() {
                            "shrink-0 pb-3 border-b-2 border-[#f7931a] text-sm font-semibold text-white cursor-pointer focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 transition-colors"
                        } else {
                            "shrink-0 pb-3 border-b-2 border-transparent text-sm font-medium text-white/65 hover:text-white/90 hover:border-white/25 cursor-pointer focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 transition-colors"
                        }
                    >
                        <span class="font-mono text-xs text-[#f7931a] mr-1.5">"01"</span>
                        "Plain English (2-Ladder Example)"
                    </button>
                    <button
                        type="button"
                        role="tab"
                        aria-selected=move || if deep_dive.get() { "true" } else { "false" }
                        on:click=move |_| set_deep_dive.set(true)
                        class=move || if deep_dive.get() {
                            "shrink-0 pb-3 border-b-2 border-[#f7931a] text-sm font-semibold text-white cursor-pointer focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 transition-colors"
                        } else {
                            "shrink-0 pb-3 border-b-2 border-transparent text-sm font-medium text-white/65 hover:text-white/90 hover:border-white/25 cursor-pointer focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 transition-colors"
                        }
                    >
                        <span class="font-mono text-xs text-[#f7931a] mr-1.5">"02"</span>
                        "Technical Deep Dive (32x16 Simulator)"
                    </button>
                </div>
            </div>

            {move || if !deep_dive.get() {
                view! {
                    <div role="tabpanel" class="bg-[#0a1a2e] border border-white/10 rounded-xl p-4 sm:p-6 space-y-5">
                        <div class="space-y-1.5">
                            <span class="inline-block text-xs font-mono font-bold uppercase tracking-wider text-[#f7931a]">
                                "Mental Model · The 2-Ladder Toy Example"
                            </span>
                            <p class="text-sm sm:text-[15px] text-white/90 leading-relaxed max-w-3xl">
                                "Shrink WOTS+C down from 32 hash chains to just "
                                <strong class="text-white">"2 one-way ladders (rungs 0 to 10)"</strong>
                                ". Rung 0 at the bottom is your secret password. Every rung up runs SHA-256 once: anyone can climb "
                                <strong class="text-white">"UP"</strong>
                                " (hash forward), nobody can climb "
                                <strong class="text-white">"DOWN"</strong>
                                " (un-hash SHA-256). Rung 10 at the top is your public key, and every valid transaction must split into two rung numbers that add up to "
                                <strong class="text-white">"10"</strong>
                                "."
                            </p>
                        </div>

                        // Responsive 2-panel SVG (stacks vertically at 100% width on mobile, side-by-side on md+)
                        <div class="grid grid-cols-1 md:grid-cols-2 gap-3">
                            <div class="rounded-xl bg-[#071220] border border-white/[0.08] p-2.5 sm:p-3">
                                <svg class="w-full h-auto block" viewBox="0 0 328 214" xmlns="http://www.w3.org/2000/svg" role="img" aria-label="Safe single spend on two one-way SHA-256 ladders: Tx #1 reveals rungs 3 and 7 summing to 10, blocking forgery (4, 6)">
                                    <rect x="4" y="4" width="320" height="206" rx="10" fill="rgba(148,163,184,0.03)" stroke="rgba(148,163,184,0.24)" stroke-width="1.2"/>
                                    <text x="16" y="25" fill="#e2e8f0" font-size="10.2" font-weight="700" font-family="ui-monospace, monospace">"SAFE · 1 SPEND: Tx #1 = (3, 7)"</text>
                                    <text x="312" y="25" text-anchor="end" fill="#94a3b8" font-size="9.5" font-family="ui-monospace, monospace">"3 + 7 = 10"</text>

                                    <rect x="34" y="39" width="180" height="22" rx="5" fill="#0d2137" stroke="rgba(148,163,184,0.38)" stroke-width="1.2"/>
                                    <text x="124" y="53" text-anchor="middle" fill="#f8fafc" font-size="9.5" font-weight="700" font-family="ui-monospace, monospace">"Public Top (Rung 10)"</text>

                                    <text x="76" y="75" text-anchor="middle" fill="#cbd5e1" font-size="9.2" font-family="ui-monospace, monospace">"Ladder A"</text>
                                    <rect x="60" y="81" width="32" height="58" rx="3" fill="rgba(122,168,200,0.16)" stroke="rgba(122,168,200,0.40)" stroke-width="1"/>
                                    <text x="76" y="112" text-anchor="middle" fill="#a0c4de" font-size="8.6" font-family="ui-monospace, monospace">"UP \u{2191}"</text>
                                    <rect x="55" y="139" width="42" height="18" rx="3" fill="#6897b8"/>
                                    <text x="76" y="151" text-anchor="middle" fill="#091829" font-size="9" font-weight="700" font-family="ui-monospace, monospace">"Rung 3"</text>
                                    <rect x="60" y="159" width="32" height="34" rx="3" fill="rgba(255,255,255,0.04)" stroke="rgba(255,255,255,0.12)" stroke-dasharray="3 2" stroke-width="1"/>
                                    <text x="76" y="179" text-anchor="middle" fill="#64748b" font-size="8.2" font-family="ui-monospace, monospace">"0..2"</text>

                                    <text x="174" y="75" text-anchor="middle" fill="#cbd5e1" font-size="9.2" font-family="ui-monospace, monospace">"Ladder B"</text>
                                    <rect x="158" y="81" width="32" height="25" rx="3" fill="rgba(122,168,200,0.16)" stroke="rgba(122,168,200,0.40)" stroke-width="1"/>
                                    <text x="174" y="97" text-anchor="middle" fill="#a0c4de" font-size="8.6" font-family="ui-monospace, monospace">"UP \u{2191}"</text>
                                    <rect x="153" y="106" width="42" height="18" rx="3" fill="#6897b8"/>
                                    <text x="174" y="118" text-anchor="middle" fill="#091829" font-size="9" font-weight="700" font-family="ui-monospace, monospace">"Rung 7"</text>
                                    <rect x="158" y="126" width="32" height="67" rx="3" fill="rgba(255,255,255,0.04)" stroke="rgba(255,255,255,0.12)" stroke-dasharray="3 2" stroke-width="1"/>
                                    <text x="174" y="162" text-anchor="middle" fill="#64748b" font-size="8.2" font-family="ui-monospace, monospace">"0..6"</text>

                                    <rect x="210" y="86" width="104" height="96" rx="6" fill="#0d2137" stroke="rgba(148,163,184,0.32)" stroke-width="1"/>
                                    <text x="262" y="104" text-anchor="middle" fill="#e2e8f0" font-size="9" font-weight="700" font-family="ui-monospace, monospace">"Forge (4, 6)?"</text>
                                    <text x="262" y="124" text-anchor="middle" fill="#cbd5e1" font-size="8.5" font-family="ui-monospace, monospace">"A: 3 \u{2192} 4 (UP)"</text>
                                    <text x="262" y="141" text-anchor="middle" fill="#ebb0b0" font-size="8.5" font-weight="700" font-family="ui-monospace, monospace">"B: 7 \u{2192} 6 (DOWN)"</text>
                                    <text x="262" y="166" text-anchor="middle" fill="#9fd0b6" font-size="9.5" font-weight="700" font-family="system-ui, sans-serif">"BLOCKED"</text>
                                </svg>
                            </div>

                            <div class="rounded-xl bg-[#071220] border border-white/[0.08] p-2.5 sm:p-3">
                                <svg class="w-full h-auto block" viewBox="0 0 328 214" xmlns="http://www.w3.org/2000/svg" role="img" aria-label="Broken key reuse on two one-way SHA-256 ladders: signing (3, 7) and (6, 4) leaks deeper rung 4 on Ladder B, leaving floor 7 and enabling forgery (5, 5)">
                                    <rect x="4" y="4" width="320" height="206" rx="10" fill="rgba(212,120,120,0.03)" stroke="rgba(212,120,120,0.34)" stroke-width="1.2"/>
                                    <text x="16" y="25" fill="#ebb0b0" font-size="10.2" font-weight="700" font-family="ui-monospace, monospace">"BROKEN · REUSE: (3, 7) + (6, 4)"</text>
                                    <text x="312" y="25" text-anchor="end" fill="#ebb0b0" font-size="9.5" font-weight="700" font-family="ui-monospace, monospace">"Floor = 7 < 10"</text>

                                    <rect x="34" y="39" width="180" height="22" rx="5" fill="#0d2137" stroke="rgba(212,120,120,0.40)" stroke-width="1.2"/>
                                    <text x="124" y="53" text-anchor="middle" fill="#f8fafc" font-size="9.5" font-weight="700" font-family="ui-monospace, monospace">"Public Top (Rung 10)"</text>

                                    <text x="76" y="75" text-anchor="middle" fill="#cbd5e1" font-size="9.2" font-family="ui-monospace, monospace">"Ladder A"</text>
                                    <rect x="60" y="81" width="32" height="58" rx="3" fill="rgba(122,168,200,0.16)" stroke="rgba(122,168,200,0.40)" stroke-width="1"/>
                                    <line x1="60" y1="113" x2="92" y2="113" stroke="#94a3b8" stroke-dasharray="2 2" stroke-width="1.2"/>
                                    <text x="76" y="109" text-anchor="middle" fill="#cbd5e1" font-size="7.8" font-family="ui-monospace, monospace">"Tx2:6"</text>
                                    <rect x="55" y="139" width="42" height="18" rx="3" fill="#6897b8"/>
                                    <text x="76" y="151" text-anchor="middle" fill="#091829" font-size="9" font-weight="700" font-family="ui-monospace, monospace">"Rung 3"</text>
                                    <rect x="60" y="159" width="32" height="34" rx="3" fill="rgba(255,255,255,0.04)" stroke="rgba(255,255,255,0.12)" stroke-dasharray="3 2" stroke-width="1"/>
                                    <text x="76" y="179" text-anchor="middle" fill="#64748b" font-size="8.2" font-family="ui-monospace, monospace">"0..2"</text>

                                    <text x="174" y="75" text-anchor="middle" fill="#cbd5e1" font-size="9.2" font-family="ui-monospace, monospace">"Ladder B"</text>
                                    <rect x="158" y="81" width="32" height="25" rx="3" fill="rgba(122,168,200,0.16)" stroke="rgba(122,168,200,0.40)" stroke-width="1"/>
                                    <rect x="158" y="106" width="32" height="26" rx="3" fill="rgba(212,120,120,0.20)" stroke="rgba(212,120,120,0.52)" stroke-width="1"/>
                                    <text x="174" y="122" text-anchor="middle" fill="#ebb0b0" font-size="7.8" font-weight="700" font-family="ui-monospace, monospace">"LEAKED"</text>
                                    <rect x="153" y="132" width="42" height="18" rx="3" fill="#d47878"/>
                                    <text x="174" y="144" text-anchor="middle" fill="#091829" font-size="9" font-weight="700" font-family="ui-monospace, monospace">"Rung 4"</text>
                                    <rect x="158" y="152" width="32" height="41" rx="3" fill="rgba(255,255,255,0.04)" stroke="rgba(255,255,255,0.12)" stroke-dasharray="3 2" stroke-width="1"/>
                                    <text x="174" y="176" text-anchor="middle" fill="#64748b" font-size="8.2" font-family="ui-monospace, monospace">"0..3"</text>

                                    <rect x="210" y="86" width="104" height="96" rx="6" fill="#0d2137" stroke="rgba(212,120,120,0.42)" stroke-width="1"/>
                                    <text x="262" y="104" text-anchor="middle" fill="#ebb0b0" font-size="9" font-weight="700" font-family="ui-monospace, monospace">"Forge (5, 5)?"</text>
                                    <text x="262" y="124" text-anchor="middle" fill="#cbd5e1" font-size="8.5" font-family="ui-monospace, monospace">"A: 3 \u{2192} 5 (UP)"</text>
                                    <text x="262" y="141" text-anchor="middle" fill="#cbd5e1" font-size="8.5" font-family="ui-monospace, monospace">"B: 4 \u{2192} 5 (UP)"</text>
                                    <text x="262" y="166" text-anchor="middle" fill="#ebb0b0" font-size="9.5" font-weight="700" font-family="system-ui, sans-serif">"FORGED!"</text>
                                </svg>
                            </div>
                        </div>

                        <div class="grid grid-cols-1 md:grid-cols-3 gap-3.5 text-sm leading-relaxed">
                            <div class="bg-[#0d2137] border border-white/10 rounded-xl p-4 space-y-2">
                                <p class="font-mono text-xs font-bold text-white/85">"1. Sign Tx #1 · (3, 7) -> sum = 10"</p>
                                <p class="text-white/80">
                                    "You publish the hash at "
                                    <strong class="text-white">"rung 3"</strong>
                                    " (Ladder A) and "
                                    <strong class="text-white">"rung 7"</strong>
                                    " (Ladder B). Bitcoin nodes hash rung 3 seven more times and rung 7 three more times to confirm both land on your public top (rung 10)."
                                </p>
                            </div>
                            <div class="bg-[#0d2137] border border-white/10 rounded-xl p-4 space-y-2">
                                <p class="font-mono text-xs font-bold text-white/85">"2. Why Forgery Fails · e.g. (4, 6)"</p>
                                <p class="text-white/80">
                                    "To forge a different transaction totaling 10 like (4, 6), a thief can climb "
                                    <strong class="text-white">"UP"</strong>
                                    " 3 to 4 on Ladder A, but must climb "
                                    <strong class="text-white">"DOWN"</strong>
                                    " 7 to 6 on Ladder B. Because the sum is locked at 10, raising one ladder always forces lowering another, which is impossible."
                                </p>
                            </div>
                            <div class="bg-[#0d2137] border border-white/10 rounded-xl p-4 space-y-2">
                                <p class="font-mono text-xs font-bold text-alert-text">"3. Reuse on Tx #2 · (6, 4) -> Broken"</p>
                                <p class="text-white/80">
                                    "If you reuse the same key on (6, 4), the thief now holds "
                                    <strong class="text-white">"rung 3"</strong>
                                    " (Ladder A, from Tx #1) AND "
                                    <strong class="text-white">"rung 4"</strong>
                                    " (Ladder B, from Tx #2). Starting from (3, 4) = 7, they can climb UP on both ladders to forge (4, 6) or (5, 5) with zero downward steps."
                                </p>
                            </div>
                        </div>

                        <div class="grid grid-cols-1 md:grid-cols-2 gap-3.5 text-sm leading-relaxed">
                            <div class="bg-[#081525] border border-white/10 rounded-xl p-4 space-y-1.5">
                                <p class="text-xs font-mono font-bold uppercase tracking-wider text-alert-text">
                                    "Blast Radius · What Breaks on Reuse"
                                </p>
                                <p class="text-white/80">
                                    <strong class="text-white">"Only that single 48-byte SHRINCS public key."</strong>
                                    " An attacker can forge a new signature for Key #0 and attach the Merkle proof you already published to RBF-steal an unconfirmed spend in the mempool, or drain any remaining coins sent to that reused address."
                                </p>
                            </div>
                            <div class="bg-[#081525] border border-white/10 rounded-xl p-4 space-y-1.5">
                                <p class="text-xs font-mono font-bold uppercase tracking-wider text-safe-text">
                                    "Blast Radius · What Stays Safe"
                                </p>
                                <p class="text-white/80">
                                    <strong class="text-white">"Your 12/24-word seed phrase, other leaves, and all other UTXOs."</strong>
                                    " Every leaf's bottom secrets are derived one-way through SHA-256, so cracking one leaf never reveals your master seed or lets an attacker touch any other address in your wallet."
                                </p>
                            </div>
                        </div>

                        <div class="flex flex-col sm:flex-row sm:items-center justify-between gap-3 pt-3 border-t border-white/10">
                            <p class="text-xs sm:text-sm text-white/75">
                                <strong class="text-white">"Real WOTS+C: "</strong>
                                "This exact 2-ladder trick scaled up to 32 ladders (rungs 0 to 15) summing to 240."
                            </p>
                            <button
                                type="button"
                                on:click=move |_| set_deep_dive.set(true)
                                class="w-full sm:w-auto text-center px-4 py-2.5 sm:py-2 rounded-xl bg-[#f7931a] hover:bg-[#f4a949] text-[#091829] text-sm font-semibold cursor-pointer focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[#f7931a]/70 transition-colors shrink-0"
                            >
                                "Continue to 02 · Live 32x16 Simulator \u{2192}"
                            </button>
                        </div>
                    </div>
                }.into_any()
            } else {
                view! {
                    <div role="tabpanel">
                        <WotsMatrixExplorer/>
                    </div>
                }.into_any()
            }}
        </div>
    }
}

// ---------------------------------------------------------------------------
// Shared Inline Glossary Tooltip, Plain-English Callout & Stat Card
// ---------------------------------------------------------------------------

/// Accessible plain-English inline glossary tooltip.
///
/// Opens strictly downward (`top-full mt-2`) and resets inherited text rules
/// (`whitespace-normal`, `normal-case`, `tracking-normal`, `font-normal`,
/// `font-sans`, `text-left`) so floating definitions never clip behind the
/// sticky navbar or inherit `nowrap`/`uppercase` from enclosing copy.
///
/// Mobile-first positioning: uses `sm:relative` on the inline trigger and
/// `inset-x-0` on `< sm` so mobile tap popovers span the enclosing `relative`
/// paragraph/card cleanly without overflowing off either viewport edge.
#[component]
fn TermTip(
    label: &'static str,
    tip: &'static str,
    #[prop(optional)] mono: bool,
    #[prop(optional)] align_right: bool,
) -> impl IntoView {
    let label_cls = if mono {
        "font-mono text-[13px] text-white border-b border-dotted border-white/45 group-hover/tip:border-[#f7931a] group-hover/tip:text-[#f7931a] group-focus-within/tip:border-[#f7931a] group-focus-within/tip:text-[#f7931a] transition-colors"
    } else {
        "text-white border-b border-dotted border-white/45 group-hover/tip:border-[#f7931a] group-hover/tip:text-[#f7931a] group-focus-within/tip:border-[#f7931a] group-focus-within/tip:text-[#f7931a] transition-colors"
    };
    let pos_cls = if align_right {
        "inset-x-0 sm:inset-x-auto sm:right-0"
    } else {
        "inset-x-0 sm:inset-x-auto sm:left-0"
    };

    view! {
        <span
            tabindex="0"
            class="group/tip sm:relative inline-flex items-baseline cursor-help focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-[#f7931a]/70 rounded-sm"
        >
            <span class=label_cls>{label}</span>
            <span
                role="tooltip"
                class=format!(
                    "pointer-events-none invisible opacity-0 translate-y-0.5 group-hover/tip:visible group-hover/tip:opacity-100 group-hover/tip:translate-y-0 group-focus-within/tip:visible group-focus-within/tip:opacity-100 group-focus-within/tip:translate-y-0 transition-all duration-150 absolute {} top-full mt-2 z-40 w-auto sm:w-72 max-w-[calc(100vw-2rem)] rounded-xl bg-[#091829] border border-white/15 px-3 py-2.5 text-xs font-sans font-normal normal-case tracking-normal whitespace-normal text-left leading-relaxed text-white/85 shadow-2xl ring-1 ring-black/40",
                    pos_cls
                )
            >
                <span class="block font-mono text-[11px] font-semibold text-[#f7931a] mb-1">
                    {label}
                </span>
                <span>{tip}</span>
            </span>
        </span>
    }
}

#[component]
fn PlainEnglishBox(text: &'static str) -> impl IntoView {
    view! {
        <div class="bg-[#081525]/85 border border-white/10 border-l-2 border-l-white/35 rounded-xl px-3.5 sm:px-5 py-3.5 text-sm text-white/85 leading-relaxed">
            <span class="inline-block text-xs font-mono font-bold uppercase tracking-wider text-white mr-2">
                "In Plain English:"
            </span>
            <span>{text}</span>
        </div>
    }
}

#[component]
fn SpecStat(label: &'static str, value: String, sub: String) -> impl IntoView {
    view! {
        <div class="bg-[#0d2137] border border-white/10 rounded-xl p-3 sm:p-4 min-w-0">
            <p class="text-[11px] sm:text-xs font-mono font-semibold uppercase tracking-wider text-white/65 truncate">{label}</p>
            <p class="text-[15px] sm:text-xl font-semibold text-white font-mono tabular-nums whitespace-nowrap mt-1">{value}</p>
            <p class="text-[11.5px] sm:text-xs text-white/75 mt-1 leading-snug">{sub}</p>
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

        let p521_1 = estimate_tx_vbytes(1, 2, 237);
        let fast_1 = estimate_tx_vbytes(1, 2, 637);
        let stateless_1 = estimate_tx_vbytes(1, 2, 5866);

        assert!(schnorr_1 < p521_1);
        assert!(p521_1 < fast_1);
        assert!(fast_1 < stateless_1);

        let days_p521 = estimate_days_for_10m_utxos(10, 1, 237);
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
        let total = READING_WAYSTONE.len()
            + READING_HASHSTONE.len()
            + READING_FOUNDATIONS.len()
            + READING_CATALYST.len();
        assert_eq!(total, 25);
        assert!(find_reading_entry(1)
            .expect("Waystone entry [1] must exist")
            .url
            .contains("3789"));
        assert!(find_reading_entry(6)
            .expect("Hashstone spec entry [6] must exist")
            .url
            .contains("hashstone.org"));
        assert!(find_reading_entry(7)
            .expect("Hashstone Delving entry [7] must exist")
            .url
            .contains("3835"));
        assert!(find_reading_entry(8)
            .expect("Hashcover predecessor entry [8] must exist")
            .url
            .contains("hashcover.org"));
        assert_eq!(PROPOSAL_MATRIX.len(), 10);
        for row in PROPOSAL_MATRIX {
            assert!(!row.dimension.is_empty());
            assert!(!row.waystone.is_empty());
            assert!(!row.hashstone.is_empty());
            assert!(!row.hashcover.is_empty());
        }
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
