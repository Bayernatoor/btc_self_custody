//! Bitcoin Core <= 30 greedy ancestor-feerate block template packer
//! (`GreedyAncestorPacker`).

use std::cmp::Ordering;
use std::collections::{BinaryHeap, HashMap};

use super::{
    DagSnapshot, PackOptions, PackedBlock, PackedTemplate, TemplatePacker,
    MAX_CONSECUTIVE_TAIL_SKIPS,
};

/// Heap entry for packaged nodes ordered by exact descending `u128` ancestor
/// fee-per-vsize ratio (matching Bitcoin Core's sigop-adjusted `GetTxSize()`),
/// then exact full-txid lexicographical rank (`txid_rank`, lower = earlier
/// txid, immune to SipHash `HashMap` iteration order), then `gen`.
/// Exact `anc_weight` is kept alongside for the 3.992 MWU block weight budget.
#[derive(Clone, Copy, Debug)]
struct PackageHeapItem {
    anc_fee: u64,
    anc_vsize: u32,
    anc_weight: u32,
    txid_rank: u32,
    idx: u32,
    gen: u32,
}

impl PartialEq for PackageHeapItem {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other) == Ordering::Equal
    }
}

impl Eq for PackageHeapItem {}

impl Ord for PackageHeapItem {
    fn cmp(&self, other: &Self) -> Ordering {
        let lhs = u128::from(self.anc_fee) * u128::from(other.anc_vsize);
        let rhs = u128::from(other.anc_fee) * u128::from(self.anc_vsize);
        lhs.cmp(&rhs)
            .then_with(|| other.txid_rank.cmp(&self.txid_rank))
            .then_with(|| self.gen.cmp(&other.gen))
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
/// (~5-10%), merging them in exact `u128` fee-per-vsize order while enforcing
/// the exact weight budget (`3,992,000 WU`).
#[derive(Clone, Copy, Debug, Default)]
pub struct GreedyAncestorPacker;

impl GreedyAncestorPacker {
    /// Collect all unincluded ancestors of `root` (including `root`) using a
    /// reusable monotonic stamp array so diamond DAGs count shared grandparents
    /// once with zero per-call HashSet allocation and full cycle immunity.
    /// Returns `(total_fee, total_vsize, total_weight)`.
    pub(super) fn collect_unincluded_ancestors(
        snapshot: &DagSnapshot,
        root: u32,
        included: &[bool],
        stamp_buf: &mut [u32],
        stamp: &mut u32,
        out: &mut Vec<u32>,
    ) -> (u64, u32, u32) {
        *stamp = stamp.wrapping_add(1);
        if *stamp == 0 {
            stamp_buf.fill(0);
            *stamp = 1;
        }
        let cur = *stamp;
        out.clear();
        if included[root as usize] {
            return (0, 0, 0);
        }
        stamp_buf[root as usize] = cur;
        out.push(root);
        let mut cursor = 0usize;
        let mut total_fee = 0u64;
        let mut total_vsize = 0u32;
        let mut total_weight = 0u32;

        while cursor < out.len() {
            let u = out[cursor] as usize;
            cursor += 1;
            total_fee = total_fee.saturating_add(snapshot.fees[u]);
            total_vsize = total_vsize.saturating_add(snapshot.vsizes[u]);
            total_weight = total_weight.saturating_add(snapshot.weights[u]);
            for &p in snapshot.parents(u) {
                let pu = p as usize;
                if !included[pu] && stamp_buf[pu] != cur {
                    stamp_buf[pu] = cur;
                    out.push(p);
                }
            }
        }
        (total_fee, total_vsize, total_weight)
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
                        for &p in snapshot.parents(u as usize) {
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
            for &c in snapshot.children(r as usize) {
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
            for &c in snapshot.children(u) {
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

/// Deterministic standalone descending order: exact `u128` sigop-adjusted
/// fee/vsize (matching Bitcoin Core's `GetTxSize()`), then lexicographical
/// `txid`.
#[inline]
fn cmp_standalone_desc(snapshot: &DagSnapshot, a: u32, b: u32) -> Ordering {
    let au = a as usize;
    let bu = b as usize;
    let lhs = u128::from(snapshot.fees[bu]) * u128::from(snapshot.vsizes[au]);
    let rhs = u128::from(snapshot.fees[au]) * u128::from(snapshot.vsizes[bu]);
    lhs.cmp(&rhs)
        .then_with(|| snapshot.txids[au].cmp(&snapshot.txids[bu]))
}

/// Lazily partition and sort the next `chunk_size` standalone candidates in
/// exact descending order so Block-1 packing over a 100k-tx mempool only
/// sorts the top chunk (~16k) instead of the entire tail.
fn ensure_standalone_sorted_upto(
    snapshot: &DagSnapshot,
    standalone: &mut [u32],
    sorted_upto: &mut usize,
    needed_idx: usize,
    chunk_size: usize,
) {
    if needed_idx < *sorted_upto || *sorted_upto >= standalone.len() {
        return;
    }
    let start = *sorted_upto;
    let end = (start.saturating_add(chunk_size))
        .max(needed_idx.saturating_add(1))
        .min(standalone.len());
    if end < standalone.len() {
        standalone[start..].select_nth_unstable_by(end - start, |&a, &b| {
            cmp_standalone_desc(snapshot, a, b)
        });
    }
    standalone[start..end]
        .sort_unstable_by(|&a, &b| cmp_standalone_desc(snapshot, a, b));
    *sorted_upto = end;
}

impl TemplatePacker for GreedyAncestorPacker {
    fn pack(
        &self,
        snapshot: &DagSnapshot,
        opts: PackOptions,
    ) -> PackedTemplate {
        const STANDALONE_SORT_CHUNK: usize = 16_384;

        let n = snapshot.len();
        if n == 0 || opts.max_blocks == 0 || opts.block_weight_budget == 0 {
            return PackedTemplate { blocks: Vec::new() };
        }

        let mut standalone: Vec<u32> = Vec::with_capacity(n);
        let mut packaged: Vec<u32> = Vec::new();
        for i in 0..n {
            if snapshot.weights[i] == 0 || snapshot.vsizes[i] == 0 {
                continue;
            }
            if snapshot.is_standalone(i) {
                standalone.push(i as u32);
            } else {
                packaged.push(i as u32);
            }
        }

        let mut sorted_upto = 0usize;
        if !standalone.is_empty() {
            ensure_standalone_sorted_upto(
                snapshot,
                &mut standalone,
                &mut sorted_upto,
                0,
                STANDALONE_SORT_CHUNK,
            );
        }

        let mut included = vec![false; n];
        let mut pkg_gen = vec![0u32; n];
        let mut stamp_buf = vec![0u32; n];
        let mut stamp = 0u32;
        let mut scratch_anc = Vec::with_capacity(64);
        let mut scratch_topo = Vec::with_capacity(64);
        let mut scratch_desc = Vec::with_capacity(64);

        // Precompute exact full-txid lexicographic ranks across packaged nodes
        // (~5-10% of the mempool) so heap tie-breaking is 100% deterministic
        // and transitive with standalone full-txid tie-breaks (independent of
        // HashMap SipHash iteration order).
        let mut pkg_txid_rank = vec![0u32; n];
        if !packaged.is_empty() {
            packaged.sort_unstable_by(|&a, &b| {
                snapshot.txids[a as usize].cmp(&snapshot.txids[b as usize])
            });
            for (rank, &idx) in packaged.iter().enumerate() {
                pkg_txid_rank[idx as usize] = rank as u32;
            }
        }

        let mut heap: BinaryHeap<PackageHeapItem> =
            BinaryHeap::with_capacity(packaged.len());
        for &idx in &packaged {
            let (anc_fee, anc_vsize, anc_weight) =
                Self::collect_unincluded_ancestors(
                    snapshot,
                    idx,
                    &included,
                    &mut stamp_buf,
                    &mut stamp,
                    &mut scratch_anc,
                );
            if anc_weight > 0 && anc_vsize > 0 {
                heap.push(PackageHeapItem {
                    anc_fee,
                    anc_vsize,
                    anc_weight,
                    txid_rank: pkg_txid_rank[idx as usize],
                    idx,
                    gen: 0,
                });
            }
        }

        // Zero-copy multi-block standalone cursor: `s_cursor` advances across
        // `standalone` once across all blocks, while `carry_standalone` holds
        // only the small set of tail-skipped standalone items from the prior
        // block (already in exact descending order) and merges in O(1)/step.
        let mut s_cursor = 0usize;
        let mut carry_standalone: Vec<u32> = Vec::new();
        let mut blocks = Vec::with_capacity(opts.max_blocks);

        // Ignore only the final ~0.4% dust tail (<= 16,000 WU / 4 kvB on mainnet)
        // when recording the block's marginal clearing rate: skipping one giant
        // consolidation tx with 70 kvB left must not freeze the cutoff above
        // hundreds of normal transactions that still pack behind it.
        let tail_guard_wu = (opts.block_weight_budget / 250).min(16_000);

        for block_index in 0..opts.max_blocks {
            let mut carry_cursor = 0usize;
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
                while carry_cursor < carry_standalone.len()
                    && included[carry_standalone[carry_cursor] as usize]
                {
                    carry_cursor += 1;
                }
                loop {
                    if s_cursor >= standalone.len() {
                        break;
                    }
                    ensure_standalone_sorted_upto(
                        snapshot,
                        &mut standalone,
                        &mut sorted_upto,
                        s_cursor,
                        STANDALONE_SORT_CHUNK,
                    );
                    if !included[standalone[s_cursor] as usize] {
                        break;
                    }
                    s_cursor += 1;
                }
                let best_carry = carry_standalone.get(carry_cursor).copied();
                let best_main = standalone.get(s_cursor).copied();
                let (best_s, from_carry) = match (best_carry, best_main) {
                    (Some(c), Some(m)) => {
                        if cmp_standalone_desc(snapshot, c, m)
                            != Ordering::Greater
                        {
                            (Some(c), true)
                        } else {
                            (Some(m), false)
                        }
                    }
                    (Some(c), None) => (Some(c), true),
                    (None, Some(m)) => (Some(m), false),
                    (None, None) => (None, false),
                };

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
                            * u128::from(snapshot.vsizes[su]);
                        let s_rhs = u128::from(snapshot.fees[su])
                            * u128::from(p_item.anc_vsize);
                        match p_lhs.cmp(&s_rhs) {
                            Ordering::Greater => true,
                            Ordering::Less => false,
                            Ordering::Equal => {
                                snapshot.txids[p_item.idx as usize]
                                    < snapshot.txids[su]
                            }
                        }
                    }
                };

                if !take_package {
                    let s_idx = best_s.expect("standalone candidate present");
                    if from_carry {
                        carry_cursor += 1;
                    } else {
                        s_cursor += 1;
                    }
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

                    let (anc_fee, anc_vsize, anc_weight) =
                        Self::collect_unincluded_ancestors(
                            snapshot,
                            p_item.idx,
                            &included,
                            &mut stamp_buf,
                            &mut stamp,
                            &mut scratch_anc,
                        );
                    if anc_weight == 0
                        || anc_vsize == 0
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
                    let eff_rate = (anc_fee, anc_vsize.max(1));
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
                    if !had_tail_skip && anc_vsize > 0 {
                        marginal_any_rate = Some(eff_rate);
                    }
                    if anc_vsize > 0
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
                        let (d_fee, d_vsize, d_weight) =
                            Self::collect_unincluded_ancestors(
                                snapshot,
                                desc,
                                &included,
                                &mut stamp_buf,
                                &mut stamp,
                                &mut scratch_anc,
                            );
                        if d_weight > 0 && d_vsize > 0 {
                            heap.push(PackageHeapItem {
                                anc_fee: d_fee,
                                anc_vsize: d_vsize,
                                anc_weight: d_weight,
                                txid_rank: pkg_txid_rank[du],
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
                // Retain tail-skipped standalone items (plus any unconsumed
                // carry items from earlier blocks) in exact descending order
                // without copying `standalone[s_cursor..]`.
                if carry_cursor < carry_standalone.len() {
                    let mut merged = Vec::with_capacity(
                        skipped_standalone.len()
                            + (carry_standalone.len() - carry_cursor),
                    );
                    let mut a = 0usize;
                    let mut b = carry_cursor;
                    while a < skipped_standalone.len()
                        && b < carry_standalone.len()
                    {
                        let sa = skipped_standalone[a];
                        let cb = carry_standalone[b];
                        if included[cb as usize] {
                            b += 1;
                            continue;
                        }
                        if cmp_standalone_desc(snapshot, sa, cb)
                            != Ordering::Greater
                        {
                            merged.push(sa);
                            a += 1;
                        } else {
                            merged.push(cb);
                            b += 1;
                        }
                    }
                    merged.extend_from_slice(&skipped_standalone[a..]);
                    for &cb in &carry_standalone[b..] {
                        if !included[cb as usize] {
                            merged.push(cb);
                        }
                    }
                    carry_standalone = merged;
                } else {
                    carry_standalone = skipped_standalone;
                }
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
