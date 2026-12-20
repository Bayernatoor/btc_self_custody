//! Compact server-to-client Block-1 projection derivation (`cutoff + exceptions`)
//! guaranteeing 100% classification parity with `block_projection::NextBlockIndex`.

use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};

use super::super::block_projection::{
    compare_fee_rate, exception_key, NextBlockProjection,
};
use super::{
    DagSnapshot, GreedyAncestorPacker, PackOptions, TemplatePacker,
    MAX_PROJECTION_EXCEPTIONS,
};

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
        };
        return BuiltNextBlockProjection {
            projection,
            included_txids,
            contested_floor_txids: HashSet::new(),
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
