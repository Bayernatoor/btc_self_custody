use std::collections::{HashMap, HashSet};

use super::super::block_projection::{
    BlockProjectionTier, NextBlockIndex, NextBlockStatus, MAX_PROJECTED_BLOCKS,
};
use super::*;

/// Assert helper shared by tests to prove 100.000% server-client parity across
/// every transaction in `snapshot` for Block 1 (`classify`) and all projected
/// blocks `+1..=+4` (`classify_block`).
pub fn assert_client_parity(
    snapshot: &DagSnapshot,
    built: &BuiltNextBlockProjection,
) {
    assert!(
        !built.projection.exceptions_truncated,
        "parity assertion expects non-truncated exceptions"
    );
    let idx = NextBlockIndex::new(built.projection.clone());
    let last_block_contested = built
        .projection
        .upcoming_blocks
        .last()
        .map_or(built.projection.cutoff_contested, |b| b.cutoff_contested);
    let max_offset = built
        .projection
        .upcoming_blocks
        .last()
        .map_or(1u8, |b| b.block_offset);

    for i in 0..snapshot.len() {
        let txid: &str = &snapshot.txids[i];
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

        let assigned = built.block_assignments[i];
        let tier = idx.classify_block(
            txid,
            Some(snapshot.fees[i]),
            Some(snapshot.vsizes[i]),
        );
        match tier {
            BlockProjectionTier::InBlock { block, .. } => {
                assert_eq!(
                    assigned, block,
                    "tx {txid} classified as InBlock({block}) but packer assigned block {assigned}"
                );
            }
            BlockProjectionTier::ContestedFloor {
                block,
                through_block,
            } => {
                assert!(
                    (1..=MAX_PROJECTED_BLOCKS as u8).contains(&block)
                        && through_block >= block
                        && through_block <= MAX_PROJECTED_BLOCKS as u8,
                    "invalid ContestedFloor span {block}..={through_block} for tx {txid}"
                );
                let in_span = assigned >= block && assigned <= through_block;
                let spills_past_horizon = assigned == 0
                    && through_block == max_offset
                    && last_block_contested;
                assert!(
                    in_span || spills_past_horizon,
                    "tx {txid} classified as ContestedFloor({block}..={through_block}) but packer assigned block {assigned} (max_offset={max_offset}, last_contested={last_block_contested})"
                );
            }
            BlockProjectionTier::Later { .. } => {
                assert_eq!(
                    assigned, 0,
                    "tx {txid} classified as Later but packer assigned block {assigned}"
                );
            }
            BlockProjectionTier::Pending => {
                panic!("enriched tx {txid} must not classify as Pending");
            }
        }
    }
}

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
        .map(|&i| snap.txids[i as usize].as_ref())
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
        dag.upsert(mk_id(i), 100, 100, 400, 100 + u64::from(i), Some(vec![]));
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
        dag_a.upsert(mk_id(i), 100, 100, 400, 100 + u64::from(i), Some(vec![]));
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
fn flat_rate_peel_chains_below_last_standalone_set_cutoff_without_fake_cpfp() {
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
        .map(|&i| snap.txids[i as usize].as_ref())
        .collect();
    assert_eq!(b1_ids[0], mk_id(2));
    assert_eq!(b1_ids[1], mk_id(4));
}

#[test]
fn flat_peel_chain_on_contested_floor_is_not_parent_blocked() {
    let mut dag = MempoolDag::new();
    dag.mark_package_graph_seeded();
    // Budget = 2,000 WU (500 vB):
    // - tx1 standalone: 100 vB @ 10 sat/vB -> IN (400 vB left)
    // - Flat 6-tx peel chain (tx2 -> tx3 -> tx4 -> tx5 -> tx6 -> tx7), each 100 vB @ 1 sat/vB:
    //   tx2..tx5 pack (400 vB -> 0 left), tx6..tx7 do NOT fit.
    // Neither tx6 nor tx7 is dragged down by a lower-fee parent (all 1 sat/vB),
    // and there are ZERO standalone txs at 1 sat/vB!
    // Both P0-1 and P0-4 require: cutoff_contested == true, parent_blocked_count == 0,
    // and tx2..tx7 all classify honestly as ContestedAtFloor.
    dag.upsert(mk_id(1), 1_000, 100, 400, 100, Some(vec![]));
    let mut prev = None;
    for id in 2..=7u32 {
        let deps = prev.map(|p| vec![mk_id(p)]).unwrap_or_default();
        dag.upsert(mk_id(id), 100, 100, 400, 100 + u64::from(id), Some(deps));
        prev = Some(id);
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
    assert!(built.projection.cutoff_contested);
    assert_eq!(built.projection.cutoff_sat_per_vb(), 1.0);
    assert_eq!(built.projection.parent_blocked_count, 0);
    assert!(built.projection.excluded_exceptions.is_empty());
    assert_eq!(built.projection.tied_at_cutoff_count, 6);
    let idx = NextBlockIndex::new(built.projection.clone());
    for id in 2..=7u32 {
        assert_eq!(
            idx.classify(&mk_id(id), Some(100), Some(100)),
            NextBlockStatus::ContestedAtFloor
        );
    }
    assert_client_parity(&snap, &built);
}

#[test]
fn tail_skipped_child_with_included_parent_is_not_parent_blocked() {
    let mut dag = MempoolDag::new();
    dag.mark_package_graph_seeded();
    // Budget = 4,000 WU (1,000 vB):
    // - tx1 parent: 500 vB @ 20 sat/vB -> IN (500 vB left)
    // - tx2 child of tx1: 600 vB @ 10 sat/vB -> parent is ALREADY IN, but
    //   child is too large for remaining 500 vB -> tail-skipped!
    // - tx3, tx4 standalone: 250 vB each @ 2 sat/vB -> IN (0 vB left),
    //   so body cutoff = 2 sat/vB minimizes wire exceptions (1 vs 2).
    // tx2 must go into excluded_tail_exceptions (`blocked_by_parent: false`),
    // NOT excluded_exceptions (`blocked_by_parent: true`).
    dag.upsert(mk_id(1), 10_000, 500, 2_000, 100, Some(vec![]));
    dag.upsert(mk_id(2), 6_000, 600, 2_400, 101, Some(vec![mk_id(1)]));
    dag.upsert(mk_id(3), 500, 250, 1_000, 102, Some(vec![]));
    dag.upsert(mk_id(4), 500, 250, 1_000, 103, Some(vec![]));

    let snap = dag.snapshot();
    let built = build_next_block_projection(
        &GreedyAncestorPacker,
        &snap,
        1,
        1_700_000_000,
        4_000,
        (None, 0),
    );
    assert!(built.included_txids.contains(&mk_id(1)));
    assert!(!built.included_txids.contains(&mk_id(2)));
    assert!(built.included_txids.contains(&mk_id(3)));
    assert!(built.included_txids.contains(&mk_id(4)));
    assert_eq!(built.projection.cutoff_sat_per_vb(), 2.0);
    assert_eq!(built.projection.parent_blocked_count, 0);
    assert!(built.projection.excluded_exceptions.is_empty());
    assert_eq!(built.projection.excluded_tail_exceptions.len(), 1);
    let idx = NextBlockIndex::new(built.projection.clone());
    assert_eq!(
        idx.classify(&mk_id(2), Some(6_000), Some(600)),
        NextBlockStatus::LaterBlock {
            blocked_by_parent: false
        }
    );
    assert_client_parity(&snap, &built);
}

#[test]
fn genuine_parent_drag_at_contested_floor_still_marks_parent_blocked() {
    let mut dag = MempoolDag::new();
    dag.mark_package_graph_seeded();
    // Budget = 1,600 WU (400 vB):
    // - tx1, tx2, tx3 standalone: 200 vB each @ 5 sat/vB -> tx1 & tx2 fit (400 vB full), tx3 out (contested 5 sat/vB floor!)
    // - tx4 low-fee parent: 100 vB @ 1 sat/vB -> out
    // - tx5 child of tx4: 100 vB @ 5 sat/vB -> combined ancestor rate is 3 sat/vB < 5 sat/vB -> genuinely dragged by tx4!
    dag.upsert(mk_id(1), 1_000, 200, 800, 100, Some(vec![]));
    dag.upsert(mk_id(2), 1_000, 200, 800, 101, Some(vec![]));
    dag.upsert(mk_id(3), 1_000, 200, 800, 102, Some(vec![]));
    dag.upsert(mk_id(4), 100, 100, 400, 103, Some(vec![]));
    dag.upsert(mk_id(5), 500, 100, 400, 104, Some(vec![mk_id(4)]));

    let snap = dag.snapshot();
    let built = build_next_block_projection(
        &GreedyAncestorPacker,
        &snap,
        1,
        1_700_000_000,
        1_600,
        (None, 0),
    );
    assert!(built.projection.cutoff_contested);
    assert_eq!(built.projection.parent_blocked_count, 1);
    assert_eq!(built.projection.excluded_exceptions.len(), 1);
    let idx = NextBlockIndex::new(built.projection.clone());
    assert_eq!(
        idx.classify(&mk_id(5), Some(500), Some(100)),
        NextBlockStatus::LaterBlock {
            blocked_by_parent: true
        }
    );
    assert_client_parity(&snap, &built);
}

#[test]
fn mempool_dag_tracks_edge_count_and_noop_upserts_accurately() {
    let mut dag = MempoolDag::new();
    assert_eq!(dag.edge_count(), 0);
    assert!(dag.upsert(mk_id(1), 1_000, 100, 400, 10, Some(vec![])));
    assert!(!dag.upsert(mk_id(1), 1_000, 100, 400, 10, Some(vec![])));
    assert!(dag.upsert(mk_id(2), 2_000, 100, 400, 11, Some(vec![mk_id(1)])));
    assert_eq!(dag.edge_count(), 1);
    assert!(!dag.upsert(mk_id(2), 2_000, 100, 400, 11, Some(vec![mk_id(1)])));
    // Confirm parent -> edge stripped cleanly in O(1)
    dag.remove_txids(&[mk_id(1)]);
    assert_eq!(dag.edge_count(), 0);
    let snap = dag.snapshot();
    assert_eq!(snap.len(), 1);
    assert!(snap.parents(0).is_empty());
}

#[test]
fn block_match_tracker_scores_rolling_accuracy_and_handles_reorg_revoke() {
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
    let hash_a = mk_id(900_001);
    let hash_b = mk_id(900_002);
    let sample = tracker
        .record_block(
            &hash_a,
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

    // Duplicate height/hash is ignored while active
    assert!(tracker
        .record_block(
            &hash_a,
            900_000,
            &mined,
            |id| mempool.contains(id),
            &included,
            &contested,
        )
        .is_none());

    // Reorg revokes orphaned block hash_a so canonical replacement hash_b scores cleanly
    assert!(tracker.revoke_block(&hash_a));
    assert!(!tracker.revoke_block(&hash_a));
    assert_eq!(tracker.rolling_summary(), (None, None, 0));

    let replacement = tracker
        .record_block(
            &hash_b,
            900_000,
            &[mk_id(0), mk_id(1), mk_id(2)],
            |id| mempool.contains(id),
            &included,
            &contested,
        )
        .expect("replacement block should score after revoke");
    assert_eq!(replacement.hash, hash_b);
    assert_eq!(replacement.match_bps, 10_000);

    let (floor_bps, exact_bps, count) = tracker.rolling_summary();
    assert_eq!(floor_bps, Some(10_000));
    assert_eq!(exact_bps, Some(10_000));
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

#[test]
fn multi_block_four_block_waterfall_maintains_exact_parity() {
    let mut dag = MempoolDag::new();
    dag.mark_package_graph_seeded();
    // Budget = 2,000 WU (500 vB) per block.
    // Five distinct fee tiers of 2x250 vB each -> Blocks +1, +2, +3, +4, and Later.
    let rates: [u64; 5] = [50, 30, 15, 5, 1];
    let mut next_id = 1u32;
    for rate in rates {
        for _ in 0..2 {
            dag.upsert(
                mk_id(next_id),
                rate * 250,
                250,
                1_000,
                1_700_000_000 + u64::from(next_id),
                Some(Vec::new()),
            );
            next_id += 1;
        }
    }

    let snap = dag.snapshot();
    let built = build_next_block_projection(
        &GreedyAncestorPacker,
        &snap,
        1,
        1_700_000_100,
        2_000,
        (None, 0),
    );

    assert!(built.projection.is_full_block);
    assert_eq!(built.projection.upcoming_blocks.len(), 3);
    assert_eq!(
        built
            .projection
            .upcoming_blocks
            .iter()
            .map(|b| b.block_offset)
            .collect::<Vec<_>>(),
        vec![2, 3, 4]
    );
    assert!(built
        .projection
        .upcoming_blocks
        .iter()
        .all(|b| b.is_full_block));
    assert_eq!(built.projection.cutoff_sat_per_vb(), 50.0);
    assert_eq!(
        built.projection.upcoming_blocks[0].cutoff_sat_per_vb(),
        30.0
    );
    assert_eq!(
        built.projection.upcoming_blocks[1].cutoff_sat_per_vb(),
        15.0
    );
    assert_eq!(built.projection.upcoming_blocks[2].cutoff_sat_per_vb(), 5.0);

    let idx = NextBlockIndex::new(built.projection.clone());
    assert_eq!(
        idx.classify_block(&mk_id(1), Some(50 * 250), Some(250)),
        BlockProjectionTier::InBlock {
            block: 1,
            via_cpfp: false
        }
    );
    assert_eq!(
        idx.classify_block(&mk_id(3), Some(30 * 250), Some(250)),
        BlockProjectionTier::InBlock {
            block: 2,
            via_cpfp: false
        }
    );
    assert_eq!(
        idx.classify_block(&mk_id(5), Some(15 * 250), Some(250)),
        BlockProjectionTier::InBlock {
            block: 3,
            via_cpfp: false
        }
    );
    assert_eq!(
        idx.classify_block(&mk_id(7), Some(5 * 250), Some(250)),
        BlockProjectionTier::InBlock {
            block: 4,
            via_cpfp: false
        }
    );
    assert_eq!(
        idx.classify_block(&mk_id(9), Some(250), Some(250)),
        BlockProjectionTier::Later {
            blocked_by_parent: false
        }
    );
    assert_client_parity(&snap, &built);
}

#[test]
fn multi_block_cpfp_rescue_lifts_parent_into_block_2() {
    let mut dag = MempoolDag::new();
    dag.mark_package_graph_seeded();
    // Budget = 2,000 WU (500 vB) per block.
    // Block 1: 2x250 vB @ 40 sat/vB.
    dag.upsert(mk_id(1), 10_000, 250, 1_000, 100, Some(vec![]));
    dag.upsert(mk_id(2), 10_000, 250, 1_000, 101, Some(vec![]));
    // CPFP package: parent 200 vB @ 1 sat/vB + child 200 vB @ 49 sat/vB
    // => combined 25 sat/vB (loses Block 1 to 40 sat/vB, wins Block 2 over 10 sat/vB!).
    dag.upsert(mk_id(10), 200, 200, 800, 102, Some(vec![]));
    dag.upsert(mk_id(11), 9_800, 200, 800, 103, Some(vec![mk_id(10)]));
    // Standalone 100 vB @ 20 sat/vB (fills remaining 100 vB of Block 2).
    dag.upsert(mk_id(20), 2_000, 100, 400, 104, Some(vec![]));
    // Standalone 250 vB @ 10 sat/vB (lands in Block 3).
    dag.upsert(mk_id(30), 2_500, 250, 1_000, 105, Some(vec![]));

    let snap = dag.snapshot();
    let built = build_next_block_projection(
        &GreedyAncestorPacker,
        &snap,
        1,
        1_700_000_200,
        2_000,
        (None, 0),
    );

    let idx = NextBlockIndex::new(built.projection.clone());
    assert_eq!(
        idx.classify_block(&mk_id(10), Some(200), Some(200)),
        BlockProjectionTier::InBlock {
            block: 2,
            via_cpfp: true
        }
    );
    assert_eq!(
        idx.classify_block(&mk_id(11), Some(9_800), Some(200)),
        BlockProjectionTier::InBlock {
            block: 2,
            via_cpfp: false
        }
    );
    assert_eq!(
        idx.classify_block(&mk_id(30), Some(2_500), Some(250)),
        BlockProjectionTier::InBlock {
            block: 3,
            via_cpfp: false
        }
    );
    assert_eq!(built.projection.upcoming_blocks[0].cpfp_rescued_count, 1);
    assert_client_parity(&snap, &built);
}

#[test]
fn multi_block_parent_drag_delays_high_fee_child_until_block_3() {
    let mut dag = MempoolDag::new();
    dag.mark_package_graph_seeded();
    // Budget = 2,000 WU (500 vB) per block.
    // Block 1: 500 vB @ 40 sat/vB.
    dag.upsert(mk_id(1), 20_000, 500, 2_000, 100, Some(vec![]));
    // Block 2: 500 vB @ 20 sat/vB.
    dag.upsert(mk_id(2), 10_000, 500, 2_000, 101, Some(vec![]));
    // Package: heavy parent 400 vB @ 1 sat/vB (400 sats) + high child 100 vB @ 60 sat/vB (6,000 sats)
    // Combined = 6,400 / 500 = 12.8 sat/vB -> blocked out of Blocks 1 & 2, lands together in Block 3!
    dag.upsert(mk_id(10), 400, 400, 1_600, 102, Some(vec![]));
    dag.upsert(mk_id(11), 6_000, 100, 400, 103, Some(vec![mk_id(10)]));
    // Block 4: 500 vB @ 5 sat/vB.
    dag.upsert(mk_id(20), 2_500, 500, 2_000, 104, Some(vec![]));

    let snap = dag.snapshot();
    let built = build_next_block_projection(
        &GreedyAncestorPacker,
        &snap,
        1,
        1_700_000_300,
        2_000,
        (None, 0),
    );

    let idx = NextBlockIndex::new(built.projection.clone());
    assert_eq!(
        idx.classify(&mk_id(11), Some(6_000), Some(100)),
        NextBlockStatus::LaterBlock {
            blocked_by_parent: true
        }
    );
    assert_eq!(
        idx.classify_block(&mk_id(10), Some(400), Some(400)),
        BlockProjectionTier::InBlock {
            block: 3,
            via_cpfp: true
        }
    );
    assert_eq!(
        idx.classify_block(&mk_id(11), Some(6_000), Some(100)),
        BlockProjectionTier::InBlock {
            block: 3,
            via_cpfp: false
        }
    );
    assert_eq!(
        idx.classify_block(&mk_id(20), Some(2_500), Some(500)),
        BlockProjectionTier::InBlock {
            block: 4,
            via_cpfp: false
        }
    );
    assert_client_parity(&snap, &built);
}

#[test]
fn multi_block_tail_skip_spills_giant_tx_into_block_2() {
    let mut dag = MempoolDag::new();
    dag.mark_package_graph_seeded();
    // Budget = 4,000 WU (1,000 vB) per block.
    // Block 1: tx1 (700 vB @ 50) + tx3 (200 vB @ 10, tail-fill), skipping giant tx2 (400 vB @ 40).
    // Block 2: giant tx2 (400 vB @ 40) + tx4 (600 vB @ 5).
    // Block 3: tx5 (500 vB @ 2).
    dag.upsert(mk_id(1), 35_000, 700, 2_800, 100, Some(vec![]));
    dag.upsert(mk_id(2), 16_000, 400, 1_600, 101, Some(vec![]));
    dag.upsert(mk_id(3), 2_000, 200, 800, 102, Some(vec![]));
    dag.upsert(mk_id(4), 3_000, 600, 2_400, 103, Some(vec![]));
    dag.upsert(mk_id(5), 1_000, 500, 2_000, 104, Some(vec![]));

    let snap = dag.snapshot();
    let built = build_next_block_projection(
        &GreedyAncestorPacker,
        &snap,
        1,
        1_700_000_400,
        4_000,
        (None, 0),
    );

    let idx = NextBlockIndex::new(built.projection.clone());
    assert_eq!(
        idx.classify_block(&mk_id(2), Some(16_000), Some(400)),
        BlockProjectionTier::InBlock {
            block: 2,
            via_cpfp: false
        }
    );
    assert_eq!(
        idx.classify_block(&mk_id(3), Some(2_000), Some(200)),
        BlockProjectionTier::InBlock {
            block: 1,
            via_cpfp: false
        }
    );
    assert_eq!(
        idx.classify_block(&mk_id(5), Some(1_000), Some(500)),
        BlockProjectionTier::InBlock {
            block: 3,
            via_cpfp: false
        }
    );
    assert_client_parity(&snap, &built);
}

#[test]
fn multi_block_flat_floor_spans_blocks_1_to_3_and_clears_before_block_4() {
    let mut dag = MempoolDag::new();
    dag.mark_package_graph_seeded();
    // Budget = 2,000 WU (500 vB) per block.
    // 1 high-fee tx: 200 vB @ 20 sat/vB.
    // 11 flat-floor txs: 100 vB @ 2 sat/vB each (1,100 vB total):
    //   Block 1 takes 3 (300 vB) -> contested at 2 sat/vB
    //   Block 2 takes 5 (500 vB) -> contested at 2 sat/vB
    //   Block 3 takes remaining 3 (300 vB) + 2 low txs (200 vB @ 1 sat/vB) -> cutoff 1 sat/vB!
    //   Block 4 takes remaining 3 low txs (300 vB @ 1 sat/vB).
    dag.upsert(mk_id(1), 4_000, 200, 800, 100, Some(vec![]));
    for i in 2..=12 {
        dag.upsert(mk_id(i), 200, 100, 400, 100 + u64::from(i), Some(vec![]));
    }
    for i in 13..=17 {
        dag.upsert(mk_id(i), 100, 100, 400, 100 + u64::from(i), Some(vec![]));
    }

    let snap = dag.snapshot();
    let built = build_next_block_projection(
        &GreedyAncestorPacker,
        &snap,
        1,
        1_700_000_500,
        2_000,
        (None, 0),
    );

    assert!(built.projection.cutoff_contested);
    assert_eq!(built.projection.upcoming_blocks.len(), 3);
    assert!(built.projection.upcoming_blocks[0].cutoff_contested);
    assert_eq!(built.projection.upcoming_blocks[0].cutoff_sat_per_vb(), 2.0);
    assert!(built.projection.upcoming_blocks[1].cutoff_contested);
    assert_eq!(built.projection.upcoming_blocks[1].cutoff_sat_per_vb(), 1.0);
    assert!(!built.projection.upcoming_blocks[2].is_full_block);

    let idx = NextBlockIndex::new(built.projection.clone());
    assert_eq!(
        idx.classify_block(&mk_id(1), Some(4_000), Some(200)),
        BlockProjectionTier::InBlock {
            block: 1,
            via_cpfp: false
        }
    );
    assert_eq!(
        idx.classify_block(&mk_id(5), Some(200), Some(100)),
        BlockProjectionTier::ContestedFloor {
            block: 1,
            through_block: 3
        }
    );
    assert_eq!(
        idx.classify_block(&mk_id(14), Some(100), Some(100)),
        BlockProjectionTier::ContestedFloor {
            block: 3,
            through_block: 4
        }
    );
    assert_client_parity(&snap, &built);
}

#[test]
fn multi_block_quiet_two_block_mempool_drains_in_block_2() {
    let mut dag = MempoolDag::new();
    dag.mark_package_graph_seeded();
    // Budget = 2,000 WU (500 vB) per block.
    // Total backlog = 700 vB -> Block 1 full (500 vB), Block 2 partial (200 vB), no Block 3/4.
    dag.upsert(mk_id(1), 5_000, 500, 2_000, 100, Some(vec![]));
    dag.upsert(mk_id(2), 200, 200, 800, 101, Some(vec![]));

    let snap = dag.snapshot();
    let built = build_next_block_projection(
        &GreedyAncestorPacker,
        &snap,
        1,
        1_700_000_600,
        2_000,
        (None, 0),
    );

    assert!(built.projection.is_full_block);
    assert_eq!(built.projection.upcoming_blocks.len(), 1);
    let b2 = &built.projection.upcoming_blocks[0];
    assert_eq!(b2.block_offset, 2);
    assert!(!b2.is_full_block);
    assert_eq!(b2.tx_count, 1);
    assert_eq!(b2.vbytes, 200);
    assert!(b2.included_exceptions.is_empty());
    assert!(b2.excluded_exceptions.is_empty());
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
        rpc_password: get_var("BITCOIN_STATS_RPC_PASSWORD").unwrap_or_default(),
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

#[test]
fn counterexample_1a_flat_floor_tail_skip_keeps_parity() {
    let mut dag = MempoolDag::new();
    dag.mark_package_graph_seeded();
    // Budget = 2,000 WU (500 vB):
    // tx1: 300 vB @ 10 sat/vB -> Block 1 (300/500 vB)
    // tx2..tx5: four 200 vB @ 2 sat/vB (1 fits in Block 1 -> 500 vB,
    //           2 fit in Block 2 -> 400 vB, 1 fits in Block 3)
    // tx6..tx7: two 100 vB @ 1 sat/vB (1 tail-fills Block 2 -> 500 vB,
    //           1 lands in Block 3).
    dag.upsert(mk_id(1), 3_000, 300, 1_200, 100, Some(vec![]));
    for i in 2..=5u32 {
        dag.upsert(mk_id(i), 400, 200, 800, 100 + u64::from(i), Some(vec![]));
    }
    for i in 6..=7u32 {
        dag.upsert(mk_id(i), 100, 100, 400, 100 + u64::from(i), Some(vec![]));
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
    assert!(built.projection.cutoff_contested);
    let b2 = built
        .projection
        .upcoming_blocks
        .iter()
        .find(|b| b.block_offset == 2)
        .expect("Block 2 expected");
    // Block 2 cutoff must stay >= 2 sat/vB instead of oscillating down to 1 sat/vB.
    assert!(
        super::super::block_projection::compare_fee_rate(
            b2.cutoff_fee,
            b2.cutoff_vsize,
            2,
            1,
        ) != std::cmp::Ordering::Less,
        "Block 2 cutoff inverted below flat floor: {}/{}",
        b2.cutoff_fee,
        b2.cutoff_vsize
    );
    assert_client_parity(&snap, &built);
}

#[test]
fn counterexample_1b_segwit_subvbyte_rounding_sandwich_sets_exact_span() {
    let mut dag = MempoolDag::new();
    dag.mark_package_graph_seeded();
    // Budget = 4,000 WU (1,000 vB):
    // 10x txA: 1000 sat / 100 vB / 397 WU (2.5189 sat/WU -> packs in Block 1)
    // 10x txB: 1005 sat / 100 vB / 400 WU (2.5125 sat/WU -> packs in Block 2)
    // 10x txC: 1000 sat / 100 vB / 400 WU (2.5000 sat/WU -> packs in Block 3)
    // 1x txD:  100 sat / 100 vB / 400 WU  (Block 4)
    // Solo rate of txA and txC is identically 10.0 sat/vB even though Block 2
    // clears strictly higher at 10.05 sat/vB -> Block 1 contested span MUST
    // carry explicit `contested_through_block == 3`.
    let mut id = 1u32;
    for _ in 0..10 {
        dag.upsert(
            mk_id(id),
            1_000,
            100,
            397,
            100 + u64::from(id),
            Some(vec![]),
        );
        id += 1;
    }
    for _ in 0..10 {
        dag.upsert(
            mk_id(id),
            1_005,
            100,
            400,
            100 + u64::from(id),
            Some(vec![]),
        );
        id += 1;
    }
    for _ in 0..10 {
        dag.upsert(
            mk_id(id),
            1_000,
            100,
            400,
            100 + u64::from(id),
            Some(vec![]),
        );
        id += 1;
    }
    dag.upsert(mk_id(id), 100, 100, 400, 500, Some(vec![]));

    let snap = dag.snapshot();
    let built = build_next_block_projection(
        &GreedyAncestorPacker,
        &snap,
        1,
        1_700_000_000,
        4_000,
        (None, 0),
    );
    // Ranking by Core's sigop-adjusted vsize eliminates the sub-vbyte weight
    // rounding sandwich completely: Block 1 packs all ten 10.05 sat/vB txs
    // cleanly (uncontested, zero rounding exceptions), while Block 2 contests
    // the twenty 10.00 sat/vB txs (both weight=397 and weight=400) through Block 3.
    assert!(!built.projection.cutoff_contested);
    assert_eq!(built.projection.cutoff_fee, 1_005);
    assert_eq!(built.projection.cutoff_vsize, 100);
    assert!(built.projection.included_tail_exceptions.is_empty());
    assert!(built.projection.excluded_tail_exceptions.is_empty());
    let b2 = built
        .projection
        .upcoming_blocks
        .iter()
        .find(|b| b.block_offset == 2)
        .expect("Block 2 present");
    assert!(b2.cutoff_contested);
    assert_eq!(b2.contested_through_block, 3);
    assert_client_parity(&snap, &built);
}

#[test]
fn counterexample_1c_giant_high_fee_tail_skip_keeps_parity() {
    let mut dag = MempoolDag::new();
    dag.mark_package_graph_seeded();
    // Budget = 4,000 WU (1,000 vB):
    // tx1: 600 vB @ 50 sat/vB -> Block 1
    // tx2..tx3: two 500 vB @ 40 sat/vB -> tail-skipped past Block 1, fill Block 2
    // tx4..tx9: six 100 vB @ 2 sat/vB -> 4 tail-fill Block 1, 2 land in Block 3.
    dag.upsert(mk_id(1), 30_000, 600, 2_400, 100, Some(vec![]));
    dag.upsert(mk_id(2), 20_000, 500, 2_000, 101, Some(vec![]));
    dag.upsert(mk_id(3), 20_000, 500, 2_000, 102, Some(vec![]));
    for i in 4..=9u32 {
        dag.upsert(mk_id(i), 200, 100, 400, 100 + u64::from(i), Some(vec![]));
    }

    let snap = dag.snapshot();
    let built = build_next_block_projection(
        &GreedyAncestorPacker,
        &snap,
        1,
        1_700_000_000,
        4_000,
        (None, 0),
    );
    assert_client_parity(&snap, &built);
}

#[test]
fn counterexample_1d_cpfp_package_fills_block_2_at_contested_floor() {
    let mut dag = MempoolDag::new();
    dag.mark_package_graph_seeded();
    // Budget = 2,000 WU (500 vB):
    // Block 1: tx1 (500 vB @ 20 sat/vB) fills Block 1 cleanly.
    // Block 2: CPFP package P (250 vB @ 1 sat/vB) + C (250 vB @ 9 sat/vB)
    //          has effective package rate 2500/500 = 5.0 sat/vB and older
    //          timestamp, filling Block 2 cleanly.
    // Block 3+: tx3..tx5 (three 200 vB @ 5.0 sat/vB) + tx6 (500 vB @ 1 sat/vB).
    dag.upsert(mk_id(1), 10_000, 500, 2_000, 10, Some(vec![]));
    let p_id = mk_id(2);
    let c_id = mk_id(3);
    dag.upsert(p_id.clone(), 250, 250, 1_000, 50, Some(vec![]));
    dag.upsert(c_id, 2_250, 250, 1_000, 51, Some(vec![p_id]));
    for i in 4..=6u32 {
        dag.upsert(mk_id(i), 1_000, 200, 800, 100 + u64::from(i), Some(vec![]));
    }
    dag.upsert(mk_id(7), 500, 500, 2_000, 200, Some(vec![]));

    let snap = dag.snapshot();
    let built = build_next_block_projection(
        &GreedyAncestorPacker,
        &snap,
        1,
        1_700_000_000,
        2_000,
        (None, 0),
    );
    let b2 = built
        .projection
        .upcoming_blocks
        .iter()
        .find(|b| b.block_offset == 2)
        .expect("Block 2 expected");
    assert!(
        b2.cutoff_contested,
        "Block 2 filled by 5.0 sat/vB CPFP package with unpacked 5.0 sat/vB peers must be contested"
    );
    assert_client_parity(&snap, &built);
}

#[test]
fn later_parent_blocked_dedup_and_below_b1_cutoff_retention() {
    let mut dag = MempoolDag::new();
    dag.mark_package_graph_seeded();
    // Budget = 4,000 WU (1,000 vB per block):
    // Block 1: 1,000 vB @ 50 sat/vB
    // Block 2: 1,000 vB @ 30 sat/vB
    // Block 3: 1,000 vB @ 15 sat/vB
    // Block 4: b4_fill (600 vB @ 10 sat/vB) + P3 (400 vB @ 8 sat/vB)
    dag.upsert(mk_id(1), 50_000, 1_000, 4_000, 10, Some(vec![]));
    dag.upsert(mk_id(2), 30_000, 1_000, 4_000, 11, Some(vec![]));
    dag.upsert(mk_id(3), 15_000, 1_000, 4_000, 12, Some(vec![]));
    dag.upsert(mk_id(4), 6_000, 600, 2_400, 13, Some(vec![]));

    // Package 1: C1 (20 sat/vB < B1 cutoff 50) parent-blocked into Block 5+
    let p1 = mk_id(10);
    let c1 = mk_id(11);
    dag.upsert(p1.clone(), 800, 800, 3_200, 20, Some(vec![]));
    dag.upsert(c1.clone(), 2_000, 100, 400, 21, Some(vec![p1]));

    // Package 2: C2 (100 sat/vB > B1 cutoff 50) parent-blocked into Block 5+
    let p2 = mk_id(20);
    let c2 = mk_id(21);
    dag.upsert(p2.clone(), 90, 900, 3_600, 30, Some(vec![]));
    dag.upsert(c2.clone(), 3_000, 30, 120, 31, Some(vec![p2]));

    // Package 3: P3 (400 vB @ 8 sat/vB) clears in Block 4, while child C3
    // (700 vB @ 9 sat/vB) cannot fit alongside P3 or b4_fill in Block 4 and is
    // tail-skipped into Block 5+ with ALL parents cleared by Block 4.
    let p3 = mk_id(30);
    let c3 = mk_id(31);
    dag.upsert(p3.clone(), 3_200, 400, 1_600, 40, Some(vec![]));
    dag.upsert(c3.clone(), 6_300, 700, 2_800, 41, Some(vec![p3]));

    let snap = dag.snapshot();
    let built = build_next_block_projection(
        &GreedyAncestorPacker,
        &snap,
        1,
        1_700_000_000,
        4_000,
        (None, 0),
    );
    assert_client_parity(&snap, &built);

    let key_c1 = super::super::block_projection::exception_key(&c1).to_string();
    let key_c2 = super::super::block_projection::exception_key(&c2).to_string();
    assert!(
        built
            .projection
            .later_parent_blocked_exceptions
            .contains(&key_c1),
        "C1 (below B1 cutoff, blocked past B4) must live in later_parent_blocked_exceptions"
    );
    assert!(
        built
            .projection
            .later_parent_blocked_exceptions
            .contains(&key_c2),
        "C2 (above B1 cutoff, blocked past B4) must live in later_parent_blocked_exceptions"
    );
    // Deduplication: neither C1 nor C2 should duplicate into Block 1..4 excluded_exceptions.
    assert!(!built.projection.excluded_exceptions.contains(&key_c1));
    assert!(!built.projection.excluded_exceptions.contains(&key_c2));
    for u in &built.projection.upcoming_blocks {
        assert!(!u.excluded_exceptions.contains(&key_c1));
        assert!(!u.excluded_exceptions.contains(&key_c2));
    }

    let idx = NextBlockIndex::new(built.projection.clone());
    assert_eq!(
        idx.classify(&c1, Some(2_000), Some(100)),
        NextBlockStatus::LaterBlock {
            blocked_by_parent: false
        }
    );
    assert_eq!(
        idx.classify_block(&c1, Some(2_000), Some(100)),
        BlockProjectionTier::Later {
            blocked_by_parent: true
        }
    );
    assert_eq!(
        idx.classify(&c2, Some(3_000), Some(30)),
        NextBlockStatus::LaterBlock {
            blocked_by_parent: true
        }
    );
    assert_eq!(
        idx.classify_block(&c2, Some(3_000), Some(30)),
        BlockProjectionTier::Later {
            blocked_by_parent: true
        }
    );
    assert_eq!(
        idx.classify_block(&c3, Some(6_300), Some(700)),
        BlockProjectionTier::Later {
            blocked_by_parent: false
        }
    );
}

#[test]
fn high_cpfp_upcoming_block_4500_txs_not_truncated() {
    let mut dag = MempoolDag::new();
    dag.mark_package_graph_seeded();
    // Budget = 2,000,000 WU (500,000 vB):
    // Block 1: 1 giant 500,000 vB tx @ 100 sat/vB.
    // Block 2: 4,500 CPFP pairs (parent 50 vB @ 1 sat/vB + child 50 vB @ 19 sat/vB
    //          = 10 sat/vB package) = 450,000 vB + 2 fillers (25,000 vB each @ 10 sat/vB).
    // Block 3: 1 standalone tx @ 5 sat/vB.
    dag.upsert(mk_id(1), 50_000_000, 500_000, 2_000_000, 10, Some(vec![]));
    for k in 0..4_500u32 {
        let p_id = mk_id(10_000 + k * 2);
        let c_id = mk_id(10_000 + k * 2 + 1);
        dag.upsert(p_id.clone(), 50, 50, 200, 100 + u64::from(k), Some(vec![]));
        dag.upsert(c_id, 950, 50, 200, 100 + u64::from(k), Some(vec![p_id]));
    }
    dag.upsert(mk_id(2), 250_000, 25_000, 100_000, 50, Some(vec![]));
    dag.upsert(mk_id(3), 250_000, 25_000, 100_000, 51, Some(vec![]));
    dag.upsert(mk_id(4), 500, 100, 400, 6_000, Some(vec![]));

    let snap = dag.snapshot();
    let built = build_next_block_projection(
        &GreedyAncestorPacker,
        &snap,
        1,
        1_700_000_000,
        2_000_000,
        (None, 0),
    );
    assert!(
        !built.projection.exceptions_truncated,
        "4,500 CPFP rescues in Block 2 must fit under MAX_UPCOMING_PROJECTION_EXCEPTIONS without truncating"
    );
    let b2 = built
        .projection
        .upcoming_blocks
        .iter()
        .find(|b| b.block_offset == 2)
        .expect("Block 2 expected");
    assert_eq!(b2.cpfp_rescued_count, 4_500);
    assert_eq!(b2.included_exceptions.len(), 4_500);
    assert_client_parity(&snap, &built);
}

#[test]
fn randomized_50_mempool_parity_fuzz() {
    let mut seed = 0x5EED_CAFE_BABE_1234u64;
    let mut next_u64 = || -> u64 {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };

    for trial in 0..50u32 {
        let mut dag = MempoolDag::new();
        dag.mark_package_graph_seeded();
        let tx_count = 18 + (next_u64() % 65) as u32;
        let budget = 1_600 + (next_u64() % 4_400) as u32;
        // Pool of fee rates biased to produce flat contested floors + outliers.
        let rates = [1u64, 2, 2, 2, 5, 5, 10, 10, 25, 60];
        let mut created_ids: Vec<String> =
            Vec::with_capacity(tx_count as usize);

        for i in 0..tx_count {
            let id = mk_id(trial * 1_000 + i + 1);
            let vsize = match next_u64() % 6 {
                0 => 400 + (next_u64() % 300) as u32, // giant tail-skip trigger
                _ => 60 + (next_u64() % 180) as u32,
            };
            // Exercise SegWit sub-vbyte rounding (4*vsize - 0..=3).
            let sub = (next_u64() % 4) as u32;
            let weight = vsize.saturating_mul(4).saturating_sub(sub).max(4);
            let rate = rates[(next_u64() as usize) % rates.len()];
            let jitter = if next_u64() % 4 == 0 {
                next_u64() % 7
            } else {
                0
            };
            let fee =
                rate.saturating_mul(u64::from(vsize)).saturating_add(jitter);
            let mut deps = Vec::new();
            if !created_ids.is_empty() && next_u64() % 3 == 0 {
                let p_idx = (next_u64() as usize) % created_ids.len();
                deps.push(created_ids[p_idx].clone());
                if created_ids.len() > 2 && next_u64() % 4 == 0 {
                    let p2_idx = (next_u64() as usize) % created_ids.len();
                    if p2_idx != p_idx {
                        deps.push(created_ids[p2_idx].clone());
                    }
                }
            }
            dag.upsert(
                id.clone(),
                fee,
                vsize,
                weight,
                1_700_000_000 + u64::from(i),
                Some(deps),
            );
            created_ids.push(id);
        }

        let snap = dag.snapshot();
        let built = build_next_block_projection(
            &GreedyAncestorPacker,
            &snap,
            u64::from(trial + 1),
            1_700_000_500,
            budget,
            (None, 0),
        );
        assert_client_parity(&snap, &built);
    }
}

#[test]
fn tail_scrape_of_large_lower_fee_wall_keeps_body_cutoff_and_exact_parity() {
    // Full 3,992,000 WU (998,000 vB) block budget:
    // - Body fills 997,700 vB at 2.0 sat/vB (leaves 300 vB < 4,000 vB tail guard)
    // - 1 oversized 500 vB tx at 1.5 sat/vB is tail-skipped into Block 2
    // - 2 tiny 150 vB txs at 1.0 sat/vB squeeze into the 300 vB tail, while
    //   100 other 1.0 sat/vB txs wait in Block 2.
    // The projection must keep the honest 2.0 sat/vB body cutoff (listing the
    // 2 tiny tail fills in `included_tail_exceptions`) instead of picking 1.0
    // sat/vB contested and painting all 100 Block-2 txs as Block 1 floor.
    let mut dag = MempoolDag::new();
    let mut id_seq = 1u32;
    // 997 × 1,000 vB + 1 × 700 vB = 997,700 vB at 2.0 sat/vB
    for _ in 0..997 {
        dag.upsert(mk_id(id_seq), 2_000, 1_000, 4_000, 100, Some(vec![]));
        id_seq += 1;
    }
    dag.upsert(mk_id(id_seq), 1_400, 700, 2_800, 100, Some(vec![]));
    id_seq += 1;
    // Oversized 500 vB tx at 1.5 sat/vB (skipped into Block 2)
    dag.upsert(mk_id(id_seq), 750, 500, 2_000, 101, Some(vec![]));
    id_seq += 1;
    // 102 tiny 150 vB txs at 1.0 sat/vB: 2 squeeze into Block 1's 300 vB tail,
    // 100 land in Block 2.
    let mut wall_ids = Vec::new();
    for _ in 0..102 {
        let id = mk_id(id_seq);
        dag.upsert(id.clone(), 150, 150, 600, 102, Some(vec![]));
        wall_ids.push(id);
        id_seq += 1;
    }

    let snap = dag.snapshot();
    let built = build_next_block_projection(
        &GreedyAncestorPacker,
        &snap,
        1,
        1_700_000_000,
        DEFAULT_TX_WEIGHT_BUDGET,
        (None, 0),
    );
    assert_client_parity(&snap, &built);
    assert!(
        built.projection.cutoff_sat_per_vb() >= 1.99,
        "expected ~2.0 sat/vB body cutoff, got {}",
        built.projection.cutoff_sat_per_vb()
    );
    assert!(
        !built.projection.cutoff_contested,
        "body cutoff 2.0 sat/vB has no overflow and must not be marked contested"
    );
    assert_eq!(
        built.contested_floor_txids.len(),
        0,
        "100 lower-wall txs must NOT be painted as contested Block 1 floor"
    );
    assert_eq!(
        built.projection.included_tail_exceptions.len(),
        2,
        "the 2 tiny 1.0 sat/vB tail fills must travel cleanly in included_tail_exceptions"
    );
    let idx = NextBlockIndex::new(built.projection.clone());
    let wall_in_b2 = wall_ids
        .iter()
        .filter(|id| {
            idx.classify_block(id, Some(150), Some(150))
                == BlockProjectionTier::InBlock {
                    block: 2,
                    via_cpfp: false,
                }
        })
        .count();
    assert_eq!(
        wall_in_b2, 100,
        "all 100 unincluded 1.0 sat/vB wall txs must classify cleanly into Block 2"
    );
}

#[test]
fn giant_tx_skip_tail_scrape_and_continuing_contested_floor_stay_clean() {
    // Part A: Giant-tx skip tail scrape on Block 3 (mirrors live mainnet):
    // - Blocks 1 & 2 fill cleanly at 2.0 and 1.0 sat/vB
    // - Block 3 fills 989,750 vB at 0.20 sat/vB (leaving 8,250 vB)
    // - 10 giant 64,506 vB txs at 10,321 / 64,506 (~0.16000062 sat/vB) cannot
    //   fit in Block 3's remaining 8,250 vB and spill into Block 4 (~645 kvB)
    // - 1,000 tiny 125 vB txs at exact 0.160000 sat/vB (20 sat / 125 vB):
    //   66 squeeze into Block 3's 8,250 vB tail behind the skipped giants,
    //   the rest fill Block 4 and spill into Block 5+.
    // Block 3 must keep its 0.20 pre-skip cutoff (listing only the 66 tail
    // fills in `included_tail_exceptions`), and Block 4 must cleanly own the
    // 0.160000 contested floor with ZERO spurious demotions.
    let mut dag = MempoolDag::new();
    let mut id_seq = 1u32;
    // Block 1: 998 × 1,000 vB at 2.0 sat/vB
    for _ in 0..998 {
        dag.upsert(mk_id(id_seq), 2_000, 1_000, 4_000, 100, Some(vec![]));
        id_seq += 1;
    }
    // Block 2: 998 × 1,000 vB at 1.0 sat/vB
    for _ in 0..998 {
        dag.upsert(mk_id(id_seq), 1_000, 1_000, 4_000, 101, Some(vec![]));
        id_seq += 1;
    }
    // Block 3 body: 989 × 1,000 vB + 1 × 750 vB = 989,750 vB at 0.20 sat/vB
    // (leaves exactly 8,250 vB < 64,506 vB giant tx)
    for _ in 0..989 {
        dag.upsert(mk_id(id_seq), 200, 1_000, 4_000, 102, Some(vec![]));
        id_seq += 1;
    }
    dag.upsert(mk_id(id_seq), 150, 750, 3_000, 102, Some(vec![]));
    id_seq += 1;
    // 10 giant 64,506 vB txs at 10,321 sat (0.16000062 sat/vB > 0.160000)
    for _ in 0..10 {
        dag.upsert(
            mk_id(id_seq),
            10_321,
            64_506,
            64_506 * 4,
            103,
            Some(vec![]),
        );
        id_seq += 1;
    }
    // 3,500 tiny 125 vB txs at exact 0.160000 sat/vB (20 sat / 125 vB)
    for _ in 0..3_500 {
        dag.upsert(mk_id(id_seq), 20, 125, 500, 104, Some(vec![]));
        id_seq += 1;
    }

    let snap = dag.snapshot();
    let built = build_next_block_projection(
        &GreedyAncestorPacker,
        &snap,
        1,
        1_700_000_000,
        DEFAULT_TX_WEIGHT_BUDGET,
        (None, 0),
    );
    assert_client_parity(&snap, &built);
    let b3 = built
        .projection
        .upcoming_blocks
        .iter()
        .find(|b| b.block_offset == 3)
        .expect("Block 3 present");
    let b4 = built
        .projection
        .upcoming_blocks
        .iter()
        .find(|b| b.block_offset == 4)
        .expect("Block 4 present");
    assert!(
        !b3.cutoff_contested,
        "Block 3 scraping 8,250 vB behind skipped 64.5 kvB txs must not hijack the 0.16 wall"
    );
    assert_eq!(b3.included_tail_exceptions.len(), 66);
    assert!(
        b3.excluded_exceptions.is_empty(),
        "Block 3 must have 0 excluded_exceptions, got {}",
        b3.excluded_exceptions.len()
    );
    assert!(
        b4.cutoff_contested,
        "Block 4 must cleanly own the 0.160000 contested floor"
    );
    assert_eq!(b4.cutoff_fee * 25, b4.cutoff_vsize as u64 * 4);

    // Part B: Genuine contested floor spanning Block 3 (100 kvB) -> Block 4
    // (898 kvB, with a skipped giant tx at 0.16000062 inside Block 4) -> Block 5+:
    // - Block 4 must continue the active 0.160000 contested floor (not freeze
    //   at 0.16000062 and trigger a massive Block 3 excluded_exceptions demotion)
    // - Block 3 must report `contested_through_block == 4` and
    //   `contested_dominant_block == 4` because Block 4 holds the majority share.
    let mut dag2 = MempoolDag::new();
    let mut seq2 = 1u32;
    for _ in 0..998 {
        dag2.upsert(mk_id(seq2), 2_000, 1_000, 4_000, 200, Some(vec![]));
        seq2 += 1;
    }
    for _ in 0..998 {
        dag2.upsert(mk_id(seq2), 1_000, 1_000, 4_000, 201, Some(vec![]));
        seq2 += 1;
    }
    // Block 3 body: 904 × 1,000 vB at 0.20 sat/vB -> leaves 94,000 vB (> 50 kvB)
    // so Block 3 skips the 100 kvB giant txs at 0.16001 sat/vB and fills 94,000 vB
    // (752 txs) from the 0.1600 wall. Block 4 packs 9 × 100 kvB giants (900 kvB),
    // skips the 10th giant (freezing pre_skip_k at 0.16001), and fills the remaining
    // 98,000 vB (784 txs > 752 txs in Block 3) from the 0.1600 wall, leaving 2,464
    // 0.1600 txs in Block 5+.
    for _ in 0..904 {
        dag2.upsert(mk_id(seq2), 200, 1_000, 4_000, 202, Some(vec![]));
        seq2 += 1;
    }
    for _ in 0..10 {
        dag2.upsert(
            mk_id(seq2),
            16_001, // 16001 / 100000 = 0.16001 > 0.16
            100_000,
            100_000 * 4,
            203,
            Some(vec![]),
        );
        seq2 += 1;
    }
    for _ in 0..4_000 {
        dag2.upsert(mk_id(seq2), 20, 125, 500, 204, Some(vec![]));
        seq2 += 1;
    }

    let snap2 = dag2.snapshot();
    let built2 = build_next_block_projection(
        &GreedyAncestorPacker,
        &snap2,
        2,
        1_700_000_000,
        DEFAULT_TX_WEIGHT_BUDGET,
        (None, 0),
    );
    assert_client_parity(&snap2, &built2);
    let b3_2 = built2
        .projection
        .upcoming_blocks
        .iter()
        .find(|b| b.block_offset == 3)
        .expect("Block 3 present");
    let b4_2 = built2
        .projection
        .upcoming_blocks
        .iter()
        .find(|b| b.block_offset == 4)
        .expect("Block 4 present");
    assert!(b3_2.cutoff_contested);
    assert_eq!(b3_2.contested_through_block, 4);
    assert_eq!(
        b3_2.contested_dominant_block, 4,
        "Block 4 holds more of the 0.16 floor (98 kvB vs 94 kvB) and must be dominant"
    );
    assert!(
        b4_2.cutoff_contested,
        "Block 4 must continue the active 0.160000 contested floor despite skipping the 10th giant tx"
    );
    assert!(
        b3_2.excluded_exceptions.len() <= 10,
        "Block 3 must NOT demote thousands of Block 5+ floor txs into excluded_exceptions, got {}",
        b3_2.excluded_exceptions.len()
    );
}

#[test]
fn wave3_packer_ranks_by_sigop_adjusted_vsize_and_prefers_body_effective_rate_on_cpfp_tie(
) {
    // Part A: Core sigop-adjusted vsize ranking (not raw weight) + txid tie-break.
    let mut dag = MempoolDag::new();
    dag.mark_package_graph_seeded();
    // tx_sigop: weight=400, sigop-adjusted vsize=200, fee=400 -> 2.0 sat/vB (1.0 sat/WU)
    // tx_clean: weight=404, vsize=101, fee=303 -> 3.0 sat/vB (0.75 sat/WU)
    // Under Core's GetTxSize() ranking, tx_clean (3 sat/vB) MUST outrank tx_sigop (2 sat/vB).
    let tx_sigop = mk_id(1);
    let tx_clean = mk_id(2);
    dag.upsert(tx_sigop.clone(), 400, 200, 400, 100, Some(vec![]));
    dag.upsert(tx_clean.clone(), 303, 101, 404, 200, Some(vec![]));
    let snap = dag.snapshot();
    // Budget = 450 WU fits only one of them -> must pick tx_clean.
    let packed = GreedyAncestorPacker.pack(
        &snap,
        PackOptions {
            max_blocks: 1,
            block_weight_budget: 450,
        },
    );
    assert_eq!(packed.blocks.len(), 1);
    assert_eq!(packed.blocks[0].tx_indices.len(), 1);
    assert_eq!(
        snap.txids[packed.blocks[0].tx_indices[0] as usize].as_ref(),
        tx_clean
    );

    // Exact fee/vsize tie breaks by lexicographical txid (not first_seen).
    let mut tie_dag = MempoolDag::new();
    tie_dag.mark_package_graph_seeded();
    let tx_low_id = format!("{:064x}", 1u64);
    let tx_high_id = format!("{:064x}", 2u64);
    tie_dag.upsert(tx_high_id.clone(), 500, 100, 400, 50, Some(vec![])); // older first_seen
    tie_dag.upsert(tx_low_id.clone(), 500, 100, 400, 999, Some(vec![])); // newer first_seen, smaller txid
    let tie_snap = tie_dag.snapshot();
    let tie_packed = GreedyAncestorPacker.pack(
        &tie_snap,
        PackOptions {
            max_blocks: 1,
            block_weight_budget: 450,
        },
    );
    assert_eq!(
        tie_snap.txids[tie_packed.blocks[0].tx_indices[0] as usize].as_ref(),
        tx_low_id,
        "exact fee/vsize tie must break by lexicographical txid"
    );

    // Part B: CPFP-dominated block boundary prefers body_effective_rate (0.30 sat/vB)
    // over last standalone tx (1.00 sat/vB) when exception counts tie.
    let mut cpfp_dag = MempoolDag::new();
    cpfp_dag.mark_package_graph_seeded();
    // Budget = 4,000 WU (1,000 vB per block):
    // Block +1: two 500 vB standalone txs @ 5.0 sat/vB.
    cpfp_dag.upsert(mk_id(10), 2_500, 500, 2_000, 100, Some(vec![]));
    cpfp_dag.upsert(mk_id(11), 2_500, 500, 2_000, 101, Some(vec![]));
    // Block +2: one 200 vB standalone tx @ 1.00 sat/vB, then four 2-tx CPFP packages
    // (each parent 100 vB @ 0.10 sat/vB + child 100 vB @ 0.50 sat/vB -> package 0.30 sat/vB,
    // total 800 vB), with zero standalone txs between 0.30 and 1.00.
    cpfp_dag.upsert(mk_id(12), 200, 200, 800, 102, Some(vec![]));
    for k in 0..4u32 {
        let p = mk_id(20 + k * 2);
        let c = mk_id(21 + k * 2);
        cpfp_dag.upsert(
            p.clone(),
            10,
            100,
            400,
            110 + u64::from(k),
            Some(vec![]),
        );
        cpfp_dag.upsert(c, 50, 100, 400, 120 + u64::from(k), Some(vec![p]));
    }
    // Block +3: two 500 vB standalone txs @ 0.15 sat/vB.
    cpfp_dag.upsert(mk_id(40), 75, 500, 2_000, 200, Some(vec![]));
    cpfp_dag.upsert(mk_id(41), 75, 500, 2_000, 201, Some(vec![]));

    let cpfp_snap = cpfp_dag.snapshot();
    let built = build_next_block_projection(
        &GreedyAncestorPacker,
        &cpfp_snap,
        1,
        1_700_000_000,
        4_000,
        (None, 0),
    );
    assert_client_parity(&cpfp_snap, &built);
    let b2 = built
        .projection
        .upcoming_blocks
        .iter()
        .find(|b| b.block_offset == 2)
        .expect("Block +2 present");
    let b2_rate = b2.cutoff_fee as f64 / b2.cutoff_vsize.max(1) as f64;
    assert!(
        (b2_rate - 0.30).abs() < 0.01,
        "CPFP-dominated Block +2 cutoff must report effective floor 0.30 sat/vB, got {b2_rate:.3}"
    );
}

#[test]
fn packaged_txs_sharing_8byte_prefix_tiebreak_by_full_txid_deterministically() {
    // Two independent 2-tx packages whose child txids share the exact same first
    // 8 ASCII hex characters ("00000000...") plus a standalone tx at the identical
    // fee rate (5.0 sat/vB). Verify full-txid tie-breaking is 100% deterministic
    // regardless of DAG insertion order and remains transitive with standalone txs.
    let parent_a = format!("10000000{:056x}", 1u64);
    let child_a = format!("00000000{:056x}", 1u64); // lexicographically smallest
    let parent_b = format!("20000000{:056x}", 2u64);
    let child_b = format!("00000000{:056x}", 2u64); // same 8-byte prefix as child_a
    let standalone = format!("00000000{:056x}", 3u64); // same 8-byte prefix, largest

    for reverse_insert in [false, true] {
        let mut dag = MempoolDag::new();
        dag.mark_package_graph_seeded();
        if !reverse_insert {
            dag.upsert(parent_a.clone(), 200, 100, 400, 100, Some(vec![]));
            dag.upsert(
                child_a.clone(),
                800,
                100,
                400,
                101,
                Some(vec![parent_a.clone()]),
            );
            dag.upsert(parent_b.clone(), 200, 100, 400, 102, Some(vec![]));
            dag.upsert(
                child_b.clone(),
                800,
                100,
                400,
                103,
                Some(vec![parent_b.clone()]),
            );
            dag.upsert(standalone.clone(), 1_000, 200, 800, 104, Some(vec![]));
        } else {
            dag.upsert(standalone.clone(), 1_000, 200, 800, 104, Some(vec![]));
            dag.upsert(parent_b.clone(), 200, 100, 400, 102, Some(vec![]));
            dag.upsert(
                child_b.clone(),
                800,
                100,
                400,
                103,
                Some(vec![parent_b.clone()]),
            );
            dag.upsert(parent_a.clone(), 200, 100, 400, 100, Some(vec![]));
            dag.upsert(
                child_a.clone(),
                800,
                100,
                400,
                101,
                Some(vec![parent_a.clone()]),
            );
        }

        // Budget fits exactly ONE 800 WU unit (either package A, package B, or standalone).
        // Because all three have identical 5.0 sat/vB ancestor fee rate, child_a's package
        // must always win by full lexicographical txid comparison.
        let snap = dag.snapshot();
        let packed = GreedyAncestorPacker.pack(
            &snap,
            PackOptions {
                max_blocks: 1,
                block_weight_budget: 800,
            },
        );
        assert_eq!(packed.blocks.len(), 1);
        let picked: Vec<&str> = packed.blocks[0]
            .tx_indices
            .iter()
            .map(|&i| snap.txids[i as usize].as_ref())
            .collect();
        assert_eq!(
            picked,
            vec![parent_a.as_str(), child_a.as_str()],
            "reverse_insert={reverse_insert}: packaged tie-break must use full txid order"
        );
    }
}
