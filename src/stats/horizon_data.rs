//! Curated consensus proposal reference data for Horizon (`/observatory/horizon`).
//!
//! Editorial status comes from the Bitcoin BIPs repository and mailing-list
//! record, NOT from the chain. Every entry carries a `LAST_REVIEWED` date so
//! readers can visually distinguish editorial BIP-3 status from node-verified
//! on-chain telemetry rendered alongside it.
//!
//! Voice rule: strictly neutral, plain-English technical prose. Describe what
//! each proposal does and summarize what supporters and critics argue without
//! advocating for or against activation.

/// Date when all editorial BIP-3 and Delving Bitcoin proposal statuses below
/// were last checked.
pub const LAST_REVIEWED: &str = "2026-12-17";

/// One consensus proposal entry rendered in Horizon's Proposals Reference.
#[derive(Clone, Copy, Debug)]
pub struct ConsensusProposal {
    pub slug: &'static str,
    pub bip: &'static str,
    pub title: &'static str,
    /// BIP-3 editorial status (`Draft`, `Complete`, etc.).
    pub status: &'static str,
    pub category: &'static str,
    /// Short plain-English explanation with no undefined jargon.
    pub eli5: &'static str,
    /// Concrete capabilities that become possible if activated.
    pub enables: &'static str,
    /// Balanced summary of arguments from both proponents and skeptics.
    pub tradeoffs: &'static str,
    /// Technical mechanism and how on-chain readiness or signaling is measured.
    pub technical: &'static str,
    /// External authoritative spec link `(label, url)`.
    pub spec_link: (&'static str, &'static str),
    /// Optional internal Observatory cross-link `(label, path)`.
    pub related_link: Option<(&'static str, &'static str)>,
    /// True if live on-chain telemetry is tracked directly on the Live tab.
    pub has_live_tracker: bool,
}

pub const PROPOSALS: &[ConsensusProposal] = &[
    ConsensusProposal {
        slug: "bip-54",
        bip: "BIP-54",
        title: "Consensus Cleanup",
        status: "Complete (spec)",
        category: "Security & Hardening",
        eli5: "Fixes four long-standing bugs in Bitcoin's early consensus rules: the timewarp difficulty attack, legacy transactions that take minutes to validate, 64-byte transactions that can fool lightweight wallets, and the remaining duplicate coinbase TXID edge case.",
        enables: "Stops miners from manipulating timestamps across difficulty boundaries to artificially lower mining difficulty. Caps legacy signature checks so a crafted block cannot stall full nodes for minutes. Bans 64-byte non-witness transactions that lightweight (SPV) wallets can mistake for internal Merkle tree nodes, and permanently closes the BIP-30 duplicate coinbase TXID bug.",
        tradeoffs: "Most protocol developers treat BIP-54 as straightforward maintenance rather than a new feature. The main questions in review are whether bundling all four fixes slows deployment, whether older mining pool software or ASICs break when coinbase locktime and sequence values change, and whether capping legacy signature operations affects any very old pre-signed transactions.",
        technical: "Requires every block's coinbase transaction to set nLockTime = height - 1 and a non-final nSequence (anything other than 0xFFFFFFFF). Caps legacy (non-SegWit) signature operations at 2,500 per non-coinbase transaction, rejects transactions whose witness-stripped size is exactly 64 bytes, and restricts retarget-boundary timestamps (the first block of a period, N % 2016 == 0, cannot be more than 7,200 seconds earlier than block N - 1, and the last block, N % 2016 == 2015, cannot be earlier than block N - 2015). Under BIP-3, Complete means the written specification is finished, not that it has activated on mainnet. The Live tab tracks miner coinbase compatibility.",
        spec_link: ("BIP-54 Spec", "https://github.com/bitcoin/bips/blob/master/bip-0054.md"),
        related_link: Some(("BIP-30 Duplicate TXIDs in The Archives", "/observatory/archives?category=all#duplicate-txids")),
        has_live_tracker: true,
    },
    ConsensusProposal {
        slug: "crypto-upgrade-shrincs-p521",
        bip: "Delving #3338",
        title: "Bitcoin Cryptography Upgrade (P2MR + SHRINCS + P-521 + Tripwire)",
        status: "Pre-BIP (Delving)",
        category: "Post-Quantum Preparedness",
        eli5: "A high-level upgrade architecture published in December 2026 by ten Bitcoin developers (Andrew Poelstra, Antoine Poinsot, Cory Fields, Greg Sanders, Jonas Nick, Mark \"Murch\" Erhardt, Matt Corallo, Michael Ford, Pieter Wuille, and Tim Ruffing). It proposes a Pay-to-Merkle-Root output with two leaf versions: a permanent SHA-256 hash-based signature branch (BIP-363 SHRINCS) and a transitional elliptic-curve branch (P-521, optionally combined with secp256k1) paired with a consensus Tripwire.",
        enables: "Gives wallets a quantum-resistant SHA-256 signature foundation (BIP-363 SHRINCS: 548-byte stateful fast path, 5,777-byte stateless fallback) alongside NIST P-521 to keep everyday signatures compact and support adapted BIP-32 hierarchical deterministic (HD) xpubs while elliptic curves remain secure. The Tripwire acts as a forcing mechanism: by making ECC disabling an explicit consensus expectation from day one, it compels wallet developers to actually implement and test SHRINCS backup leaves so a later ECC-disabling soft fork is expected rather than confiscatory.",
        tradeoffs: "Supporters of the P-521 bridge (including Greg Maxwell and the Delving #3338 authors, with Pieter Wuille framing it as a \"migration to secp521r1, with SHRINCS backups\") argue that because stateful SHRINCS needs mature HSM and hardware-wallet support first, migrating early on stateless SHRINCS alone would be roughly 20x slower than a P-521+secp256k1 hybrid and loses homomorphic HD xpubs. Pieter Wuille separately defends the Tripwire as a forcing mechanism so wallets actually implement SHRINCS backups. Critics (including Hashcover authors, Anthony Towns, and, on the non-opt-in Tripwire, Greg Maxwell himself) argue that forcing a disabling rule at the consensus layer adds political and technical friction, delays shipping a secure option, and that P-521 adds a quantum-vulnerable NIST curve requiring adapted 66-byte scalar BIP-32/Schnorr/MuSig2 specs.",
        technical: "Proposes a P2MR-style Merkle tree output with two leaf versions: PQC leaves supporting SHRINCS (assigned draft BIP-363 on Dec 15, 2026), SHRINCS+P-521, or SHRINCS+P-521+secp256k1, and ECC leaves supporting P-521 or P-521+secp256k1 (plain secp256k1 alone is excluded from ECC leaves). As Pieter Wuille clarified in Delving #3485, the P-521 NUMS-point Tripwire is not meant to be an active security switch against an attacker; it is an incentive-alignment commitment removing any doubt that ECC leaves will be disabled if P-521 breaks. High-level pre-BIP design with formal BIP drafts and code planned; no mainnet signaling.",
        spec_link: ("Delving Bitcoin #3338", "https://delvingbitcoin.org/t/design-for-a-bitcoin-cryptography-upgrade/3338"),
        related_link: Some(("Interactive SHRINCS & PQ Guide", "/observatory/learn/post-quantum")),
        has_live_tracker: false,
    },
    ConsensusProposal {
        slug: "hashcover",
        bip: "Hashcover",
        title: "Hashcover (Minimalist P2MR + SHRINCS)",
        status: "Pre-BIP (Draft Impl)",
        category: "Post-Quantum Preparedness",
        eli5: "A minimalist counter-proposal by James O'Beirne, Brandon Black, Jon Atack, Rijndael, and co-authors designed as a strict subset of Delving #3338. It adds Pay-to-Merkle-Root outputs and SHRINCS hash-based signatures while keeping Bitcoin's existing secp256k1 curve directly, omitting both P-521 and the Tripwire.",
        enables: "Lets users opt into quantum-resistant SHA-256 signatures (SHRINCS) inside P2MR script trees while continuing to spend normally with battle-tested secp256k1 keys, MuSig2, and existing BIP-32 hardware wallets. By adding zero new elliptic-curve assumptions and avoiding contentious disabling rules, it aims for a smaller, rebaseable soft fork already running on the SHRINCSnet test signet.",
        tradeoffs: "Proponents (joined by Greg Maxwell in rejecting a non-opt-in Tripwire) argue that a mandatory consensus Tripwire risks premature ECC disabling, blurs into freeze/burn politics, and delays shipping SHA-256 signatures, while P-521 seems unnecessary today (suggesting a larger Koblitz curve be studied later if ever needed). Critics diverge along two axes: Pieter Wuille warns that omitting a Tripwire leaves wallets without a strong forcing function to build SHRINCS backups, while Greg Maxwell (a libsecp256k1 co-author) warns that omitting P-521 starves migration capacity by ~20x if early SHRINCS users rely on stateless signatures, and strongly advises against designing a new larger Koblitz curve given the extra algebraic structure of k1 curves.",
        technical: "Combines BIP-360 Pay-to-Merkle-Root (P2MR) with BIP-363 SHRINCS hash-based signature verification (draft OP_CHECKSHRINCS* opcodes in Tapscript 0xc0 with a 6,000-byte element cap; final opcode semantics TBD) alongside existing secp256k1 Schnorr signatures, relying solely on SHA-256 and secp256k1. SHRINCS uses a 48-byte public key (16 B seed + 16 B stateless root + 16 B stateful root) pairing an unbalanced stateful WOTS+C tree (548-byte first spend, up to 4,615 bytes) with a stateless SLH-DSA fallback (5,777 bytes) for seed-phrase recovery. Draft BIPs and prototype Bitcoin Core (p2mr-checkshrincs), rbitcoin, and libbitcoin branches are active on SHRINCSnet; no mainnet activation bit is assigned.",
        spec_link: ("Hashcover Spec", "https://hashcover.org/"),
        related_link: Some(("Interactive SHRINCS & PQ Guide", "/observatory/learn/post-quantum")),
        has_live_tracker: false,
    },
    ConsensusProposal {
        slug: "bip-360",
        bip: "BIP-360",
        title: "Pay-to-Merkle-Root (P2MR)",
        status: "Draft",
        category: "Post-Quantum Preparedness",
        eli5: "Adds a Taproot-like output type (SegWit v2) that commits only to a script tree hash and removes Taproot's direct elliptic-curve key-path spend. Coins held in P2MR outputs keep Tapscript features without exposing a raw public key on chain before they are spent.",
        enables: "Hash-protected Tapscript outputs that cannot be targeted by long-exposure quantum attacks while sitting unspent (matching the hash protection of P2WSH while keeping Taproot's script-tree privacy), plus an address format ready to host future post-quantum signature opcodes inside Tapscript.",
        tradeoffs: "P2MR is a conservative first step: it relies only on SHA-256 instead of rushing to standardize new post-quantum signature algorithms whose signatures can be kilobytes long. However, P2MR does not protect a public key during the short window while a spend waits unconfirmed in the mempool, and because every spend must use the script path, it adds at least 37 witness bytes (plus 32 bytes per level of the script tree) compared to a Taproot key-path spend.",
        technical: "Defines SegWit version 2 (OP_2 <32-byte Merkle root>, Bech32m bc1z... addresses) committing directly to the Tapscript Merkle root instead of a tweaked public key. Every spend uses a script-path control block of 1 + 32*m bytes (dropping Taproot's 32-byte internal key), keeping public keys behind SHA-256 until spend time. Pair this with the Post-Quantum charts to see how much unspent BTC sits in key-exposed outputs (P2PK, P2TR, bare multisig).",
        spec_link: ("BIP-360 Draft", "https://github.com/bitcoin/bips/blob/master/bip-0360.mediawiki"),
        related_link: Some(("Post-Quantum Exposure Charts", "/observatory/charts/post-quantum")),
        has_live_tracker: false,
    },
    ConsensusProposal {
        slug: "bip-361",
        bip: "BIP-361",
        title: "Post-Quantum Migration & Legacy Signature Sunset",
        status: "Draft (Informational)",
        category: "Post-Quantum Preparedness",
        eli5: "A two-phase roadmap for phasing out quantum-vulnerable ECDSA and Schnorr outputs once Bitcoin adds a post-quantum signature scheme: first blocking new payments to vulnerable addresses, then setting a deadline after which unmigrated coins require a quantum-safe recovery proof to spend.",
        enables: "Gives users, exchanges, and custodians a fixed migration schedule: Phase A bans sending new funds to quantum-vulnerable scripts 160,000 blocks (~3 years) after activation, and Phase B follows two years later (~5 years after activation) by restricting raw ECDSA and Schnorr spends to a quantum-safe rescue protocol so a quantum attacker cannot drain dormant exposed coins.",
        tradeoffs: "Without a sunset, millions of BTC in exposed outputs (including lost early P2PK coins) could eventually be stolen by a quantum computer and dumped onto the market. Critics strongly oppose restricting existing keys on principle, arguing that disabling dormant UTXOs breaks Bitcoin's core property-rights guarantee and risks locking out legitimate long-term holders.",
        technical: "Informational Draft BIP that depends on a separate post-quantum signature soft fork being deployed first. Phase A activates 160,000 blocks (~3 years) after BIP-361 activation and makes new outputs to quantum-vulnerable scripts invalid. Phase B triggers two years after Phase A (~5 years after activation), replacing direct ECDSA and Schnorr spends with a quantum-safe rescue path. No activation schedule or consensus code is deployed.",
        spec_link: ("BIP-361 Draft", "https://github.com/bitcoin/bips/blob/master/bip-0361.mediawiki"),
        related_link: Some(("Post-Quantum Exposure Charts", "/observatory/charts/post-quantum")),
        has_live_tracker: false,
    },
    ConsensusProposal {
        slug: "bip-119",
        bip: "BIP-119",
        title: "OP_CHECKTEMPLATEVERIFY (CTV)",
        status: "Draft",
        category: "Covenants",
        eli5: "Adds a script opcode that lets a bitcoin output lock in the exact transaction allowed to spend it next. Instead of checking only who signed, the output can also require specific destination addresses and amounts.",
        enables: "Shared UTXOs (payment pools) where users can withdraw on their own without everyone being online, cold-storage vaults that force a waiting period before coins move so a stolen key can be caught, batched exchange withdrawals that commit during fee spikes and pay out later when fees fall, and simpler Lightning channel factories.",
        tradeoffs: "CTV is deliberately narrow: it commits to one fixed next transaction, is small to review, and cannot form open-ended loops across future spends. Critics worry that activating a narrow primitive first could leave Bitcoin carrying redundant opcodes if a more general covenant arrives later, and some object to covenants altogether out of concern they could be misused to restrict how coins are spent.",
        technical: "Redefines OP_NOP4 (0xb3) to check that the spending transaction matches a 32-byte SHA-256 hash committing to version, locktime, non-empty scriptSigs, input count, sequences, output count, outputs, and the spending input index. Input TXIDs are left out on purpose so a wallet can commit to the spending transaction before the funding transaction is even broadcast. No activation bit is assigned or signaling on mainnet.",
        spec_link: ("BIP-119 Spec", "https://github.com/bitcoin/bips/blob/master/bip-0119.mediawiki"),
        related_link: Some(("Timelocks & Spending Features Chart", "/observatory/chart/timelocks-spending")),
        has_live_tracker: false,
    },
    ConsensusProposal {
        slug: "bip-443",
        bip: "BIP-443",
        title: "OP_CHECKCONTRACTVERIFY (OP_CCV / Vaults)",
        status: "Draft",
        category: "Vaults & Covenants",
        eli5: "Lets a bitcoin output constrain the script and attached data of the next output it creates. That makes it possible to build native cold-storage vaults and multi-step contracts directly in Tapscript. This draft replaced the earlier OP_VAULT proposal (BIP-345, now Closed).",
        enables: "Two-step cold-storage vaults where starting a withdrawal triggers a timelocked delay so the owner can sweep funds to a backup key if a thief initiates it, multi-step shared UTXOs such as Ark and payment pools, and contracts that combine balances from multiple inputs into one output without losing funds.",
        tradeoffs: "Many developers prefer OP_CCV over the closed BIP-345 OP_VAULT draft because one Tapscript opcode covers both vaults and multi-step contracts. The catch is that contracts able to carry state from one transaction to the next are much more expressive than fixed templates like CTV, so reviewers want stronger guarantees around fee-market behavior and miner-extractable value (MEV) before activating it.",
        technical: "Redefines OP_SUCCESS187 (0xbb) in Tapscript to inspect an input's or output's Taproot internal key, script tree Merkle root, and an optional data commitment embedded in the key tweak, while checking that bitcoin amounts are preserved across inputs and outputs. Listed in bitcoin/bips as the proposed replacement for BIP-345 (OP_VAULT). No activation bit is signaling on mainnet.",
        spec_link: ("BIP-443 Spec", "https://github.com/bitcoin/bips/blob/master/bip-0443.mediawiki"),
        related_link: Some(("Taproot Spend Types Chart", "/observatory/chart/taproot-spend-types")),
        has_live_tracker: false,
    },
    ConsensusProposal {
        slug: "bip-347",
        bip: "BIP-347",
        title: "OP_CAT in Tapscript",
        status: "Complete (spec)",
        category: "Scripting & Covenants",
        eli5: "Brings back a small opcode from Bitcoin's 2009 script language that joins two pieces of data on the stack into one. On its own it is simple, but paired with Schnorr signatures it lets scripts inspect transaction fields and verify cryptographic proofs.",
        enables: "Tree signatures, post-quantum hash-based signatures (such as Lamport or Winternitz) inside Tapscript, programmable vaults, bond contracts that penalize a signer for signing two conflicting messages, and verifying zero-knowledge (STARK) proofs for bridges and rollups.",
        tradeoffs: "The code change is about a dozen lines of C++, which appeals to developers who want one small building block instead of several specialized opcodes. Critics point out that OP_CAT can be used to build general multi-step contracts and on-chain applications whose effects on block space and miner incentives are much harder to predict than narrower tools like CTV.",
        technical: "Redefines OP_SUCCESS126 (0x7e) in Tapscript (BIP-342) to pop the top two stack items and push their concatenation. The existing 520-byte stack item cap still applies, preventing the memory-exhaustion bug that led Satoshi Nakamoto to disable OP_CAT in 2010. Under BIP-3, Complete means the written specification is finished, not that it has activated on mainnet.",
        spec_link: ("BIP-347 Spec", "https://github.com/bitcoin/bips/blob/master/bip-0347.mediawiki"),
        related_link: Some(("Taproot Spend Types Chart", "/observatory/chart/taproot-spend-types")),
        has_live_tracker: false,
    },
    ConsensusProposal {
        slug: "txhash-csfs",
        bip: "BIP-348 / BIP-346",
        title: "OP_CHECKSIGFROMSTACK & OP_TXHASH",
        status: "Draft",
        category: "Covenants & Introspection",
        eli5: "Two Tapscript opcodes designed to work together. OP_CHECKSIGFROMSTACK (BIP-348) checks a signature against any message on the stack rather than only the current transaction, and OP_TXHASH (BIP-346) hashes chosen fields of the spending transaction so a script can enforce flexible spending rules.",
        enables: "LN-Symmetry (Eltoo) Lightning channels where newer channel states simply overwrite older ones instead of punishing an accidental old broadcast with loss of the whole balance, oracle-signed contracts that check a third party's signature on external data, flexible vaults, and shared-UTXO designs like Ark when paired with CTV.",
        tradeoffs: "Many covenant researchers like this pair (often combined with CTV) because it gives developers flexible transaction inspection without enabling open-ended string manipulation like OP_CAT. Others think Bitcoin should settle simpler upgrades like BIP-54 or CTV first, and developers still debate exactly which transaction fields OP_TXHASH should expose.",
        technical: "OP_CHECKSIGFROMSTACK (BIP-348) redefines OP_SUCCESS204 (0xcc) in Tapscript to verify a BIP-340 Schnorr signature against a message and x-only public key taken from the stack. OP_TXHASH (BIP-346) redefines OP_SUCCESS189 (0xbd) to compute a tagged hash over selected fields of the spending transaction (such as inputs, outputs, amounts, or locktime). Neither has a signaling bit on mainnet.",
        spec_link: ("BIP-348 Spec", "https://github.com/bitcoin/bips/blob/master/bip-0348.md"),
        related_link: Some(("Timelocks & Spending Features Chart", "/observatory/chart/timelocks-spending")),
        has_live_tracker: false,
    },
    ConsensusProposal {
        slug: "bip-118",
        bip: "BIP-118",
        title: "SIGHASH_ANYPREVOUT (APO)",
        status: "Draft",
        category: "Layer-2 & Lightning",
        eli5: "Adds signature flags for Tapscript that allow a signature to remain valid even when the input transaction it spends changes. That lets a newer off-chain channel update spend on top of any earlier update instead of relying on strict penalty rules.",
        enables: "LN-Symmetry (Eltoo) Lightning channels where restoring an outdated backup cannot cost you your entire channel balance, watchtowers that only need to store the single latest state instead of every historical update, multiparty Lightning channels, and lightweight vaults.",
        tradeoffs: "APO targets Lightning's biggest backup risk with a narrow Tapscript-only change. The main concern is replay risk: if a wallet reuses the same key across two outputs with matching scripts, a signature made for one output could be replayed to spend the other. Some developers also prefer CTV + CSFS (BIP-119 + BIP-348) because that pair can reproduce APO while supporting other covenant uses.",
        technical: "Adds SIGHASH_ANYPREVOUT (0x41) and SIGHASH_ANYPREVOUTANYSCRIPT (0xc1) for Tapscript (BIP-342) script-path spends only. It requires an explicit opt-in public key type in Tapscript so existing Taproot keys cannot be replayed by accident, and Taproot key-path spends are unchanged. No activation bit is signaling on mainnet.",
        spec_link: ("BIP-118 Spec", "https://github.com/bitcoin/bips/blob/master/bip-0118.mediawiki"),
        related_link: Some(("Timelocks & Spending Features Chart", "/observatory/chart/timelocks-spending")),
        has_live_tracker: false,
    },
    ConsensusProposal {
        slug: "bip-441",
        bip: "BIP-441 / BIP-440",
        title: "Great Script Restoration (Tapleaf 0xC2 & Varops)",
        status: "Draft",
        category: "Scripting & VM",
        eli5: "Re-enables Bitcoin's original 2009 script opcodes (such as multiplication, division, bit shifts, and OP_CAT) inside a new Taproot script version, paired with a computation budget that stops slow scripts from bogging down full nodes.",
        enables: "Native math, byte manipulation, and cryptographic checks inside Bitcoin Script without clunky workarounds, while lifting the legacy 32-bit number limit and 520-byte stack item cap inside the new script version.",
        tradeoffs: "Restoring disabled opcodes under one measured runtime budget (BIP-440) avoids adding one-off opcodes with ad-hoc limits every few years. On the other hand, reviving a large set of opcodes and changing how Script meters CPU cost is a much bigger engineering and review job than single-purpose proposals like BIP-54 or CTV.",
        technical: "BIP-441 adds Tapleaf version 0xc2, re-enabling opcodes disabled in Bitcoin v0.3.1, raising the max stack item size from 520 bytes to 4,000,000 bytes (with an 8,000,000-byte total stack cap and 32,768 stack items), and removing 32-bit integer limits. BIP-440 replaces per-opcode limits with a transaction-wide varops budget equal to 10,000 times transaction weight (up to 40 billion varops in a full 4M-WU block). Both are Draft specs with no mainnet signaling.",
        spec_link: ("BIP-441 Spec", "https://github.com/bitcoin/bips/blob/master/bip-0441.mediawiki"),
        related_link: Some(("Taproot Spend Types Chart", "/observatory/chart/taproot-spend-types")),
        has_live_tracker: false,
    },
];
