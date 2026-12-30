### [What is a Bitcoin transaction?](#what-is-a-bitcoin-transaction)
<!-- category: How It Works -->

Simply put, a Bitcoin transaction represents the transfer of value between one or more participants on the Bitcoin network.

A Bitcoin transaction consists of one or more **inputs** (existing coins being spent) and one or more **outputs** (new coins being created). Every spendable output remains an ***Unspent Transaction Output*** (**UTXO**) until a later transaction consumes it (provably unspendable `OP_RETURN` data outputs never enter this set). The collection of all UTXOs is called the UTXO set, which can be independently verified by anyone running a Bitcoin node and accounts for every spendable satoshi in circulation.

UTXOs are indivisible: to spend part of a UTXO, you consume the entire UTXO as an input and create new outputs for the recipient and your leftover change. You can also combine multiple UTXOs into a single output, or split one UTXO into many recipients in one transaction.

**For instance**, imagine your friend wants to send you 0.00158955 BTC (158,955 satoshis), and has a single UTXO of 0.002 BTC (200,000 satoshis) in their wallet.
The transaction consumes that 1 input (200,000 sats) and creates **2 new outputs**: 158,955 satoshis sent to your address, and 40,545 satoshis sent back to a fresh **change address** your friend controls. The remaining **500 satoshis** (`inputs - outputs`) is not an output of its own; it is left implicit as the **miner fee**, which the winning miner claims in the block's coinbase transaction.

You can watch live transactions arrive in the mempool and inspect their inputs, outputs, and witness breakdown on <a href="/observatory/heartbeat">Heartbeat</a>, or track long-term net UTXO set growth on the <a href="/observatory/chart/utxo-growth">UTXO Growth Rate</a> chart.
