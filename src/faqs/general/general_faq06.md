### [What's a Bitcoin wallet?](#what-is-a-bitcoin-wallet)
<!-- category: Self-Custody -->

People use the word "wallet" to describe a few different things, which can make self-custody confusing at first. Contrary to a common misconception, nothing holds actual bitcoins inside it; your bitcoin lives on the public Bitcoin ledger. What you actually control is a stack of three distinct pieces:

1. **Seed Phrase (12 or 24 words / Master Private Key):** This is the root secret that represents true ownership of your bitcoin. Anyone with these words controls the funds, and as long as you safeguard them offline, no lost phone or broken device can lock you out.
2. **Signing Device:** The device that holds your private keys and signs transactions without exposing those keys. At higher security levels, this is a dedicated offline hardware signing device (rather than your everyday phone or computer).
3. **Wallet Software / Coordinator (e.g., Sparrow, Cove, Nunchuk):** The application that talks to the Bitcoin network (ideally your own node), tracks your addresses, balance, and UTXOs, and builds unsigned transactions for your signing device to approve.

On a basic mobile wallet, steps 2 and 3 live inside the same app for convenience. As your stack grows, separating your offline signing device from your coordinator software (such as pairing a hardware signer with **Sparrow**) is what gives you real security.

See the <a href="/guides">wallet guides</a> for walkthroughs (Basic mobile and desktop guides are live; hardware and multisig guides are currently under maintenance).
