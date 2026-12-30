### [What are Bitcoin timelocks (`nLockTime`, CLTV, and CSV)?](#what-are-timelocks)
<!-- category: How It Works -->

A **timelock** restricts when a Bitcoin transaction or coin output can be confirmed on-chain, measured either by **block height** or by **UNIX timestamp** (using the chain's Median Time Past, or MTP).

Bitcoin supports three main timelock layers:

- **Transaction-level `nLockTime`:** A field on every transaction specifying a block height (values under `500,000,000`) or UNIX timestamp (`500,000,000` and above) that the chain must pass before the transaction can be mined. A height lock of `N` first allows confirmation in block `N + 1`, and a time lock requires Median Time Past to exceed the value. It is enforced only when at least one input has `nSequence < 0xFFFFFFFF`. Modern wallets routinely set `nLockTime` to the current tip height to discourage **fee sniping** (re-mining the tip to steal high-fee transactions).
- **Absolute script timelocks (`OP_CHECKLOCKTIMEVERIFY` / CLTV, BIP-65):** Locks a specific UTXO inside its spending script until an absolute block height or timestamp passes (enforced by checking the spending transaction's `nLockTime`). Commonly used for vaults, inheritance plans, and savings locks.
- **Relative script timelocks (`OP_CHECKSEQUENCEVERIFY` / CSV, BIP-68 & BIP-112):** Locks a UTXO for a relative number of blocks or 512-second intervals *after* confirmation (enforced via BIP-68 input `nSequence` rules on version 2+ transactions). CSV is a core building block of **Lightning Network** payment channels and dispute windows.

You can track `nLockTime` and BIP-68 relative timelock usage across any time range in <a href="/observatory/logbook">The Logbook</a> or inspect a transaction's exact locktime field in **Transaction Anatomy**.
