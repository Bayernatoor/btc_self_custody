//! Compact server-to-client Block-1 projection derivation (`cutoff + exceptions`)
//! guaranteeing 100% classification parity with `block_projection::NextBlockIndex`.

use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};

use super::super::block_projection::{
    compare_fee_rate, exception_key, NextBlockProjection,
    ProjectedBlockSummary, MAX_PROJECTED_BLOCKS,
};
use super::{
    DagSnapshot, GreedyAncestorPacker, PackOptions, TemplatePacker,
    MAX_PROJECTION_EXCEPTIONS, MAX_UPCOMING_PROJECTION_EXCEPTIONS,
};

/// Complete server-side projection build result, pairing the wire
/// [`NextBlockProjection`] with the exact pre-block txid sets used by
/// [`BlockMatchTracker`] when the next real block mines.
#[derive(Clone, Debug)]
pub struct BuiltNextBlockProjection {
    pub projection: NextBlockProjection,
    /// Exact txids packed into projected Block 1.
    pub included_txids: HashSet<String>,
    /// Standalone txids competing at a contested Block 1 cutoff floor (for
    /// honest floor-inclusive match scoring).
    pub contested_floor_txids: HashSet<String>,
    /// Per-snapshot-index packed block number (`1..=4`, or `0` for Block 5+),
    /// used by parity tests to verify exact multi-block classification.
    #[cfg(test)]
    pub block_assignments: Vec<u8>,
}

/// Pack up to [`MAX_PROJECTED_BLOCKS`] (`4`) sequential blocks via `packer` and
/// derive the compact, 100%-client-parity [`NextBlockProjection`]
/// (`cutoff + exceptions` for Block 1 plus `upcoming_blocks` for Blocks 2..4).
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
            #[cfg(test)]
            block_assignments: Vec::new(),
        };
    }

    let packed = packer.pack(
        snapshot,
        PackOptions {
            max_blocks: MAX_PROJECTED_BLOCKS,
            block_weight_budget: budget,
        },
    );
    let mut packed_iter = packed.blocks.into_iter();
    let Some(block0) = packed_iter.next() else {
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
            #[cfg(test)]
            block_assignments: vec![0u8; snapshot.len()],
        };
    };
    let upcoming_packed: Vec<_> = packed_iter.collect();

    let n = snapshot.len();
    let mut in_block = vec![false; n];
    // Compact map: only included transactions with children can ever be
    // CPFP-rescued, avoiding a 1.6 MiB dense Vec on a 100k-tx mempool.
    let mut eff_rate_by_idx: HashMap<u32, (u64, u32)> = HashMap::new();
    let mut included_txids = HashSet::with_capacity(block0.tx_indices.len());
    for (k, &idx) in block0.tx_indices.iter().enumerate() {
        let u = idx as usize;
        in_block[u] = true;
        if !snapshot.children(u).is_empty() {
            if let Some(&er) = block0.tx_eff_rates.get(k) {
                if er.1 > 0 {
                    eff_rate_by_idx.insert(idx, er);
                }
            }
        }
        included_txids.insert(snapshot.txids[u].to_string());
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
            upcoming_blocks: Vec::new(),
        };
        return BuiltNextBlockProjection {
            projection,
            included_txids,
            contested_floor_txids: HashSet::new(),
            #[cfg(test)]
            block_assignments: vec![1u8; n],
        };
    }

    let is_pulled_up = |i: usize| -> bool {
        if !in_block[i] || snapshot.children(i).is_empty() {
            return false;
        }
        eff_rate_by_idx.get(&(i as u32)).is_some_and(|&(ef, ev)| {
            compare_fee_rate(ef, ev, snapshot.fees[i], snapshot.vsizes[i])
                == Ordering::Greater
        })
    };

    // Exact parent-drag predicate: an unincluded transaction is genuinely
    // `blocked_by_parent` only when it still has at least one unincluded parent
    // AND its unincluded ancestor set has a strictly lower fee-per-weight rate
    // than its own solo rate. Flat peel chains on a contested floor and
    // children whose high-fee parent already packed into Block 1 return false.
    let mut dragged_cache: HashMap<u32, bool> = HashMap::new();
    let mut drag_stamp_buf: Vec<u32> = Vec::new();
    let mut drag_stamp: u32 = 0;
    let mut drag_scratch_anc: Vec<u32> = Vec::with_capacity(32);
    let mut is_dragged_by_parent = |i: usize| -> bool {
        if in_block[i] || snapshot.parents(i).is_empty() {
            return false;
        }
        if let Some(&cached) = dragged_cache.get(&(i as u32)) {
            return cached;
        }
        let has_unincluded_parent =
            snapshot.parents(i).iter().any(|&p| !in_block[p as usize]);
        let dragged = if !has_unincluded_parent {
            false
        } else {
            if drag_stamp_buf.is_empty() {
                drag_stamp_buf.resize(n, 0);
            }
            let (anc_fee, anc_weight) =
                GreedyAncestorPacker::collect_unincluded_ancestors(
                    snapshot,
                    i as u32,
                    &in_block,
                    &mut drag_stamp_buf,
                    &mut drag_stamp,
                    &mut drag_scratch_anc,
                );
            anc_weight > 0
                && u128::from(anc_fee) * u128::from(snapshot.weights[i])
                    < u128::from(snapshot.fees[i]) * u128::from(anc_weight)
        };
        dragged_cache.insert(i as u32, dragged);
        dragged
    };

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
    let mut count_all_exc = |cf: u64, cv: u32| -> usize {
        let mut in_eq = false;
        let mut out_eq = false;
        for (i, &is_in) in in_block.iter().enumerate() {
            if compare_fee_rate(snapshot.fees[i], snapshot.vsizes[i], cf, cv)
                == Ordering::Equal
            {
                if is_in {
                    if !is_pulled_up(i) {
                        in_eq = true;
                    }
                } else if !is_dragged_by_parent(i) {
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
            if client_contested
                && ((is_in && !is_pulled_up(i))
                    || (!is_in && !is_dragged_by_parent(i)))
            {
                continue;
            }
            if is_in != client_in || (!is_in && client_contested) {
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

    // Detect exact-cutoff tie contestation across all unboosted/undragged
    // transactions (both standalone and flat-rate package chains).
    let mut in_at_cutoff: u32 = 0;
    let mut out_at_cutoff: u32 = 0;
    let mut in_at_cutoff_vb: u32 = 0;
    for (i, &is_in_block) in in_block.iter().enumerate() {
        if compare_fee_rate(
            snapshot.fees[i],
            snapshot.vsizes[i],
            cutoff_fee,
            cutoff_vsize,
        ) == Ordering::Equal
        {
            if is_in_block {
                if !is_pulled_up(i) {
                    in_at_cutoff = in_at_cutoff.saturating_add(1);
                    in_at_cutoff_vb =
                        in_at_cutoff_vb.saturating_add(snapshot.vsizes[i]);
                }
            } else if !is_dragged_by_parent(i) {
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
    // Track which transactions are already classified by Block 1 (LikelyIn or
    // ContestedAtFloor) so upcoming Blocks 2..=4 only evaluate transactions
    // that fall through Block 1 on the client.
    let mut settled = vec![false; n];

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
        let pulled_up_by_package = is_pulled_up(i);
        let dragged_by_parent = is_dragged_by_parent(i);

        // Transactions sitting at an overflowing contested floor whose outcome
        // is NOT explained by a child rescue or parent drag classify honestly
        // as `ContestedAtFloor`.
        if client_contested
            && ((is_in_block && !pulled_up_by_package)
                || (!is_in_block && !dragged_by_parent))
        {
            contested_floor_txids.insert(snapshot.txids[i].to_string());
            settled[i] = true;
            continue;
        }

        if is_in_block {
            settled[i] = true;
            if !client_in {
                let key = exception_key(&snapshot.txids[i]).to_string();
                if pulled_up_by_package {
                    included_exceptions.push(key);
                    cpfp_rescued_count = cpfp_rescued_count.saturating_add(1);
                } else {
                    included_tail_exceptions.push(key);
                }
            }
        } else if client_in || client_contested {
            let key = exception_key(&snapshot.txids[i]).to_string();
            if dragged_by_parent {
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

    // Build compact summaries + exact parity cutoffs/exceptions for upcoming
    // Blocks +2..=+4 (`block_offset` 2, 3, 4).
    #[cfg(test)]
    let mut block_assignments = vec![0u8; n];
    #[cfg(test)]
    for &idx in &block0.tx_indices {
        block_assignments[idx as usize] = 1;
    }

    let mut packed_so_far = in_block;
    let mut packed_so_far_count = block0.tx_indices.len();
    let mut upcoming_blocks: Vec<ProjectedBlockSummary> =
        Vec::with_capacity(upcoming_packed.len());
    let mut in_this_block = vec![false; n];

    for blk in upcoming_packed {
        if blk.tx_indices.is_empty() {
            break;
        }
        let block_offset = (blk.block_index + 1) as u8;
        if block_offset as usize > MAX_PROJECTED_BLOCKS {
            break;
        }

        let mut blk_eff_rate: HashMap<u32, (u64, u32)> = HashMap::new();
        for (k, &idx) in blk.tx_indices.iter().enumerate() {
            let u = idx as usize;
            in_this_block[u] = true;
            packed_so_far[u] = true;
            #[cfg(test)]
            {
                block_assignments[u] = block_offset;
            }
            if !snapshot.children(u).is_empty() {
                if let Some(&er) = blk.tx_eff_rates.get(k) {
                    if er.1 > 0 {
                        blk_eff_rate.insert(idx, er);
                    }
                }
            }
        }
        packed_so_far_count += blk.tx_indices.len();

        let is_pulled_up_k = |i: usize| -> bool {
            if !in_this_block[i] || snapshot.children(i).is_empty() {
                return false;
            }
            blk_eff_rate.get(&(i as u32)).is_some_and(|&(ef, ev)| {
                compare_fee_rate(ef, ev, snapshot.fees[i], snapshot.vsizes[i])
                    == Ordering::Greater
            })
        };

        // Remaining unsettled indices that fall through to this block on the client.
        let unsettled: Vec<usize> = (0..n).filter(|&i| !settled[i]).collect();

        // Mempool drains completely inside this block (no transactions left for
        // block_offset + 1): every remaining unsettled tx classifies into it
        // with zero exceptions.
        if packed_so_far_count >= n {
            for &i in &unsettled {
                settled[i] = true;
            }
            upcoming_blocks.push(ProjectedBlockSummary {
                block_offset,
                is_full_block: false,
                cutoff_fee: 0,
                cutoff_vsize: 1,
                cutoff_contested: false,
                tied_at_cutoff_count: 0,
                tied_slots_remaining_vb: 0,
                tx_count: blk.tx_indices.len() as u32,
                vbytes: blk.total_vbytes,
                weight: blk.total_weight,
                total_fees: blk.total_fees,
                median_fee_rate_x100: blk.median_fee_rate_x100,
                cpfp_rescued_count: 0,
                included_exceptions: Vec::new(),
                included_tail_exceptions: Vec::new(),
                excluded_exceptions: Vec::new(),
            });
            for &idx in &blk.tx_indices {
                in_this_block[idx as usize] = false;
            }
            break;
        }

        // Exact parent-drag predicate against `packed_so_far` (parents packed
        // in Blocks 1..=block_offset are already cleared).
        let mut dragged_k_cache: HashMap<u32, bool> = HashMap::new();
        let mut is_dragged_k = |i: usize| -> bool {
            if packed_so_far[i] || snapshot.parents(i).is_empty() {
                return false;
            }
            if let Some(&cached) = dragged_k_cache.get(&(i as u32)) {
                return cached;
            }
            let has_unincluded_parent = snapshot
                .parents(i)
                .iter()
                .any(|&p| !packed_so_far[p as usize]);
            let dragged = if !has_unincluded_parent {
                false
            } else {
                if drag_stamp_buf.is_empty() {
                    drag_stamp_buf.resize(n, 0);
                }
                let (anc_fee, anc_weight) =
                    GreedyAncestorPacker::collect_unincluded_ancestors(
                        snapshot,
                        i as u32,
                        &packed_so_far,
                        &mut drag_stamp_buf,
                        &mut drag_stamp,
                        &mut drag_scratch_anc,
                    );
                anc_weight > 0
                    && u128::from(anc_fee) * u128::from(snapshot.weights[i])
                        < u128::from(snapshot.fees[i]) * u128::from(anc_weight)
            };
            dragged_k_cache.insert(i as u32, dragged);
            dragged
        };

        let pre_skip_k = blk
            .marginal_standalone_rate
            .or(blk.marginal_any_rate)
            .map(|(f, v)| (f, v.max(1)))
            .unwrap_or((0, 1));

        let mut count_k_exc = |cf: u64, cv: u32| -> usize {
            let mut in_eq = false;
            let mut out_eq = false;
            for &idx in &blk.tx_indices {
                let i = idx as usize;
                if !is_pulled_up_k(i)
                    && compare_fee_rate(
                        snapshot.fees[i],
                        snapshot.vsizes[i],
                        cf,
                        cv,
                    ) == Ordering::Equal
                {
                    in_eq = true;
                    break;
                }
            }
            for &i in &unsettled {
                if !in_this_block[i]
                    && !is_dragged_k(i)
                    && compare_fee_rate(
                        snapshot.fees[i],
                        snapshot.vsizes[i],
                        cf,
                        cv,
                    ) == Ordering::Equal
                {
                    out_eq = true;
                    break;
                }
            }
            let contested = in_eq && out_eq;
            let mut exc = 0usize;
            for &i in &unsettled {
                let is_in = in_this_block[i];
                let cmp = compare_fee_rate(
                    snapshot.fees[i],
                    snapshot.vsizes[i],
                    cf,
                    cv,
                );
                let client_contested = cmp == Ordering::Equal && contested;
                let client_in = cmp == Ordering::Greater
                    || (cmp == Ordering::Equal && !contested);
                if client_contested
                    && ((is_in && !is_pulled_up_k(i))
                        || (!is_in && !is_dragged_k(i)))
                {
                    continue;
                }
                if is_in != client_in || (!is_in && client_contested) {
                    exc += 1;
                }
            }
            exc
        };

        let mut best_k = pre_skip_k;
        let mut best_k_exc: Option<usize> = None;
        for cand in [blk.body_standalone_rate, blk.body_effective_rate]
            .into_iter()
            .flatten()
        {
            if cand.1 == 0
                || compare_fee_rate(cand.0, cand.1, best_k.0, best_k.1)
                    == Ordering::Equal
            {
                continue;
            }
            let cur_best = *best_k_exc
                .get_or_insert_with(|| count_k_exc(best_k.0, best_k.1));
            let cand_exc = count_k_exc(cand.0, cand.1);
            if cand_exc < cur_best {
                best_k = cand;
                best_k_exc = Some(cand_exc);
            }
        }
        let (k_cf, k_cv) = best_k;

        // Detect exact-cutoff contestation across `blk` vs remaining mempool
        // (`!packed_so_far`), including flat floors continuing from Block k-1
        // so `contested_through_block` spans the true number of tied blocks.
        let mut k_in_at: u32 = 0;
        let mut k_out_at: u32 = 0;
        let mut k_in_vb: u32 = 0;
        for &idx in &blk.tx_indices {
            let i = idx as usize;
            if !is_pulled_up_k(i)
                && compare_fee_rate(
                    snapshot.fees[i],
                    snapshot.vsizes[i],
                    k_cf,
                    k_cv,
                ) == Ordering::Equal
            {
                k_in_at = k_in_at.saturating_add(1);
                k_in_vb = k_in_vb.saturating_add(snapshot.vsizes[i]);
            }
        }
        for (i, &is_packed) in packed_so_far.iter().enumerate() {
            if !is_packed
                && !is_dragged_k(i)
                && compare_fee_rate(
                    snapshot.fees[i],
                    snapshot.vsizes[i],
                    k_cf,
                    k_cv,
                ) == Ordering::Equal
            {
                k_out_at = k_out_at.saturating_add(1);
            }
        }
        let k_contested = k_in_at > 0 && k_out_at > 0;
        let k_tied_count = if k_contested {
            k_in_at.saturating_add(k_out_at)
        } else {
            0
        };
        let k_tied_vb = if k_contested { k_in_vb } else { 0 };

        let mut k_inc_cpfp: Vec<String> = Vec::new();
        let mut k_inc_tail: Vec<String> = Vec::new();
        let mut k_exc: Vec<String> = Vec::new();
        let mut k_cpfp_count: u32 = 0;

        for &i in &unsettled {
            let is_in = in_this_block[i];
            let cmp = compare_fee_rate(
                snapshot.fees[i],
                snapshot.vsizes[i],
                k_cf,
                k_cv,
            );
            let client_contested = cmp == Ordering::Equal && k_contested;
            let client_in = cmp == Ordering::Greater
                || (cmp == Ordering::Equal && !k_contested);
            let pulled = is_pulled_up_k(i);
            let dragged = is_dragged_k(i);

            if client_contested && ((is_in && !pulled) || (!is_in && !dragged))
            {
                settled[i] = true;
                continue;
            }

            if is_in {
                settled[i] = true;
                if !client_in {
                    let key = exception_key(&snapshot.txids[i]).to_string();
                    if pulled {
                        k_inc_cpfp.push(key);
                        k_cpfp_count = k_cpfp_count.saturating_add(1);
                    } else {
                        k_inc_tail.push(key);
                    }
                }
            } else if client_in || client_contested {
                let key = exception_key(&snapshot.txids[i]).to_string();
                k_exc.push(key);
            }
        }

        k_inc_cpfp.sort_unstable();
        k_inc_tail.sort_unstable();
        k_exc.sort_unstable();
        if k_inc_cpfp.len() > MAX_UPCOMING_PROJECTION_EXCEPTIONS {
            k_inc_cpfp.truncate(MAX_UPCOMING_PROJECTION_EXCEPTIONS);
            exceptions_truncated = true;
        }
        if k_inc_tail.len() > MAX_UPCOMING_PROJECTION_EXCEPTIONS {
            k_inc_tail.truncate(MAX_UPCOMING_PROJECTION_EXCEPTIONS);
            exceptions_truncated = true;
        }
        if k_exc.len() > MAX_UPCOMING_PROJECTION_EXCEPTIONS {
            k_exc.truncate(MAX_UPCOMING_PROJECTION_EXCEPTIONS);
            exceptions_truncated = true;
        }

        upcoming_blocks.push(ProjectedBlockSummary {
            block_offset,
            is_full_block: true,
            cutoff_fee: k_cf,
            cutoff_vsize: k_cv,
            cutoff_contested: k_contested,
            tied_at_cutoff_count: k_tied_count,
            tied_slots_remaining_vb: k_tied_vb,
            tx_count: blk.tx_indices.len() as u32,
            vbytes: blk.total_vbytes,
            weight: blk.total_weight,
            total_fees: blk.total_fees,
            median_fee_rate_x100: blk.median_fee_rate_x100,
            cpfp_rescued_count: k_cpfp_count,
            included_exceptions: k_inc_cpfp,
            included_tail_exceptions: k_inc_tail,
            excluded_exceptions: k_exc,
        });

        for &idx in &blk.tx_indices {
            in_this_block[idx as usize] = false;
        }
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
        upcoming_blocks,
    };

    BuiltNextBlockProjection {
        projection,
        included_txids,
        contested_floor_txids,
        #[cfg(test)]
        block_assignments,
    }
}
