### [What is a UTXO, and why does UTXO management matter?](#utxo-management)
<!-- category: Self-Custody -->

**UTXO** stands for **Unspent Transaction Output**. Bitcoin does not work like a bank account with a single running balance; it works like physical bills and coins in a leather wallet. Every time you receive bitcoin, you receive a discrete "coin" (a UTXO) of that exact amount.

If you withdraw $25 of bitcoin from an exchange every week for two years, you do not have one $2,600 coin. You have **104 separate $25 UTXOs**.

Why does that matter? Because Bitcoin transaction fees depend on the **data size** of your transaction (in virtual bytes), not its dollar value, and every UTXO you spend adds input bytes to the transaction. Spending 100 tiny UTXOs during a high-fee period can cost dozens of times more in fees than spending a single consolidated UTXO, and very small UTXOs can even become temporarily uneconomical to spend ("dust").

**Simple UTXO habits:**
- **Batch your withdrawals:** If you buy small amounts regularly (DCA), consider letting funds accumulate to a sensible threshold (e.g. a few hundred thousand satoshis or more) before withdrawing on chain, or use Lightning for small amounts.
- **Consolidate during low fees:** When network fees are calm (check <a href="/observatory">The Observatory</a>), you can send multiple small UTXOs to a fresh address in your own wallet in one transaction, combining them into one clean, inexpensive-to-spend UTXO.
- **Mind privacy when consolidating:** Combining UTXOs in one transaction publicly links them on chain as belonging to the same owner, so avoid merging KYC and non-KYC coins together.
