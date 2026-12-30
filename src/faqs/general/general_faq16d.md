### [What is the difference between consensus rules and mempool policy (`IsStandard`)?](#consensus-vs-policy)
<!-- category: How It Works -->

Bitcoin separates **consensus rules** (strict, network-wide rules every block must obey) from **mempool relay policy** (stricter local defaults a node uses to decide which unconfirmed transactions to relay).

- **Consensus rules:** Enforced identically by every full node on every mined block, including the 21 million supply schedule, valid cryptographic signatures, the `4,000,000` weight-unit block cap, and double-spend prevention. Breaking any consensus rule makes a block invalid and rejected by the network.
- **Mempool relay (standardness) policy:** Stricter local filters in Bitcoin Core (enforced across standardness checks, witness limits, script verification flags, and minimum relay fees) that protect nodes from denial-of-service attacks, bound script validation cost, and keep upgrade hooks unused until future soft forks define them. Nodes do not relay unconfirmed transactions that fail these checks, even though they remain valid under consensus.

Because relay policy is stricter than consensus, a **non-standard** transaction can still be confirmed on-chain if a mining pool accepts it directly out-of-band or runs custom mempool settings. Common non-standard triggers include:

- **Reserved soft-fork hooks:** Taproot witness annexes (a final item starting with `0x50` in a multi-item witness), unknown Tapleaf versions (other than `0xc0`), `OP_SUCCESSx` opcodes, or spends of undefined SegWit versions (`v2`–`v16`).
- **Size and script caps:** Transactions over `400,000 WU` (`100 kvB`), or over `10,000 vB` for v3 TRUC transactions; stripped size under `65 bytes` (preventing Merkle-tree leaf/node ambiguity); bare multisig outputs with more than 3 public keys; oversized P2WSH witness scripts (`> 3,600 B`); or legacy `scriptSig` exceeding `1,650 B` or using non-push opcodes.
- **Zero-fee out-of-band spends:** Standalone `0-fee` transactions mined directly without a CPFP child sponsor.

You can browse confirmed non-standard transactions and inspect the exact policy rule each triggered in <a href="/observatory/lookout?type=non_standard&window=all">The Lookout</a>.
