//! Server-side package-aware Bitcoin block template builder, mempool dependency
//! DAG, and empirical mined-block accuracy tracker.
//!
//! Pure SSR-only domain module with zero RPC, SQLite, Axum, or ZMQ coupling.
//! Designed behind [`TemplatePacker`] so v1 ships Bitcoin Core's greedy
//! ancestor-feerate algorithm (`GreedyAncestorPacker`, matching Core <= 30 and
//! over 99.5% of Core 31 packages) while v2 can drop in Core 31 Cluster Mempool
//! chunk linearization or multi-block projections (`max_blocks > 1`) without
//! touching `HeartbeatStore`, SSE wire types, WASM, or JS.

use std::cmp::Ordering;
use std::collections::{BinaryHeap, HashMap, HashSet, VecDeque};

use serde::Serialize;

use super::block_projection::{
    compare_fee_rate, exception_key, NextBlockProjection,
};
#[cfg(test)]
use super::block_projection::{NextBlockIndex, NextBlockStatus};

/// Bitcoin consensus maximum block weight (4,000,000 WU).
pub const DEFAULT_BLOCK_MAX_WEIGHT: u32 = 4_000_000;

/// Bitcoin Core 29+ default `-blockreservedweight` (8,000 WU reserved for block
/// header, transaction count varint, and coinbase transaction).
pub const DEFAULT_BLOCK_RESERVED_WEIGHT: u32 = 8_000;

/// Default transaction weight budget for Block 1 (`3,992,000 WU` = `998,000 vB`).
pub const DEFAULT_TX_WEIGHT_BUDGET: u32 =
    DEFAULT_BLOCK_MAX_WEIGHT - DEFAULT_BLOCK_RESERVED_WEIGHT;

/// Maximum consecutive oversized candidates skipped near the end of a block
/// (matching Bitcoin Core's `MAX_CONSECUTIVE_FAILED` tail-packing cap).
pub const MAX_CONSECUTIVE_TAIL_SKIPS: usize = 50;

/// Safety cap per exception list (`included_exceptions`, `excluded_exceptions`)
/// so a pathological synthetic spam burst can never bloat SSE frames. Each entry
/// is a 16-hex-char suffix (~19 bytes in JSON); 16,384 covers even a full
/// 3.992 MWU block composed 100% of tiny CPFP peel-chain transactions (e.g.
/// 6k-8k live mainnet CPFP waves) with zero truncation and 100% chip/spotlight
/// parity.
pub const MAX_PROJECTION_EXCEPTIONS: usize = 16_384;

/// Maximum number of recently mined blocks retained by [`BlockMatchTracker`].
pub const MAX_MATCH_HISTORY: usize = 12;

/// Server-only mempool node metadata stored in [`MempoolDag`].
/// Never serialized into `CompactTx` or sent to WASM.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DagNodeMeta {
    pub fee: u64,
    pub vsize: u32,
    pub weight: u32,
    pub first_seen: u64,
    /// Direct unconfirmed parent txids (`depends` from Core RPC).
    pub depends: Vec<String>,
}

/// Authoritative server-side mempool dependency graph kept in lockstep with
/// `HeartbeatStore`'s live mempool membership.
#[derive(Clone, Debug, Default)]
pub struct MempoolDag {
    nodes: HashMap<String, DagNodeMeta>,
    /// Reverse index (`parent_txid -> child_txids`) so block confirmation and
    /// removal strip departed parents in O(affected_children) instead of
    /// scanning the entire mempool.
    children: HashMap<String, Vec<String>>,
    generation: u64,
    package_graph_seeded: bool,
}

impl MempoolDag {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }

    pub fn is_package_graph_seeded(&self) -> bool {
        self.package_graph_seeded
    }

    pub fn mark_package_graph_seeded(&mut self) {
        if !self.package_graph_seeded {
            self.package_graph_seeded = true;
            self.generation = self.generation.wrapping_add(1);
        }
    }

    pub fn node_count(&self) -> usize {
        self.nodes.len()
    }

    pub fn contains(&self, txid: &str) -> bool {
        self.nodes.contains_key(txid)
    }

    pub fn edge_count(&self) -> usize {
        self.nodes.values().map(|n| n.depends.len()).sum()
    }

    /// Insert or update an enriched mempool member.
    ///
    /// When `depends` is `None` (for example cold-start SQLite hydration that
    /// lacks dependency edges), existing `depends` edges are preserved.
    /// When `weight` is `0`, preserves any existing exact weight or falls back
    /// to `vsize.saturating_mul(4)`.
    pub fn upsert(
        &mut self,
        txid: String,
        fee: u64,
        vsize: u32,
        weight: u32,
        first_seen: u64,
        depends: Option<Vec<String>>,
    ) {
        if vsize == 0 {
            return;
        }
        let normalized_depends = depends.map(|mut d| {
            d.retain(|p| p != &txid);
            d.sort_unstable();
            d.dedup();
            d
        });

        if let Some(existing) = self.nodes.get(&txid) {
            let eff_weight = if weight > 0 {
                weight
            } else if existing.vsize == vsize && existing.weight > 0 {
                existing.weight
            } else {
                vsize.saturating_mul(4)
            };
            let next_first_seen = if existing.first_seen > 0 {
                existing.first_seen
            } else {
                first_seen
            };
            let depends_changed = normalized_depends
                .as_ref()
                .is_some_and(|d| d != &existing.depends);
            let unchanged = existing.fee == fee
                && existing.vsize == vsize
                && existing.weight == eff_weight
                && existing.first_seen == next_first_seen
                && !depends_changed;
            if unchanged {
                return;
            }
            let old_depends = if depends_changed {
                Some(existing.depends.clone())
            } else {
                None
            };
            if let Some(old_d) = old_depends {
                for p in &old_d {
                    self.unlink_child(p, &txid);
                }
            }
            if let Some(new_d) = &normalized_depends {
                if depends_changed {
                    for p in new_d {
                        self.link_child(p, &txid);
                    }
                }
            }
            if let Some(slot) = self.nodes.get_mut(&txid) {
                slot.fee = fee;
                slot.vsize = vsize;
                slot.weight = eff_weight;
                slot.first_seen = next_first_seen;
                if let Some(new_d) = normalized_depends {
                    slot.depends = new_d;
                }
            }
            self.generation = self.generation.wrapping_add(1);
            return;
        }

        let eff_weight = if weight > 0 {
            weight
        } else {
            vsize.saturating_mul(4)
        };
        let deps = normalized_depends.unwrap_or_default();
        for p in &deps {
            self.link_child(p, &txid);
        }
        self.nodes.insert(
            txid,
            DagNodeMeta {
                fee,
                vsize,
                weight: eff_weight,
                first_seen,
                depends: deps,
            },
        );
        self.generation = self.generation.wrapping_add(1);
    }

    /// Remove departed or confirmed txids and strip them from any surviving
    /// children's `depends` lists so children of confirmed parents immediately
    /// become standalone for the next block.
    pub fn remove_txids(&mut self, departed: &[String]) {
        if departed.is_empty() || self.nodes.is_empty() {
            return;
        }
        let mut changed = false;
        let departed_set: HashSet<&str> =
            departed.iter().map(String::as_str).collect();

        for txid in departed {
            if let Some(old) = self.nodes.remove(txid) {
                changed = true;
                for parent in &old.depends {
                    if !departed_set.contains(parent.as_str()) {
                        self.unlink_child(parent, txid);
                    }
                }
            }
            if let Some(kids) = self.children.remove(txid) {
                for child_id in kids {
                    if departed_set.contains(child_id.as_str()) {
                        continue;
                    }
                    if let Some(child) = self.nodes.get_mut(&child_id) {
                        let before = child.depends.len();
                        child.depends.retain(|p| p != txid);
                        if child.depends.len() != before {
                            changed = true;
                        }
                    }
                }
            }
        }
        if changed {
            self.generation = self.generation.wrapping_add(1);
        }
    }

    /// Prune any node not present in `surviving` (used on authoritative
    /// checkpoint resets) and strip vanished parent references cleanly.
    pub fn retain_members(&mut self, surviving: &HashSet<&str>) {
        let removed: Vec<String> = self
            .nodes
            .keys()
            .filter(|id| !surviving.contains(id.as_str()))
            .cloned()
            .collect();
        self.remove_txids(&removed);
    }

    /// Clone a dense, lock-free [`DagSnapshot`] suitable for off-lock packing
    /// on `spawn_blocking`.
    pub fn snapshot(&self) -> DagSnapshot {
        let n = self.nodes.len();
        let mut txids = Vec::with_capacity(n);
        let mut fees = Vec::with_capacity(n);
        let mut vsizes = Vec::with_capacity(n);
        let mut weights = Vec::with_capacity(n);
        let mut first_seen = Vec::with_capacity(n);
        let mut raw_depends: Vec<&[String]> = Vec::with_capacity(n);
        let mut id_to_idx: HashMap<&str, u32> = HashMap::with_capacity(n);

        for (txid, meta) in &self.nodes {
            let idx = txids.len() as u32;
            id_to_idx.insert(txid.as_str(), idx);
            txids.push(txid.clone());
            fees.push(meta.fee);
            vsizes.push(meta.vsize);
            weights.push(meta.weight);
            first_seen.push(meta.first_seen);
            raw_depends.push(meta.depends.as_slice());
        }

        let mut parents: Vec<Vec<u32>> = vec![Vec::new(); n];
        let mut children: Vec<Vec<u32>> = vec![Vec::new(); n];

        for (i, deps) in raw_depends.into_iter().enumerate() {
            if deps.is_empty() {
                continue;
            }
            let child_idx = i as u32;
            for p_txid in deps {
                if let Some(&p_idx) = id_to_idx.get(p_txid.as_str()) {
                    if p_idx != child_idx && !parents[i].contains(&p_idx) {
                        parents[i].push(p_idx);
                        children[p_idx as usize].push(child_idx);
                    }
                }
            }
        }

        DagSnapshot {
            generation: self.generation,
            package_aware: self.package_graph_seeded,
            txids,
            fees,
            vsizes,
            weights,
            first_seen,
            parents,
            children,
        }
    }

    fn link_child(&mut self, parent: &str, child: &str) {
        let entry = self.children.entry(parent.to_string()).or_default();
        if !entry.iter().any(|c| c == child) {
            entry.push(child.to_string());
        }
    }

    fn unlink_child(&mut self, parent: &str, child: &str) {
        if let Some(entry) = self.children.get_mut(parent) {
            entry.retain(|c| c != child);
            if entry.is_empty() {
                self.children.remove(parent);
            }
        }
    }
}

/// Compact dense-indexed immutable snapshot of [`MempoolDag`] handed to a
/// [`TemplatePacker`] off-lock.
#[derive(Clone, Debug)]
pub struct DagSnapshot {
    pub generation: u64,
    pub package_aware: bool,
    pub txids: Vec<String>,
    pub fees: Vec<u64>,
    pub vsizes: Vec<u32>,
    pub weights: Vec<u32>,
    pub first_seen: Vec<u64>,
    pub parents: Vec<Vec<u32>>,
    pub children: Vec<Vec<u32>>,
}

impl DagSnapshot {
    pub fn len(&self) -> usize {
        self.txids.len()
    }

    pub fn is_empty(&self) -> bool {
        self.txids.is_empty()
    }

    #[inline]
    pub fn is_standalone(&self, idx: usize) -> bool {
        self.parents[idx].is_empty() && self.children[idx].is_empty()
    }
}

/// Packing configuration shared by all [`TemplatePacker`] implementations.
#[derive(Clone, Copy, Debug)]
pub struct PackOptions {
    /// Number of sequential projected blocks to assemble (`1` in v1; `4+` in v2).
    pub max_blocks: usize,
    /// Transaction weight budget per block in weight units (`3,992,000 WU` default).
    pub block_weight_budget: u32,
}

impl Default for PackOptions {
    fn default() -> Self {
        Self {
            max_blocks: 1,
            block_weight_budget: DEFAULT_TX_WEIGHT_BUDGET,
        }
    }
}

/// Single assembled projected block in valid topological inclusion order.
#[derive(Clone, Debug)]
pub struct PackedBlock {
    pub block_index: usize,
    pub tx_indices: Vec<u32>,
    pub total_weight: u32,
    pub total_vbytes: u32,
    pub total_fees: u64,
    /// vSize-weighted median effective fee rate (`sat/vB * 100`) across the
    /// packed block (matches how miners and mempool.space measure block median
    /// fee rate so it stays monotonic with the clearing cutoff).
    pub median_fee_rate_x100: u32,
    /// Effective `(fee, vbytes)` of the package (or standalone tx) that
    /// admitted each `tx_indices[k]` into this block.
    pub tx_eff_rates: Vec<(u64, u32)>,
    /// Client-comparable `(fee, vsize)` of the last standalone transaction
    /// packed before the first tail-skip (the true clearing fee rate).
    pub marginal_standalone_rate: Option<(u64, u32)>,
    /// Client-comparable `(fee, vsize)` of the last standalone transaction
    /// packed while at least ~0.4% (`<= 16,000 WU`) block weight remained
    /// (prevents a single skipped giant consolidation tx from inflating
    /// standalone exceptions across hundreds of subsequent normal txs).
    pub body_standalone_rate: Option<(u64, u32)>,
    /// Lowest effective `(fee, vbytes)` of any standalone tx or package packed
    /// while at least `tail_guard_wu` weight remained (handles blocks whose
    /// lower half is filled by package chains below the last standalone tx).
    pub body_effective_rate: Option<(u64, u32)>,
    /// Effective `(fee, vsize)` of the last package or standalone entry packed
    /// before the first tail-skip (fallback when Block 1 is 100% packages).
    pub marginal_any_rate: Option<(u64, u32)>,
}

/// Full output of [`TemplatePacker::pack`].
#[derive(Clone, Debug)]
pub struct PackedTemplate {
    pub blocks: Vec<PackedBlock>,
}

/// Pluggable block-template strategy boundary.
///
/// v1 implements [`GreedyAncestorPacker`] (Bitcoin Core <= 30 ancestor-feerate
/// algorithm); v2 can plug in a Core 31 Cluster Mempool linearizer behind this
/// exact trait with zero store, wire, or UI changes.
pub trait TemplatePacker: Send + Sync {
    fn pack(&self, snapshot: &DagSnapshot, opts: PackOptions)
        -> PackedTemplate;
}

/// Heap entry for packaged nodes ordered by exact descending `u128` ancestor
/// fee-per-weight ratio, then earlier `first_seen`, then lower `idx`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct PackageHeapItem {
    anc_fee: u64,
    anc_weight: u32,
    first_seen: u64,
    idx: u32,
    gen: u32,
}

impl Ord for PackageHeapItem {
    fn cmp(&self, other: &Self) -> Ordering {
        let lhs = u128::from(self.anc_fee) * u128::from(other.anc_weight);
        let rhs = u128::from(other.anc_fee) * u128::from(self.anc_weight);
        lhs.cmp(&rhs)
            .then_with(|| other.first_seen.cmp(&self.first_seen))
            .then_with(|| other.idx.cmp(&self.idx))
    }
}

impl PartialOrd for PackageHeapItem {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// Bitcoin Core-style greedy ancestor-feerate block assembler.
///
/// Splits the mempool into a pre-sorted standalone slice (~90-95% of mainnet
/// txs) and a lazy-invalidated ancestor-set max-heap for packaged nodes
/// (~5-10%), merging them in exact `u128` fee-per-weight order.
#[derive(Clone, Copy, Debug, Default)]
pub struct GreedyAncestorPacker;

impl GreedyAncestorPacker {
    /// Collect all unincluded ancestors of `root` (including `root`) using a
    /// reusable monotonic stamp array so diamond DAGs count shared grandparents
    /// once with zero per-call HashSet allocation and full cycle immunity.
    fn collect_unincluded_ancestors(
        snapshot: &DagSnapshot,
        root: u32,
        included: &[bool],
        stamp_buf: &mut [u32],
        stamp: &mut u32,
        out: &mut Vec<u32>,
    ) -> (u64, u32) {
        *stamp = stamp.wrapping_add(1);
        if *stamp == 0 {
            stamp_buf.fill(0);
            *stamp = 1;
        }
        let cur = *stamp;
        out.clear();
        if included[root as usize] {
            return (0, 0);
        }
        stamp_buf[root as usize] = cur;
        out.push(root);
        let mut cursor = 0usize;
        let mut total_fee = 0u64;
        let mut total_weight = 0u32;

        while cursor < out.len() {
            let u = out[cursor] as usize;
            cursor += 1;
            total_fee = total_fee.saturating_add(snapshot.fees[u]);
            total_weight = total_weight.saturating_add(snapshot.weights[u]);
            for &p in &snapshot.parents[u] {
                let pu = p as usize;
                if !included[pu] && stamp_buf[pu] != cur {
                    stamp_buf[pu] = cur;
                    out.push(p);
                }
            }
        }
        (total_fee, total_weight)
    }

    /// Sort a small ancestor subset in topological order (parents before children)
    /// using iterative post-order DFS restricted to nodes marked `subset_stamp`.
    fn topo_order_subset(
        snapshot: &DagSnapshot,
        subset: &[u32],
        subset_stamp: u32,
        stamp_buf: &[u32],
        out: &mut Vec<u32>,
    ) {
        out.clear();
        if subset.len() <= 1 {
            out.extend_from_slice(subset);
            return;
        }
        // Small subset (typically 2-64 txs): local state map keeps `stamp_buf` intact.
        let mut state: HashMap<u32, u8> = HashMap::with_capacity(subset.len());
        let mut stack: Vec<(u32, bool)> = Vec::with_capacity(subset.len() * 2);

        for &node in subset {
            if state.contains_key(&node) {
                continue;
            }
            stack.push((node, false));
            while let Some((u, expanded)) = stack.pop() {
                if expanded {
                    if state.get(&u).copied() != Some(2) {
                        state.insert(u, 2);
                        out.push(u);
                    }
                    continue;
                }
                match state.get(&u).copied() {
                    Some(1 | 2) => continue,
                    None => {
                        state.insert(u, 1);
                        stack.push((u, true));
                        for &p in &snapshot.parents[u as usize] {
                            if stamp_buf[p as usize] == subset_stamp
                                && !state.contains_key(&p)
                            {
                                stack.push((p, false));
                            }
                        }
                    }
                    Some(_) => {}
                }
            }
        }
    }

    /// Collect all unincluded descendants of `roots` (excluding `roots`
    /// themselves) so their ancestor scores can be refreshed after `roots` pack.
    fn collect_unincluded_descendants(
        snapshot: &DagSnapshot,
        roots: &[u32],
        included: &[bool],
        stamp_buf: &mut [u32],
        stamp: &mut u32,
        out: &mut Vec<u32>,
    ) {
        *stamp = stamp.wrapping_add(1);
        if *stamp == 0 {
            stamp_buf.fill(0);
            *stamp = 1;
        }
        let cur = *stamp;
        out.clear();
        let mut queue: Vec<u32> = Vec::with_capacity(roots.len() * 2);
        for &r in roots {
            for &c in &snapshot.children[r as usize] {
                let cu = c as usize;
                if !included[cu] && stamp_buf[cu] != cur {
                    stamp_buf[cu] = cur;
                    queue.push(c);
                    out.push(c);
                }
            }
        }
        let mut cursor = 0usize;
        while cursor < queue.len() {
            let u = queue[cursor] as usize;
            cursor += 1;
            for &c in &snapshot.children[u] {
                let cu = c as usize;
                if !included[cu] && stamp_buf[cu] != cur {
                    stamp_buf[cu] = cur;
                    queue.push(c);
                    out.push(c);
                }
            }
        }
    }
}

impl TemplatePacker for GreedyAncestorPacker {
    fn pack(
        &self,
        snapshot: &DagSnapshot,
        opts: PackOptions,
    ) -> PackedTemplate {
        let n = snapshot.len();
        if n == 0 || opts.max_blocks == 0 || opts.block_weight_budget == 0 {
            return PackedTemplate { blocks: Vec::new() };
        }

        let mut standalone: Vec<u32> = Vec::with_capacity(n);
        let mut packaged: Vec<u32> = Vec::new();
        for i in 0..n {
            if snapshot.weights[i] == 0 {
                continue;
            }
            if snapshot.is_standalone(i) {
                standalone.push(i as u32);
            } else {
                packaged.push(i as u32);
            }
        }

        // Pre-sort standalone transactions descending by exact `u128` fee/weight.
        standalone.sort_unstable_by(|&a, &b| {
            let au = a as usize;
            let bu = b as usize;
            let lhs = u128::from(snapshot.fees[bu])
                * u128::from(snapshot.weights[au]);
            let rhs = u128::from(snapshot.fees[au])
                * u128::from(snapshot.weights[bu]);
            lhs.cmp(&rhs)
                .then_with(|| {
                    snapshot.first_seen[au].cmp(&snapshot.first_seen[bu])
                })
                .then_with(|| snapshot.txids[au].cmp(&snapshot.txids[bu]))
        });

        let mut included = vec![false; n];
        let mut pkg_gen = vec![0u32; n];
        let mut stamp_buf = vec![0u32; n];
        let mut stamp = 0u32;
        let mut scratch_anc = Vec::with_capacity(64);
        let mut scratch_topo = Vec::with_capacity(64);
        let mut scratch_desc = Vec::with_capacity(64);

        let mut heap: BinaryHeap<PackageHeapItem> =
            BinaryHeap::with_capacity(packaged.len());
        for &idx in &packaged {
            let (anc_fee, anc_weight) = Self::collect_unincluded_ancestors(
                snapshot,
                idx,
                &included,
                &mut stamp_buf,
                &mut stamp,
                &mut scratch_anc,
            );
            if anc_weight > 0 {
                heap.push(PackageHeapItem {
                    anc_fee,
                    anc_weight,
                    first_seen: snapshot.first_seen[idx as usize],
                    idx,
                    gen: 0,
                });
            }
        }

        let mut remaining_standalone = standalone;
        let mut blocks = Vec::with_capacity(opts.max_blocks);

        // Ignore only the final ~0.4% dust tail (<= 16,000 WU / 4 kvB on mainnet)
        // when recording the block's marginal clearing rate: skipping one giant
        // consolidation tx with 70 kvB left must not freeze the cutoff above
        // hundreds of normal transactions that still pack behind it.
        let tail_guard_wu = (opts.block_weight_budget / 250).min(16_000);

        for block_index in 0..opts.max_blocks {
            let mut s_cursor = 0usize;
            let mut skipped_standalone: Vec<u32> = Vec::new();
            let mut skipped_packaged: Vec<PackageHeapItem> = Vec::new();
            let mut tx_indices: Vec<u32> = Vec::with_capacity(3_500);
            let mut tx_eff_rates: Vec<(u64, u32)> = Vec::with_capacity(3_500);
            let mut total_weight = 0u32;
            let mut total_vbytes = 0u32;
            let mut total_fees = 0u64;
            let mut tail_skips = 0usize;
            let mut had_tail_skip = false;
            let mut marginal_standalone_rate: Option<(u64, u32)> = None;
            let mut body_standalone_rate: Option<(u64, u32)> = None;
            let mut body_effective_rate: Option<(u64, u32)> = None;
            let mut marginal_any_rate: Option<(u64, u32)> = None;

            loop {
                if tail_skips >= MAX_CONSECUTIVE_TAIL_SKIPS {
                    break;
                }
                while s_cursor < remaining_standalone.len()
                    && included[remaining_standalone[s_cursor] as usize]
                {
                    s_cursor += 1;
                }
                let best_s = remaining_standalone.get(s_cursor).copied();

                let best_p = loop {
                    match heap.peek().copied() {
                        Some(item)
                            if included[item.idx as usize]
                                || pkg_gen[item.idx as usize] != item.gen =>
                        {
                            heap.pop();
                        }
                        other => break other,
                    }
                };

                let take_package = match (best_s, best_p) {
                    (None, None) => break,
                    (Some(_), None) => false,
                    (None, Some(_)) => true,
                    (Some(s_idx), Some(p_item)) => {
                        let su = s_idx as usize;
                        let p_lhs = u128::from(p_item.anc_fee)
                            * u128::from(snapshot.weights[su]);
                        let s_rhs = u128::from(snapshot.fees[su])
                            * u128::from(p_item.anc_weight);
                        match p_lhs.cmp(&s_rhs) {
                            Ordering::Greater => true,
                            Ordering::Less => false,
                            Ordering::Equal => {
                                p_item.first_seen < snapshot.first_seen[su]
                            }
                        }
                    }
                };

                if !take_package {
                    let s_idx = best_s.expect("standalone candidate present");
                    s_cursor += 1;
                    let su = s_idx as usize;
                    let w = snapshot.weights[su];
                    let remaining_before =
                        opts.block_weight_budget.saturating_sub(total_weight);
                    if total_weight.saturating_add(w)
                        <= opts.block_weight_budget
                    {
                        included[su] = true;
                        let rate = (snapshot.fees[su], snapshot.vsizes[su]);
                        tx_indices.push(s_idx);
                        tx_eff_rates.push(rate);
                        total_weight = total_weight.saturating_add(w);
                        total_vbytes =
                            total_vbytes.saturating_add(snapshot.vsizes[su]);
                        total_fees =
                            total_fees.saturating_add(snapshot.fees[su]);
                        if !had_tail_skip {
                            marginal_standalone_rate = Some(rate);
                            marginal_any_rate = Some(rate);
                        }
                        if remaining_before >= tail_guard_wu
                            || body_standalone_rate.is_none()
                        {
                            body_standalone_rate = Some(rate);
                        }
                        if remaining_before >= tail_guard_wu
                            || body_effective_rate.is_none()
                        {
                            body_effective_rate = Some(rate);
                        }
                        tail_skips = 0;
                    } else {
                        had_tail_skip = true;
                        tail_skips += 1;
                        skipped_standalone.push(s_idx);
                    }
                } else {
                    let p_item = heap.pop().expect("package candidate present");
                    if total_weight.saturating_add(p_item.anc_weight)
                        > opts.block_weight_budget
                    {
                        had_tail_skip = true;
                        tail_skips += 1;
                        skipped_packaged.push(p_item);
                        continue;
                    }

                    let (anc_fee, anc_weight) =
                        Self::collect_unincluded_ancestors(
                            snapshot,
                            p_item.idx,
                            &included,
                            &mut stamp_buf,
                            &mut stamp,
                            &mut scratch_anc,
                        );
                    if anc_weight == 0
                        || total_weight.saturating_add(anc_weight)
                            > opts.block_weight_budget
                    {
                        had_tail_skip = true;
                        tail_skips += 1;
                        skipped_packaged.push(p_item);
                        continue;
                    }

                    let subset_stamp = stamp;
                    Self::topo_order_subset(
                        snapshot,
                        &scratch_anc,
                        subset_stamp,
                        &stamp_buf,
                        &mut scratch_topo,
                    );

                    let remaining_before =
                        opts.block_weight_budget.saturating_sub(total_weight);
                    let mut pkg_vbytes = 0u32;
                    for &u in &scratch_topo {
                        let uu = u as usize;
                        pkg_vbytes =
                            pkg_vbytes.saturating_add(snapshot.vsizes[uu]);
                    }
                    let eff_rate = (anc_fee, pkg_vbytes.max(1));
                    for &u in &scratch_topo {
                        let uu = u as usize;
                        included[uu] = true;
                        tx_indices.push(u);
                        tx_eff_rates.push(eff_rate);
                        total_weight =
                            total_weight.saturating_add(snapshot.weights[uu]);
                        total_vbytes =
                            total_vbytes.saturating_add(snapshot.vsizes[uu]);
                        total_fees =
                            total_fees.saturating_add(snapshot.fees[uu]);
                    }
                    if !had_tail_skip && pkg_vbytes > 0 {
                        marginal_any_rate = Some(eff_rate);
                    }
                    if pkg_vbytes > 0
                        && (remaining_before >= tail_guard_wu
                            || body_effective_rate.is_none())
                    {
                        body_effective_rate = Some(eff_rate);
                    }
                    tail_skips = 0;

                    // Refresh unincluded descendants' ancestor sets cleanly.
                    Self::collect_unincluded_descendants(
                        snapshot,
                        &scratch_topo,
                        &included,
                        &mut stamp_buf,
                        &mut stamp,
                        &mut scratch_desc,
                    );
                    for &desc in &scratch_desc {
                        let du = desc as usize;
                        pkg_gen[du] = pkg_gen[du].wrapping_add(1);
                        let (d_fee, d_weight) =
                            Self::collect_unincluded_ancestors(
                                snapshot,
                                desc,
                                &included,
                                &mut stamp_buf,
                                &mut stamp,
                                &mut scratch_anc,
                            );
                        if d_weight > 0 {
                            heap.push(PackageHeapItem {
                                anc_fee: d_fee,
                                anc_weight: d_weight,
                                first_seen: snapshot.first_seen[du],
                                idx: desc,
                                gen: pkg_gen[du],
                            });
                        }
                    }
                }
            }

            if tx_indices.is_empty() {
                break;
            }

            let median_fee_rate_x100 = compute_vsize_weighted_median_rate_x100(
                snapshot,
                &tx_indices,
                &tx_eff_rates,
            );

            blocks.push(PackedBlock {
                block_index,
                tx_indices,
                total_weight,
                total_vbytes,
                total_fees,
                median_fee_rate_x100,
                tx_eff_rates,
                marginal_standalone_rate,
                body_standalone_rate,
                body_effective_rate,
                marginal_any_rate,
            });

            if block_index + 1 < opts.max_blocks {
                // Re-queue tail-skipped candidates for the subsequent projected block.
                skipped_standalone
                    .extend_from_slice(&remaining_standalone[s_cursor..]);
                remaining_standalone = skipped_standalone;
                for item in skipped_packaged {
                    let iu = item.idx as usize;
                    if !included[iu] && pkg_gen[iu] == item.gen {
                        heap.push(item);
                    }
                }
            }
        }

        PackedTemplate { blocks }
    }
}

/// Compute the vSize-weighted median effective fee rate (`sat/vB * 100`)
/// across all transactions packed in the block. Weighting by transaction vSize
/// over effective admission rates matches how miners and mempool.space measure
/// block median fee rate and guarantees `median >= clearing cutoff` even when
/// half the block is packed with CPFP-bumped chains.
fn compute_vsize_weighted_median_rate_x100(
    snapshot: &DagSnapshot,
    tx_indices: &[u32],
    tx_eff_rates: &[(u64, u32)],
) -> u32 {
    if tx_indices.is_empty() {
        return 0;
    }
    let mut entries: Vec<(u32, u32)> = Vec::with_capacity(tx_indices.len());
    let mut total_vbytes: u64 = 0;
    for (k, &idx) in tx_indices.iter().enumerate() {
        let u = idx as usize;
        let v = snapshot.vsizes[u];
        if v == 0 {
            continue;
        }
        let (eff_fee, eff_vb) = tx_eff_rates
            .get(k)
            .copied()
            .filter(|&(_, ev)| ev > 0)
            .unwrap_or((snapshot.fees[u], v));
        let scaled = (u128::from(eff_fee) * 100 + u128::from(eff_vb) / 2)
            / u128::from(eff_vb);
        let rate_x100 = scaled.min(u128::from(u32::MAX)) as u32;
        entries.push((rate_x100, v));
        total_vbytes = total_vbytes.saturating_add(u64::from(v));
    }
    if entries.is_empty() || total_vbytes == 0 {
        return 0;
    }
    entries.sort_unstable_by_key(|&(rate, _)| rate);
    let half = total_vbytes / 2;
    let mut acc: u64 = 0;
    for (rate, v) in entries {
        acc = acc.saturating_add(u64::from(v));
        if acc >= half {
            return rate;
        }
    }
    0
}

/// Complete server-side projection build result, pairing the wire
/// [`NextBlockProjection`] with the exact pre-block txid sets used by
/// [`BlockMatchTracker`] when the next real block mines.
#[derive(Clone, Debug)]
pub struct BuiltNextBlockProjection {
    pub projection: NextBlockProjection,
    /// Exact txids packed into projected Block 1.
    pub included_txids: HashSet<String>,
    /// Standalone txids competing at a contested cutoff floor (for honest
    /// floor-inclusive match scoring).
    pub contested_floor_txids: HashSet<String>,
}

/// Pack Block 1 via `packer` and derive the compact, 100%-client-parity
/// [`NextBlockProjection`] (`cutoff + exceptions`).
pub fn build_next_block_projection(
    packer: &dyn TemplatePacker,
    snapshot: &DagSnapshot,
    projection_generation: u64,
    computed_at: u64,
    budget: u32,
    recent_match: (Option<u16>, u8),
) -> BuiltNextBlockProjection {
    let (recent_match_bps, recent_match_blocks) = recent_match;
    if snapshot.is_empty() {
        let mut empty = NextBlockProjection::empty(
            projection_generation,
            computed_at,
            snapshot.package_aware,
        );
        empty.recent_match_bps = recent_match_bps;
        empty.recent_match_blocks = recent_match_blocks;
        return BuiltNextBlockProjection {
            projection: empty,
            included_txids: HashSet::new(),
            contested_floor_txids: HashSet::new(),
        };
    }

    let packed = packer.pack(
        snapshot,
        PackOptions {
            max_blocks: 1,
            block_weight_budget: budget,
        },
    );
    let Some(block0) = packed.blocks.into_iter().next() else {
        // Non-empty snapshot where zero transactions fit `budget` (e.g. tiny
        // custom test budget): set `is_full_block = true` with an unreachable
        // cutoff above 21M BTC/vB so every tx classifies as `LaterBlock`.
        let mut empty = NextBlockProjection::empty(
            projection_generation,
            computed_at,
            snapshot.package_aware,
        );
        empty.is_full_block = true;
        empty.cutoff_fee = 2_100_000_000_000_001;
        empty.cutoff_vsize = 1;
        empty.recent_match_bps = recent_match_bps;
        empty.recent_match_blocks = recent_match_blocks;
        return BuiltNextBlockProjection {
            projection: empty,
            included_txids: HashSet::new(),
            contested_floor_txids: HashSet::new(),
        };
    };

    let n = snapshot.len();
    let mut in_block = vec![false; n];
    let mut eff_rate_by_idx = vec![(0u64, 1u32); n];
    let mut included_txids = HashSet::with_capacity(block0.tx_indices.len());
    for (k, &idx) in block0.tx_indices.iter().enumerate() {
        let u = idx as usize;
        in_block[u] = true;
        if let Some(&er) = block0.tx_eff_rates.get(k) {
            if er.1 > 0 {
                eff_rate_by_idx[u] = er;
            }
        }
        included_txids.insert(snapshot.txids[u].clone());
    }

    // Quiet mempool: every enriched unconfirmed transaction fits in Block 1.
    if block0.tx_indices.len() == n {
        let projection = NextBlockProjection {
            generation: projection_generation,
            computed_at,
            package_aware: snapshot.package_aware,
            is_full_block: false,
            cutoff_fee: 0,
            cutoff_vsize: 1,
            cutoff_contested: false,
            tied_at_cutoff_count: 0,
            tied_slots_remaining_vb: 0,
            projected_tx_count: block0.tx_indices.len() as u32,
            projected_vbytes: block0.total_vbytes,
            projected_weight: block0.total_weight,
            projected_total_fees: block0.total_fees,
            median_fee_rate_x100: block0.median_fee_rate_x100,
            cpfp_rescued_count: 0,
            parent_blocked_count: 0,
            included_exceptions: Vec::new(),
            included_tail_exceptions: Vec::new(),
            excluded_exceptions: Vec::new(),
            excluded_tail_exceptions: Vec::new(),
            exceptions_truncated: false,
            recent_match_bps,
            recent_match_blocks,
        };
        return BuiltNextBlockProjection {
            projection,
            included_txids,
            contested_floor_txids: HashSet::new(),
        };
    }

    // Determine exact client-comparable cutoff `(cutoff_fee, cutoff_vsize)`.
    // Compare up to 3 natural clearing-rate candidates:
    //  1. `pre_skip_cutoff` (`marginal_standalone_rate` / `marginal_any_rate`)
    //  2. `body_standalone_rate` (recovers from a single mid-block giant skip)
    //  3. `body_effective_rate` (recovers when the lower half of Block 1 is
    //     filled by package chains below the last standalone transaction)
    // Pick whichever minimizes total wire exceptions (keeping `pre_skip_cutoff`
    // on ties so single-tx dust fills stay at the pre-skip clearing rate).
    let pre_skip_cutoff = block0
        .marginal_standalone_rate
        .or(block0.marginal_any_rate)
        .map(|(f, v)| (f, v.max(1)))
        .unwrap_or((0, 1));
    let count_all_exc = |cf: u64, cv: u32| -> usize {
        let mut in_eq = false;
        let mut out_eq = false;
        for (i, &is_in) in in_block.iter().enumerate() {
            if !snapshot.is_standalone(i) {
                continue;
            }
            if compare_fee_rate(snapshot.fees[i], snapshot.vsizes[i], cf, cv)
                == Ordering::Equal
            {
                if is_in {
                    in_eq = true;
                } else {
                    out_eq = true;
                }
            }
        }
        let contested = in_eq && out_eq;
        let mut exc = 0usize;
        for (i, &is_in) in in_block.iter().enumerate() {
            let cmp =
                compare_fee_rate(snapshot.fees[i], snapshot.vsizes[i], cf, cv);
            let client_contested = cmp == Ordering::Equal && contested;
            let client_in = cmp == Ordering::Greater
                || (cmp == Ordering::Equal && !contested);
            if client_contested {
                let (ef, ev) = eff_rate_by_idx[i];
                let pulled = !snapshot.children[i].is_empty()
                    && compare_fee_rate(
                        ef,
                        ev,
                        snapshot.fees[i],
                        snapshot.vsizes[i],
                    ) == Ordering::Greater;
                if (is_in && !pulled)
                    || (!is_in && snapshot.parents[i].is_empty())
                {
                    continue;
                }
            }
            if is_in != client_in {
                exc += 1;
            }
        }
        exc
    };
    let mut best_cutoff = pre_skip_cutoff;
    let mut best_exc: Option<usize> = None;
    for cand in [block0.body_standalone_rate, block0.body_effective_rate]
        .into_iter()
        .flatten()
    {
        if cand.1 == 0
            || compare_fee_rate(cand.0, cand.1, best_cutoff.0, best_cutoff.1)
                == Ordering::Equal
        {
            continue;
        }
        let cur_best = *best_exc
            .get_or_insert_with(|| count_all_exc(best_cutoff.0, best_cutoff.1));
        let cand_exc = count_all_exc(cand.0, cand.1);
        if cand_exc < cur_best {
            best_cutoff = cand;
            best_exc = Some(cand_exc);
        }
    }
    let (cutoff_fee, cutoff_vsize) = best_cutoff;

    // Detect exact-cutoff tie contestation over standalone transactions.
    let mut in_at_cutoff: u32 = 0;
    let mut out_at_cutoff: u32 = 0;
    let mut in_at_cutoff_vb: u32 = 0;
    for (i, &is_in_block) in in_block.iter().enumerate() {
        if !snapshot.is_standalone(i) {
            continue;
        }
        if compare_fee_rate(
            snapshot.fees[i],
            snapshot.vsizes[i],
            cutoff_fee,
            cutoff_vsize,
        ) == Ordering::Equal
        {
            if is_in_block {
                in_at_cutoff = in_at_cutoff.saturating_add(1);
                in_at_cutoff_vb =
                    in_at_cutoff_vb.saturating_add(snapshot.vsizes[i]);
            } else {
                out_at_cutoff = out_at_cutoff.saturating_add(1);
            }
        }
    }

    let cutoff_contested = in_at_cutoff > 0 && out_at_cutoff > 0;
    let tied_at_cutoff_count = if cutoff_contested {
        in_at_cutoff.saturating_add(out_at_cutoff)
    } else {
        0
    };
    let tied_slots_remaining_vb =
        if cutoff_contested { in_at_cutoff_vb } else { 0 };

    // Compute the exact symmetric difference against the browser's O(1)
    // `(fee, vsize)` predicate, separating true package causes (`via_cpfp` and
    // `blocked_by_parent`) from standalone/tail rounding exceptions so client
    // labels stay 100.000% accurate and truthful.
    let mut included_exceptions: Vec<String> = Vec::new();
    let mut included_tail_exceptions: Vec<String> = Vec::new();
    let mut excluded_exceptions: Vec<String> = Vec::new();
    let mut excluded_tail_exceptions: Vec<String> = Vec::new();
    let mut contested_floor_txids: HashSet<String> = HashSet::new();
    let mut cpfp_rescued_count: u32 = 0;
    let mut parent_blocked_count: u32 = 0;

    for (i, &is_in_block) in in_block.iter().enumerate() {
        let cmp = compare_fee_rate(
            snapshot.fees[i],
            snapshot.vsizes[i],
            cutoff_fee,
            cutoff_vsize,
        );
        let client_contested = cmp == Ordering::Equal && cutoff_contested;
        let client_in = cmp == Ordering::Greater
            || (cmp == Ordering::Equal && !cutoff_contested);
        let has_children = !snapshot.children[i].is_empty();
        let has_parents = !snapshot.parents[i].is_empty();
        let (eff_fee, eff_vsize) = eff_rate_by_idx[i];
        let pulled_up_by_package = is_in_block
            && has_children
            && compare_fee_rate(
                eff_fee,
                eff_vsize,
                snapshot.fees[i],
                snapshot.vsizes[i],
            ) == Ordering::Greater;

        // Transactions sitting at an overflowing contested floor whose outcome
        // is NOT explained by a child rescue or parent drag classify honestly
        // as `ContestedAtFloor`.
        if client_contested
            && ((is_in_block && !pulled_up_by_package)
                || (!is_in_block && !has_parents))
        {
            contested_floor_txids.insert(snapshot.txids[i].clone());
            continue;
        }

        if is_in_block && !client_in {
            let key = exception_key(&snapshot.txids[i]).to_string();
            if pulled_up_by_package {
                included_exceptions.push(key);
                cpfp_rescued_count = cpfp_rescued_count.saturating_add(1);
            } else {
                included_tail_exceptions.push(key);
            }
        } else if !is_in_block && (client_in || client_contested) {
            let key = exception_key(&snapshot.txids[i]).to_string();
            if has_parents {
                excluded_exceptions.push(key);
                parent_blocked_count = parent_blocked_count.saturating_add(1);
            } else {
                excluded_tail_exceptions.push(key);
            }
        }
    }

    included_exceptions.sort_unstable();
    included_tail_exceptions.sort_unstable();
    excluded_exceptions.sort_unstable();
    excluded_tail_exceptions.sort_unstable();
    let mut exceptions_truncated = false;
    if included_exceptions.len() > MAX_PROJECTION_EXCEPTIONS {
        included_exceptions.truncate(MAX_PROJECTION_EXCEPTIONS);
        exceptions_truncated = true;
    }
    if included_tail_exceptions.len() > MAX_PROJECTION_EXCEPTIONS {
        included_tail_exceptions.truncate(MAX_PROJECTION_EXCEPTIONS);
        exceptions_truncated = true;
    }
    if excluded_exceptions.len() > MAX_PROJECTION_EXCEPTIONS {
        excluded_exceptions.truncate(MAX_PROJECTION_EXCEPTIONS);
        exceptions_truncated = true;
    }
    if excluded_tail_exceptions.len() > MAX_PROJECTION_EXCEPTIONS {
        excluded_tail_exceptions.truncate(MAX_PROJECTION_EXCEPTIONS);
        exceptions_truncated = true;
    }

    let projection = NextBlockProjection {
        generation: projection_generation,
        computed_at,
        package_aware: snapshot.package_aware,
        is_full_block: true,
        cutoff_fee,
        cutoff_vsize,
        cutoff_contested,
        tied_at_cutoff_count,
        tied_slots_remaining_vb,
        projected_tx_count: block0.tx_indices.len() as u32,
        projected_vbytes: block0.total_vbytes,
        projected_weight: block0.total_weight,
        projected_total_fees: block0.total_fees,
        median_fee_rate_x100: block0.median_fee_rate_x100,
        cpfp_rescued_count,
        parent_blocked_count,
        included_exceptions,
        included_tail_exceptions,
        excluded_exceptions,
        excluded_tail_exceptions,
        exceptions_truncated,
        recent_match_bps,
        recent_match_blocks,
    };

    BuiltNextBlockProjection {
        projection,
        included_txids,
        contested_floor_txids,
    }
}

/// Empirical match record for one real mined block scored against the server's
/// last pre-block projection.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct BlockMatchSample {
    pub height: u64,
    /// Mined non-coinbase transactions that were present in our mempool before
    /// the block arrived.
    pub mined_known: u32,
    /// Mined non-coinbase transactions absent from our mempool (OOB or
    /// last-second propagation).
    pub mined_unknown: u32,
    /// Subset of `mined_known` present in our exact projected Block 1 set.
    pub matched_exact: u32,
    /// Subset of `mined_known` present in projected Block 1 OR the honest
    /// `ContestedAtFloor` cutoff tier.
    pub matched_with_floor: u32,
    /// `matched_with_floor * 10_000 / mined_known`.
    pub match_bps: u16,
    /// `matched_exact * 10_000 / mined_known`.
    pub exact_match_bps: u16,
}

/// Summary of Heartbeat's next-block projection engine exposed in `/ops` and
/// Prometheus `/metrics`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct ProjectionOpsSummary {
    pub ready: bool,
    pub package_aware: bool,
    pub dag_nodes: usize,
    pub dag_edges: usize,
    pub last_build_ms: u64,
    pub projected_tx_count: u32,
    pub projected_vbytes: u32,
    pub cutoff_sat_per_vb_x100: u32,
    pub cutoff_contested: bool,
    pub included_exceptions: usize,
    pub excluded_exceptions: usize,
    pub rolling_match_bps: Option<u16>,
    pub rolling_exact_match_bps: Option<u16>,
    pub rolling_blocks: u8,
    pub last_block_height: Option<u64>,
    pub last_block_match_bps: Option<u16>,
}

/// Rolling 12-block empirical accuracy tracker comparing pre-block projections
/// against actual mined `BlockInclusion` txids.
#[derive(Clone, Debug, Default)]
pub struct BlockMatchTracker {
    samples: VecDeque<BlockMatchSample>,
}

impl BlockMatchTracker {
    pub fn new() -> Self {
        Self::default()
    }

    /// Score a newly mined block (`mined_txids`, with coinbase at index 0)
    /// against the pre-block mempool membership and projection.
    pub fn record_block<F>(
        &mut self,
        height: u64,
        mined_txids: &[String],
        in_mempool: F,
        pre_block_included: &HashSet<String>,
        pre_block_contested_floor: &HashSet<String>,
    ) -> Option<BlockMatchSample>
    where
        F: Fn(&str) -> bool,
    {
        // Skip coinbase (`mined_txids[0]`) and empty blocks.
        if mined_txids.len() <= 1 || pre_block_included.is_empty() {
            return None;
        }
        // Ignore duplicate height reports (e.g. redundant inclusion notifications).
        if self.samples.iter().any(|s| s.height == height) {
            return None;
        }

        let mut mined_known: u32 = 0;
        let mut mined_unknown: u32 = 0;
        let mut matched_exact: u32 = 0;
        let mut matched_with_floor: u32 = 0;

        for txid in mined_txids.iter().skip(1) {
            if !in_mempool(txid) {
                mined_unknown = mined_unknown.saturating_add(1);
                continue;
            }
            mined_known = mined_known.saturating_add(1);
            let exact = pre_block_included.contains(txid);
            if exact {
                matched_exact = matched_exact.saturating_add(1);
                matched_with_floor = matched_with_floor.saturating_add(1);
            } else if pre_block_contested_floor.contains(txid) {
                matched_with_floor = matched_with_floor.saturating_add(1);
            }
        }

        if mined_known == 0 {
            return None;
        }

        let match_bps = ((u64::from(matched_with_floor) * 10_000
            + u64::from(mined_known) / 2)
            / u64::from(mined_known))
        .min(10_000) as u16;
        let exact_match_bps = ((u64::from(matched_exact) * 10_000
            + u64::from(mined_known) / 2)
            / u64::from(mined_known))
        .min(10_000) as u16;

        let sample = BlockMatchSample {
            height,
            mined_known,
            mined_unknown,
            matched_exact,
            matched_with_floor,
            match_bps,
            exact_match_bps,
        };
        self.samples.push_back(sample.clone());
        while self.samples.len() > MAX_MATCH_HISTORY {
            self.samples.pop_front();
        }
        Some(sample)
    }

    /// Weighted rolling accuracy across all retained blocks:
    /// `(match_bps_including_contested_floor, exact_match_bps, block_count)`.
    pub fn rolling_summary(&self) -> (Option<u16>, Option<u16>, u8) {
        if self.samples.is_empty() {
            return (None, None, 0);
        }
        let mut total_known: u64 = 0;
        let mut total_floor: u64 = 0;
        let mut total_exact: u64 = 0;
        for s in &self.samples {
            total_known += u64::from(s.mined_known);
            total_floor += u64::from(s.matched_with_floor);
            total_exact += u64::from(s.matched_exact);
        }
        if total_known == 0 {
            return (None, None, 0);
        }
        let floor_bps = ((total_floor * 10_000 + total_known / 2) / total_known)
            .min(10_000) as u16;
        let exact_bps = ((total_exact * 10_000 + total_known / 2) / total_known)
            .min(10_000) as u16;
        (Some(floor_bps), Some(exact_bps), self.samples.len() as u8)
    }

    pub fn last_sample(&self) -> Option<&BlockMatchSample> {
        self.samples.back()
    }
}

/// Assert helper shared by tests to prove 100.000% server-client parity across
/// every transaction in `snapshot`.
#[cfg(test)]
pub fn assert_client_parity(
    snapshot: &DagSnapshot,
    built: &BuiltNextBlockProjection,
) {
    assert!(
        !built.projection.exceptions_truncated,
        "parity assertion expects non-truncated exceptions"
    );
    let idx = NextBlockIndex::new(built.projection.clone());
    for i in 0..snapshot.len() {
        let txid = &snapshot.txids[i];
        let status = idx.classify(
            txid,
            Some(snapshot.fees[i]),
            Some(snapshot.vsizes[i]),
        );
        let is_contested = built.contested_floor_txids.contains(txid);
        let is_included = built.included_txids.contains(txid);
        if is_contested {
            assert_eq!(
                status,
                NextBlockStatus::ContestedAtFloor,
                "contested floor tx {txid} must classify as ContestedAtFloor"
            );
        } else if is_included {
            assert!(
                matches!(status, NextBlockStatus::LikelyIn { .. }),
                "included tx {txid} must classify as LikelyIn, got {status:?}"
            );
        } else {
            assert!(
                matches!(status, NextBlockStatus::LaterBlock { .. }),
                "excluded tx {txid} must classify as LaterBlock, got {status:?}"
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_id(n: u32) -> String {
        format!("{n:064x}")
    }

    #[test]
    fn standalone_packing_respects_weight_budget_and_tail_skips_giant() {
        let mut dag = MempoolDag::new();
        dag.mark_package_graph_seeded();
        // Budget = 4,000 WU (1,000 vB):
        // tx1: 100 sat/vB, 2,000 WU (fits -> 2,000 used)
        // tx2:  50 sat/vB, 1,600 WU (fits -> 3,600 used)
        // tx3:  40 sat/vB, 1,200 WU (too big for remaining 400 WU -> tail-skipped)
        // tx4:  10 sat/vB,   400 WU (fits remaining 400 WU -> 4,000 used!)
        // tx5:   5 sat/vB,   400 WU (out)
        dag.upsert(mk_id(1), 50_000, 500, 2_000, 100, Some(vec![]));
        dag.upsert(mk_id(2), 20_000, 400, 1_600, 101, Some(vec![]));
        dag.upsert(mk_id(3), 12_000, 300, 1_200, 102, Some(vec![]));
        dag.upsert(mk_id(4), 1_000, 100, 400, 103, Some(vec![]));
        dag.upsert(mk_id(5), 500, 100, 400, 104, Some(vec![]));

        let snap = dag.snapshot();
        let built = build_next_block_projection(
            &GreedyAncestorPacker,
            &snap,
            1,
            1_700_000_000,
            4_000,
            (None, 0),
        );

        assert!(built.projection.is_full_block);
        assert_eq!(built.projection.projected_weight, 4_000);
        assert!(built.included_txids.contains(&mk_id(1)));
        assert!(built.included_txids.contains(&mk_id(2)));
        assert!(!built.included_txids.contains(&mk_id(3)));
        assert!(built.included_txids.contains(&mk_id(4)));
        assert!(!built.included_txids.contains(&mk_id(5)));
        // Clearing cutoff is tx2 (50 sat/vB) before tail-skip, so tiny tail-fill
        // tx4 enters via included_tail_exceptions (not CPFP) rather than falsely
        // putting tx3 in.
        assert_eq!(built.projection.cutoff_fee, 20_000);
        assert_eq!(built.projection.cutoff_vsize, 400);
        assert_eq!(built.projection.cpfp_rescued_count, 0);
        assert!(built.projection.included_exceptions.is_empty());
        assert_eq!(built.projection.included_tail_exceptions.len(), 1);
        let idx = NextBlockIndex::new(built.projection.clone());
        assert_eq!(
            idx.classify(&mk_id(4), Some(1_000), Some(100)),
            NextBlockStatus::LikelyIn { via_cpfp: false }
        );
        assert_client_parity(&snap, &built);
    }

    #[test]
    fn bip331_1p1c_and_cpfp_rescue_pull_low_fee_parent_into_block_1() {
        let mut dag = MempoolDag::new();
        dag.mark_package_graph_seeded();
        // Budget = 4,000 WU (1,000 vB).
        // Cutoff around 15 sat/vB:
        // - 0-fee 1P1C parent (200 vB, 0 sats) + child (200 vB, 10,000 sats) => 25 sat/vB effective!
        // - 1 sat/vB CPFP parent (200 vB, 200 sats) + child (200 vB, 7,800 sats) => 20 sat/vB effective!
        // - Standalone high (200 vB, 3,000 sats = 15 sat/vB) -> fits last 200 vB!
        // - Standalone medium (200 vB, 2,000 sats = 10 sat/vB) -> out!
        dag.upsert(mk_id(10), 0, 200, 800, 100, Some(vec![]));
        dag.upsert(mk_id(11), 10_000, 200, 800, 101, Some(vec![mk_id(10)]));

        dag.upsert(mk_id(20), 200, 200, 800, 102, Some(vec![]));
        dag.upsert(mk_id(21), 7_800, 200, 800, 103, Some(vec![mk_id(20)]));

        dag.upsert(mk_id(30), 3_000, 200, 800, 104, Some(vec![]));
        dag.upsert(mk_id(40), 2_000, 200, 800, 105, Some(vec![]));

        let snap = dag.snapshot();
        let built = build_next_block_projection(
            &GreedyAncestorPacker,
            &snap,
            1,
            1_700_000_000,
            4_000,
            (None, 0),
        );

        assert!(built.included_txids.contains(&mk_id(10)));
        assert!(built.included_txids.contains(&mk_id(11)));
        assert!(built.included_txids.contains(&mk_id(20)));
        assert!(built.included_txids.contains(&mk_id(21)));
        assert!(built.included_txids.contains(&mk_id(30)));
        assert!(!built.included_txids.contains(&mk_id(40)));
        assert_eq!(built.projection.cpfp_rescued_count, 2);

        let idx = NextBlockIndex::new(built.projection.clone());
        assert_eq!(
            idx.classify(&mk_id(10), Some(0), Some(200)),
            NextBlockStatus::LikelyIn { via_cpfp: true }
        );
        assert_eq!(
            idx.classify(&mk_id(20), Some(200), Some(200)),
            NextBlockStatus::LikelyIn { via_cpfp: true }
        );
        assert_client_parity(&snap, &built);
    }

    #[test]
    fn parent_drag_blocks_high_fee_child_and_flags_excluded_exception() {
        let mut dag = MempoolDag::new();
        dag.mark_package_graph_seeded();
        // Budget = 2,000 WU (500 vB).
        // Standalone txs filling 500 vB at 20 sat/vB:
        dag.upsert(mk_id(1), 5_000, 250, 1_000, 100, Some(vec![]));
        dag.upsert(mk_id(2), 5_000, 250, 1_000, 101, Some(vec![]));
        // Huge 1 sat/vB parent (1,000 vB, 1,000 sats) + high-fee 50 sat/vB child (100 vB, 5,000 sats)
        // Combined effective = 6,000 / 1,100 = 5.45 sat/vB (< 20 sat/vB cutoff)!
        dag.upsert(mk_id(3), 1_000, 1_000, 4_000, 102, Some(vec![]));
        dag.upsert(mk_id(4), 5_000, 100, 400, 103, Some(vec![mk_id(3)]));

        let snap = dag.snapshot();
        let built = build_next_block_projection(
            &GreedyAncestorPacker,
            &snap,
            1,
            1_700_000_000,
            2_000,
            (None, 0),
        );

        assert!(built.included_txids.contains(&mk_id(1)));
        assert!(built.included_txids.contains(&mk_id(2)));
        assert!(!built.included_txids.contains(&mk_id(3)));
        assert!(!built.included_txids.contains(&mk_id(4)));
        assert_eq!(built.projection.parent_blocked_count, 1);

        let idx = NextBlockIndex::new(built.projection.clone());
        assert_eq!(
            idx.classify(&mk_id(4), Some(5_000), Some(100)),
            NextBlockStatus::LaterBlock {
                blocked_by_parent: true
            }
        );
        assert_client_parity(&snap, &built);

        // Once the heavy parent confirms in a block, child becomes standalone
        // and immediately leaps into Block 1!
        dag.remove_txids(&[mk_id(3)]);
        let snap2 = dag.snapshot();
        let built2 = build_next_block_projection(
            &GreedyAncestorPacker,
            &snap2,
            2,
            1_700_000_010,
            2_000,
            (None, 0),
        );
        assert!(built2.included_txids.contains(&mk_id(4)));
        assert_client_parity(&snap2, &built2);
    }

    #[test]
    fn diamond_dag_counts_shared_grandparent_once_and_orders_topologically() {
        let mut dag = MempoolDag::new();
        dag.mark_package_graph_seeded();
        // Diamond: GP (100 vB, 0 sats) -> P1 (100 vB, 0 sats) & P2 (100 vB, 0 sats) -> Child (100 vB, 12,000 sats)
        // True combined size = 400 vB, combined fee = 12,000 => 30 sat/vB (NOT 24 sat/vB from double-counting GP!)
        // Competing standalone tx at 27 sat/vB (400 vB, 10,800 sats).
        dag.upsert(mk_id(1), 0, 100, 400, 100, Some(vec![]));
        dag.upsert(mk_id(2), 0, 100, 400, 101, Some(vec![mk_id(1)]));
        dag.upsert(mk_id(3), 0, 100, 400, 102, Some(vec![mk_id(1)]));
        dag.upsert(
            mk_id(4),
            12_000,
            100,
            400,
            103,
            Some(vec![mk_id(2), mk_id(3)]),
        );
        dag.upsert(mk_id(5), 10_800, 400, 1_600, 104, Some(vec![]));

        let snap = dag.snapshot();
        let packed = GreedyAncestorPacker.pack(
            &snap,
            PackOptions {
                max_blocks: 1,
                block_weight_budget: 1_600,
            },
        );
        assert_eq!(packed.blocks.len(), 1);
        let b0 = &packed.blocks[0];
        let ordered_ids: Vec<&str> = b0
            .tx_indices
            .iter()
            .map(|&i| snap.txids[i as usize].as_str())
            .collect();
        // Diamond wins over 27 sat/vB standalone because GP is counted once (30 > 27)
        assert_eq!(ordered_ids.len(), 4);
        assert!(!ordered_ids.contains(&mk_id(5).as_str()));
        let pos = |id: u32| {
            let s = mk_id(id);
            ordered_ids.iter().position(|&x| x == s).unwrap()
        };
        assert!(pos(1) < pos(2) && pos(1) < pos(3));
        assert!(pos(2) < pos(4) && pos(3) < pos(4));
    }

    #[test]
    fn sub_vbyte_weight_rounding_maintains_exact_client_parity() {
        let mut dag = MempoolDag::new();
        dag.mark_package_graph_seeded();
        // Two transactions both report vsize = 111, fee = 1110 (both look like 10.0 sat/vB on client),
        // but tx1 has exact weight 441 WU (higher sat/WU!) while tx2 has exact weight 444 WU.
        // Budget = 444 WU -> only tx1 fits!
        dag.upsert(mk_id(1), 1_110, 111, 441, 100, Some(vec![]));
        dag.upsert(mk_id(2), 1_110, 111, 444, 101, Some(vec![]));

        let snap = dag.snapshot();
        let built = build_next_block_projection(
            &GreedyAncestorPacker,
            &snap,
            1,
            1_700_000_000,
            444,
            (None, 0),
        );
        assert!(built.included_txids.contains(&mk_id(1)));
        assert!(!built.included_txids.contains(&mk_id(2)));
        assert!(built.projection.cutoff_contested);
        assert_client_parity(&snap, &built);
    }

    #[test]
    fn flat_fee_floor_overflow_marks_contested_floor_honestly() {
        let mut dag = MempoolDag::new();
        dag.mark_package_graph_seeded();
        // Budget = 2,000 WU (500 vB).
        // 1 high-fee tx: 200 vB @ 5 sat/vB
        // 6 floor txs: 100 vB @ 1.0 sat/vB each (only 3 fit in the remaining 300 vB)
        dag.upsert(mk_id(1), 1_000, 200, 800, 100, Some(vec![]));
        for i in 2..=7 {
            dag.upsert(
                mk_id(i),
                100,
                100,
                400,
                100 + u64::from(i),
                Some(vec![]),
            );
        }

        let snap = dag.snapshot();
        let built = build_next_block_projection(
            &GreedyAncestorPacker,
            &snap,
            1,
            1_700_000_000,
            2_000,
            (None, 0),
        );

        assert!(built.projection.is_full_block);
        assert!(built.projection.cutoff_contested);
        assert_eq!(built.projection.cutoff_fee, 100);
        assert_eq!(built.projection.cutoff_vsize, 100);
        assert_eq!(built.projection.tied_at_cutoff_count, 6);
        assert_eq!(built.projection.tied_slots_remaining_vb, 300);
        assert!(built.projection.included_exceptions.is_empty());
        assert!(built.projection.excluded_exceptions.is_empty());
        assert_client_parity(&snap, &built);
    }

    #[test]
    fn quiet_sub_block_mempool_marks_all_enriched_txs_likely_in() {
        let mut dag = MempoolDag::new();
        dag.mark_package_graph_seeded();
        dag.upsert(mk_id(1), 100, 100, 400, 100, Some(vec![]));
        dag.upsert(mk_id(2), 0, 200, 800, 101, Some(vec![]));

        let snap = dag.snapshot();
        let built = build_next_block_projection(
            &GreedyAncestorPacker,
            &snap,
            1,
            1_700_000_000,
            DEFAULT_TX_WEIGHT_BUDGET,
            (None, 0),
        );
        assert!(!built.projection.is_full_block);
        assert_eq!(built.projection.projected_tx_count, 2);
        assert!(built.projection.included_exceptions.is_empty());
        assert!(built.projection.excluded_exceptions.is_empty());
        assert_client_parity(&snap, &built);
    }

    #[test]
    fn zero_fit_tiny_budget_marks_all_txs_later_block() {
        let mut dag = MempoolDag::new();
        dag.mark_package_graph_seeded();
        dag.upsert(mk_id(1), 1_000, 200, 800, 100, Some(vec![]));
        dag.upsert(mk_id(2), 500, 100, 400, 101, Some(vec![]));

        let snap = dag.snapshot();
        let zero_fit = build_next_block_projection(
            &GreedyAncestorPacker,
            &snap,
            1,
            1_700_000_001,
            100,
            (None, 0),
        );
        assert!(zero_fit.projection.is_full_block);
        assert_eq!(zero_fit.projection.projected_tx_count, 0);
        assert_client_parity(&snap, &zero_fit);
    }

    #[test]
    fn non_causal_package_members_are_not_mislabeled_cpfp_or_parent_blocked() {
        // Case A: leaf child sitting on a contested fee floor whose higher-fee
        // parent was already packed must NOT be counted as CPFP-rescued or
        // labeled `via_cpfp: true`.
        let mut dag_a = MempoolDag::new();
        dag_a.mark_package_graph_seeded();
        // Budget = 2,000 WU (500 vB).
        // Parent (200 vB @ 10 sat/vB) enters first (remaining 300 vB).
        // Leaf child (100 vB @ 1 sat/vB, depends on parent) + 4 standalone txs
        // (100 vB @ 1 sat/vB each) compete for the remaining 300 vB at 1 sat/vB.
        dag_a.upsert(mk_id(1), 2_000, 200, 800, 100, Some(vec![]));
        dag_a.upsert(mk_id(2), 100, 100, 400, 101, Some(vec![mk_id(1)]));
        for i in 3..=6 {
            dag_a.upsert(
                mk_id(i),
                100,
                100,
                400,
                100 + u64::from(i),
                Some(vec![]),
            );
        }
        let snap_a = dag_a.snapshot();
        let built_a = build_next_block_projection(
            &GreedyAncestorPacker,
            &snap_a,
            1,
            1_700_000_000,
            2_000,
            (None, 0),
        );
        assert!(built_a.projection.cutoff_contested);
        assert_eq!(built_a.projection.cpfp_rescued_count, 0);
        assert!(built_a.projection.included_exceptions.is_empty());
        let idx_a = NextBlockIndex::new(built_a.projection.clone());
        assert_eq!(
            idx_a.classify(&mk_id(2), Some(100), Some(100)),
            NextBlockStatus::ContestedAtFloor
        );
        assert_client_parity(&snap_a, &built_a);

        // Case B: root parent (no parents, has a lower-fee child) tail-skipped
        // solely because it doesn't fit remaining weight must land in
        // `excluded_tail_exceptions` (NOT `excluded_exceptions`) so it does NOT
        // claim `blocked_by_parent: true` or increment `parent_blocked_count`.
        let mut dag_b = MempoolDag::new();
        dag_b.mark_package_graph_seeded();
        // Budget = 400_000 WU (100,000 vB), tail_guard_wu = 1,600 WU (400 vB).
        // tx1: 80,000 vB @ 100 sat/vB -> fits (20,000 vB left)
        // tx2: root parent 25,000 vB @ 50 sat/vB -> skipped (25,000 > 20,000 left)!
        // tx3: child of tx2, 100 vB @ 1 sat/vB -> below cutoff
        // tx4..tx10: 7 standalone txs of 2,800 vB @ 10 sat/vB (19,600 vB total) -> all fit!
        // Because 7 txs @ 10 sat/vB fit with remaining_before >= 400 vB, optimal
        // cutoff is 10 sat/vB (1 excluded tail exception tx2 vs 7 included exceptions).
        dag_b.upsert(mk_id(1), 8_000_000, 80_000, 320_000, 100, Some(vec![]));
        dag_b.upsert(mk_id(2), 1_250_000, 25_000, 100_000, 101, Some(vec![]));
        dag_b.upsert(mk_id(3), 100, 100, 400, 102, Some(vec![mk_id(2)]));
        for i in 4..=10 {
            dag_b.upsert(
                mk_id(i),
                28_000,
                2_800,
                11_200,
                100 + u64::from(i),
                Some(vec![]),
            );
        }
        let snap_b = dag_b.snapshot();
        let built_b = build_next_block_projection(
            &GreedyAncestorPacker,
            &snap_b,
            1,
            1_700_000_000,
            400_000,
            (None, 0),
        );
        assert!(!built_b.included_txids.contains(&mk_id(2)));
        assert_eq!(built_b.projection.parent_blocked_count, 0);
        assert!(built_b.projection.excluded_exceptions.is_empty());
        assert_eq!(built_b.projection.excluded_tail_exceptions.len(), 1);
        let idx_b = NextBlockIndex::new(built_b.projection.clone());
        assert_eq!(
            idx_b.classify(&mk_id(2), Some(1_250_000), Some(25_000)),
            NextBlockStatus::LaterBlock {
                blocked_by_parent: false
            }
        );
        assert_client_parity(&snap_b, &built_b);
    }

    #[test]
    fn flat_rate_peel_chains_below_last_standalone_set_cutoff_without_fake_cpfp(
    ) {
        let mut dag = MempoolDag::new();
        dag.mark_package_graph_seeded();
        // Budget = 4,000 WU (1,000 vB):
        // - tx1 standalone: 300 vB @ 10 sat/vB -> fits (700 vB left)
        // - CPFP pair: tx2 parent (100 vB @ 1 sat/vB) + tx3 child (100 vB @ 5 sat/vB) => 3 sat/vB eff -> fits (500 vB left)
        // - Flat 3-tx peel chain (tx4 -> tx5 -> tx6): each 100 vB @ 2 sat/vB (NOT CPFP!) -> fits (200 vB left)
        // - Another flat 2-tx peel chain (tx7 -> tx8): each 100 vB @ 2 sat/vB -> fits (0 vB left)
        // - Excluded standalone tx9: 100 vB @ 1 sat/vB -> out
        dag.upsert(mk_id(1), 3_000, 300, 1_200, 100, Some(vec![]));
        dag.upsert(mk_id(2), 100, 100, 400, 101, Some(vec![]));
        dag.upsert(mk_id(3), 500, 100, 400, 102, Some(vec![mk_id(2)]));
        dag.upsert(mk_id(4), 200, 100, 400, 103, Some(vec![]));
        dag.upsert(mk_id(5), 200, 100, 400, 104, Some(vec![mk_id(4)]));
        dag.upsert(mk_id(6), 200, 100, 400, 105, Some(vec![mk_id(5)]));
        dag.upsert(mk_id(7), 200, 100, 400, 106, Some(vec![]));
        dag.upsert(mk_id(8), 200, 100, 400, 107, Some(vec![mk_id(7)]));
        dag.upsert(mk_id(9), 100, 100, 400, 108, Some(vec![]));

        let snap = dag.snapshot();
        let built = build_next_block_projection(
            &GreedyAncestorPacker,
            &snap,
            1,
            1_700_000_000,
            4_000,
            (None, 0),
        );
        // Cutoff must track the 2 sat/vB package body, NOT freeze at standalone 10 sat/vB.
        assert_eq!(built.projection.cutoff_sat_per_vb(), 2.0);
        // Only the genuine 1 sat/vB CPFP parent (tx2) counts as CPFP-rescued.
        assert_eq!(built.projection.cpfp_rescued_count, 1);
        assert_eq!(built.projection.included_exceptions.len(), 1);
        assert!(built.projection.included_tail_exceptions.is_empty());
        // Effective vSize-weighted median stays monotonic (>= 2.0 sat/vB cutoff).
        assert!(built.projection.median_fee_rate_x100 >= 200);
        let idx = NextBlockIndex::new(built.projection.clone());
        assert_eq!(
            idx.classify(&mk_id(2), Some(100), Some(100)),
            NextBlockStatus::LikelyIn { via_cpfp: true }
        );
        assert_eq!(
            idx.classify(&mk_id(4), Some(200), Some(100)),
            NextBlockStatus::LikelyIn { via_cpfp: false }
        );
        assert_client_parity(&snap, &built);
    }

    #[test]
    fn multi_block_packing_requeues_tail_skipped_txs_for_block_2() {
        let mut dag = MempoolDag::new();
        dag.mark_package_graph_seeded();
        // Budget = 1,000 WU per block:
        // tx1 (600 WU, 10 sat/vB) -> Block 1
        // tx2 (600 WU,  9 sat/vB) -> tail-skipped in Block 1, MUST land first in Block 2!
        // tx3 (400 WU,  2 sat/vB) -> fills Block 1 tail
        // tx4 (400 WU,  1 sat/vB) -> Block 2
        dag.upsert(mk_id(1), 1_500, 150, 600, 100, Some(vec![]));
        dag.upsert(mk_id(2), 1_350, 150, 600, 101, Some(vec![]));
        dag.upsert(mk_id(3), 200, 100, 400, 102, Some(vec![]));
        dag.upsert(mk_id(4), 100, 100, 400, 103, Some(vec![]));

        let snap = dag.snapshot();
        let packed = GreedyAncestorPacker.pack(
            &snap,
            PackOptions {
                max_blocks: 2,
                block_weight_budget: 1_000,
            },
        );
        assert_eq!(packed.blocks.len(), 2);
        assert_eq!(packed.blocks[0].total_weight, 1_000);
        assert_eq!(packed.blocks[1].total_weight, 1_000);
        let b1_ids: Vec<&str> = packed.blocks[1]
            .tx_indices
            .iter()
            .map(|&i| snap.txids[i as usize].as_str())
            .collect();
        assert_eq!(b1_ids[0], mk_id(2));
        assert_eq!(b1_ids[1], mk_id(4));
    }

    #[test]
    fn block_match_tracker_scores_rolling_accuracy_and_skips_coinbase() {
        let mut tracker = BlockMatchTracker::new();
        let mempool: HashSet<String> = (1..=10).map(mk_id).collect();
        let included: HashSet<String> = (1..=7).map(mk_id).collect();
        let contested: HashSet<String> = (8..=9).map(mk_id).collect();
        // Mined: coinbase(0) + 1..=7 (exact) + 8 (floor) + 10 (miss) + 99 (OOB unknown)
        let mined = vec![
            mk_id(0),
            mk_id(1),
            mk_id(2),
            mk_id(3),
            mk_id(4),
            mk_id(5),
            mk_id(6),
            mk_id(7),
            mk_id(8),
            mk_id(10),
            mk_id(99),
        ];
        let sample = tracker
            .record_block(
                900_000,
                &mined,
                |id| mempool.contains(id),
                &included,
                &contested,
            )
            .expect("should record sample");
        assert_eq!(sample.mined_known, 9);
        assert_eq!(sample.mined_unknown, 1);
        assert_eq!(sample.matched_exact, 7);
        assert_eq!(sample.matched_with_floor, 8);
        assert_eq!(sample.match_bps, 8889); // 8 / 9
        assert_eq!(sample.exact_match_bps, 7778); // 7 / 9

        // Duplicate height is ignored
        assert!(tracker
            .record_block(
                900_000,
                &mined,
                |id| mempool.contains(id),
                &included,
                &contested,
            )
            .is_none());

        let (floor_bps, exact_bps, count) = tracker.rolling_summary();
        assert_eq!(floor_bps, Some(8889));
        assert_eq!(exact_bps, Some(7778));
        assert_eq!(count, 1);
    }

    #[test]
    fn stress_50k_txs_with_packages_maintains_100pct_client_parity() {
        let mut dag = MempoolDag::new();
        dag.mark_package_graph_seeded();

        // 48,000 standalone transactions across realistic fee tiers (1..60 sat/vB)
        // plus 1,000 2-tx CPFP / parent-blocked packages (2,000 txs total) = 50k.
        for i in 0..48_000u32 {
            let vsize = 140 + (i % 300);
            let weight = vsize * 4 - (i % 4);
            let rate = 1 + (i % 60) as u64;
            let fee = rate * u64::from(vsize);
            dag.upsert(
                mk_id(i + 1),
                fee,
                vsize,
                weight,
                1_700_000_000 + u64::from(i),
                Some(Vec::new()),
            );
        }
        for p in 0..1_000u32 {
            let parent_id = mk_id(50_000 + p * 2);
            let child_id = mk_id(50_000 + p * 2 + 1);
            if p % 2 == 0 {
                // CPFP rescue: low parent + huge child
                dag.upsert(
                    parent_id.clone(),
                    200,
                    200,
                    800,
                    1_700_050_000 + u64::from(p),
                    Some(Vec::new()),
                );
                dag.upsert(
                    child_id,
                    25_000,
                    150,
                    600,
                    1_700_050_001 + u64::from(p),
                    Some(vec![parent_id]),
                );
            } else {
                // Parent-blocked: giant low-fee parent + small high-fee child
                dag.upsert(
                    parent_id.clone(),
                    2_000,
                    2_000,
                    8_000,
                    1_700_060_000 + u64::from(p),
                    Some(Vec::new()),
                );
                dag.upsert(
                    child_id,
                    7_000,
                    100,
                    400,
                    1_700_060_001 + u64::from(p),
                    Some(vec![parent_id]),
                );
            }
        }

        let snap = dag.snapshot();
        assert_eq!(snap.len(), 50_000);
        let built = build_next_block_projection(
            &GreedyAncestorPacker,
            &snap,
            7,
            1_700_100_000,
            DEFAULT_TX_WEIGHT_BUDGET,
            (None, 0),
        );
        assert!(built.projection.is_full_block);
        assert!(built.projection.projected_weight <= DEFAULT_TX_WEIGHT_BUDGET);
        assert!(built.projection.cpfp_rescued_count > 0);
        assert!(built.projection.parent_blocked_count > 0);
        assert_client_parity(&snap, &built);
    }

    #[tokio::test]
    #[ignore = "requires live Bitcoin Core RPC via BITCOIN_STATS_RPC_URL"]
    async fn live_core_getblocktemplate_oracle_matches_greedy_packer() {
        let mut dotenv_vars = HashMap::<String, String>::new();
        if let Ok(contents) = std::fs::read_to_string(".env") {
            for line in contents.lines() {
                let trimmed = line.trim();
                if trimmed.is_empty() || trimmed.starts_with('#') {
                    continue;
                }
                if let Some((k, v)) = trimmed.split_once('=') {
                    let val = v.trim().trim_matches('"').trim_matches('\'');
                    dotenv_vars.insert(k.trim().to_string(), val.to_string());
                }
            }
        }
        let get_var = |k: &str| {
            std::env::var(k)
                .ok()
                .or_else(|| dotenv_vars.get(k).cloned())
        };
        let cfg = crate::stats::config::StatsConfig {
            rpc_url: get_var("BITCOIN_STATS_RPC_URL")
                .expect("BITCOIN_STATS_RPC_URL must be set in env or .env"),
            rpc_user: get_var("BITCOIN_STATS_RPC_USER")
                .unwrap_or_else(|| "bitcoin".to_string()),
            rpc_password: get_var("BITCOIN_STATS_RPC_PASSWORD")
                .unwrap_or_default(),
            db_path: std::path::PathBuf::from("./bitcoin_stats.db"),
            initial_ingest_count: 0,
            zmq_tx_url: None,
            zmq_block_url: None,
            zmq_sequence_url: None,
            ops_addr: None,
            ops_token: None,
        };
        let rpc = crate::stats::rpc::BitcoinRpc::new(
            cfg.rpc_url,
            cfg.rpc_user,
            cfg.rpc_password,
        );

        // Fetch verbose mempool + Core's own BlockAssembler template back-to-back.
        let entries = rpc
            .get_raw_mempool_verbose()
            .await
            .expect("getrawmempool verbose failed");
        let gbt_txids = rpc
            .get_block_template_txids()
            .await
            .expect("getblocktemplate failed");

        let mut dag = MempoolDag::new();
        dag.mark_package_graph_seeded();
        for e in &entries {
            dag.upsert(
                e.txid.clone(),
                e.fee,
                e.vsize,
                e.weight,
                e.time,
                Some(e.depends.clone()),
            );
        }
        let snap = dag.snapshot();
        let t0 = std::time::Instant::now();
        let built = build_next_block_projection(
            &GreedyAncestorPacker,
            &snap,
            1,
            0,
            DEFAULT_TX_WEIGHT_BUDGET,
            (None, 0),
        );
        let elapsed_ms = t0.elapsed().as_millis();

        let mempool_set: HashSet<&str> =
            entries.iter().map(|e| e.txid.as_str()).collect();
        let known_gbt: Vec<&str> = gbt_txids
            .iter()
            .map(String::as_str)
            .filter(|id| mempool_set.contains(id))
            .collect();
        let matched_exact = known_gbt
            .iter()
            .filter(|&&id| built.included_txids.contains(id))
            .count();
        let matched_with_floor = known_gbt
            .iter()
            .filter(|&&id| {
                built.included_txids.contains(id)
                    || built.contested_floor_txids.contains(id)
            })
            .count();
        let denom = known_gbt.len().max(1);
        let exact_pct = (matched_exact as f64 / denom as f64) * 100.0;
        let floor_pct = (matched_with_floor as f64 / denom as f64) * 100.0;

        eprintln!(
            "[next-block-oracle] mempool={} gbt={} known={} exact={}/{} ({:.2}%) with_floor={}/{} ({:.2}%) contested={} pack={}ms",
            entries.len(),
            gbt_txids.len(),
            known_gbt.len(),
            matched_exact,
            denom,
            exact_pct,
            matched_with_floor,
            denom,
            floor_pct,
            built.projection.cutoff_contested,
            elapsed_ms,
        );
        assert_client_parity(&snap, &built);
        assert!(
            floor_pct >= 98.0,
            "expected >= 98.0% overlap with Core getblocktemplate (with floor ties), got {floor_pct:.2}% (exact {exact_pct:.2}%)"
        );
    }
}
