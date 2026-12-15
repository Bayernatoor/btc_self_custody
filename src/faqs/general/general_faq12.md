### [Why should I run my own Bitcoin node?](#why-run-a-node)
<!-- category: Self-Custody -->

A **Bitcoin full node** is a computer running Bitcoin software (such as Bitcoin Core) that independently downloads and validates every block and transaction against Bitcoin's consensus rules. You do not need expensive mining hardware to run a node; a modest mini-PC or old laptop with a 2 TB SSD is plenty.

Running your own node and connecting your wallet to it solves two problems at once:

1. **Zero trust verification:** Without your own node, your wallet has to ask someone else's server whether you actually got paid and whether the rules (like the 21 million cap) are being followed. Your own node verifies every single satoshi locally instead of taking a third party's word for it.
2. **Financial privacy:** When a wallet connects to a public server, that server sees all of your addresses, your total balance, when you check your wallet, and your IP address. Pointing your wallet at your own node keeps your addresses and balance completely private.

Even if you start with a simple mobile wallet today, connecting your desktop or hardware wallet to your own node is one of the highest-impact upgrades you can make on your self-custody journey. Every on-chain chart and live reading in <a href="/observatory">The Bitcoin Observatory</a> is powered directly by my own archival Bitcoin Core node (see <a href="/observatory/learn/methodology">Data Methodology</a> and current <a href="/observatory/chart/chain-size">Chain Size Growth</a>).
