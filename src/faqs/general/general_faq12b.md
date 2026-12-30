### [What is multisig (multi-signature)?](#what-is-multisig)
<!-- category: Self-Custody -->

A standard Bitcoin address uses **single-signature (single-sig)**: one private key controls the funds. **Multisig (multi-signature)** requires **M-of-N** independent keys to authorize a spend (for example, **2-of-3** means any two of three separate signing devices or key backups must sign before the bitcoin can move).

Why people use multisig:

- **No single point of failure:** Losing or breaking one device does not lose your bitcoin, because the remaining quorum can still spend.
- **Stronger theft resistance:** An attacker who compromises a single seed phrase or device still cannot move funds on their own.
- **Inheritance & team custody:** Keys can be distributed geographically across vaults, trusted family members, or co-signers.

Recovering a multisig wallet requires both M signing keys and the full set of N public keys (typically backed up as a **wallet output descriptor**), because every co-signer's public key is needed to reconstruct the receiving scripts.

On-chain, traditional multisig scripts (`P2SH`, `P2WSH`, or Tapscript `OP_CHECKSIGADD`) reveal their M-of-N spending conditions only when an output is **spent**, while **bare multisig** exposes the keys immediately in the output. Modern **Taproot MuSig2** lets N-of-N signers aggregate their keys into a single Schnorr signature (and can pair with Tapscript fallback paths for M-of-N setups), so a cooperative spend looks identical to a normal single-sig Taproot spend, improving both privacy and fees.

You can watch live revealed multisig spends in the mempool using the `Multisig` X-Ray filter on <a href="/observatory/heartbeat">Heartbeat</a>, or review our <a href="/guides">Self-Custody Guides</a> before deciding whether single-sig or multisig fits your setup.
