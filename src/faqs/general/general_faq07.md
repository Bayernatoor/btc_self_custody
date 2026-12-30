### [What are Bitcoin private/public keys?](#what-are-bitcoin-private-public-keys)
<!-- category: Self-Custody -->

Bitcoin ownership is enforced through public-key cryptography using paired **private** and **public** keys.

**Private Key:** A secret 256-bit number that authorizes spending bitcoin locked to its matching public key by producing a valid digital signature. Modern wallets derive all of your private keys deterministically from a single 12- or 24-word recovery phrase (BIP-39 and BIP-32), so you only need to back up that root secret once and never share it.

**Public Key:** Derived one-way from a private key using elliptic-curve multiplication on `secp256k1`. Bitcoin addresses are encoded from public keys (or hashes of public keys and scripts) so you can receive funds safely. Reversing a public key back to its private key is infeasible with classical computers.

The private key signs transactions to prove authority to spend, while the public key lets any node on the network verify that signature without ever seeing the secret.
