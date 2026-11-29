### [What are transaction fees?](#what-are-transaction-fees)
<!-- category: How It Works -->

The Bitcoin network is secured by miners, who are compensated with transaction fees (alongside the block subsidy) to include
transactions in blocks. Each Bitcoin block has a strict weight limit (**4,000,000 weight units**, or **1,000,000 virtual bytes**), creating an open fee market based
on demand for block space. When demand spikes, the fee rate needed for fast confirmation rises; when demand is quiet, fees can fall to 1 sat/vB or less.

Most modern wallets estimate an appropriate fee rate based on how quickly you want confirmation. You can also check current fee rates directly on <a href="/observatory">The Observatory</a> or a <a href="https://mempool.space" target="_blank" rel="noopener noreferrer">block explorer</a> before sending.

Crucially, **fees are determined by a transaction's data size in virtual bytes (`vB`), not its bitcoin or dollar value**. Sending $1,000,000 from a single UTXO costs the exact same fee as sending $10 from a single UTXO, while spending dozens of tiny UTXOs costs much more because each input adds bytes to the transaction.

For a deeper technical dive into Bitcoin fees and transactions, see <a href="https://www.amazon.com/Mastering-Bitcoin-Programming-Open-Blockchain/dp/1098150090/ref=sr_1_1?keywords=mastering+bitcoin+3rd+edition&sr=8-1" target="_blank" rel="noopener noreferrer">Mastering Bitcoin</a> by Andreas Antonopoulos & David Harding.
