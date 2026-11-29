### [How does Bitcoin's 21 million supply cap work?](#21-million-supply-cap)
<!-- category: Basics -->

New bitcoin enters circulation only through the **block subsidy** paid to miners who find a valid block. Every **210,000 blocks** (roughly every four years), that subsidy is cut in half in an event called the **halving**:

- **2009 (Block 0):** 50 BTC per block
- **2012 (Block 210,000):** 25 BTC per block
- **2016 (Block 420,000):** 12.5 BTC per block
- **2020 (Block 630,000):** 6.25 BTC per block
- **2024 (Block 840,000):** 3.125 BTC per block

Because Bitcoin uses integer arithmetic denominated in satoshis (1 BTC = 100,000,000 sats), halving the subsidy 33 times eventually rounds the block subsidy down to zero around the year 2140. Summing every halving era produces a hard ceiling just under **21,000,000 BTC** (more than 95% has already been issued).

No central committee enforces this limit. Every independent Bitcoin full node verifies the coinbase reward of every block against the consensus schedule and automatically rejects any block that creates even a single extra satoshi. You can track the live issuance and next halving countdown on <a href="/observatory">The Observatory</a>.
