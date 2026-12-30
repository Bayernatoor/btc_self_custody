### [What's a Bitcoin mempool?](#what-is-a-bitcoin-mempool)
<!-- category: How It Works -->

A **bitcoin mempool** (memory pool) is a temporary waiting area for unconfirmed transactions on the Bitcoin network.
Every node participating in the network maintains its own mempool, storing valid unconfirmed transactions in memory until
they are confirmed by a miner and included in a block.

You can visualize a mempool like a waiting room at a busy dentist's office. You check in at reception (broadcast a transaction) and take a seat. However,
this dentist prioritizes patients based on the fee rate they are willing to pay. The higher the fee rate, the sooner you get called into the chair; the lower the fee rate, the longer you wait. In Bitcoin, miners construct block templates by selecting the highest fee-rate transactions first (measured in satoshis per virtual byte, or `sat/vB`) to maximize their revenue within each block's weight limit.

Mempool backlog size is measured in **virtual megabytes (`vMB`)**. Because each block holds roughly **1 vMB** of transactions, a `15 vMB` mempool represents roughly 15 blocks of waiting demand. Each node also enforces a local RAM cap (`maxmempool`, 300 MB by default in Bitcoin Core): if the queue fills that memory limit, the node evicts the lowest fee-rate transactions and raises its **minimum relay fee (`mempoolminfee`)** until demand subsides.

You can watch transactions arriving in the mempool and getting mined into blocks in real time on <a href="/observatory/heartbeat">Heartbeat</a> or <a href="https://mempool.space/" target="_blank" rel="noopener noreferrer">mempool.space</a>.
