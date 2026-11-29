### [What happens if I lose my device or my wallet company shuts down?](#lost-device-wallet-company)
<!-- category: Self-Custody -->

Your bitcoin is **not stored inside your phone, computer, or signing device**, and it does not depend on any hardware or software company staying in business. Your balance lives on the Bitcoin network itself; your device only holds the keys to spend it.

Because modern open-source Bitcoin tools follow shared open standards (such as **BIP-39** seed phrases, **BIP-32/84/86** derivation paths, and **output descriptors**), recovering from a lost, broken, or discontinued device is straightforward:

1. **Get a replacement signing device (or mobile wallet app):** For cold storage, pick up any standards-compliant open-source hardware signing device (even from a completely different vendor). For a basic hot setup, install an open-source mobile wallet app such as Cove, Nunchuk, or Bull Bitcoin.
2. **Restore your seed phrase onto the signing device:** Enter your 12- or 24-word recovery phrase directly onto the new signing device (plus your BIP-39 passphrase, if you used one). Keep cold-storage seed phrases off internet-connected computers; do not type them directly into desktop coordinator software.
3. **Connect to coordinator software (e.g., Sparrow):** Pair your restored signing device with any open-source coordinator (and import your wallet descriptor backup if using multisig). The coordinator re-derives the exact same addresses and restores full visibility and control of your bitcoin.

If your device was lost or stolen (rather than destroyed), sweep your funds to a brand-new seed phrase right away if there is any chance the PIN could be guessed.
