### [What are Bitcoin private/public keys?](#what-are-bitcoin-private-public-keys)
<!-- category: Self-Custody -->

Bitcoin private and public keys are essential cryptographic components in the Bitcoin network.

**Private Key:** A secret value (usually backed up as a 12- or 24-word recovery phrase) known only to the owner.
It grants full authority to spend the associated bitcoin by producing digital signatures. A private key is mathematically linked to its public key and must never be shared.

**Public Key:** Derived one-way from the private key, the public key is used to generate Bitcoin addresses for receiving funds.
While public keys and addresses can be shared to receive bitcoin, it is mathematically infeasible to reverse-engineer the private key from them.

In short, the private key signs transactions to prove ownership, while the public key allows anyone on the network to verify that signature without ever seeing the secret.
