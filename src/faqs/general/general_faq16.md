### [What if my transaction is stuck? (RBF & CPFP)](#stuck-transaction-rbf-cpfp)
<!-- category: How It Works -->

First, do not panic: **an unconfirmed transaction cannot lose your bitcoin.** Either it eventually confirms when fees cool down, or it drops out of node mempools and the funds remain safely in the sender's wallet.

If you need a low-fee transaction to confirm sooner, Bitcoin gives you two standard ways to speed it up:

- **Replace-by-Fee (RBF):** Used by the **sender**. You broadcast a new version of the exact same transaction paying a higher fee rate. Miners discard the old low-fee version and mine the higher-fee replacement instead. Almost all modern wallets (like Sparrow, Cove, Nunchuk, and Bull Bitcoin) support one-click "Bump Fee" via RBF.
- **Child-Pays-for-Parent (CPFP):** Used by the **recipient** (or the sender via their change output). You spend an unconfirmed output from the stuck transaction in a brand-new "child" transaction carrying a high enough fee to cover *both* transactions combined. Because miners cannot claim the child's high fee without also mining the parent first, they package both together.

You can see live unconfirmed parent-to-child CPFP chains in action on <a href="/observatory/heartbeat">Heartbeat</a>.
