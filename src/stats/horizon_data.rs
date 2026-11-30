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

/// Date when all editorial BIP-3 statuses below were last checked against the
/// `bitcoin/bips` repository.
pub const LAST_REVIEWED: &str = "2026-11-30";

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
        eli5: "Fixes four long-standing protocol bugs left over from Bitcoin's early code, including a quirk that lets miners manipulate block timestamps (the timewarp attack) and an edge case that lets a single legacy transaction take minutes for a full node to validate.",
        enables: "Eliminates the timewarp difficulty-manipulation bug, caps worst-case legacy signature hashing so nodes cannot be stalled by pathological blocks, prevents 64-byte transactions that can spoof Merkle tree nodes for lightweight wallets, and closes the remaining duplicate coinbase TXID edge case (BIP-30) permanently.",
        tradeoffs: "Broadly viewed by protocol developers as low-controversy bug fixing rather than a feature addition. Critics mainly question whether bundling four fixes together slows review, whether changing coinbase nLockTime/nSequence breaks older pool firmware or mining ASICs, and whether any rule tightens edge cases used by exotic pre-signed transactions.",
        technical: "Requires every block's coinbase to set nLockTime = height - 1 with a non-final nSequence (anything other than 0xFFFFFFFF), caps non-coinbase legacy sigops at 2,500 per transaction, forbids witness-stripped 64-byte transactions, and constrains retarget-boundary timestamps (epoch start N % 2016 == 0 cannot step back more than 7,200 seconds from block N - 1, and epoch end N % 2016 == 2015 cannot precede block N - 2015). Under BIP-3, status Complete means the specification is complete rather than activated on mainnet; the Live tab tracks miner coinbase compatibility.",
        spec_link: ("BIP-54 Spec", "https://github.com/bitcoin/bips/blob/master/bip-0054.md"),
        related_link: Some(("BIP-30 Duplicate TXIDs in The Archives", "/observatory/archives?category=all#duplicate-txids")),
        has_live_tracker: true,
    },
    ConsensusProposal {
        slug: "bip-119",
        bip: "BIP-119",
        title: "OP_CHECKTEMPLATEVERIFY (CTV)",
        status: "Draft",
        category: "Covenants",
        eli5: "Adds a new script opcode that lets a bitcoin output specify the exact shape of the transaction allowed to spend it next. Instead of only checking who signed, the output can also check where the coins are going.",
        enables: "Non-interactive payment pools (batching many users into one UTXO during fee spikes), simple cold-storage vaults with a time-delayed clawback window, congestion-controlled exchange withdrawals, and cleaner channel factories for Lightning.",
        tradeoffs: "Supporters emphasize that CTV is deliberately narrow, easy to audit, and cannot create recursive loops across unlimited future transactions. Critics argue that a narrow single-purpose covenant may lock Bitcoin into an awkward primitive if a more general design arrives later, while some conservative reviewers worry any covenant capability could eventually be used for regulatory spend restrictions.",
        technical: "Redefines OP_NOP4 (0xb3) to verify that a spending transaction matches a 32-byte SHA-256 template hash committing to transaction version, locktime, non-empty scriptSigs, input count, sequences, output count, outputs, and the spending input index (excluding input TXIDs so transactions remain non-malleable before funding). No version bit is currently assigned or signaling on mainnet.",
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
        eli5: "Lets a bitcoin output constrain the script and embedded data of the next output it creates, enabling native cold-storage vaults and multi-step smart contracts. This proposal superseded the earlier OP_VAULT draft (BIP-345, now Closed).",
        enables: "Two-step cold-storage vaults where an unauthorized spend triggers a timelocked recovery window to sweep funds back to safety, dynamic state machines (such as payment pools and Ark-style shared UTXOs), and batched value aggregation across multiple inputs into one contract output.",
        tradeoffs: "Proponents view OP_CCV as cleaner and more general than the closed BIP-345 OP_VAULT design, covering both vaults and broader covenant use cases with a single Tapscript opcode. Skeptics point out that state-carrying recursive covenants expand Bitcoin's smart-contract surface far beyond simple pre-committed templates like CTV and require deeper analysis of potential MEV or policy interactions.",
        technical: "Redefines OP_SUCCESS187 (0xbb) in Tapscript to inspect an input's or output's Taproot internal key, taptree Merkle root, and optional tweaked data commitment, and to verify amount preservation across inputs and outputs. Listed in bitcoin/bips as the proposed replacement for the closed BIP-345 (OP_VAULT). No activation bit is currently signaling.",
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
        eli5: "Restores a tiny opcode from Bitcoin's original 2009 script language that joins two pieces of data together on the stack. Even though the operation itself is simple, combining it with Schnorr signatures lets scripts inspect transactions and verify cryptographic proofs.",
        enables: "Tree signatures, post-quantum Lamport or Winternitz signature verification inside Tapscript, programmable vaults, non-equivocation bonds, and STARK proof verification for trust-minimized bridges and rollups.",
        tradeoffs: "Supporters highlight that the implementation is roughly a dozen lines of C++ and unlocks broad experimentation without adding heavyweight bespoke opcodes. Skeptics argue that because OP_CAT enables general recursive covenants and MEV-style smart contracts, its second-order economic effects on block space and miner incentives are far harder to bound than narrower proposals like CTV.",
        technical: "Redefines OP_SUCCESS126 (0x7e) in Tapscript (BIP-342) to pop the top two stack elements and push their concatenation, subject to the existing 520-byte stack element limit (which prevents the exponential memory-explosion bug that led Satoshi to disable OP_CAT in 2010). Under BIP-3, status Complete refers to the finished specification rather than mainnet activation.",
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
        eli5: "A pair of composable Tapscript opcodes: OP_CHECKSIGFROMSTACK (BIP-348) verifies a signature against an arbitrary message rather than only the current transaction, while OP_TXHASH (BIP-346) hashes selected fields of the spending transaction so scripts can enforce flexible spending rules.",
        enables: "Delegated spending (LN-Symmetry / Eltoo-style Lightning channels without toxic penalty state), flexible vaults, atomic swaps with oracle attestations, and cleaner Ark or payment-pool constructions when paired with CTV.",
        tradeoffs: "Proponents view the pair (often discussed alongside CTV) as a clean, modular middle ground between narrow templates and fully general script concatenation. Opponents raise concerns about expanding the Tapscript design surface before simpler upgrades like CTV or BIP-54 are settled, and debate exact sighash field-selection semantics.",
        technical: "OP_CHECKSIGFROMSTACK (BIP-348) redefines OP_SUCCESS204 (0xcc) in Tapscript to verify a BIP-340 Schnorr signature over an arbitrary stack message and x-only public key. OP_TXHASH (BIP-346) redefines OP_SUCCESS189 to compute a tagged hash over caller-selected transaction fields (inputs, outputs, amounts, locktime) for generalized transaction introspection. Neither has an active signaling bit on mainnet.",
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
        eli5: "Adds new signature hash flags for Tapscript that let a signature stay valid even if the transaction's input reference changes. That allows newer off-chain channel states to cleanly overwrite older ones without risky penalty mechanisms.",
        enables: "LN-Symmetry (Eltoo) Lightning channels where accidentally broadcasting an old state cannot cost you your entire channel balance, simpler watchtowers with constant O(1) storage, multiparty Lightning channels, and lightweight vaults.",
        tradeoffs: "Supporters note that APO solves Lightning's biggest backup hazard (toxic penalty state) with a targeted Tapscript-only sighash extension. Critics caution that rebindable signatures introduce replay risk if wallets mishandle keys, and argue that pairing CTV + CSFS (BIP-119 + BIP-348) can emulate APO while also supporting broader covenant use cases.",
        technical: "Introduces SIGHASH_ANYPREVOUT (0x41) and SIGHASH_ANYPREVOUTANYSCRIPT (0xc1) for Tapscript (BIP-342) script-path spends only, using a new Tapscript public key type so existing Taproot keys cannot be accidentally replayed. Key-path spends are unaffected. No activation bit is currently signaling on mainnet.",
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
        eli5: "Restores Bitcoin's original 2009 script opcodes (such as multiplication, division, bit shifts, and OP_CAT) inside a brand-new Taproot script version, paired with a unified execution-cost budget that prevents slow denial-of-service scripts.",
        enables: "Expressive on-chain arithmetic, byte manipulation, and cryptographic verification inside Tapscript without workarounds, removing the legacy 32-bit integer cap and 520-byte stack item cap inside the new leaf version.",
        tradeoffs: "Supporters argue that restoring disabled opcodes under a principled, benchmarked runtime budget (BIP-440 varops) is cleaner and safer than patching Script piecemeal with one-off opcodes. Skeptics view the scope as large and complex compared to narrower upgrades like BIP-54 or CTV, raising audit and consensus-implementation costs.",
        technical: "BIP-441 defines a new Tapleaf version (0xc2) that re-enables disabled pre-0.3.1 opcodes, lifts the stack item cap from 520 bytes to 4,000,000 bytes (with an 8,000,000-byte total stack limit and 32,768 stack items), and removes 32-bit numeric limits. BIP-440 replaces ad-hoc limits with a generalized varops budget scaled to transaction weight (up to 40 billion varops per full 4M-WU block). Both are Draft specifications with no mainnet signaling.",
        spec_link: ("BIP-441 Spec", "https://github.com/bitcoin/bips/blob/master/bip-0441.mediawiki"),
        related_link: Some(("Taproot Spend Types Chart", "/observatory/chart/taproot-spend-types")),
        has_live_tracker: false,
    },
    ConsensusProposal {
        slug: "bip-360",
        bip: "BIP-360",
        title: "Pay-to-Merkle-Root (P2MR)",
        status: "Draft",
        category: "Post-Quantum Preparedness",
        eli5: "Introduces a Taproot-like output type (SegWit v2) that commits only to a script tree hash and removes the exposed top-level elliptic-curve key path. Coins stored in P2MR outputs keep Tapscript capabilities without publishing a raw public key on chain before spending.",
        enables: "Hash-protected Tapscript outputs immune to long-exposure public-key attacks (matching the hash protection of P2WSH while keeping Taproot's script-tree privacy), plus a clean migration landing pad for future post-quantum signature opcodes inside Tapscript.",
        tradeoffs: "Supporters view P2MR as a practical, conservative first step because it uses well-understood SHA-256 commitments without rushing into immature post-quantum signature schemes whose signatures are kilobytes large. Skeptics point out that P2MR alone does not protect coins during the short window while a spending transaction sits in the mempool, and increases witness size compared to Taproot key-path spends (by 37 + 32*m bytes for a tree of depth m).",
        technical: "Defines SegWit version 2 (OP_2 <32-byte Merkle root>, Bech32m bc1z... addresses) committing directly to the Taproot script tree Merkle root rather than a tweaked x-only public key. Spending always uses a script-path control block of 1 + 32*m bytes (omitting Taproot's 32-byte internal key), keeping public keys behind SHA-256 until spend time. Pair this with the Post-Quantum charts to measure how much unspent BTC sits in key-exposed types (P2PK, P2TR, bare multisig).",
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
        eli5: "A two-phase roadmap for retiring quantum-vulnerable ECDSA and Schnorr outputs after a post-quantum signature scheme is deployed, combining a ban on sending to legacy addresses with a multi-year deadline after which unmigrated coins require a quantum-safe recovery proof.",
        enables: "Gives users, exchanges, and custodians a predictable migration timeline (Phase A disallowing new sends to vulnerable scripts, followed five years later by Phase B encumbering legacy spends with a quantum-safe rescue protocol) aimed at preventing mass theft of dormant exposed coins.",
        tradeoffs: "Proponents argue that without a hard sunset, millions of exposed BTC (including lost early P2PK coins) could be stolen by a future quantum attacker and destabilize the market. Critics strongly oppose freezing or restricting spendability of existing keys on principle, warning that setting a precedent to invalidate dormant UTXOs undermines Bitcoin's core property-rights guarantee and could lock out legitimate long-term cold-storage holders.",
        technical: "Informational BIP depending on a future post-quantum signature soft fork. Phase A makes outputs paying quantum-vulnerable scripts invalid to create; Phase B triggers at a pre-announced flag day five years after activation, restricting raw ECDSA/Schnorr spends in favor of a quantum-safe rescue mechanism. No activation schedule or consensus code is deployed.",
        spec_link: ("BIP-361 Draft", "https://github.com/bitcoin/bips/blob/master/bip-0361.mediawiki"),
        related_link: Some(("Post-Quantum Exposure Charts", "/observatory/charts/post-quantum")),
        has_live_tracker: false,
    },
];
