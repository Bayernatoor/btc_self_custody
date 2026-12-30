### [What is a block, block height, and block weight?](#blocks-and-weight)
<!-- category: How It Works -->

A **block** is a batch of valid Bitcoin transactions permanently linked to the previous block by its cryptographic hash. Every block begins with a special **coinbase transaction** that pays the mining reward (the block subsidy plus all transaction fees in that block) to the winning miner.

**Block height** is simply the block's sequential number in the chain, starting from **Genesis block `#0`** mined on January 3, 2009. Saying a transaction confirmed at height `#900,000` means 900,000 blocks sit beneath it.

Every block is capped by a strict consensus limit of **4,000,000 weight units (4 MWU)**, introduced with SegWit in 2017:

- **Base transaction data** (inputs, outputs, header) counts as **4 weight units per byte**.
- **Witness data** (SegWit and Taproot signatures or scripts) counts as **1 weight unit per byte** (a 75% weight discount).
- **Virtual bytes (`vB`)** equal `ceil(weight / 4)` (weight divided by 4, rounded up), so a full block holds **1,000,000 vB (1 vMB)**.

Because witness bytes weigh a quarter as much as base bytes, a witness-heavy block can exceed 1 MB of raw serialized bytes on disk (approaching ~4 MB in extreme cases) while still staying within the 4 MWU consensus limit. On the Observatory, **% full** measures how much of that 4,000,000 WU limit a block used.
