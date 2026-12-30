### [What is a seed phrase (12/24 words) and how should I back it up?](#seed-phrase-backup)
<!-- category: Self-Custody -->

A **seed phrase** (also called a recovery phrase or BIP-39 mnemonic) is a list of **12 or 24 ordinary English words** that encodes your wallet's root entropy (128 or 256 bits plus a checksum). Combined with an optional passphrase, it derives your master seed, from which any compatible Bitcoin wallet can deterministically regenerate every private key and address in your wallet.

Because anyone who sees those words can take your bitcoin immediately, treat your seed phrase like raw cash or gold:

- **Keep it strictly offline:** Write it down with pen on archival paper, or stamp/engrave it onto stainless steel or titanium for fire and water resistance.
- **Never store it digitally:** Do not take a photo, screenshot, cloud note, password manager entry, or email of your words. Never type your hardware wallet's seed phrase into a website or general-purpose computer.
- **Verify your backup:** Before sending meaningful funds, double-check every word and its exact order. Many hardware wallets let you run a backup verification check directly on the device.
- **Optional BIP-39 passphrase:** Advanced users can add an extra secret word or sentence (sometimes called the "25th word") on top of the seed phrase. It creates a completely separate hidden wallet, protecting your funds even if someone finds the written words, but losing the passphrase means losing access permanently, so back it up separately and carefully.
