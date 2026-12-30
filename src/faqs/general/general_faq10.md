### [Why are there different Bitcoin address formats (`1...`, `3...`, `bc1q...`, `bc1p...`, `sp1q...`)?](#bitcoin-address-formats)
<!-- category: Self-Custody -->

Bitcoin's address formats evolved over time to lower transaction fees, improve error detection, and enable stronger privacy and scripting capabilities. All formats can send to and receive from each other (aside from newer opt-in standards like Silent Payments, which require a supporting sender wallet):

- **`1...` (Legacy / P2PKH):** Bitcoin's original address format. Largest on-chain footprint and highest fees; rarely needed today.
- **`3...` (Script Hash / P2SH):** Used for older multisig setups and wrapped SegWit. Slightly cheaper than `1...` addresses.
- **`bc1q...` (Native SegWit / P2WPKH & P2WSH):** The modern everyday standard. Lower fees, stronger typo detection (Bech32), and universal wallet support.
- **`bc1p...` (Taproot / P2TR):** Introduced in 2021. Uses Bech32m encoding and Schnorr signatures so cooperative key-path spends (such as MuSig2 multisig or mutual Lightning channel closes) look identical on-chain to single-key payments, while unused script conditions stay hidden.
- **`sp1q...` (Silent Payments / BIP-352):** A static, reusable private on-chain address. Whenever someone sends to an `sp1q...` address, their wallet automatically derives a unique, one-time Taproot address on chain so donations or public profiles never suffer from address reuse.

**Best practice:** Use **Native SegWit (`bc1q...`)** or **Taproot (`bc1p...`)** for everyday self-custody, and **never reuse a standard address**. Generating a fresh receiving address for every payment prevents anyone from linking your incoming funds together on the public ledger.

To see how quickly the network is shifting across formats and which script types publish public keys on chain, see <a href="/observatory/chart/address-types-pct">Address Type Share</a>, the <a href="/observatory/charts/post-quantum">Post-Quantum Exposure</a> charts, and the <a href="/observatory/learn/post-quantum">Post-Quantum &amp; SHRINCS Guide</a> on The Observatory.
