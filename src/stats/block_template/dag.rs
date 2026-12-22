//! Server-side mempool dependency DAG (`MempoolDag`) and immutable CSR
//! snapshot (`DagSnapshot`) passed to [`super::TemplatePacker`] off-lock.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

/// Server-only mempool node metadata stored in [`MempoolDag`].
/// Never serialized into `CompactTx` or sent to WASM.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DagNodeMeta {
    pub fee: u64,
    pub vsize: u32,
    pub weight: u32,
    pub first_seen: u64,
    /// Direct unconfirmed parent txids (`depends` from Core RPC), stored as
    /// shared `Arc<str>` so `DagSnapshot` and reverse edges incur zero heap
    /// string clones.
    pub depends: Vec<Arc<str>>,
}

/// Authoritative server-side mempool dependency graph kept in lockstep with
/// `HeartbeatStore`'s live mempool membership.
#[derive(Clone, Debug, Default)]
pub struct MempoolDag {
    nodes: HashMap<Arc<str>, DagNodeMeta>,
    /// Reverse index (`parent_txid -> child_txids`) so block confirmation and
    /// removal strip departed parents in O(affected_children) instead of
    /// scanning the entire mempool.
    children: HashMap<Arc<str>, Vec<Arc<str>>>,
    /// Incrementally maintained sum of `depends.len()` across all nodes so
    /// `/ops` and `/metrics` read `edge_count()` in O(1) without scanning.
    edge_count: usize,
    generation: u64,
    package_graph_seeded: bool,
}

/// Lightweight snapshot of a DAG node and its incident edges captured during
/// optimistic `remove_from_dag` eviction so a fast `Remove -> Add` re-admission
/// within the 500 ms ZMQ batch window restores the node and any surviving child
/// links losslessly.
#[derive(Debug, Clone)]
pub struct StashedDagNode {
    pub fee: u64,
    pub vsize: u32,
    pub weight: u32,
    pub first_seen: u64,
    pub depends: Vec<String>,
    pub children: Vec<String>,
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

    /// True if any surviving DAG node references `txid` as a parent (even when
    /// `txid` itself was not yet enriched into `self.nodes`).
    pub fn has_children(&self, txid: &str) -> bool {
        self.children.contains_key(txid)
    }

    /// Snapshot a node's metadata plus both parent (`depends`) and reverse
    /// (`children`) edges before optimistic removal.
    pub fn snapshot_node(&self, txid: &str) -> Option<StashedDagNode> {
        let meta = self.nodes.get(txid)?;
        let depends = meta.depends.iter().map(|d| d.to_string()).collect();
        let children = self
            .children
            .get(txid)
            .map(|kids| kids.iter().map(|c| c.to_string()).collect())
            .unwrap_or_default();
        Some(StashedDagNode {
            fee: meta.fee,
            vsize: meta.vsize,
            weight: meta.weight,
            first_seen: meta.first_seen,
            depends,
            children,
        })
    }

    /// Restore a previously stashed node and re-attach any surviving child
    /// edges that were stripped when it was optimistically removed.
    pub fn restore_stashed(&mut self, txid: String, stashed: StashedDagNode) {
        if stashed.vsize == 0 {
            return;
        }
        let StashedDagNode {
            fee,
            vsize,
            weight,
            first_seen,
            depends,
            children,
        } = stashed;
        self.upsert(
            txid.clone(),
            fee,
            vsize,
            weight,
            first_seen,
            Some(depends),
        );
        if children.is_empty() {
            return;
        }
        let Some((parent_arc, _)) = self.nodes.get_key_value(txid.as_str())
        else {
            return;
        };
        let parent_arc = Arc::clone(parent_arc);
        let mut relinked = false;
        for child_id in children {
            if child_id == txid {
                continue;
            }
            let Some((child_arc, _)) =
                self.nodes.get_key_value(child_id.as_str())
            else {
                continue;
            };
            let child_arc = Arc::clone(child_arc);
            if let Some(child_meta) = self.nodes.get_mut(child_arc.as_ref()) {
                if !child_meta.depends.iter().any(|p| p.as_ref() == txid) {
                    child_meta.depends.push(Arc::clone(&parent_arc));
                    child_meta.depends.sort_unstable();
                    self.edge_count = self.edge_count.saturating_add(1);
                    self.link_child(Arc::clone(&parent_arc), child_arc);
                    relinked = true;
                }
            }
        }
        if relinked {
            self.generation = self.generation.wrapping_add(1);
        }
    }

    pub fn edge_count(&self) -> usize {
        self.edge_count
    }

    fn intern_txid(&self, txid: &str) -> Arc<str> {
        if let Some((existing, _)) = self.nodes.get_key_value(txid) {
            Arc::clone(existing)
        } else if let Some((existing, _)) = self.children.get_key_value(txid) {
            Arc::clone(existing)
        } else {
            Arc::from(txid)
        }
    }

    /// Insert or update an enriched mempool member.
    ///
    /// Returns `true` when the DAG was actually inserted or mutated, `false`
    /// when the entry was ignored (`vsize == 0`) or completely unchanged.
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
    ) -> bool {
        if vsize == 0 {
            return false;
        }
        let normalized_depends: Option<Vec<Arc<str>>> = depends.map(|mut d| {
            d.retain(|p| p != &txid);
            d.sort_unstable();
            d.dedup();
            d.into_iter().map(|p| self.intern_txid(&p)).collect()
        });

        if let Some((existing_key, existing)) =
            self.nodes.get_key_value(txid.as_str())
        {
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
                return false;
            }
            let key_arc = Arc::clone(existing_key);
            let old_depends = if depends_changed {
                Some(existing.depends.clone())
            } else {
                None
            };
            if let Some(old_d) = old_depends {
                self.edge_count = self.edge_count.saturating_sub(old_d.len());
                for p in &old_d {
                    self.unlink_child(p.as_ref(), key_arc.as_ref());
                }
            }
            if let Some(new_d) = &normalized_depends {
                if depends_changed {
                    self.edge_count =
                        self.edge_count.saturating_add(new_d.len());
                    for p in new_d {
                        self.link_child(Arc::clone(p), Arc::clone(&key_arc));
                    }
                }
            }
            if let Some(slot) = self.nodes.get_mut(key_arc.as_ref()) {
                slot.fee = fee;
                slot.vsize = vsize;
                slot.weight = eff_weight;
                slot.first_seen = next_first_seen;
                if let Some(new_d) = normalized_depends {
                    slot.depends = new_d;
                }
            }
            self.generation = self.generation.wrapping_add(1);
            return true;
        }

        let key_arc: Arc<str> = self.intern_txid(&txid);
        let eff_weight = if weight > 0 {
            weight
        } else {
            vsize.saturating_mul(4)
        };
        let deps = normalized_depends.unwrap_or_default();
        self.edge_count = self.edge_count.saturating_add(deps.len());
        for p in &deps {
            self.link_child(Arc::clone(p), Arc::clone(&key_arc));
        }
        self.nodes.insert(
            key_arc,
            DagNodeMeta {
                fee,
                vsize,
                weight: eff_weight,
                first_seen,
                depends: deps,
            },
        );
        self.generation = self.generation.wrapping_add(1);
        true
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
            if let Some(old) = self.nodes.remove(txid.as_str()) {
                changed = true;
                self.edge_count =
                    self.edge_count.saturating_sub(old.depends.len());
                for parent in &old.depends {
                    if !departed_set.contains(parent.as_ref()) {
                        self.unlink_child(parent.as_ref(), txid.as_str());
                    }
                }
            }
            if let Some(kids) = self.children.remove(txid.as_str()) {
                for child_id in kids {
                    if departed_set.contains(child_id.as_ref()) {
                        continue;
                    }
                    if let Some(child) = self.nodes.get_mut(child_id.as_ref()) {
                        let before = child.depends.len();
                        child.depends.retain(|p| p.as_ref() != txid.as_str());
                        let removed_edges = before - child.depends.len();
                        if removed_edges > 0 {
                            self.edge_count =
                                self.edge_count.saturating_sub(removed_edges);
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
            .filter(|id| !surviving.contains(id.as_ref()))
            .map(|id| id.to_string())
            .collect();
        self.remove_txids(&removed);
    }

    /// Clone a dense, lock-free [`DagSnapshot`] suitable for off-lock packing
    /// on `spawn_blocking`. Uses shared `Arc<str>` txids (zero heap string
    /// clones) and flat CSR adjacency arrays (zero per-node `Vec` allocations).
    pub fn snapshot(&self) -> DagSnapshot {
        let n = self.nodes.len();
        let mut txids: Vec<Arc<str>> = Vec::with_capacity(n);
        let mut fees = Vec::with_capacity(n);
        let mut vsizes = Vec::with_capacity(n);
        let mut weights = Vec::with_capacity(n);
        let mut first_seen = Vec::with_capacity(n);
        let mut raw_depends: Vec<&[Arc<str>]> = Vec::with_capacity(n);
        let has_edges = self.edge_count > 0 && !self.children.is_empty();
        // Only parent txids present in `self.children` (~2-5% of mainnet txs)
        // can ever be resolved as a `depends` target, cutting SipHash inserts
        // under the read lock by ~20x on a 100k-150k tx mempool.
        let mut id_to_idx: HashMap<&str, u32> = if has_edges {
            HashMap::with_capacity(self.children.len())
        } else {
            HashMap::new()
        };

        for (txid, meta) in &self.nodes {
            let idx = txids.len() as u32;
            if has_edges && self.children.contains_key(txid) {
                id_to_idx.insert(txid.as_ref(), idx);
            }
            txids.push(Arc::clone(txid));
            fees.push(meta.fee);
            vsizes.push(meta.vsize);
            weights.push(meta.weight);
            first_seen.push(meta.first_seen);
            raw_depends.push(meta.depends.as_slice());
        }

        // Two-pass flat CSR build: zero per-node Vec<u32> heap allocations.
        let mut parent_offsets = vec![0u32; n + 1];
        let mut parent_edges: Vec<u32> = if has_edges {
            Vec::with_capacity(self.edge_count)
        } else {
            Vec::new()
        };
        let mut child_offsets = vec![0u32; n + 1];
        let mut child_edges: Vec<u32> = Vec::new();

        if has_edges && !id_to_idx.is_empty() {
            let mut child_counts = vec![0u32; n];
            for (i, deps) in raw_depends.into_iter().enumerate() {
                parent_offsets[i] = parent_edges.len() as u32;
                if deps.is_empty() {
                    continue;
                }
                let child_idx = i as u32;
                let row_start = parent_edges.len();
                for p_txid in deps {
                    if let Some(&p_idx) = id_to_idx.get(p_txid.as_ref()) {
                        if p_idx != child_idx
                            && !parent_edges[row_start..].contains(&p_idx)
                        {
                            parent_edges.push(p_idx);
                            child_counts[p_idx as usize] =
                                child_counts[p_idx as usize].saturating_add(1);
                        }
                    }
                }
            }
            parent_offsets[n] = parent_edges.len() as u32;

            let mut total_child_edges = 0u32;
            for i in 0..n {
                child_offsets[i] = total_child_edges;
                total_child_edges =
                    total_child_edges.saturating_add(child_counts[i]);
            }
            child_offsets[n] = total_child_edges;

            child_edges = vec![0u32; total_child_edges as usize];
            let mut write_pos = child_offsets[..n].to_vec();
            for i in 0..n {
                let start = parent_offsets[i] as usize;
                let end = parent_offsets[i + 1] as usize;
                if start == end {
                    continue;
                }
                let child_idx = i as u32;
                for &p_idx in &parent_edges[start..end] {
                    let pu = p_idx as usize;
                    let pos = write_pos[pu] as usize;
                    child_edges[pos] = child_idx;
                    write_pos[pu] += 1;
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
            parent_offsets,
            parent_edges,
            child_offsets,
            child_edges,
        }
    }

    fn link_child(&mut self, parent: Arc<str>, child: Arc<str>) {
        let entry = self.children.entry(parent).or_default();
        if !entry.iter().any(|c| c.as_ref() == child.as_ref()) {
            entry.push(child);
        }
    }

    fn unlink_child(&mut self, parent: &str, child: &str) {
        if let Some(entry) = self.children.get_mut(parent) {
            entry.retain(|c| c.as_ref() != child);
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
    pub txids: Vec<Arc<str>>,
    pub fees: Vec<u64>,
    pub vsizes: Vec<u32>,
    pub weights: Vec<u32>,
    pub first_seen: Vec<u64>,
    parent_offsets: Vec<u32>,
    parent_edges: Vec<u32>,
    child_offsets: Vec<u32>,
    child_edges: Vec<u32>,
}

impl DagSnapshot {
    pub fn len(&self) -> usize {
        self.txids.len()
    }

    pub fn is_empty(&self) -> bool {
        self.txids.is_empty()
    }

    #[inline]
    pub fn parents(&self, idx: usize) -> &[u32] {
        let start = self.parent_offsets[idx] as usize;
        let end = self.parent_offsets[idx + 1] as usize;
        &self.parent_edges[start..end]
    }

    #[inline]
    pub fn children(&self, idx: usize) -> &[u32] {
        let start = self.child_offsets[idx] as usize;
        let end = self.child_offsets[idx + 1] as usize;
        &self.child_edges[start..end]
    }

    #[inline]
    pub fn is_standalone(&self, idx: usize) -> bool {
        self.parents(idx).is_empty() && self.children(idx).is_empty()
    }
}
