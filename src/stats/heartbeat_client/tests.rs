use super::*;
use crate::stats::heartbeat_sync::{
    CompactTx, ConfirmedBlock, Coverage, DeltaKind, HeartbeatDelta,
    HeartbeatMirror, HeartbeatSnapshot, TxFlags, PROTOCOL_VERSION,
};

const EPOCH: &str = "epoch-test-1";

fn txid(seed: u8) -> String {
    format!("{seed:02x}").repeat(32)
}

fn base_snapshot(seq: u64, txs: Vec<CompactTx>) -> HeartbeatSnapshot {
    HeartbeatSnapshot {
        protocol_version: PROTOCOL_VERSION,
        stream_epoch: EPOCH.to_string(),
        snapshot_id: format!("snap-{seq}"),
        seq,
        generated_at: 1_700_000_000,
        node_observed_at: Some(1_700_000_000),
        coverage: Coverage::Complete,
        node_mempool: None,
        pending_blocks: vec![],
        recent_blocks: vec![],
        recent_confirmations: vec![],
        next_block: None,
        transactions: txs,
    }
}

fn delta(seq: u64, kind: DeltaKind) -> HeartbeatDelta {
    HeartbeatDelta {
        protocol_version: PROTOCOL_VERSION,
        stream_epoch: EPOCH.to_string(),
        seq,
        observed_at: 1_700_000_000 + seq,
        kind,
    }
}

#[test]
fn fee_band_covers_pending_sub_one_and_extended_log_bands() {
    assert_eq!(fee_band_for_rate(None), ("Fee pending", "#64748b"));
    assert_eq!(
        fee_band_for_rate(Some(f64::NAN)),
        ("Fee pending", "#64748b")
    );
    assert_eq!(fee_band_for_rate(Some(0.0)), ("< 1 sat/vB", "#2864a8"));
    assert_eq!(fee_band_for_rate(Some(0.45)), ("< 1 sat/vB", "#2864a8"));
    assert_eq!(fee_band_for_rate(Some(0.999)), ("< 1 sat/vB", "#2864a8"));
    assert_eq!(fee_band_for_rate(Some(1.0)), ("1-2 sat/vB", "#3b96c8"));
    assert_eq!(fee_band_for_rate(Some(1.99)), ("1-2 sat/vB", "#3b96c8"));
    assert_eq!(fee_band_for_rate(Some(2.0)), ("2-5 sat/vB", "#34b37a"));
    assert_eq!(fee_band_for_rate(Some(4.9)), ("2-5 sat/vB", "#34b37a"));
    assert_eq!(fee_band_for_rate(Some(5.0)), ("5-15 sat/vB", "#e5b83b"));
    assert_eq!(fee_band_for_rate(Some(14.9)), ("5-15 sat/vB", "#e5b83b"));
    assert_eq!(fee_band_for_rate(Some(15.0)), ("15-50 sat/vB", "#f7931a"));
    assert_eq!(fee_band_for_rate(Some(49.9)), ("15-50 sat/vB", "#f7931a"));
    assert_eq!(fee_band_for_rate(Some(50.0)), ("50-100 sat/vB", "#e8643a"));
    assert_eq!(fee_band_for_rate(Some(99.9)), ("50-100 sat/vB", "#e8643a"));
    assert_eq!(
        fee_band_for_rate(Some(100.0)),
        ("100-300 sat/vB", "#d94f6b")
    );
    assert_eq!(
        fee_band_for_rate(Some(250.5)),
        ("100-300 sat/vB", "#d94f6b")
    );
    assert_eq!(fee_band_for_rate(Some(300.0)), ("300+ sat/vB", "#9b6de0"));
    assert_eq!(fee_band_for_rate(Some(850.0)), ("300+ sat/vB", "#9b6de0"));
}

#[test]
fn overpay_multiple_scales_across_calm_and_congested_mempools() {
    // Unknown clearing fee never flags overpay
    assert_eq!(overpay_multiple(Some(500.0), 0.0), None);
    assert_eq!(overpay_multiple(None, 8.0), None);
    // Calm 1 sat/vB weekend: 15 sat/vB floor prevents wallet-default noise
    assert_eq!(overpay_multiple(Some(10.0), 1.0), None);
    assert_eq!(overpay_multiple(Some(15.0), 1.0), Some(15.0));
    // Busy 8 sat/vB mempool: threshold = 32 sat/vB
    assert_eq!(overpay_multiple(Some(25.0), 8.0), None);
    let m = overpay_multiple(Some(130.6), 8.0).unwrap();
    assert!((m - 16.325).abs() < 1e-6);
    assert_eq!(format_overpay_badge(m), "16\u{00d7}");
    // Congested 60 sat/vB storm: threshold = 240 sat/vB
    assert_eq!(overpay_multiple(Some(200.0), 60.0), None);
    let m_storm = overpay_multiple(Some(270.0), 60.0).unwrap();
    assert!((m_storm - 4.5).abs() < 1e-6);
    assert_eq!(format_overpay_badge(m_storm), "4.5\u{00d7}");
}

#[test]
fn format_fee_rate_handles_pending_sub_one_and_above_one() {
    assert_eq!(format_fee_rate(None), "Pending");
    assert_eq!(format_fee_rate(Some(f64::INFINITY)), "Pending");
    assert_eq!(format_fee_rate(Some(0.0)), "0.0 sat/vB");
    assert_eq!(format_fee_rate(Some(0.45)), "0.45 sat/vB");
    assert_eq!(format_fee_rate(Some(0.994)), "0.99 sat/vB");
    assert_eq!(format_fee_rate(Some(1.0)), "1.0 sat/vB");
    assert_eq!(format_fee_rate(Some(12.34)), "12.3 sat/vB");
}

#[test]
fn primary_notable_label_follows_priority_order() {
    assert_eq!(primary_notable_label(TxFlags::NONE), None);
    assert_eq!(
        primary_notable_label(TxFlags::ALL).map(|(l, _)| l),
        Some("PQ Script")
    );
    assert_eq!(
        primary_notable_label(TxFlags::TAPSCRIPT_VM | TxFlags::DORMANT_COIN)
            .map(|(l, _)| l),
        Some("BitVM / Tapscript")
    );
    assert_eq!(
        primary_notable_label(TxFlags::DORMANT_COIN | TxFlags::WHALE)
            .map(|(l, _)| l),
        Some("Dormant Coin")
    );
    assert_eq!(
        primary_notable_label(TxFlags::NON_STANDARD | TxFlags::WHALE)
            .map(|(l, _)| l),
        Some("Non-Standard")
    );
    assert_eq!(
        primary_notable_label(TxFlags::WHALE | TxFlags::LARGE_INSCRIPTION)
            .map(|(l, _)| l),
        Some("Whale")
    );
    assert_eq!(
        primary_notable_label(
            TxFlags::LARGE_INSCRIPTION | TxFlags::CONSOLIDATION
        )
        .map(|(l, _)| l),
        Some("Large Inscription")
    );
    assert_eq!(
        primary_notable_label(TxFlags::CONSOLIDATION | TxFlags::FAN_OUT)
            .map(|(l, _)| l),
        Some("Consolidation")
    );
    assert_eq!(
        primary_notable_label(TxFlags::FAN_OUT | TxFlags::FEE_OUTLIER)
            .map(|(l, _)| l),
        Some("Fan-out")
    );
    assert_eq!(
        primary_notable_label(TxFlags::FEE_OUTLIER | TxFlags::OP_RETURN_MSG)
            .map(|(l, _)| l),
        Some("Fee Outlier")
    );
    assert_eq!(
        primary_notable_label(TxFlags::OP_RETURN_MSG).map(|(l, _)| l),
        Some("OP_RETURN Msg")
    );
}

#[test]
fn update_pinned_from_mirror_tracks_full_tx_lifecycle_in_place() {
    let id = txid(0xaa);
    let blk_hash = txid(0xbb);

    let mut mirror = HeartbeatMirror::default();
    mirror
        .install_snapshot(base_snapshot(
            10,
            vec![CompactTx::pending(id.clone(), 1_700_000_005)],
        ))
        .unwrap();

    // 1. Start pinned as Unconfirmed (fee pending) with deep details loaded.
    let mut pinned = pinned_from_compact(mirror.get_tx(&id).unwrap(), true);
    pinned.deep = Some(TxDeepDetails {
        inputs: Some(2),
        outputs: Some(3),
        size: Some(280),
        weight: Some(896),
        confirmations: Some(0),
        block_time: None,
        input_items: vec![],
        output_items: vec![],
        features: vec!["SegWit".to_string(), "RBF".to_string()],
        lineage: None,
        rbf: None,
        script_template: None,
    });
    assert_eq!(pinned.status, PinnedTxStatus::Unconfirmed);
    assert_eq!(pinned.fee, None);
    assert_eq!(compute_pinned_queue_position(&pinned, &mirror), None);

    // 2. TxDetails enriches fee/vsize/value/flags/op_return while preserving deep details.
    mirror.apply_delta(delta(
        11,
        DeltaKind::TxDetails {
            txid: id.clone(),
            fee: 1_500,
            vsize: 224,
            value: Some(12_500_000),
            flags: TxFlags::OP_RETURN_MSG,
            op_return_text: Some("gm bitcoin".to_string()),
            first_seen: None,
        },
    ));
    update_pinned_from_mirror(&mut pinned, &mirror);
    assert_eq!(pinned.status, PinnedTxStatus::Unconfirmed);
    assert_eq!(pinned.fee, Some(1_500));
    assert_eq!(pinned.vsize, Some(224));
    assert_eq!(pinned.value, Some(12_500_000));
    assert_eq!(pinned.flags, TxFlags::OP_RETURN_MSG);
    assert_eq!(pinned.op_return_text.as_deref(), Some("gm bitcoin"));
    assert!(pinned.deep.is_some());
    assert_eq!(
        compute_pinned_queue_position(&pinned, &mirror),
        Some(crate::stats::heartbeat_sync::QueuePosition {
            txs_ahead: 0,
            vbytes_ahead: 0,
            est_blocks: 1,
            unenriched_count: 0,
            next_block_status: None,
            projected_block: None,
            projected_horizon: 0,
        })
    );

    // 3. BlockObserved + BlockInclusion confirms tx in place, preserving fee/vsize/value
    //    and clearing queue_position.
    mirror.apply_delta(delta(
        12,
        DeltaKind::BlockObserved {
            hash: blk_hash.clone(),
            observed_at: 1_700_000_012,
        },
    ));
    mirror.apply_delta(delta(
        13,
        DeltaKind::BlockInclusion {
            hash: blk_hash.clone(),
            height: 976_728,
            txids: vec![id.clone()],
        },
    ));
    update_pinned_from_mirror(&mut pinned, &mirror);
    assert_eq!(
        pinned.status,
        PinnedTxStatus::Confirmed {
            block_hash: blk_hash.clone(),
            block_height: 976_728,
        }
    );
    assert!(!pinned.on_canvas);
    assert_eq!(compute_pinned_queue_position(&pinned, &mirror), None);
    assert_eq!(pinned.fee, Some(1_500));
    assert_eq!(pinned.vsize, Some(224));
    assert_eq!(pinned.value, Some(12_500_000));

    // 4. BlockDisconnected retracts confirmation; re-admission returns it to Unconfirmed.
    mirror.apply_delta(delta(
        14,
        DeltaKind::BlockDisconnected {
            hash: blk_hash.clone(),
        },
    ));
    apply_block_disconnected_to_pinned(&mut pinned, &blk_hash);
    update_pinned_from_mirror(&mut pinned, &mirror);
    assert_eq!(pinned.status, PinnedTxStatus::Removed);

    mirror.apply_delta(delta(
        15,
        DeltaKind::MembershipAdd {
            txid: id.clone(),
            first_seen: 1_700_000_015,
        },
    ));
    update_pinned_from_mirror(&mut pinned, &mirror);
    assert_eq!(pinned.status, PinnedTxStatus::Unconfirmed);
    // Preserves known fee/vsize/value across reorg re-add.
    assert_eq!(pinned.fee, Some(1_500));
    assert_eq!(pinned.vsize, Some(224));

    // 5. MembershipRemove transitions Unconfirmed -> Removed (RBF / eviction).
    mirror.apply_delta(delta(
        16,
        DeltaKind::MembershipRemove {
            txids: vec![id.clone()],
        },
    ));
    update_pinned_from_mirror(&mut pinned, &mirror);
    assert_eq!(pinned.status, PinnedTxStatus::Removed);
    assert!(!pinned.on_canvas);
}

#[test]
fn normalize_tx_query_and_parse_tx_param_validate_inputs() {
    let full = txid(0xab);
    assert_eq!(normalize_tx_query(&full), Some(full.clone()));
    assert_eq!(
        normalize_tx_query(&format!("  TX:{}  ", full.to_uppercase())),
        Some(full.clone())
    );
    assert_eq!(
        normalize_tx_query("tx:AbCd1234"),
        Some("abcd1234".to_string())
    );
    assert_eq!(normalize_tx_query(""), None);
    assert_eq!(normalize_tx_query("   "), None);
    assert_eq!(normalize_tx_query("tx:"), None);
    assert_eq!(normalize_tx_query("not-hex!"), None);
    assert_eq!(normalize_tx_query(&"a".repeat(65)), None);

    assert_eq!(
        parse_tx_param_from_search(&format!("?foo=1&tx={full}&bar=2")),
        Some(full.clone())
    );
    assert_eq!(
        parse_tx_param_from_search("?tx=ABCDEF12"),
        Some("abcdef12".to_string())
    );
    assert_eq!(
        parse_tx_param_from_search("?tx=tx%3AABCDEF12"),
        Some("abcdef12".to_string())
    );
    // Shorter than 8 hex chars rejected for URL param.
    assert_eq!(parse_tx_param_from_search("?tx=abcdef1"), None);
    assert_eq!(parse_tx_param_from_search("?other=abcdef12"), None);
}

#[test]
fn normalize_tx_query_and_parse_tx_param_are_utf8_safe() {
    // Multi-byte UTF-8 characters spanning byte offsets 3 and 5 must never panic.
    assert_eq!(normalize_tx_query("abécd1234"), None);
    assert_eq!(normalize_tx_query("€12345678"), None);
    assert_eq!(normalize_tx_query("🔥abcd1234"), None);
    assert_eq!(normalize_tx_query("abcdé1234"), None);
    assert_eq!(parse_tx_param_from_search("?tx=ab%C3%A9cd1234"), None);
    assert_eq!(parse_tx_param_from_search("?tx=é"), None);
    assert_eq!(parse_tx_param_from_search("?tx=abcdé1234"), None);
    assert_eq!(parse_tx_param_from_search("?tx=€12345678"), None);
    assert_eq!(parse_tx_param_from_search("?tx=🔥abcd1234"), None);
}

#[test]
fn apply_deep_details_preserves_verified_zero_sat_fee() {
    let mut pinned =
        pinned_from_compact(&CompactTx::pending(txid(0x55), 100), true);
    pinned.deep_loading = true;
    let raw = RawTxDetailResponse {
        inputs: Some(1),
        outputs: Some(1),
        size: Some(110),
        vsize: Some(110),
        weight: Some(440),
        fee: Some(0),
        fee_known: Some(true),
        is_coinbase: Some(false),
        total_output: Some(0),
        confirmed: Some(false),
        confirmations: Some(0),
        block_hash: None,
        block_height: None,
        block_time: None,
        input_items: vec![TxIoEntry {
            script_type: Some("P2WPKH".to_string()),
            label: "bc1qtestin".to_string(),
            value: Some(1_000),
            copy: Some("bc1qtestin".to_string()),
        }],
        output_items: vec![TxIoEntry {
            script_type: Some("P2A".to_string()),
            label: "Anchor".to_string(),
            value: Some(0),
            copy: None,
        }],
        features: vec!["Taproot".to_string(), "RBF".to_string()],
        lineage: None,
        replaced: None,
        rbf: None,
        script_template: None,
    };
    apply_deep_details(&mut pinned, &raw);
    assert!(!pinned.deep_loading);
    assert_eq!(pinned.fee, Some(0));
    assert_eq!(pinned.vsize, Some(110));
    assert_eq!(pinned.value, Some(0));
    assert_eq!(pinned.fee_rate_sat_per_vb(), Some(0.0));
    assert_eq!(format_fee_rate(pinned.fee_rate_sat_per_vb()), "0.0 sat/vB");
    let deep = pinned.deep.as_ref().expect("deep details populated");
    assert_eq!(deep.input_items.len(), 1);
    assert_eq!(deep.output_items[0].label, "Anchor");
    assert_eq!(deep.features, vec!["Taproot", "RBF"]);
}

#[test]
fn apply_deep_details_skips_fee_for_coinbase_and_unknown_fee() {
    let mut cb =
        pinned_from_compact(&CompactTx::pending(txid(0x56), 100), true);
    let raw_cb = RawTxDetailResponse {
        fee: Some(0),
        fee_known: Some(false),
        is_coinbase: Some(true),
        vsize: Some(250),
        ..Default::default()
    };
    apply_deep_details(&mut cb, &raw_cb);
    assert_eq!(cb.fee, None);
    assert_eq!(cb.fee_rate_sat_per_vb(), None);

    let mut unk =
        pinned_from_compact(&CompactTx::pending(txid(0x57), 100), true);
    let raw_unk = RawTxDetailResponse {
        fee: Some(0),
        fee_known: Some(false),
        is_coinbase: Some(false),
        vsize: Some(250),
        ..Default::default()
    };
    apply_deep_details(&mut unk, &raw_unk);
    assert_eq!(unk.fee, None);
    assert_eq!(unk.fee_rate_sat_per_vb(), None);
}

#[test]
fn arrival_rate_tracker_warms_up_windows_and_decays() {
    let mut tracker = ArrivalRateTracker::default();
    assert_eq!(tracker.rate_tx_per_sec(1_000.0), None);

    tracker.reset(10_000.0);
    // Under 3s warmup -> None (avoids flashing 0.0 tx/s at boot).
    assert_eq!(tracker.rate_tx_per_sec(12_500.0), None);

    // 10 arrivals over first 5s -> 2.0 tx/s.
    for i in 0..10 {
        tracker.record(10_000.0 + (i as f64) * 500.0);
    }
    let r5 = tracker.rate_tx_per_sec(15_000.0).unwrap();
    assert!((r5 - 2.0).abs() < 1e-6, "expected 2.0 tx/s, got {r5}");

    // After 60s full window with 120 arrivals -> 2.0 tx/s.
    let mut steady = ArrivalRateTracker::default();
    steady.reset(0.0);
    for i in 0..120 {
        steady.record((i as f64) * 500.0);
    }
    let r60 = steady.rate_tx_per_sec(60_000.0).unwrap();
    assert!((r60 - 2.0).abs() < 1e-6, "expected 2.0 tx/s, got {r60}");

    // 65s after last sample -> all pruned -> decays cleanly to 0.0 tx/s.
    let r_quiet = steady.rate_tx_per_sec(130_000.0).unwrap();
    assert_eq!(r_quiet, 0.0);
}

#[test]
fn connection_state_for_mirror_respects_precedence() {
    let complete = Coverage::Complete;
    let partial = Coverage::Partial {
        reason: "hydrating".to_string(),
    };
    let unknown = Coverage::Unknown {
        reason: "starting".to_string(),
    };

    assert_eq!(
        connection_state_for_mirror(true, true, true, &complete),
        "disconnected"
    );
    assert_eq!(
        connection_state_for_mirror(true, false, true, &complete),
        "syncing"
    );
    assert_eq!(
        connection_state_for_mirror(false, false, false, &complete),
        "disconnected"
    );
    assert_eq!(
        connection_state_for_mirror(true, false, false, &partial),
        "partial"
    );
    assert_eq!(
        connection_state_for_mirror(true, false, false, &unknown),
        "partial"
    );
    assert_eq!(
        connection_state_for_mirror(true, false, false, &complete),
        "live"
    );
}

#[test]
fn build_canvas_snapshot_json_emits_expected_wire_shape() {
    let mut mirror = HeartbeatMirror::default();
    let tx = CompactTx {
        txid: txid(0x11),
        first_seen: 1_700_000_001,
        fee: Some(500),
        vsize: Some(200),
        value: Some(100_000),
        flags: TxFlags::NONE,
        op_return_text: None,
        observed_order: 0,
    };
    let confirmed_tx = txid(0x22);
    let blk_hash = txid(0xbb);
    let mut snap = base_snapshot(42, vec![tx]);
    snap.recent_confirmations.push(ConfirmedBlock {
        hash: blk_hash.clone(),
        height: 900_000,
        txids: vec![confirmed_tx.clone()],
    });
    mirror.install_snapshot(snap).unwrap();

    let json = build_canvas_snapshot_json(&mirror);
    let parsed: serde_json::Value = serde_json::from_str(&json).unwrap();
    assert_eq!(parsed["transactions"].as_array().unwrap().len(), 1);
    let tuple = parsed["transactions"][0].as_array().unwrap();
    assert_eq!(tuple[0].as_str().unwrap(), txid(0x11));
    assert_eq!(tuple[1].as_u64().unwrap(), 1_700_000_001);
    assert_eq!(tuple[2].as_u64().unwrap(), 500);
    assert_eq!(tuple[3].as_u64().unwrap(), 200);
    assert_eq!(tuple[4].as_u64().unwrap(), 100_000);
    assert_eq!(parsed["recent_blocks"].as_array().unwrap().len(), 0);
    assert_eq!(parsed["pending_blocks"].as_array().unwrap().len(), 0);
    let confs = parsed["recent_confirmations"].as_array().unwrap();
    assert_eq!(confs.len(), 1);
    assert_eq!(confs[0]["hash"].as_str().unwrap(), blk_hash);
    assert_eq!(confs[0]["height"].as_u64().unwrap(), 900_000);
    assert_eq!(
        confs[0]["txids"].as_array().unwrap()[0].as_str().unwrap(),
        confirmed_tx
    );
    assert_eq!(parsed["coverage"]["status"].as_str().unwrap(), "complete");
}

#[test]
fn retry_delay_exponential_backoff_caps_at_15s() {
    assert_eq!(retry_delay_ms(0), 2_000);
    assert_eq!(retry_delay_ms(1), 3_000);
    assert_eq!(retry_delay_ms(2), 4_500);
    assert_eq!(retry_delay_ms(5), 15_000);
    assert_eq!(retry_delay_ms(8), 15_000);
    assert_eq!(retry_delay_ms(20), 15_000);
}

#[test]
fn pinned_from_replaced_and_deep_upgrade_surface_rbf_status() {
    use super::super::heartbeat_sync::{RbfTimelineHop, RbfTimelineInfo};

    let old_id = txid(0x41);
    let new_id = txid(0x42);
    let rbf = RbfTimelineInfo {
        is_replaced: true,
        is_replacement: false,
        replaced_by: Some(new_id.clone()),
        final_txid: new_id.clone(),
        final_status: "unconfirmed".to_string(),
        final_block_height: None,
        replaced_at: Some(1_700_000_050),
        timeline: vec![
            RbfTimelineHop {
                txid: old_id.clone(),
                fee: Some(200),
                vsize: Some(200),
                first_seen: 1_700_000_000,
                replaced_at: Some(1_700_000_050),
            },
            RbfTimelineHop {
                txid: new_id.clone(),
                fee: Some(504),
                vsize: Some(200),
                first_seen: 1_700_000_050,
                replaced_at: None,
            },
        ],
    };

    let pv = pinned_from_replaced(old_id.clone(), rbf.clone());
    assert_eq!(pv.fee, Some(200));
    assert_eq!(pv.vsize, Some(200));
    assert!(matches!(
        pv.status,
        PinnedTxStatus::Replaced { ref final_txid, .. } if final_txid == &new_id
    ));
    assert!(pv.deep.as_ref().and_then(|d| d.rbf.as_ref()).is_some());

    // Live transition Removed -> Replaced via apply_deep_details preserves
    // previously fetched immutable fields (weight, features, I/O) while
    // clearing stale mempool lineage.
    let mut live_pv = PinnedTxView {
        txid: old_id.clone(),
        status: PinnedTxStatus::Removed,
        fee: Some(200),
        vsize: Some(200),
        value: Some(100_000),
        first_seen: 1_700_000_000,
        flags: TxFlags::NONE,
        op_return_text: None,
        on_canvas: false,
        deep: Some(TxDeepDetails {
            inputs: Some(1),
            outputs: Some(2),
            size: Some(240),
            weight: Some(800),
            confirmations: Some(0),
            block_time: None,
            input_items: Vec::new(),
            output_items: Vec::new(),
            features: vec!["SegWit".to_string(), "RBF".to_string()],
            lineage: Some(TxLineage {
                ancestor_count: 2,
                ..Default::default()
            }),
            rbf: None,
            script_template: None,
        }),
        deep_loading: true,
        deep_error: None,
    };
    let raw = RawTxDetailResponse {
        replaced: Some(true),
        rbf: Some(rbf.clone()),
        ..Default::default()
    };
    apply_deep_details(&mut live_pv, &raw);
    assert!(matches!(
        live_pv.status,
        PinnedTxStatus::Replaced { ref final_txid, .. } if final_txid == &new_id
    ));
    let d = live_pv.deep.as_ref().expect("deep preserved");
    assert_eq!(d.weight, Some(800));
    assert_eq!(d.features, vec!["SegWit".to_string(), "RBF".to_string()]);
    assert!(d.lineage.is_none());

    // On-chain confirmation must never be downgraded to Replaced even if an
    // RBF timeline payload is attached.
    let mut confirmed_pv =
        pinned_from_confirmed(old_id.clone(), txid(0x99), 979_000);
    let raw_confirmed = RawTxDetailResponse {
        confirmed: Some(true),
        confirmations: Some(1),
        replaced: Some(false),
        rbf: Some(rbf),
        ..Default::default()
    };
    apply_deep_details(&mut confirmed_pv, &raw_confirmed);
    assert!(matches!(
        confirmed_pv.status,
        PinnedTxStatus::Confirmed {
            block_height: 979_000,
            ..
        }
    ));

    // Watching a Replaced tx updates its final status live once `final_txid`
    // confirms in a canonical block.
    let mut mirror = HeartbeatMirror::default();
    mirror
        .install_snapshot(base_snapshot(
            10,
            vec![CompactTx::pending(new_id.clone(), 1_700_000_050)],
        ))
        .unwrap();
    let blk_hash = txid(0x88);
    mirror.apply_delta(delta(
        11,
        DeltaKind::BlockObserved {
            hash: blk_hash.clone(),
            observed_at: 1_700_000_120,
        },
    ));
    mirror.apply_delta(delta(
        12,
        DeltaKind::BlockInclusion {
            hash: blk_hash,
            height: 979_123,
            txids: vec![new_id.clone()],
        },
    ));
    update_pinned_from_mirror(&mut live_pv, &mirror);
    assert!(matches!(
        live_pv.status,
        PinnedTxStatus::Replaced {
            ref final_status,
            final_block_height: Some(979_123),
            ..
        } if final_status == "confirmed"
    ));
    assert_eq!(
        live_pv
            .deep
            .as_ref()
            .and_then(|d| d.rbf.as_ref())
            .and_then(|r| r.final_block_height),
        Some(979_123)
    );
}

#[test]
fn parse_search_query_classifies_heights_hashes_txids_and_ambiguous_hex() {
    let hex64 = txid(0xab);
    let blk_hash = format!("00000000{}", "cd".repeat(28));

    // Heights: bare, commas, `#`, `block:`
    assert_eq!(parse_search_query("0"), Some(SearchQuery::BlockHeight(0)));
    assert_eq!(
        parse_search_query("840000"),
        Some(SearchQuery::BlockHeight(840_000))
    );
    assert_eq!(
        parse_search_query("  840,000  "),
        Some(SearchQuery::BlockHeight(840_000))
    );
    assert_eq!(
        parse_search_query("#840000"),
        Some(SearchQuery::BlockHeight(840_000))
    );
    assert_eq!(
        parse_search_query("# 840,000"),
        Some(SearchQuery::BlockHeight(840_000))
    );
    assert_eq!(
        parse_search_query("block:840000"),
        Some(SearchQuery::BlockHeight(840_000))
    );
    assert_eq!(
        parse_search_query("BLOCK: 1,000,000"),
        Some(SearchQuery::BlockHeight(1_000_000))
    );
    assert_eq!(
        parse_search_query("10,000,000"),
        Some(SearchQuery::BlockHeight(10_000_000))
    );

    // Explicit block:<64-hex> and #<64-hex>
    assert_eq!(
        parse_search_query(&format!("block:{}", blk_hash.to_uppercase())),
        Some(SearchQuery::BlockHash(blk_hash.clone()))
    );
    assert_eq!(
        parse_search_query(&format!("#{blk_hash}")),
        Some(SearchQuery::BlockHash(blk_hash.clone()))
    );

    // Explicit tx: prefix (1..=64 hex)
    assert_eq!(
        parse_search_query("tx:AbCd1234"),
        Some(SearchQuery::Tx("abcd1234".to_string()))
    );
    assert_eq!(
        parse_search_query("TX:beef"),
        Some(SearchQuery::Tx("beef".to_string()))
    );
    assert_eq!(
        parse_search_query(&format!("tx:{}", hex64.to_uppercase())),
        Some(SearchQuery::Tx(hex64.clone()))
    );

    // Bare 8..=63 hex -> Tx (including 8 numeric digits > 10_000_000 or leading zeros)
    assert_eq!(
        parse_search_query("deadbeef"),
        Some(SearchQuery::Tx("deadbeef".to_string()))
    );
    assert_eq!(
        parse_search_query("00001234"),
        Some(SearchQuery::Tx("00001234".to_string()))
    );
    assert_eq!(
        parse_search_query("12345678"),
        Some(SearchQuery::Tx("12345678".to_string()))
    );

    // Bare 64-char hex -> AmbiguousHex64
    assert_eq!(
        parse_search_query(&hex64.to_uppercase()),
        Some(SearchQuery::AmbiguousHex64(hex64.clone()))
    );
    assert_eq!(
        parse_search_query(&blk_hash),
        Some(SearchQuery::AmbiguousHex64(blk_hash))
    );

    // Invalid inputs
    assert_eq!(parse_search_query(""), None);
    assert_eq!(parse_search_query("   "), None);
    assert_eq!(parse_search_query("abc"), None);
    assert_eq!(parse_search_query("tx:"), None);
    assert_eq!(parse_search_query("block:"), None);
    assert_eq!(parse_search_query("#"), None);
    assert_eq!(parse_search_query("block:deadbeef"), None);
    assert_eq!(parse_search_query("block:not-a-block"), None);
    assert_eq!(parse_search_query("tx:zzzzzzzz"), None);
    assert_eq!(parse_search_query(&"a".repeat(65)), None);

    // Digit cap (1..=10) and thousands-comma validation.
    assert_eq!(
        parse_search_query("block:1,234,567,890"),
        Some(SearchQuery::BlockHeight(1_234_567_890))
    );
    assert_eq!(parse_search_query("block:12345678901"), None);
    assert_eq!(parse_search_query("#99999999999999999999"), None);
    assert_eq!(parse_search_query("8,4,0000"), None);
    assert_eq!(parse_search_query("block:8,4,0000"), None);
    assert_eq!(parse_search_query("#8,4,0000"), None);
    assert_eq!(parse_search_query(",840,000"), None);
    assert_eq!(parse_search_query("840,000,"), None);
    assert_eq!(parse_search_query("0,000"), None);
    assert_eq!(parse_search_query("1234,567"), None);
}

#[test]
fn ambiguous_hex_not_found_preserves_partial_and_unavailable_hints() {
    let complete = Coverage::Complete;
    let partial = Coverage::Partial {
        reason: "hydrating".to_string(),
    };
    assert_eq!(
        ambiguous_hex_not_found_message(Some(&complete), false),
        "Not found"
    );
    assert!(ambiguous_hex_not_found_message(Some(&partial), false)
        .contains("partial"));
    assert!(ambiguous_hex_not_found_message(Some(&partial), true)
        .contains("partial"));
    assert!(
        ambiguous_hex_not_found_message(None, false).contains("unavailable")
    );
    assert!(ambiguous_hex_not_found_message(Some(&complete), true)
        .contains("unavailable"));
}

#[test]
fn parse_search_query_is_utf8_safe() {
    // Multi-byte UTF-8 characters spanning byte offsets 1, 3, and 6 must never panic.
    assert_eq!(parse_search_query("abécd1234"), None);
    assert_eq!(parse_search_query("€12345678"), None);
    assert_eq!(parse_search_query("🔥840000"), None);
    assert_eq!(parse_search_query("txé:abcd1234"), None);
    assert_eq!(parse_search_query("blocké:840000"), None);
    assert_eq!(parse_search_query("#é840000"), None);
    assert_eq!(parse_search_query("ééé"), None);
}

#[test]
fn parse_initial_search_param_handles_block_and_tx_params() {
    let full_tx = txid(0xde);
    let blk_hash = format!("00000000{}", "ef".repeat(28));

    assert_eq!(
        parse_initial_search_param("?block=840000"),
        Some(InitialSearchParam::Block("840000".to_string()))
    );
    assert_eq!(
        parse_initial_search_param("?block=%23840000"),
        Some(InitialSearchParam::Block("840000".to_string()))
    );
    assert_eq!(
        parse_initial_search_param("?block=block%3A840%2C000"),
        Some(InitialSearchParam::Block("840000".to_string()))
    );
    assert_eq!(
        parse_initial_search_param(&format!(
            "?foo=1&block={}&bar=2",
            blk_hash.to_uppercase()
        )),
        Some(InitialSearchParam::Block(blk_hash))
    );
    assert_eq!(
        parse_initial_search_param(&format!("?tx={full_tx}")),
        Some(InitialSearchParam::Tx(full_tx))
    );
    assert_eq!(
        parse_initial_search_param("?tx=tx%3AABCDEF12"),
        Some(InitialSearchParam::Tx("abcdef12".to_string()))
    );
    // Invalid earlier param does not hide a valid later param.
    assert_eq!(
        parse_initial_search_param("?tx=%FF&block=840000"),
        Some(InitialSearchParam::Block("840000".to_string()))
    );
    // Invalid or short params rejected safely, including multi-byte UTF-8.
    assert_eq!(parse_initial_search_param("?tx=abcdef1"), None);
    assert_eq!(parse_initial_search_param("?block=notablock"), None);
    assert_eq!(parse_initial_search_param("?block=🔥840000"), None);
    assert_eq!(parse_initial_search_param("?block=%C3%A9"), None);
    assert_eq!(parse_initial_search_param("?tx=🔥abcd1234"), None);
    assert_eq!(parse_initial_search_param("?other=840000"), None);
}

#[test]
fn tx_anatomy_deep_link_helpers_validate_route_and_query_flag() {
    let full = txid(0x41);
    assert_eq!(
        normalize_tx_route_param(&full.to_uppercase()),
        Some(full.clone())
    );
    assert_eq!(
        normalize_tx_route_param("tx:41537CDF"),
        Some("41537cdf".to_string())
    );
    assert_eq!(normalize_tx_route_param("41537cd"), None);
    assert_eq!(normalize_tx_route_param("not-a-txid"), None);
    assert_eq!(normalize_tx_route_param("🔥41537cdf"), None);

    assert!(wants_anatomy_from_search(&format!("?tx={full}&anatomy=1")));
    assert!(wants_anatomy_from_search("?anatomy=true&tx=41537cdf"));
    assert!(!wants_anatomy_from_search(&format!("?tx={full}")));
    assert!(!wants_anatomy_from_search("?anatomy=0&tx=41537cdf"));
    assert!(!wants_anatomy_from_search("?my_anatomy=1&tx=41537cdf"));
}

#[test]
fn history_mode_info_deserializes_with_extra_fields() {
    let json = r#"{
        "target_height": 840000,
        "target_hash": "0000000000000000000320283a032748cef8bc278972eb12977ed62928c4569f",
        "from_height": 839980,
        "to_height": 840020,
        "blocks": []
    }"#;
    let info: HistoryModeInfo = serde_json::from_str(json).unwrap();
    assert_eq!(info.target_height, 840_000);
    assert_eq!(
        info.target_hash,
        "0000000000000000000320283a032748cef8bc278972eb12977ed62928c4569f"
    );
    assert_eq!(info.from_height, 839_980);
    assert_eq!(info.to_height, 840_020);

    // Also handles `/api/stats/heartbeat/block/{query}` response without explicit from/to.
    let api_json = r#"{
        "target_height": 840000,
        "target_hash": "0000000000000000000320283a032748cef8bc278972eb12977ed62928c4569f",
        "tip_height": 976000,
        "blocks": [
            {"height": 839980},
            {"height": 840000},
            {"height": 840020}
        ]
    }"#;
    let parsed = parse_history_mode_info(api_json).unwrap();
    assert_eq!(parsed, info);
}

#[test]
fn classify_deep_detail_failure_handles_transient_stalls_and_evictions() {
    let unconf = PinnedTxStatus::Unconfirmed;
    let conf = PinnedTxStatus::Confirmed {
        block_hash: "00".repeat(32),
        block_height: 979_676,
    };
    let removed = PinnedTxStatus::Removed;

    // First transient failure (503, 504, 500, 408, 429, or network timeout) schedules
    // one automatic retry and surfaces the Retrying cue.
    for code in [None, Some(408), Some(429), Some(500), Some(503), Some(504)] {
        assert_eq!(
            classify_deep_detail_failure(code, &unconf, true),
            (true, Some(DeepDetailError::Retrying))
        );
        assert_eq!(
            classify_deep_detail_failure(code, &unconf, false),
            (false, Some(DeepDetailError::NodeBusy))
        );
        assert_eq!(
            classify_deep_detail_failure(code, &conf, false),
            (false, Some(DeepDetailError::NodeBusy))
        );
    }

    // Genuine 404 on a Removed tx settles silently without a false error banner.
    assert_eq!(
        classify_deep_detail_failure(Some(404), &removed, false),
        (false, None)
    );
    // 404 on an Unconfirmed or Confirmed tx surfaces Unavailable (never "Standalone").
    assert_eq!(
        classify_deep_detail_failure(Some(404), &unconf, true),
        (false, Some(DeepDetailError::Unavailable))
    );
    assert_eq!(
        classify_deep_detail_failure(Some(404), &conf, false),
        (false, Some(DeepDetailError::Unavailable))
    );
}

#[test]
fn apply_deep_details_clears_transient_deep_error() {
    let mut pv = pinned_from_compact(
        &CompactTx {
            txid: "aa".repeat(32),
            first_seen: 1_700_000_000,
            fee: Some(1500),
            vsize: Some(250),
            value: Some(50_000),
            flags: TxFlags::NONE,
            op_return_text: None,
            observed_order: 0,
        },
        true,
    );
    pv.deep_loading = true;
    pv.deep_error = Some(DeepDetailError::Retrying);

    let raw = RawTxDetailResponse {
        inputs: Some(1),
        outputs: Some(2),
        size: Some(250),
        weight: Some(1000),
        ..Default::default()
    };
    apply_deep_details(&mut pv, &raw);
    assert!(!pv.deep_loading);
    assert_eq!(pv.deep_error, None);
    assert!(pv.deep.is_some());
}

#[test]
fn apply_deep_details_handles_removed_to_confirmed_and_ignores_stale_unconfirmed_race(
) {
    use crate::stats::lineage::{PackageShape, TxLineage};

    // 1. A tx marked Removed that actually confirmed upgrades cleanly to
    //    Confirmed and clears any mempool lineage.
    let mut removed_pv = PinnedTxView {
        txid: "bb".repeat(32),
        status: PinnedTxStatus::Removed,
        fee: Some(1200),
        vsize: Some(200),
        value: Some(100_000),
        first_seen: 1_700_000_000,
        flags: TxFlags::NONE,
        op_return_text: None,
        on_canvas: false,
        deep: None,
        deep_loading: true,
        deep_error: None,
    };
    let confirmed_raw = RawTxDetailResponse {
        confirmed: Some(true),
        confirmations: Some(1),
        block_hash: Some("cc".repeat(32)),
        block_height: Some(981_100),
        inputs: Some(1),
        outputs: Some(2),
        lineage: Some(TxLineage {
            parents: vec!["dd".repeat(32)],
            ancestor_count: 2,
            descendant_count: 1,
            ancestor_vsize: 400,
            ancestor_fee_sats: 2400,
            effective_fee_rate: 6.0,
            shape: PackageShape::ParentChildPair,
            ..Default::default()
        }),
        ..Default::default()
    };
    apply_deep_details(&mut removed_pv, &confirmed_raw);
    assert_eq!(
        removed_pv.status,
        PinnedTxStatus::Confirmed {
            block_hash: "cc".repeat(32),
            block_height: 981_100,
        }
    );
    assert!(
        removed_pv.deep.as_ref().unwrap().lineage.is_none(),
        "confirmed tx must clear mempool lineage"
    );

    // 2. A stale in-flight unconfirmed/RBF response arriving AFTER confirmation
    //    must never overwrite Confirmed status, confirmations, or inject lineage.
    let stale_unconfirmed = RawTxDetailResponse {
        confirmed: Some(false),
        confirmations: Some(0),
        replaced: Some(true),
        inputs: Some(1),
        outputs: Some(2),
        lineage: confirmed_raw.lineage.clone(),
        ..Default::default()
    };
    apply_deep_details(&mut removed_pv, &stale_unconfirmed);
    assert_eq!(
        removed_pv.status,
        PinnedTxStatus::Confirmed {
            block_hash: "cc".repeat(32),
            block_height: 981_100,
        }
    );
    assert_eq!(removed_pv.deep.as_ref().unwrap().confirmations, Some(1));
    assert!(removed_pv.deep.as_ref().unwrap().lineage.is_none());
}

#[test]
fn slow_link_snapshot_watchdog_and_early_prefetch_helpers() {
    use super::helpers::{
        early_snapshot_is_reusable, should_mark_retry_as_resync,
        snapshot_body_watchdog_ms, EARLY_SNAPSHOT_MAX_AGE_MS,
        SNAPSHOT_BODY_WATCHDOG_MS, SYNC_HEADERS_WATCHDOG_MS,
    };

    // Two-phase watchdog: headers stay fast (20s), 200 OK body gets 120s,
    // non-200 error responses never extend the watchdog.
    const {
        assert!(SYNC_HEADERS_WATCHDOG_MS == 20_000);
        assert!(SNAPSHOT_BODY_WATCHDOG_MS >= 120_000);
    }
    assert_eq!(
        snapshot_body_watchdog_ms(200),
        Some(SNAPSHOT_BODY_WATCHDOG_MS)
    );
    assert_eq!(snapshot_body_watchdog_ms(502), None);
    assert_eq!(snapshot_body_watchdog_ms(503), None);
    assert_eq!(snapshot_body_watchdog_ms(304), None);

    // Early prefetch survives slow WASM boots (>15s) up to 90s, rejects stale/NaN.
    assert!(early_snapshot_is_reusable(0.0));
    assert!(early_snapshot_is_reusable(16_600.0));
    assert!(early_snapshot_is_reusable(89_999.0));
    assert!(early_snapshot_is_reusable(-1_000.0)); // small NTP step-back
    assert!(!early_snapshot_is_reusable(EARLY_SNAPSHOT_MAX_AGE_MS));
    assert!(!early_snapshot_is_reusable(120_000.0));
    assert!(!early_snapshot_is_reusable(-6_000.0));
    assert!(!early_snapshot_is_reusable(f64::NAN));
    assert!(!early_snapshot_is_reusable(f64::INFINITY));

    // Cold-load retry must keep is_resync = false until a snapshot is installed.
    assert!(!should_mark_retry_as_resync(false));
    assert!(should_mark_retry_as_resync(true));
}
