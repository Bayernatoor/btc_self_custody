### [What are transaction packages, TRUC (v3), and Pay-to-Anchor (P2A)?](#package-relay-truc-p2a)
<!-- category: How It Works -->

When an unconfirmed transaction ("child") spends an output created by another unconfirmed transaction ("parent"), the two form a **transaction package**. Miners cannot include the child in a block without also confirming all of its unconfirmed ancestors first, so miners evaluate packages by their **combined effective fee rate** (the mechanism behind **CPFP**).

Bitcoin Core (v28 and v29) introduced three coordinated relay upgrades to make fee bumping far more reliable, especially for Lightning channels and Layer 2 vaults:

- **1P1C Package Relay:** Historically, a `0-sat` or below-minimum-fee parent was rejected by nodes before they ever saw the high-fee child trying to rescue it. **1-Parent-1-Child (1P1C)** relay lets nodes evaluate and accept a low-fee (even `0-fee`) parent together with its paying child as one unit.
- **v3 / TRUC Transactions (BIP-431):** *Topologically Restricted Until Confirmation* (`version = 3`) transactions opt into strict mempool rules: at most one unconfirmed parent **or** one unconfirmed child (keeping packages to at most 2 transactions total), a `10,000 vB` parent size limit, and a tight `1,000 vB` child limit. This prevents **mempool pinning**, where a counterparty attaches massive low-fee junk descendants to block a time-sensitive fee bump.
- **Pay-to-Anchor (`P2A`):** A tiny, standardized keyless output (`OP_1 0x4e73`, a 4-byte script) that anyone can spend with an empty witness solely to attach a CPFP fee-bumping child. Combined with `v3 / TRUC` and `1P1C`, protocols can pre-sign `0-fee` commitment transactions and pay exact market fees only at broadcast time.

You can spotlight live `Packages`, `1P1C (0-fee)`, `CPFP Boost`, `v3 / TRUC`, and `P2A` transactions in real time on <a href="/observatory/heartbeat">Heartbeat</a>, and click any package brick to inspect its full ancestor/descendant lineage tree.
