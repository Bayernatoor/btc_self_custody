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

/// Penalize a lower-floor contested candidate when only a tiny tail scrape
/// (either a `<= 4 kvB` dust scrape or a `<= 50 kvB` scrape behind a skipped
/// giant transaction that captures `< 9%` of a 100+ tx flat wall) fits inside
/// this block. Keeps the honest pre-skip cutoff and sends those few tail fills
/// through `included_tail_exceptions` with 100% parity instead of falsely
/// pulling thousands of next-block transactions into this block's floor.
#[inline]
fn tail_scrape_penalty(
    contested: bool,
    continues_active_floor: bool,
    in_eq_cnt: u32,
    in_eq_vb: u32,
    out_eq_cnt: u32,
    budget: u32,
) -> usize {
    if !contested || continues_active_floor {
        return 0;
    }
    let dust_vb = (budget / 1_000).min(4_000);
    let giant_skip_vb = (budget / 80).min(50_000);
    let is_dust_scrape = in_eq_vb < dust_vb
        && out_eq_cnt >= 25
        && out_eq_cnt > in_eq_cnt.saturating_mul(4);
    let is_giant_skip_scrape = in_eq_vb < giant_skip_vb
        && in_eq_cnt <= 500
        && out_eq_cnt >= 100
        && out_eq_cnt > in_eq_cnt.saturating_mul(10);
    if is_dust_scrape || is_giant_skip_scrape {
        (out_eq_cnt as usize).max(1_000)
    } else {
        0
    }
}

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
    /// computed unconditionally for exact contested-span parity and test assertions.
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
            block_assignments: vec![0u8; snapshot.len()],
        };
    };
    let upcoming_packed: Vec<_> = packed_iter
        .filter(|b| {
            !b.tx_indices.is_empty() && b.block_index < MAX_PROJECTED_BLOCKS
        })
        .collect();

    let n = snapshot.len();
    let mut in_block = vec![false; n];
    let mut block_assignments = vec![0u8; n];
    let mut packed_all = vec![false; n];
    let mut packed_total = block0.tx_indices.len();
    let mut max_offset: u8 = 1;

    // Compact map: only included transactions with children can ever be
    // CPFP-rescued, avoiding a 1.6 MiB dense Vec on a 100k-tx mempool.
    let mut eff_rate_by_idx: HashMap<u32, (u64, u32)> = HashMap::new();
    let mut included_txids = HashSet::with_capacity(block0.tx_indices.len());
    for (k, &idx) in block0.tx_indices.iter().enumerate() {
        let u = idx as usize;
        in_block[u] = true;
        block_assignments[u] = 1;
        packed_all[u] = true;
        if !snapshot.children(u).is_empty() {
            if let Some(&er) = block0.tx_eff_rates.get(k) {
                if er.1 > 0 {
                    eff_rate_by_idx.insert(idx, er);
                }
            }
        }
        included_txids.insert(snapshot.txids[u].to_string());
    }
    for blk in &upcoming_packed {
        let offset = (blk.block_index + 1) as u8;
        if offset > max_offset {
            max_offset = offset;
        }
        packed_total += blk.tx_indices.len();
        for &idx in &blk.tx_indices {
            let u = idx as usize;
            block_assignments[u] = offset;
            packed_all[u] = true;
        }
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
            contested_through_block: 0,
            contested_dominant_block: 0,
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
            later_parent_blocked_exceptions: Vec::new(),
            exceptions_truncated: false,
            recent_match_bps,
            recent_match_blocks,
            upcoming_blocks: Vec::new(),
        };
        return BuiltNextBlockProjection {
            projection,
            included_txids,
            contested_floor_txids: HashSet::new(),
            block_assignments,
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

    // Precompute which Block 5+ (`block_assignments[i] == 0`) transactions are
    // dragged past ALL packed blocks by an unincluded ancestor so their keys
    // travel once in `later_parent_blocked_exceptions` instead of duplicating
    // across Blocks +1..=+4.
    let mut drag_stamp_buf: Vec<u32> = Vec::new();
    let mut drag_stamp: u32 = 0;
    let mut drag_scratch_anc: Vec<u32> = Vec::with_capacity(32);
    let mut dragged_final = vec![false; n];
    if packed_total < n {
        for i in 0..n {
            if packed_all[i] || snapshot.parents(i).is_empty() {
                continue;
            }
            if !snapshot.parents(i).iter().any(|&p| !packed_all[p as usize]) {
                continue;
            }
            if drag_stamp_buf.is_empty() {
                drag_stamp_buf.resize(n, 0);
            }
            let (anc_fee, anc_vsize, _) =
                GreedyAncestorPacker::collect_unincluded_ancestors(
                    snapshot,
                    i as u32,
                    &packed_all,
                    &mut drag_stamp_buf,
                    &mut drag_stamp,
                    &mut drag_scratch_anc,
                );
            if anc_vsize > 0
                && u128::from(anc_fee) * u128::from(snapshot.vsizes[i])
                    < u128::from(snapshot.fees[i]) * u128::from(anc_vsize)
            {
                dragged_final[i] = true;
            }
        }
    }

    // Helper: true when `packed_total < n` (Block 5+ exists) AND the final
    // packed block (`max_offset`) admitted at least one transaction at solo or
    // effective fee rate `(cf, cv)` while undragged Block 5+ transactions also
    // sit at `(cf, cv)`.
    let last_blk_ref = upcoming_packed.last().unwrap_or(&block0);
    let last_block_spills_floor = |cf: u64, cv: u32| -> bool {
        if packed_total >= n {
            return false;
        }
        let mut last_in_eq = false;
        for (pos, &idx) in last_blk_ref.tx_indices.iter().enumerate() {
            let u = idx as usize;
            let eff_eq =
                last_blk_ref.tx_eff_rates.get(pos).is_some_and(|&(ef, ev)| {
                    ev > 0
                        && compare_fee_rate(ef, ev, cf, cv) == Ordering::Equal
                });
            let solo_eq =
                compare_fee_rate(snapshot.fees[u], snapshot.vsizes[u], cf, cv)
                    == Ordering::Equal;
            if eff_eq || solo_eq {
                last_in_eq = true;
                break;
            }
        }
        if !last_in_eq {
            return false;
        }
        (0..n).any(|i| {
            block_assignments[i] == 0
                && !dragged_final[i]
                && compare_fee_rate(
                    snapshot.fees[i],
                    snapshot.vsizes[i],
                    cf,
                    cv,
                ) == Ordering::Equal
        })
    };

    // Exact parent-drag predicate for Block 1: an unincluded transaction is
    // genuinely `blocked_by_parent` only when it still has at least one
    // unincluded parent AND its unincluded ancestor set has a strictly lower
    // fee-per-weight rate than its own solo rate.
    let mut dragged_cache: HashMap<u32, bool> = HashMap::new();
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
            let (anc_fee, anc_vsize, _) =
                GreedyAncestorPacker::collect_unincluded_ancestors(
                    snapshot,
                    i as u32,
                    &in_block,
                    &mut drag_stamp_buf,
                    &mut drag_stamp,
                    &mut drag_scratch_anc,
                );
            anc_vsize > 0
                && u128::from(anc_fee) * u128::from(snapshot.vsizes[i])
                    < u128::from(snapshot.fees[i]) * u128::from(anc_vsize)
        };
        dragged_cache.insert(i as u32, dragged);
        dragged
    };

    // Determine exact client-comparable cutoff `(cutoff_fee, cutoff_vsize)` for
    // Block 1 across up to 3 natural clearing-rate candidates.
    let pre_skip_cutoff = block0
        .marginal_standalone_rate
        .or(block0.marginal_any_rate)
        .map(|(f, v)| (f, v.max(1)))
        .unwrap_or((0, 1));
    let mut count_all_exc = |cf: u64, cv: u32| -> usize {
        let spills = last_block_spills_floor(cf, cv);
        let mut in_eq_cnt = 0u32;
        let mut in_eq_vb = 0u32;
        for (pos, &idx) in block0.tx_indices.iter().enumerate() {
            let i = idx as usize;
            let solo_eq = !is_pulled_up(i)
                && compare_fee_rate(
                    snapshot.fees[i],
                    snapshot.vsizes[i],
                    cf,
                    cv,
                ) == Ordering::Equal;
            let eff_eq =
                block0.tx_eff_rates.get(pos).is_some_and(|&(ef, ev)| {
                    ev > 0
                        && compare_fee_rate(ef, ev, cf, cv) == Ordering::Equal
                });
            if solo_eq || eff_eq {
                in_eq_cnt = in_eq_cnt.saturating_add(1);
                in_eq_vb = in_eq_vb.saturating_add(snapshot.vsizes[i]);
            }
        }
        let mut out_eq_cnt = 0u32;
        for (i, &is_in) in in_block.iter().enumerate() {
            if !is_in
                && !is_dragged_by_parent(i)
                && (block_assignments[i] > 1 || spills)
                && compare_fee_rate(
                    snapshot.fees[i],
                    snapshot.vsizes[i],
                    cf,
                    cv,
                ) == Ordering::Equal
            {
                out_eq_cnt = out_eq_cnt.saturating_add(1);
            }
        }
        let contested = in_eq_cnt > 0 && out_eq_cnt > 0;
        let mut exc = tail_scrape_penalty(
            contested, false, in_eq_cnt, in_eq_vb, out_eq_cnt, budget,
        );
        for (i, &is_in) in in_block.iter().enumerate() {
            let cmp =
                compare_fee_rate(snapshot.fees[i], snapshot.vsizes[i], cf, cv);
            let client_contested = cmp == Ordering::Equal && contested;
            let client_in = cmp == Ordering::Greater
                || (cmp == Ordering::Equal && !contested);
            if client_contested
                && ((is_in && !is_pulled_up(i))
                    || (!is_in
                        && !is_dragged_by_parent(i)
                        && (block_assignments[i] > 1 || spills)))
            {
                continue;
            }
            if is_in != client_in || (!is_in && client_contested) {
                exc += 1;
            }
        }
        exc
    };
    // Prefer `body_effective_rate` on an exception-count tie ONLY when packages
    // genuinely packed strictly below the lowest standalone body tx (CPFP-
    // dominated boundary), never when a standalone tail-fill behind a skipped
    // giant ties the honest pre-skip cutoff.
    let cpfp_dominated_b1 = matches!(
        (block0.body_effective_rate, block0.body_standalone_rate),
        (Some(ef), Some(st))
            if ef.1 > 0
                && st.1 > 0
                && compare_fee_rate(ef.0, ef.1, st.0, st.1) == Ordering::Less
    );
    let mut best_cutoff = pre_skip_cutoff;
    let mut best_exc: Option<usize> = None;
    for (cand_opt, prefer_lower_on_tie) in [
        (block0.body_standalone_rate, false),
        (block0.body_effective_rate, cpfp_dominated_b1),
    ] {
        let Some(cand) = cand_opt else {
            continue;
        };
        if cand.1 == 0
            || compare_fee_rate(cand.0, cand.1, best_cutoff.0, best_cutoff.1)
                == Ordering::Equal
        {
            continue;
        }
        let cur_best = *best_exc
            .get_or_insert_with(|| count_all_exc(best_cutoff.0, best_cutoff.1));
        let cand_exc = count_all_exc(cand.0, cand.1);
        let better = cand_exc < cur_best
            || (prefer_lower_on_tie
                && cand_exc == cur_best
                && compare_fee_rate(
                    cand.0,
                    cand.1,
                    best_cutoff.0,
                    best_cutoff.1,
                ) == Ordering::Less);
        if better {
            best_cutoff = cand;
            best_exc = Some(cand_exc);
        }
    }
    let (cutoff_fee, cutoff_vsize) = best_cutoff;
    let b1_spills = last_block_spills_floor(cutoff_fee, cutoff_vsize);

    // Detect exact-cutoff tie contestation across all unboosted/undragged
    // transactions (including effective-rate package entries in Block 1).
    let mut in_at_cutoff: u32 = 0;
    let mut out_at_cutoff: u32 = 0;
    let mut in_at_cutoff_vb: u32 = 0;
    for (pos, &idx) in block0.tx_indices.iter().enumerate() {
        let i = idx as usize;
        let solo_eq = !is_pulled_up(i)
            && compare_fee_rate(
                snapshot.fees[i],
                snapshot.vsizes[i],
                cutoff_fee,
                cutoff_vsize,
            ) == Ordering::Equal;
        let eff_eq = block0.tx_eff_rates.get(pos).is_some_and(|&(ef, ev)| {
            ev > 0
                && compare_fee_rate(ef, ev, cutoff_fee, cutoff_vsize)
                    == Ordering::Equal
        });
        if solo_eq || eff_eq {
            in_at_cutoff = in_at_cutoff.saturating_add(1);
            in_at_cutoff_vb =
                in_at_cutoff_vb.saturating_add(snapshot.vsizes[i]);
        }
    }
    for (i, &is_in_block) in in_block.iter().enumerate() {
        if !is_in_block
            && !is_dragged_by_parent(i)
            && (block_assignments[i] > 1 || b1_spills)
            && compare_fee_rate(
                snapshot.fees[i],
                snapshot.vsizes[i],
                cutoff_fee,
                cutoff_vsize,
            ) == Ordering::Equal
        {
            out_at_cutoff = out_at_cutoff.saturating_add(1);
        }
    }

    let mut cutoff_contested = in_at_cutoff > 0 && out_at_cutoff > 0;
    let mut tied_at_cutoff_count = if cutoff_contested {
        in_at_cutoff.saturating_add(out_at_cutoff)
    } else {
        0
    };
    let mut tied_slots_remaining_vb =
        if cutoff_contested { in_at_cutoff_vb } else { 0 };

    // Compute the exact symmetric difference against the browser's O(1)
    // `(fee, vsize)` predicate, separating true package causes (`via_cpfp` and
    // `blocked_by_parent`) from standalone/tail rounding exceptions.
    let mut included_exceptions: Vec<String> = Vec::new();
    let mut included_tail_exceptions: Vec<String> = Vec::new();
    let mut excluded_exceptions: Vec<String> = Vec::new();
    let mut excluded_tail_exceptions: Vec<String> = Vec::new();
    let mut contested_floor_txids: HashSet<String> = HashSet::new();
    let mut cpfp_rescued_count: u32 = 0;
    let mut parent_blocked_count: u32 = 0;
    // Track which transactions are already classified by Block 1 (or settled
    // as Block 5+ parent-blocked) so upcoming Blocks 2..=4 only evaluate
    // transactions that fall through Block 1 on the client.
    let mut settled = vec![false; n];
    // `settled_by_contested[i] = k` (`1..=4`) when tx `i` settled via Block `k`'s
    // contested floor, enabling exact `contested_through_block` computation.
    let mut settled_by_contested = vec![0u8; n];
    let mut in_later_parent_blocked = vec![false; n];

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
        // is NOT explained by a child rescue, parent drag, or tail-skip past
        // the horizon classify honestly as `ContestedAtFloor`.
        if client_contested
            && ((is_in_block && !pulled_up_by_package)
                || (!is_in_block
                    && !dragged_by_parent
                    && (block_assignments[i] > 1 || b1_spills)))
        {
            contested_floor_txids.insert(snapshot.txids[i].to_string());
            settled[i] = true;
            settled_by_contested[i] = 1;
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
            if dragged_by_parent {
                parent_blocked_count = parent_blocked_count.saturating_add(1);
                if dragged_final[i] {
                    in_later_parent_blocked[i] = true;
                    settled[i] = true;
                } else {
                    excluded_exceptions
                        .push(exception_key(&snapshot.txids[i]).to_string());
                }
            } else {
                excluded_tail_exceptions
                    .push(exception_key(&snapshot.txids[i]).to_string());
            }
        }
    }

    // Build compact summaries + exact parity cutoffs/exceptions for upcoming
    // Blocks +2..=+4 (`block_offset` 2, 3, 4).
    let mut packed_so_far = in_block;
    let mut packed_so_far_count = block0.tx_indices.len();
    let mut upcoming_blocks: Vec<ProjectedBlockSummary> =
        Vec::with_capacity(upcoming_packed.len());
    let mut in_this_block = vec![false; n];

    for blk in &upcoming_packed {
        let block_offset = (blk.block_index + 1) as u8;

        let mut blk_eff_rate: HashMap<u32, (u64, u32)> = HashMap::new();
        for (k, &idx) in blk.tx_indices.iter().enumerate() {
            let u = idx as usize;
            in_this_block[u] = true;
            packed_so_far[u] = true;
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
                contested_through_block: 0,
                contested_dominant_block: 0,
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
                let (anc_fee, anc_vsize, _) =
                    GreedyAncestorPacker::collect_unincluded_ancestors(
                        snapshot,
                        i as u32,
                        &packed_so_far,
                        &mut drag_stamp_buf,
                        &mut drag_stamp,
                        &mut drag_scratch_anc,
                    );
                anc_vsize > 0
                    && u128::from(anc_fee) * u128::from(snapshot.vsizes[i])
                        < u128::from(snapshot.fees[i]) * u128::from(anc_vsize)
            };
            dragged_k_cache.insert(i as u32, dragged);
            dragged
        };

        let pre_skip_k = blk
            .marginal_standalone_rate
            .or(blk.marginal_any_rate)
            .map(|(f, v)| (f, v.max(1)))
            .unwrap_or((0, 1));

        // If this block packs non-pulled-up transactions from an earlier
        // block's active contested floor, always include that floor as a
        // candidate so skipping a giant tx just above the floor cannot freeze
        // this block's cutoff strictly above the floor it is actively packing
        // (which would falsely trip the spill post-pass and demote thousands
        // of Block 5+ floor txs into `excluded_exceptions`).
        let mut active_floor_cand: Option<(u64, u32)> = None;
        for &idx in &blk.tx_indices {
            let i = idx as usize;
            if settled_by_contested[i] != 0 && !is_pulled_up_k(i) {
                let r = (snapshot.fees[i], snapshot.vsizes[i].max(1));
                let lower = active_floor_cand.is_none_or(|(bf, bv)| {
                    compare_fee_rate(r.0, r.1, bf, bv) == Ordering::Less
                });
                if lower {
                    active_floor_cand = Some(r);
                }
            }
        }

        let mut count_k_exc = |cf: u64, cv: u32| -> usize {
            let spills = last_block_spills_floor(cf, cv);
            let mut in_eq_cnt = 0u32;
            let mut in_eq_vb = 0u32;
            let mut overcut_active_floor_cnt = 0usize;
            let mut continues_active_floor = false;
            for (pos, &idx) in blk.tx_indices.iter().enumerate() {
                let i = idx as usize;
                let solo_cmp = compare_fee_rate(
                    snapshot.fees[i],
                    snapshot.vsizes[i],
                    cf,
                    cv,
                );
                let pulled = is_pulled_up_k(i);
                if settled_by_contested[i] != 0 && !pulled {
                    match solo_cmp {
                        Ordering::Less => {
                            overcut_active_floor_cnt += 1;
                        }
                        Ordering::Equal => {
                            continues_active_floor = true;
                        }
                        Ordering::Greater => {}
                    }
                }
                let solo_eq = !pulled && solo_cmp == Ordering::Equal;
                let eff_eq =
                    blk.tx_eff_rates.get(pos).is_some_and(|&(ef, ev)| {
                        ev > 0
                            && compare_fee_rate(ef, ev, cf, cv)
                                == Ordering::Equal
                    });
                if solo_eq || eff_eq {
                    in_eq_cnt = in_eq_cnt.saturating_add(1);
                    in_eq_vb = in_eq_vb.saturating_add(snapshot.vsizes[i]);
                }
            }
            let mut out_eq_cnt = 0u32;
            let mut undercuts_active_floor = false;
            for (i, &is_packed) in packed_so_far.iter().enumerate() {
                if is_packed || is_dragged_k(i) {
                    continue;
                }
                let cmp = compare_fee_rate(
                    snapshot.fees[i],
                    snapshot.vsizes[i],
                    cf,
                    cv,
                );
                if cmp == Ordering::Equal
                    && (block_assignments[i] > block_offset || spills)
                {
                    out_eq_cnt = out_eq_cnt.saturating_add(1);
                } else if cmp == Ordering::Greater
                    && settled[i]
                    && !in_later_parent_blocked[i]
                {
                    // An unpacked transaction from an active higher contested
                    // floor still waits behind this block; penalize dropping
                    // cutoff below that continuing floor due to a dust fill.
                    undercuts_active_floor = true;
                }
            }
            let contested = in_eq_cnt > 0 && out_eq_cnt > 0;
            let scrape_penalty = tail_scrape_penalty(
                contested,
                continues_active_floor,
                in_eq_cnt,
                in_eq_vb,
                out_eq_cnt,
                budget,
            );
            let mut exc = (if undercuts_active_floor {
                1_000_000usize
            } else {
                0usize
            })
            .saturating_add(scrape_penalty)
            .saturating_add(overcut_active_floor_cnt);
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
                        || (!is_in
                            && !is_dragged_k(i)
                            && (block_assignments[i] > block_offset || spills)))
                {
                    continue;
                }
                if is_in != client_in || (!is_in && client_contested) {
                    exc += 1;
                }
            }
            exc
        };

        let cpfp_dominated_k = matches!(
            (blk.body_effective_rate, blk.body_standalone_rate),
            (Some(ef), Some(st))
                if ef.1 > 0
                    && st.1 > 0
                    && compare_fee_rate(ef.0, ef.1, st.0, st.1)
                        == Ordering::Less
        );
        let mut best_k = pre_skip_k;
        let mut best_k_exc: Option<usize> = None;
        for (cand_opt, prefer_lower_on_tie) in [
            (blk.body_standalone_rate, false),
            (blk.body_effective_rate, cpfp_dominated_k),
            (active_floor_cand, false),
        ] {
            let Some(cand) = cand_opt else {
                continue;
            };
            if cand.1 == 0
                || compare_fee_rate(cand.0, cand.1, best_k.0, best_k.1)
                    == Ordering::Equal
            {
                continue;
            }
            let cur_best = *best_k_exc
                .get_or_insert_with(|| count_k_exc(best_k.0, best_k.1));
            let cand_exc = count_k_exc(cand.0, cand.1);
            let better = cand_exc < cur_best
                || (prefer_lower_on_tie
                    && cand_exc == cur_best
                    && compare_fee_rate(cand.0, cand.1, best_k.0, best_k.1)
                        == Ordering::Less);
            if better {
                best_k = cand;
                best_k_exc = Some(cand_exc);
            }
        }
        let (k_cf, k_cv) = best_k;
        let k_spills = last_block_spills_floor(k_cf, k_cv);

        // Detect exact-cutoff contestation across `blk` vs remaining mempool
        // (`!packed_so_far`), including effective-rate package entries and flat
        // floors continuing from Block k-1.
        let mut k_in_at: u32 = 0;
        let mut k_out_at: u32 = 0;
        let mut k_in_vb: u32 = 0;
        for (pos, &idx) in blk.tx_indices.iter().enumerate() {
            let i = idx as usize;
            let solo_eq = !is_pulled_up_k(i)
                && compare_fee_rate(
                    snapshot.fees[i],
                    snapshot.vsizes[i],
                    k_cf,
                    k_cv,
                ) == Ordering::Equal;
            let eff_eq = blk.tx_eff_rates.get(pos).is_some_and(|&(ef, ev)| {
                ev > 0
                    && compare_fee_rate(ef, ev, k_cf, k_cv) == Ordering::Equal
            });
            if solo_eq || eff_eq {
                k_in_at = k_in_at.saturating_add(1);
                k_in_vb = k_in_vb.saturating_add(snapshot.vsizes[i]);
            }
        }
        for (i, &is_packed) in packed_so_far.iter().enumerate() {
            if !is_packed
                && !is_dragged_k(i)
                && (block_assignments[i] > block_offset || k_spills)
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

            if client_contested
                && ((is_in && !pulled)
                    || (!is_in
                        && !dragged
                        && (block_assignments[i] > block_offset || k_spills)))
            {
                settled[i] = true;
                settled_by_contested[i] = block_offset;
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
                if dragged && dragged_final[i] {
                    in_later_parent_blocked[i] = true;
                    settled[i] = true;
                } else {
                    k_exc.push(exception_key(&snapshot.txids[i]).to_string());
                }
            }
        }

        upcoming_blocks.push(ProjectedBlockSummary {
            block_offset,
            is_full_block: true,
            cutoff_fee: k_cf,
            cutoff_vsize: k_cv,
            cutoff_contested: k_contested,
            contested_through_block: 0,
            contested_dominant_block: 0,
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

    // Defense-in-depth post-pass: a Block 5+ transaction (`block_assignments[i] == 0`)
    // may remain settled in Block `k`'s contested floor span ONLY when the final
    // projected block is itself contested at Block `k`'s exact same fee floor.
    // Otherwise demote any such outlier to explicit exclusion so 100% client
    // parity holds unconditionally without claiming false floor overflow.
    let (final_contested, final_cf, final_cv) = upcoming_blocks
        .last()
        .map_or((cutoff_contested, cutoff_fee, cutoff_vsize), |b| {
            (b.cutoff_contested, b.cutoff_fee, b.cutoff_vsize)
        });
    let mut floor_spills_past_horizon = [false; MAX_PROJECTED_BLOCKS + 1];
    if final_contested {
        floor_spills_past_horizon[1] =
            compare_fee_rate(cutoff_fee, cutoff_vsize, final_cf, final_cv)
                == Ordering::Equal;
        for b in &upcoming_blocks {
            let idx_b = b.block_offset as usize;
            if idx_b <= MAX_PROJECTED_BLOCKS {
                floor_spills_past_horizon[idx_b] = compare_fee_rate(
                    b.cutoff_fee,
                    b.cutoff_vsize,
                    final_cf,
                    final_cv,
                ) == Ordering::Equal;
            }
        }
    }
    let mut demoted_from_block = [false; MAX_PROJECTED_BLOCKS + 1];
    for i in 0..n {
        let k = settled_by_contested[i];
        if k != 0
            && block_assignments[i] == 0
            && !floor_spills_past_horizon
                .get(k as usize)
                .copied()
                .unwrap_or(false)
        {
            settled_by_contested[i] = 0;
            if (k as usize) <= MAX_PROJECTED_BLOCKS {
                demoted_from_block[k as usize] = true;
            }
            let key = exception_key(&snapshot.txids[i]).to_string();
            if k == 1 {
                contested_floor_txids.remove(snapshot.txids[i].as_ref());
                excluded_tail_exceptions.push(key.clone());
            } else if let Some(u) =
                upcoming_blocks.iter_mut().find(|b| b.block_offset == k)
            {
                u.excluded_exceptions.push(key.clone());
            }
            for u in upcoming_blocks.iter_mut() {
                if u.block_offset <= k {
                    continue;
                }
                let would_match = !u.is_full_block
                    || compare_fee_rate(
                        snapshot.fees[i],
                        snapshot.vsizes[i],
                        u.cutoff_fee,
                        u.cutoff_vsize,
                    ) != Ordering::Less;
                if would_match {
                    u.excluded_exceptions.push(key.clone());
                }
            }
        }
    }

    // Derive exact `contested_through_block` and `contested_dominant_block` for
    // every contested block directly from `block_assignments` of transactions
    // settled on that floor.
    let mut max_span_for_block = [0u8; MAX_PROJECTED_BLOCKS + 1];
    let mut has_unpacked_for_block = [false; MAX_PROJECTED_BLOCKS + 1];
    let mut floor_vb_by_block =
        [[0u64; MAX_PROJECTED_BLOCKS + 1]; MAX_PROJECTED_BLOCKS + 1];
    for i in 0..n {
        let k = settled_by_contested[i] as usize;
        if k == 0 || k > MAX_PROJECTED_BLOCKS {
            continue;
        }
        let assigned = block_assignments[i];
        if assigned != k as u8 {
            has_unpacked_for_block[k] = true;
        }
        let reach = if assigned == 0 { max_offset } else { assigned };
        if reach > max_span_for_block[k] {
            max_span_for_block[k] = reach;
        }
        let assigned_idx = assigned as usize;
        if assigned_idx >= k && assigned_idx <= MAX_PROJECTED_BLOCKS {
            floor_vb_by_block[k][assigned_idx] = floor_vb_by_block[k]
                [assigned_idx]
                .saturating_add(u64::from(snapshot.vsizes[i]));
        }
    }
    let dominant_for_floor = |k: usize, through: u8| -> u8 {
        if through <= k as u8 {
            return 0;
        }
        let mut best_blk = k as u8;
        let mut best_vb = floor_vb_by_block[k][k];
        let end = usize::from(through).min(MAX_PROJECTED_BLOCKS);
        for (b, &vb) in floor_vb_by_block[k]
            .iter()
            .enumerate()
            .take(end + 1)
            .skip(k + 1)
        {
            if vb > best_vb {
                best_vb = vb;
                best_blk = b as u8;
            }
        }
        if best_blk > k as u8 {
            best_blk
        } else {
            0
        }
    };

    let (b1_contested_through, b1_contested_dominant) = if cutoff_contested {
        if demoted_from_block[1] && !has_unpacked_for_block[1] {
            cutoff_contested = false;
            tied_at_cutoff_count = 0;
            tied_slots_remaining_vb = 0;
            contested_floor_txids.clear();
            (0, 0)
        } else {
            let through = max_span_for_block[1].max(1).min(max_offset);
            (through, dominant_for_floor(1, through))
        }
    } else {
        (0, 0)
    };

    // Snapshot earlier contested blocks' `(cutoff_fee, cutoff_vsize, through, dom)`
    // so continuation blocks on the same flat floor inherit the exact span and
    // dominant block instead of clearing `cutoff_contested` when their txs
    // settled in an earlier block.
    let mut earlier_floors: Vec<(u64, u32, u8, u8)> = Vec::new();
    if cutoff_contested {
        earlier_floors.push((
            cutoff_fee,
            cutoff_vsize,
            b1_contested_through,
            b1_contested_dominant,
        ));
    }
    for u in &mut upcoming_blocks {
        let k = u.block_offset as usize;
        if u.cutoff_contested && k <= MAX_PROJECTED_BLOCKS {
            if demoted_from_block[k] && !has_unpacked_for_block[k] {
                u.cutoff_contested = false;
                u.contested_through_block = 0;
                u.contested_dominant_block = 0;
                u.tied_at_cutoff_count = 0;
                u.tied_slots_remaining_vb = 0;
            } else {
                let mut inherited_through = 0u8;
                let mut inherited_dom = 0u8;
                for &(ef, ev, th, dom) in &earlier_floors {
                    if compare_fee_rate(u.cutoff_fee, u.cutoff_vsize, ef, ev)
                        == Ordering::Equal
                    {
                        if th > inherited_through {
                            inherited_through = th;
                        }
                        if dom > u.block_offset && dom > inherited_dom {
                            inherited_dom = dom;
                        }
                    }
                }
                u.contested_through_block = max_span_for_block[k]
                    .max(inherited_through)
                    .max(u.block_offset)
                    .min(max_offset);
                let own_dom = dominant_for_floor(k, u.contested_through_block);
                u.contested_dominant_block = if own_dom > u.block_offset {
                    own_dom
                } else if inherited_dom > u.block_offset
                    && inherited_dom <= u.contested_through_block
                {
                    inherited_dom
                } else {
                    0
                };
                earlier_floors.push((
                    u.cutoff_fee,
                    u.cutoff_vsize,
                    u.contested_through_block,
                    u.contested_dominant_block,
                ));
            }
        }
    }

    let mut later_parent_blocked_exceptions: Vec<String> = (0..n)
        .filter(|&i| in_later_parent_blocked[i])
        .map(|i| exception_key(&snapshot.txids[i]).to_string())
        .collect();

    let mut exceptions_truncated = false;
    let mut finalize_list = |list: &mut Vec<String>, cap: usize| {
        list.sort_unstable();
        list.dedup();
        if list.len() > cap {
            list.truncate(cap);
            exceptions_truncated = true;
        }
    };
    finalize_list(&mut included_exceptions, MAX_PROJECTION_EXCEPTIONS);
    finalize_list(&mut included_tail_exceptions, MAX_PROJECTION_EXCEPTIONS);
    finalize_list(&mut excluded_exceptions, MAX_PROJECTION_EXCEPTIONS);
    finalize_list(&mut excluded_tail_exceptions, MAX_PROJECTION_EXCEPTIONS);
    finalize_list(
        &mut later_parent_blocked_exceptions,
        MAX_UPCOMING_PROJECTION_EXCEPTIONS,
    );
    for u in &mut upcoming_blocks {
        finalize_list(
            &mut u.included_exceptions,
            MAX_UPCOMING_PROJECTION_EXCEPTIONS,
        );
        finalize_list(
            &mut u.included_tail_exceptions,
            MAX_UPCOMING_PROJECTION_EXCEPTIONS,
        );
        finalize_list(
            &mut u.excluded_exceptions,
            MAX_UPCOMING_PROJECTION_EXCEPTIONS,
        );
    }

    let projection = NextBlockProjection {
        generation: projection_generation,
        computed_at,
        package_aware: snapshot.package_aware,
        is_full_block: true,
        cutoff_fee,
        cutoff_vsize,
        cutoff_contested,
        contested_through_block: b1_contested_through,
        contested_dominant_block: b1_contested_dominant,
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
        later_parent_blocked_exceptions,
        exceptions_truncated,
        recent_match_bps,
        recent_match_blocks,
        upcoming_blocks,
    };

    BuiltNextBlockProjection {
        projection,
        included_txids,
        contested_floor_txids,
        block_assignments,
    }
}
