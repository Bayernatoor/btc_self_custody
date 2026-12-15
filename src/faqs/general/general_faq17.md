### [How does Bitcoin mining work?](#how-does-bitcoin-mining-work)
<!-- category: How It Works -->

Bitcoin mining involves individuals and businesses around the world using specialized computers (ASICs) and electricity to secure the Bitcoin network.
Miners assemble valid pending transactions into candidate blocks and compete to find a cryptographic hash below the network's current target, a process known as **Proof of Work**.
When a miner finds a valid solution, they broadcast the new block to the network and earn the transaction fees plus the current <a href="https://en.bitcoin.it/wiki/Controlled_supply" target="_blank" rel="noopener noreferrer">block subsidy</a>.

The protocol targets an average block interval of **10 minutes**, though individual blocks arrive randomly. Every **2,016 blocks** (roughly every two weeks),
every node independently recalculates the mining difficulty: if blocks arrived faster than 10 minutes on average, difficulty increases; if slower, difficulty decreases. This automatic **difficulty adjustment** keeps Bitcoin's issuance schedule predictable no matter how much mining hardware joins or leaves the network.

Explore live pool distribution, hashrate, and historical retargets on the <a href="/observatory/charts/mining">Mining Charts</a> and <a href="/observatory/chart/diff-adjustment">Difficulty Adjustment</a> pages.
