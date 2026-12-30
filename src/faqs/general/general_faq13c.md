### [What is a CoinJoin transaction?](#what-is-coinjoin)
<!-- category: How It Works -->

Because Bitcoin's ledger is public, chain-analysis heuristics try to cluster transactions by assuming that all inputs to a normal transaction belong to the same sender and by tracing leftover change outputs. A **CoinJoin** breaks that assumption by combining multiple independent users' inputs and outputs into a **single collaborative transaction**.

How it works:

- **Equal-sized outputs:** Several participants contribute UTXOs and receive back outputs of the **exact same denomination** (for example, five or more identical `0.01 BTC` outputs) sent to fresh addresses.
- **Non-custodial by design:** Every participant independently inspects the unsigned transaction and signs only if their own exact output is present. No coordinator or peer can steal the funds.
- **Ambiguity instead of hiding:** The amounts and addresses remain publicly verifiable on-chain, so supply auditing is never compromised. An outside observer simply cannot tell which equal-sized output belongs to which input.

On <a href="/observatory/heartbeat">Heartbeat</a>, the `CoinJoin` X-Ray filter highlights unconfirmed transactions that match equal-output CoinJoin structure (multiple inputs, balanced inputs and outputs, no same-transaction address reuse, and 5 or more equal-denomination outputs).
