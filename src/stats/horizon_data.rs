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
pub const LAST_REVIEWED: &str = "2026-12-30";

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
        bip: "Waystone (#3789)",
        title: "Waystone: Bitcoin Cryptography Upgrade (P2MR + P-521 Schnorr + SHRINCS)",
        status: "Pre-BIP (Delving)",
        category: "Post-Quantum Preparedness",
        eli5: "Revised cryptography upgrade proposal published on Dec 17, 2026 by Pieter Wuille and co-authors, evolving the earlier 10-developer Delving #3338 design. Based on community feedback, Waystone drops the mandatory Tripwire and forced SHRINCS backup leaf, consolidating script leaves into a single BIP-342-like P2MR leaf type with CHECKSIGMUX-style key prefixes for P-521 Schnorr, BIP-363 SHRINCS, and explicit hybrids (optionally adding BIP-340 secp256k1, while excluding standalone secp256k1 and ECDSA).",
        enables: "Gives wallets both a compact classical bridge (secp521r1 / P-521 Schnorr: 66-byte pubkeys, 131-byte signatures, adapted BIP-32 HD xpubs) and quantum-resistant SHA-256 signatures (BIP-363 SHRINCS: 548-byte stateful fast path, 5,777-byte stateless fallback) under one unified leaf type. Explicit non-malleable hybrids let SHRINCS cover the P-521 signature and let any of the 3 base choices add secp256k1 for additive security, while making every bc1z... address signal protection beyond standalone 256-bit ECC.",
        tradeoffs: "Dropping the mandatory Tripwire removed the biggest consensus blocker from #3338 (deferring opt-in disabling such as a separate leaf, Miner Lockdown, or SCRAM to potential future work). After Hashstone also added P-521 on Dec 19, supporters argue Waystone's ban on standalone secp256k1 and 6 explicit prefixed key types keep bc1z... meaningfully above 256-bit ECC and prevent hybrid malleability. Critics argue banning standalone secp256k1 sacrifices spend-time optionality and keeps L2s and wallets on Taproot longer (noting a wallet could still emulate standalone k1 with a dummy P-521 key), while Tripwire supporters note that without a forced SHRINCS leaf, bc1z... no longer guarantees quantum resistance.",
        technical: "Uses BIP-360 P2MR (SegWit v2, bc1z...) with a single BIP-342-like script leaf type (OP_CHECKSIG, OP_CHECKSIGVERIFY, OP_CHECKSIGADD) and adjusted stack size limits only for specific opcodes. Every public key carries a CHECKSIGMUX-style prefix byte selecting from 6 key types: (1) P-521 Schnorr (66 B pk / 131 B sig), (2) BIP-363 SHRINCS (48 B pk / 548 to 4,615 B stateful or 5,777 B stateless), (3) P-521 + SHRINCS hybrid (SHRINCS covers the P-521 sig for non-malleability), plus (4-6) each combined with BIP-340 secp256k1. Excludes standalone secp256k1, ECDSA, and Tripwire. Pre-BIP design; no mainnet signaling.",
        spec_link: ("Waystone (Delving #3789)", "https://delvingbitcoin.org/t/waystone-bitcoin-cryptography-upgrade-proposal/3789"),
        related_link: Some(("Interactive SHRINCS & PQ Guide", "/observatory/learn/post-quantum")),
        has_live_tracker: false,
    },
    ConsensusProposal {
        slug: "hashstone",
        bip: "Hashstone (#3835)",
        title: "Hashstone: Hashcover + P-521 (P2MR + 521r + SHRINCS)",
        status: "Pre-BIP (Draft BIPs & Impls)",
        category: "Post-Quantum Preparedness",
        eli5: "Published on Dec 19, 2026 by James O'Beirne, Brandon Black, Jon Atack, Francis Pouliot, Ben Carman, Evan Kaloudis, and co-authors, superseding earlier curve-free Hashcover. Refined in Dec 22–28 BIP drafts to combine BIP-360 P2MR, BIP-363 SHRINCS, and Schnorr-based NIST P-521 (521r) inside Tapscript leaf version 0xc2 with zero new opcodes while preserving standalone secp256k1.",
        enables: "Gives users and wallets full spend-time optionality inside P2MR (and P2TR leaf 0xc2): spend cheaply with standalone secp256k1 (64 B Schnorr, MuSig2, FROST, existing BIP-32 hardware wallets) today, or transition to P-521 Schnorr (66 B pk / 132 B sig) or quantum-resistant SHRINCS (548 B stateful / 5,777 B stateless) leaves without a mandatory disabling trigger or new opcodes.",
        tradeoffs: "Supporters note that adding P-521 addressed the main throughput objection to earlier Hashcover (~20x smaller than stateless SHRINCS during migration), and pivoting from 0xc0 + OP_CHECKSHRINCS* to leaf version 0xc2 (Dec 22–28) left existing Tapscript 0xc0 untouched while eliminating new opcodes. Critics (including Waystone contributors Matt Corallo and Pieter Wuille) argue that allowing standalone secp256k1 undermines bc1z... as a clear post-256-bit security floor, that spend-time optionality relies on fragile pubkey secrecy (vulnerable to xpub or cosigner leaks), and that Script-composed hybrids lack Waystone's native non-malleability.",
        technical: "Combines BIP-360 Pay-to-Merkle-Root (P2MR) with Tapscript leaf version 0xc2 (bip-tapscript-c2, applying to both P2MR and P2TR while leaving 0xc0 unchanged) and bip-p521-schnorr (libp521/v4 packed66 + SHAKE256). Adds zero new opcodes: OP_CHECKSIG / CHECKSIGVERIFY / CHECKSIGADD dispatch by public-key byte length (32 B = BIP-340 secp256k1, 48 B = BIP-363 SHRINCS with 250/1,000 sigops charges, 66 B = P-521 with 132 B sig), with a 6,000-byte stack element limit (5,778 B witness relay policy). Leaf version 0xc2 is also used by BIP-441 and the CHECKSIGMUX draft under different rules; only one proposal can claim 0xc2 if multiple advance. Draft BIPs and 200 test vectors in bitcoin-hashstone/bips#4; implementations in bitcoin-hashstone/bitcoin (hashstone branch), rbitcoin, libsecp521r1, and libbitcoin-system#2278. No mainnet activation bit is assigned.",
        spec_link: ("Hashstone Spec (hashstone.org)", "https://hashstone.org/"),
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
        technical: "BIP-441 adds Tapleaf version 0xc2, re-enabling opcodes disabled in Bitcoin v0.3.1, raising the max stack item size from 520 bytes to 4,000,000 bytes (with an 8,000,000-byte total stack cap and 32,768 stack items), and removing 32-bit integer limits. Leaf version 0xc2 is also used by Hashstone and the CHECKSIGMUX draft under different rules; only one proposal can claim 0xc2 if multiple advance. BIP-440 replaces per-opcode limits with a transaction-wide varops budget equal to 10,000 times transaction weight (up to 40 billion varops in a full 4M-WU block). Both are Draft specs with no mainnet signaling.",
        spec_link: ("BIP-441 Spec", "https://github.com/bitcoin/bips/blob/master/bip-0441.mediawiki"),
        related_link: Some(("Taproot Spend Types Chart", "/observatory/chart/taproot-spend-types")),
        has_live_tracker: false,
    },
];
