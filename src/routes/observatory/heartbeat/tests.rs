use super::{
    blocks_to_json, blocks_to_json_with_parent, compute_network_pulse,
    compute_recent_avg_block_secs, format_mempool_summary,
    record_recent_block_pair, status_for, MempoolDisplay,
};
use crate::stats::types::{
    BlockSummary, LiveBlockchain, LiveMempool, LiveNetwork, LiveStats,
};

fn sample_live_stats(
    mempool_size: u64,
    mempool_bytes: u64,
    mempool_available: bool,
    stale: bool,
    hashrate: f64,
) -> LiveStats {
    LiveStats {
        blockchain: LiveBlockchain {
            blocks: 900_000,
            chain: "main".to_string(),
            difficulty: 100.0,
            verification_progress: 1.0,
            size_on_disk: 0,
            bestblockhash: String::new(),
            time: 1_700_000_000,
        },
        mempool: LiveMempool {
            size: mempool_size,
            bytes: mempool_bytes,
            usage: 0,
            total_fee: 0.0,
            maxmempool: 300_000_000,
            mempoolminfee: 0.00001,
            tx_per_sec: None,
        },
        next_block_fee: 2.0,
        hour_fee: 1.5,
        network: LiveNetwork {
            price_usd: 100_000.0,
            sats_per_dollar: 1_000,
            market_cap_usd: 0.0,
            total_supply: 19_000_000.0,
            max_supply: 21_000_000.0,
            percent_issued: 90.0,
            utxo_count: 0,
            chain_size_gb: 0.0,
            hashrate,
        },
        stale,
        mempool_available,
    }
}

/// The source of `HeartbeatPage` (`mod.rs`), for the wiring guards below.
/// Because unit tests live in this separate `tests.rs` file, `SELF` contains
/// only production page code and cannot satisfy its own assertions.
const SELF: &str = include_str!("mod.rs");
const JS_INTEROP: &str = include_str!("js_interop.rs");
const VITALS: &str = include_str!("vitals.rs");

/// `node_stale` must actually come from `LiveStats.stale`.
///
/// The tests above prove `status_for` decides correctly once told the
/// node is behind. They cannot prove anything tells it: replacing the
/// signal's body with `false` leaves every one of them passing, which is
/// precisely the shape of a guard that watches the wrong half.
///
/// Source-read because the alternative is a reactive runtime and a
/// server-function round trip to assert one field reaches one closure.
#[test]
fn the_badge_reads_the_servers_own_staleness_flag() {
    let code = SELF;
    let site = code
        .find("let node_stale =")
        .expect("the node_stale binding is gone");
    // Bounded by the binding's own closing brace rather than a fixed
    // width, which went stale the moment the body grew a comment.
    //
    // **Comments stripped.** The body explains why `connected` is part
    // of the predicate, so asserting on the raw text passed even with
    // `connected` deleted from the code: the guard was reading its own
    // justification.
    let body: String = {
        let end = code[site..]
            .find("});")
            .map(|e| site + e + 3)
            .unwrap_or(code.len());
        code[site..end]
            .lines()
            .map(|l| l.split("//").next().unwrap_or(""))
            .collect::<Vec<_>>()
            .join(" ")
    };
    assert!(
        body.contains("cached_live") && body.contains("stale"),
        "node_stale no longer reads LiveStats.stale, so the badge cannot \
         know the node is behind however well it decides: {body}"
    );
    // The banner above this page already renders on `!connected ||
    // stale`. The badge must use both halves or the two can disagree,
    // which is the state this change exists to end.
    // Without the first-paint guard, `connected` starts false and every
    // initial render accuses the node of being down. The banner carries
    // the same suppression; this badge rendered NODE STALE in SSR until
    // it did too.
    assert!(
        body.contains("is_none()"),
        "the first-paint suppression is gone, so every page load will \
         open by claiming the node is not responding: {body}"
    );
    assert!(
        body.contains("connected"),
        "the badge dropped the `connected` half of the predicate, so it \
         can now read LIVE under the banner that says otherwise: {body}"
    );
    assert!(
        code.contains("status_for(&conn_state.get(), node_stale.get())"),
        "the badge signals no longer pass node_stale to status_for, so \
         the second input is ignored"
    );
}

/// A healthy stream over a silent node must not read LIVE.
///
/// This is the case that shipped: `conn` is "live" because the browser's
/// SSE stream is open and the server is answering it, while the node
/// behind the server has stopped returning fresh data. Both inputs have
/// to be consulted, and the node's state has to win.
#[test]
fn a_healthy_stream_over_a_stale_node_says_so() {
    let (colour, label, tip) = status_for("live", true);
    assert_eq!(
        label, "NODE STALE",
        "a live stream over a stale node read {label:?}, which tells a \
         reader the figures are current when they are not"
    );
    assert_ne!(colour, "#6eaa8b", "sage is the all-clear colour");
    assert!(
        tip.contains("node"),
        "the explanation must name the node, or a reader cannot tell \
         this from a dropped connection: {tip}"
    );
}

/// The all-clear requires both halves to be healthy.
#[test]
fn live_means_both_the_stream_and_the_node_are_fine() {
    assert_eq!(status_for("live", false).1, "LIVE");
    assert_eq!(status_for("live", false).0, "#6eaa8b");
}

/// A dropped stream outranks a stale node: with nothing arriving, the
/// node's state is unknowable and the reader's action is different.
#[test]
fn the_worst_known_state_wins() {
    assert_eq!(status_for("disconnected", true).1, "RECONNECTING");
    assert_eq!(status_for("disconnected", false).1, "RECONNECTING");
    assert_eq!(status_for("stale", true).1, "STALE");
}

/// Every state explains itself, and no two share wording.
#[test]
fn each_state_carries_its_own_explanation() {
    let tips: Vec<&str> = [
        ("live", false),
        ("live", true),
        ("syncing", false),
        ("partial", false),
        ("stale", false),
        ("disconnected", false),
    ]
    .iter()
    .map(|(c, n)| status_for(c, *n).2)
    .collect();
    for t in &tips {
        assert!(t.len() > 30, "a badge with no usable explanation: {t}");
    }
    let mut uniq = tips.clone();
    uniq.sort_unstable();
    uniq.dedup();
    assert_eq!(uniq.len(), tips.len(), "two states share an explanation");
}

#[test]
fn syncing_and_partial_status_precedence() {
    let (sync_col, sync_lbl, sync_tip) = status_for("syncing", false);
    assert_eq!(sync_col, "#6897b8");
    assert_eq!(sync_lbl, "SYNCING");
    assert!(sync_tip.contains("snapshot"));
    // Stale node outranks syncing and partial coverage.
    assert_eq!(status_for("syncing", true).1, "NODE STALE");

    let (part_col, part_lbl, part_tip) = status_for("partial", false);
    assert_eq!(part_col, "#f7931a");
    assert_eq!(part_lbl, "PARTIAL");
    assert!(part_tip.contains("partial"));
    assert_eq!(status_for("partial", true).1, "NODE STALE");
}

#[cfg(not(feature = "hydrate"))]
#[test]
fn format_first_seen_includes_short_date_when_older_than_today_or_18h() {
    use super::{format_first_seen_utc, pinned_timestamp_display};
    use crate::stats::heartbeat_client::PinnedTxStatus;
    // 2026-11-20 20:00:00 UTC
    let now = chrono::NaiveDate::from_ymd_opt(2026, 11, 20)
        .unwrap()
        .and_hms_opt(20, 0, 0)
        .unwrap()
        .and_utc()
        .timestamp() as u64;
    assert_eq!(format_first_seen_utc(0, now), "Pre-session");
    // Same day, 2 hours earlier -> bare time.
    let recent = now - 2 * 3600;
    assert_eq!(format_first_seen_utc(recent, now), "18:00:00 UTC");
    // Same day, 19 hours earlier (> 18h) -> includes short date.
    let older_same_day = now - 19 * 3600;
    assert_eq!(
        format_first_seen_utc(older_same_day, now),
        "Nov 20, 01:00:00 UTC"
    );
    // Previous day, 16:04:12 UTC -> includes short date.
    let prev_day = chrono::NaiveDate::from_ymd_opt(2026, 11, 19)
        .unwrap()
        .and_hms_opt(16, 4, 12)
        .unwrap()
        .and_utc()
        .timestamp() as u64;
    assert_eq!(format_first_seen_utc(prev_day, now), "Nov 19, 16:04:12 UTC");
    // Different year -> includes 4-digit year.
    let genesis = 1_231_006_505;
    assert_eq!(format_first_seen_utc(genesis, now), "Jan 3, 2009");

    // Confirmed tx without mempool first_seen displays "Confirmed At"
    // with the block timestamp instead of "Already waiting (time unknown)".
    let confirmed = PinnedTxStatus::Confirmed {
        block_hash: "00".repeat(32),
        block_height: 979_426,
    };
    let (lbl, val, _) =
        pinned_timestamp_display(&confirmed, 0, Some(genesis), false);
    assert_eq!(lbl, "Confirmed At");
    assert_eq!(val, "Jan 3, 2009");

    let (lbl_loading, val_loading, _) =
        pinned_timestamp_display(&confirmed, 0, None, true);
    assert_eq!(lbl_loading, "Confirmed At");
    assert_eq!(val_loading, "Loading...");

    let (lbl_unconf, val_unconf, _) =
        pinned_timestamp_display(&PinnedTxStatus::Unconfirmed, 0, None, false);
    assert_eq!(lbl_unconf, "First Observed");
    assert_eq!(val_unconf, "Pre-session");
}

#[test]
fn mempool_summary_none_renders_unavailable() {
    assert_eq!(
        format_mempool_summary(None),
        MempoolDisplay {
            bar: "-- tx (-- vMB)".to_string(),
            tile_vmb: "--.-".to_string(),
            tile_tx_label: "-- tx in mempool".to_string(),
        }
    );
}

#[test]
fn mempool_summary_positive_formats_count_and_vmb() {
    let live = sample_live_stats(12_345, 4_260_000, true, false, 600e18);
    assert_eq!(
        format_mempool_summary(Some(&live)),
        MempoolDisplay {
            bar: "12,345 tx (4.3 vMB)".to_string(),
            tile_vmb: "4.3".to_string(),
            tile_tx_label: "12,345 tx in mempool".to_string(),
        }
    );
}

#[test]
fn mempool_summary_verified_zero_clears_prior_positive() {
    let positive = sample_live_stats(5_432, 2_100_000, true, false, 600e18);
    let before = format_mempool_summary(Some(&positive));
    assert_eq!(before.bar, "5,432 tx (2.1 vMB)");
    assert_eq!(before.tile_vmb, "2.1");
    assert_eq!(before.tile_tx_label, "5,432 tx in mempool");

    let empty = sample_live_stats(0, 0, true, false, 0.0);
    assert_eq!(
        format_mempool_summary(Some(&empty)),
        MempoolDisplay {
            bar: "0 tx (0.0 vMB)".to_string(),
            tile_vmb: "0.0".to_string(),
            tile_tx_label: "0 tx in mempool".to_string(),
        }
    );
}

#[test]
fn mempool_summary_rpc_failure_never_renders_fake_zero() {
    // Even when other RPCs succeeded (hashrate > 0), a failed
    // getmempoolinfo must render unavailable rather than 0.
    let failed = sample_live_stats(0, 0, false, true, 650e18);
    assert_eq!(
        format_mempool_summary(Some(&failed)),
        MempoolDisplay {
            bar: "-- tx (-- vMB)".to_string(),
            tile_vmb: "--.-".to_string(),
            tile_tx_label: "-- tx in mempool".to_string(),
        }
    );
}

#[test]
fn mempool_summary_stale_cached_observation_retains_last_valid_totals() {
    let stale_cached = sample_live_stats(8_500, 3_400_000, true, true, 620e18);
    assert_eq!(
        format_mempool_summary(Some(&stale_cached)),
        MempoolDisplay {
            bar: "8,500 tx (3.4 vMB)".to_string(),
            tile_vmb: "3.4".to_string(),
            tile_tx_label: "8,500 tx in mempool".to_string(),
        }
    );
}

#[test]
fn bar_and_temperature_tile_share_format_mempool_summary_without_sse_override()
{
    let code = SELF;
    assert!(
        !code.contains("get_heartbeat_mempool_stats")
            && !JS_INTEROP.contains("get_heartbeat_mempool_stats")
            && !VITALS.contains("get_heartbeat_mempool_stats"),
        "SSE timeline mempool count override must stay removed"
    );
    assert!(
        code.contains("format_mempool_summary(cached_live.get().as_ref())"),
        "mempool summary must derive from LiveStats via format_mempool_summary"
    );
    assert!(
        code.contains("mempool_summary.get().bar")
            && code.contains("mempool_summary.get().tile_vmb")
            && code.contains("mempool_summary.get().tile_tx_label"),
        "both bottom bar and Temperature tile must derive from the shared mempool_summary"
    );
}

fn sample_block(height: u64, hash: &str, timestamp: u64) -> BlockSummary {
    BlockSummary {
        height,
        hash: hash.to_string(),
        timestamp,
        tx_count: 2_500,
        size: 1_500_000,
        weight: 3_990_000,
        total_fees: 25_000_000,
        ..BlockSummary::default()
    }
}

#[test]
fn blocks_to_json_includes_hash_and_exact_signed_inter_block_seconds() {
    let b0 = sample_block(100, "0000aaaa", 1_700_000_600);
    let b1 = sample_block(101, "0000bbbb", 1_700_000_900); // +300s
    let b2 = sample_block(102, "0000cccc", 1_700_000_900); // 0s
    let b3 = sample_block(103, "0000dddd", 1_700_000_850); // -50s (MTP-valid negative delta)
    let b4 = sample_block(105, "0000eeee", 1_700_001_500); // non-consecutive gap -> null

    let json = blocks_to_json(&[b0.clone(), b1, b2, b3, b4]);
    let parsed: Vec<serde_json::Value> = serde_json::from_str(&json).unwrap();
    assert_eq!(parsed.len(), 5);

    assert_eq!(parsed[0]["hash"].as_str(), Some("0000aaaa"));
    assert!(
        parsed[0]["inter_block_seconds"].is_null(),
        "first block with no parent must emit null, never fabricated 600"
    );
    assert_eq!(parsed[1]["hash"].as_str(), Some("0000bbbb"));
    assert_eq!(parsed[1]["inter_block_seconds"].as_i64(), Some(300));
    assert_eq!(parsed[2]["inter_block_seconds"].as_i64(), Some(0));
    assert_eq!(parsed[3]["inter_block_seconds"].as_i64(), Some(-50));
    assert!(parsed[4]["inter_block_seconds"].is_null());

    // Passing an immediate parent populates index 0 accurately.
    let parent = sample_block(99, "00009999", 1_700_000_180);
    let with_parent = blocks_to_json_with_parent(&[b0], Some(&parent));
    let parsed_parent: Vec<serde_json::Value> =
        serde_json::from_str(&with_parent).unwrap();
    assert_eq!(parsed_parent[0]["inter_block_seconds"].as_i64(), Some(420));
}

#[test]
fn recent_block_pairs_and_average_handle_cadence_and_reorg() {
    let mut pairs = Vec::new();
    for i in 0..25u64 {
        record_recent_block_pair(
            &mut pairs,
            840_000 + i,
            1_700_000_000 + i * 600,
        );
    }
    assert_eq!(pairs.len(), 25);
    assert_eq!(compute_recent_avg_block_secs(&pairs), Some(600.0));

    // Reorg drops heights >= retracted height cleanly.
    record_recent_block_pair(
        &mut pairs,
        840_023,
        1_700_000_000 + 23 * 600 + 120,
    );
    assert_eq!(
        pairs.last(),
        Some(&(840_023, 1_700_000_000 + 23 * 600 + 120))
    );

    assert_eq!(compute_recent_avg_block_secs(&[]), None);
    assert_eq!(
        compute_recent_avg_block_secs(&[(840_000, 1_700_000_000)]),
        None
    );
}

#[test]
fn network_pulse_diagnoses_stale_pending_drought_fees_backlog_quiet_and_unavailable(
) {
    // 1. Node Stale outranks everything.
    let stale = compute_network_pulse(
        true,
        true,
        50_000,
        150_000_000,
        80.0,
        10.0,
        3_600,
        Some(600.0),
        Some(10),
    );
    assert_eq!(stale.headline, "Node Stale");
    assert_eq!(stale.color, "#f7931a");

    // 2. Pending block >= 2s grace period triggers Block Received; < 2s does not.
    let pending = compute_network_pulse(
        false,
        true,
        12_000,
        8_000_000,
        2.0,
        1.0,
        5,
        Some(600.0),
        Some(4),
    );
    assert_eq!(pending.headline, "Block Received");
    assert_eq!(pending.color, "#6897b8");
    assert!(pending.summary.contains("4s ago"));

    let sub_grace = compute_network_pulse(
        false,
        true,
        12_000,
        8_000_000,
        2.0,
        1.0,
        1,
        Some(600.0),
        Some(1),
    );
    assert_ne!(sub_grace.headline, "Block Received");

    // 3. 50-minute drought with low fees -> Extended Drought.
    let drought = compute_network_pulse(
        false,
        true,
        15_000,
        12_000_000,
        2.0,
        1.0,
        3_000,
        Some(612.0),
        None,
    );
    assert_eq!(drought.headline, "Extended Drought");
    assert!(drought.summary.contains("50 minutes"));
    assert_eq!(drought.depth_pill, "~12 blks");
    assert_eq!(drought.cadence_pill, "10.2m / blk");
    assert_eq!(drought.fee_pill, "~2.0 sat/vB");

    // 4. High fees (>= 30 sat/vB).
    let high_fees = compute_network_pulse(
        false,
        true,
        40_000,
        45_000_000,
        42.5,
        5.0,
        300,
        Some(600.0),
        None,
    );
    assert_eq!(high_fees.headline, "High Fees");
    assert!(high_fees.summary.contains("42.5 sat/vB"));

    // 5. Large low-fee backlog (>= 20 vMB, next fee < 5).
    let backlog = compute_network_pulse(
        false,
        true,
        65_000,
        35_000_000,
        2.5,
        1.0,
        400,
        Some(600.0),
        None,
    );
    assert_eq!(backlog.headline, "Backlog Building");
    assert_eq!(backlog.depth_pill, "~35 blks");

    // 6. Quiet mempool (< 5 vMB, next fee <= 2).
    let quiet = compute_network_pulse(
        false,
        true,
        2_100,
        1_800_000,
        1.5,
        1.0,
        240,
        Some(580.0),
        None,
    );
    assert_eq!(quiet.headline, "Quiet");
    assert_eq!(quiet.depth_pill, "~2 blks");

    // 7. Unavailable mempool must NEVER show green Steady or Quiet.
    let unavail = compute_network_pulse(
        false,
        false,
        0,
        0,
        0.0,
        0.0,
        180,
        Some(600.0),
        None,
    );
    assert_eq!(unavail.headline, "Awaiting telemetry");
    assert_eq!(unavail.color, "#94a3b8");
    assert_eq!(unavail.depth_pill, "--");
    assert_eq!(unavail.fee_pill, "-- sat/vB");
    assert!(unavail
        .summary
        .contains("Mempool telemetry is temporarily unavailable"));
    assert!(!unavail.summary.contains("0 unconfirmed"));

    // 8. SSR / first-paint (no live stats yet) -> neutral Awaiting telemetry.
    let first_paint =
        compute_network_pulse(false, false, 0, 0, 0.0, 0.0, 0, None, None);
    assert_eq!(first_paint.headline, "Awaiting telemetry");
    assert_eq!(first_paint.color, "#94a3b8");
    assert_eq!(first_paint.summary, "Awaiting live node telemetry.");

    // 9. Block-timestamp drought/long-wait still surface while mempool is unavailable.
    let unavail_drought = compute_network_pulse(
        false,
        false,
        0,
        0,
        0.0,
        0.0,
        2_700,
        Some(600.0),
        None,
    );
    assert_eq!(unavail_drought.headline, "Extended Drought");
    assert_eq!(unavail_drought.color, "#d47878");

    let unavail_wait = compute_network_pulse(
        false,
        false,
        0,
        0,
        0.0,
        0.0,
        1_500,
        Some(600.0),
        None,
    );
    assert_eq!(unavail_wait.headline, "Long Wait");
    assert_eq!(unavail_wait.color, "#df7e48");
}

#[test]
fn btc_per_kvb_to_sat_per_vb_converts_and_floors_consistently() {
    assert_eq!(super::btc_per_kvb_to_sat_per_vb(0.0), 0.0);
    assert_eq!(super::btc_per_kvb_to_sat_per_vb(-0.00001), 0.0);
    assert_eq!(super::btc_per_kvb_to_sat_per_vb(f64::NAN), 0.0);
    assert_eq!(super::btc_per_kvb_to_sat_per_vb(0.0000001), 0.1);
    assert_eq!(super::btc_per_kvb_to_sat_per_vb(0.000001), 0.1);
    assert_eq!(super::btc_per_kvb_to_sat_per_vb(0.00001), 1.0);
    assert_eq!(super::btc_per_kvb_to_sat_per_vb(0.0000256), 2.6);
}

#[test]
fn blood_pressure_uses_next_block_and_one_hour_targets_with_fallbacks() {
    // Calm mainnet: 1.01 sat/vB next block & 1.01 sat/vB ~1h
    let (disp, label, color) =
        super::compute_blood_pressure(1.01, 1.01, 0.000001, true);
    assert_eq!(disp, "1.0 / 1.0");
    assert_eq!(label, "Normal \u{00b7} Low fee pressure");
    assert_eq!(color, "#6eaa8b");

    // Elevated fee market: next block spikes while 6-block sits lower
    let (disp, label, color) =
        super::compute_blood_pressure(28.4, 12.6, 0.000001, true);
    assert_eq!(disp, "28.4 / 12.6");
    assert_eq!(label, "Elevated \u{00b7} Moderate fee pressure");
    assert_eq!(color, "#f7931a");

    // High fee pressure
    let (disp, label, color) =
        super::compute_blood_pressure(75.0, 45.0, 0.00002, true);
    assert_eq!(disp, "75.0 / 45.0");
    assert_eq!(label, "High \u{00b7} High fee pressure");
    assert_eq!(color, "#df7e48");

    // Critical fee pressure
    let (disp, label, color) =
        super::compute_blood_pressure(140.0, 95.0, 0.00015, true);
    assert_eq!(disp, "140.0 / 95.0");
    assert_eq!(label, "Critical \u{00b7} Extreme fee pressure");
    assert_eq!(color, "#d47878");

    // Regtest / fresh node with no estimatesmartfee(6): falls back to mempoolminfee
    let (disp, label, color) =
        super::compute_blood_pressure(0.0, 0.0, 0.000001, true);
    assert_eq!(disp, "-- / 0.1");
    assert_eq!(label, "Normal \u{00b7} Low fee pressure");
    assert_eq!(color, "#6eaa8b");

    // Both fee estimates & mempool unavailable
    let (disp, label, color) =
        super::compute_blood_pressure(0.0, 0.0, 0.0, false);
    assert_eq!(disp, "-- / --");
    assert_eq!(label, "Awaiting fees");
    assert_eq!(color, "#94a3b8");
}

#[test]
fn heartbeat_landmarks_dedupes_hall_of_fame_and_filters_cleanly() {
    let all = super::heartbeat_landmarks();
    assert!(all.len() >= 30, "expected >= 30 curated block landmarks");

    // Block heights are strictly unique (no duplicate #0 / #840,000 rows).
    let unique_heights: std::collections::HashSet<u64> =
        all.iter().map(|i| i.height).collect();
    assert_eq!(unique_heights.len(), all.len());

    // Covers every Hall of Fame category.
    for cat in [
        super::HofCategory::Milestones,
        super::HofCategory::Records,
        super::HofCategory::Protocol,
        super::HofCategory::Attacks,
        super::HofCategory::Oddities,
    ] {
        assert!(
            all.iter().any(|i| i.category == cat),
            "missing category {cat:?}"
        );
    }

    // Matches by height (with or without #/commas), year, title, and category.
    let highest_fee = all
        .iter()
        .find(|i| i.height == 409_008)
        .expect("highest fee block present");
    assert!(super::landmark_matches(highest_fee, None, "#409,008"));
    assert!(super::landmark_matches(highest_fee, None, "409008"));
    assert!(super::landmark_matches(highest_fee, None, "2016"));
    assert!(super::landmark_matches(
        highest_fee,
        Some(super::HofCategory::Records),
        "highest fee"
    ));
    assert!(!super::landmark_matches(
        highest_fee,
        Some(super::HofCategory::Attacks),
        ""
    ));
}

#[test]
fn format_queue_position_formats_top_next_multi_block_and_unenriched() {
    use crate::stats::heartbeat_sync::QueuePosition;

    let (p, d, c) = super::format_queue_position(QueuePosition {
        txs_ahead: 0,
        vbytes_ahead: 0,
        est_blocks: 1,
        unenriched_count: 0,
        next_block_status: None,
        projected_block: None,
        projected_horizon: 0,
    });
    assert_eq!(p, "~Next block");
    assert_eq!(d, "Top of mempool \u{00b7} no higher-fee txs ahead");
    assert_eq!(c, "#9fd0b6");

    let (p, d, c) = super::format_queue_position(QueuePosition {
        txs_ahead: 1,
        vbytes_ahead: 2_500,
        est_blocks: 1,
        unenriched_count: 2,
        next_block_status: None,
        projected_block: None,
        projected_horizon: 0,
    });
    assert_eq!(p, "~Next block");
    assert_eq!(d, "<0.01 vMB of higher-fee txs ahead (1 tx)");
    assert_eq!(c, "#9fd0b6");

    let (_, d_many_un, _) = super::format_queue_position(QueuePosition {
        txs_ahead: 1,
        vbytes_ahead: 2_500,
        est_blocks: 1,
        unenriched_count: 250,
        next_block_status: None,
        projected_block: None,
        projected_horizon: 0,
    });
    assert_eq!(
        d_many_un,
        "<0.01 vMB of higher-fee txs ahead (1 tx) \u{00b7} 250 fee-pending excluded"
    );

    let (p, d, c) = super::format_queue_position(QueuePosition {
        txs_ahead: 4_200,
        vbytes_ahead: 3_420_000,
        est_blocks: 4,
        unenriched_count: 0,
        next_block_status: None,
        projected_block: None,
        projected_horizon: 0,
    });
    assert_eq!(p, "~4 blocks");
    assert_eq!(d, "3.42 vMB of higher-fee txs ahead (4,200 txs)");
    assert_eq!(c, "#a0c4de");

    let (p, d, c) = super::format_queue_position(QueuePosition {
        txs_ahead: 22_000,
        vbytes_ahead: 14_800_000,
        est_blocks: 15,
        unenriched_count: 0,
        next_block_status: None,
        projected_block: None,
        projected_horizon: 0,
    });
    assert_eq!(p, "~15 blocks");
    assert_eq!(d, "14.80 vMB of higher-fee txs ahead (22,000 txs)");
    assert_eq!(c, "#f7931a");

    assert_eq!(super::short_io_label("OP_RETURN"), "OP_RETURN");
    assert_eq!(
        super::short_io_label("bc1qxy2kgdygjrsqtzq2n0yrf2493p83kkfjhx0wlh"),
        "bc1qxy2kgd\u{2026}hx0wlh"
    );

    let (_, _, c) = super::format_queue_position(QueuePosition {
        txs_ahead: 65_000,
        vbytes_ahead: 31_000_000,
        est_blocks: 32,
        unenriched_count: 0,
        next_block_status: None,
        projected_block: None,
        projected_horizon: 0,
    });
    assert_eq!(c, "#cbd5e1");

    // Package-aware Next Block classifications
    use crate::stats::block_projection::NextBlockStatus;
    let (p_cpfp, d_cpfp, c_cpfp) =
        super::format_queue_position(QueuePosition {
            txs_ahead: 5_000,
            vbytes_ahead: 2_500_000,
            est_blocks: 3,
            unenriched_count: 0,
            next_block_status: Some(NextBlockStatus::LikelyIn {
                via_cpfp: true,
            }),
            projected_block: None,
            projected_horizon: 1,
        });
    assert_eq!(p_cpfp, "Next Block (via CPFP)");
    assert!(d_cpfp.contains("higher-fee child"));
    assert_eq!(c_cpfp, "#9fd0b6");

    let (p_blk, _, c_blk) = super::format_queue_position(QueuePosition {
        txs_ahead: 100,
        vbytes_ahead: 50_000,
        est_blocks: 1,
        unenriched_count: 0,
        next_block_status: Some(NextBlockStatus::LaterBlock {
            blocked_by_parent: true,
        }),
        projected_block: None,
        projected_horizon: 1,
    });
    assert_eq!(p_blk, "Waiting on lower-fee parent");
    assert_eq!(c_blk, "#f7931a");

    let (p_tie, _, c_tie) = super::format_queue_position(QueuePosition {
        txs_ahead: 900,
        vbytes_ahead: 600_000,
        est_blocks: 1,
        unenriched_count: 0,
        next_block_status: Some(NextBlockStatus::ContestedAtFloor),
        projected_block: None,
        projected_horizon: 1,
    });
    assert_eq!(p_tie, "Contested (Next Block)");
    assert_eq!(c_tie, "#e5b83b");
}

#[test]
fn v2_1_helpers_format_fee_bands_arrival_rate_and_mempool_ram() {
    use crate::stats::heartbeat_sync::FeeBandStat;

    assert_eq!(
        super::format_band_chip_parts(FeeBandStat {
            tx_count: 0,
            vbytes: 0,
        }),
        (String::new(), String::new())
    );
    assert_eq!(
        super::format_band_chip_parts(FeeBandStat {
            tx_count: 42,
            vbytes: 0,
        }),
        ("42".to_string(), String::new())
    );
    assert_eq!(
        super::format_band_chip_parts(FeeBandStat {
            tx_count: 150,
            vbytes: 34_200,
        }),
        ("150".to_string(), "34 kvB".to_string())
    );
    assert_eq!(
        super::format_band_chip_parts(FeeBandStat {
            tx_count: 12_450,
            vbytes: 4_250_000,
        }),
        ("12.4k".to_string(), "4.2 vMB".to_string())
    );

    assert_eq!(super::format_arrival_rate(None), None);
    assert_eq!(super::format_arrival_rate(Some(f64::NAN)), None);
    assert_eq!(
        super::format_arrival_rate(Some(6.42)),
        Some("6.4 tx/s".to_string())
    );
    assert_eq!(
        super::format_arrival_rate(Some(124.7)),
        Some("125 tx/s".to_string())
    );

    assert_eq!(super::format_mempool_ram(None), None);
    let mut live = sample_live_stats(1_000, 1_000_000, true, false, 600.0);
    live.mempool.usage = 166_000_000;
    live.mempool.maxmempool = 300_000_000;
    live.mempool.mempoolminfee = 0.00001;
    let m1 = super::format_mempool_ram(Some(&live)).unwrap();
    assert!((m1.pct - 55.333).abs() < 0.1);
    assert_eq!(m1.color, "#6897b8");
    assert_eq!(m1.caption, "RAM 166 / 300 MB (55%)");

    // Elevated RAM (>= 75%) and raised min fee (> 1.05 sat/vB)
    live.mempool.usage = 240_000_000;
    live.mempool.mempoolminfee = 0.000024;
    let m2 = super::format_mempool_ram(Some(&live)).unwrap();
    assert_eq!(m2.color, "#f7931a");
    assert_eq!(m2.caption, "RAM 240 / 300 MB (80%) \u{00b7} Min 2.4 sat/vB");

    // Critical RAM (>= 90%)
    live.mempool.usage = 285_000_000;
    let m3 = super::format_mempool_ram(Some(&live)).unwrap();
    assert_eq!(m3.color, "#d47878");

    // X-Ray honest coverage note, pill formatting & combined spotlight label
    let mut xr = crate::stats::heartbeat_sync::XRaySummary {
        total_txs: 10_000,
        meta_known_txs: 10_000,
        script_parsed_txs: 4_200,
        counts: [0; crate::stats::heartbeat_sync::XRAY_PILL_COUNT],
        notable_counts: [0;
            crate::stats::heartbeat_sync::XRAY_NOTABLE_SUB_COUNT],
        pkg_1p1c_count: 14,
        pkg_cpfp_count: 85,
        pkg_chain_count: 1_100,
    };
    xr.counts[0] = 6_500; // RBF: 65% of 10k meta_known
    xr.counts[7] = 420; // Runes: 10% of 4.2k script_parsed (NOT 4.2% of 10k!)
    xr.counts[11] = 1_200; // Packages: 12% of 10k meta_known
    assert_eq!(super::format_xray_chip_metrics(0, xr), "6.5k \u{00b7} 65%");
    assert_eq!(super::format_xray_chip_metrics(7, xr), "420 \u{00b7} 10%");
    assert_eq!(super::format_xray_chip_metrics(11, xr), "1.2k \u{00b7} 12%");
    let (cov_badge, _) = super::format_xray_coverage_note(xr).unwrap();
    assert_eq!(cov_badge, "42% scripts inspected");
    xr.script_parsed_txs = 9_950;
    assert!(super::format_xray_coverage_note(xr).is_none());

    assert_eq!(
        super::format_active_spotlight_label(
            1 << 1,
            (1 << 5) | (1 << 4),
            0,
            Some(142),
        ),
        "Spotlight: < 1 + P2A + v3 / TRUC (142 txs)"
    );
    assert_eq!(
        super::format_active_spotlight_label(0, 1 << 3, 0b0001, Some(94)),
        "Spotlight: Next Block + Taproot (94 txs)"
    );
    assert_eq!(
        super::format_active_spotlight_label(
            (1 << 2) | (1 << 3),
            0,
            0,
            Some(88),
        ),
        "Spotlight: 1\u{2013}2, 2\u{2013}5 (88 txs)"
    );
    assert_eq!(
        super::format_active_spotlight_label(
            (1 << 1) | (1 << 2) | (1 << 3),
            1 << 3,
            0,
            Some(19),
        ),
        "Spotlight: 3 fee bands + Taproot (19 txs)"
    );
    assert_eq!(
        super::format_active_spotlight_label(
            0,
            (1 << 5)
                | crate::stats::heartbeat_sync::XRAY_PKG_BIT_ALL
                | crate::stats::heartbeat_sync::XRAY_PKG_BIT_1P1C,
            0,
            Some(4),
        ),
        "Spotlight: v3 / TRUC + Packages: 1P1C (4 txs)"
    );
    assert_eq!(
        super::format_active_spotlight_label(
            0,
            crate::stats::heartbeat_sync::XRAY_PKG_BIT_ALL
                | crate::stats::heartbeat_sync::XRAY_PKG_BIT_CPFP,
            0,
            Some(85),
        ),
        "Spotlight: Packages: CPFP (85 txs)"
    );
    assert_eq!(
        super::format_active_spotlight_label(
            0,
            crate::stats::heartbeat_sync::XRAY_NOTABLE_BIT_ALL
                | crate::stats::heartbeat_sync::XRAY_NOTABLE_BIT_PQ,
            0,
            Some(3),
        ),
        "Spotlight: Notables: PQ Script (3 txs)"
    );
    assert_eq!(
        super::format_active_spotlight_label(
            1 << 2,
            crate::stats::heartbeat_sync::XRAY_NOTABLE_BIT_ALL
                | crate::stats::heartbeat_sync::XRAY_NOTABLE_BIT_PQ
                | crate::stats::heartbeat_sync::XRAY_NOTABLE_BIT_TAPSCRIPT_VM,
            0,
            Some(5),
        ),
        "Spotlight: 1\u{2013}2 + Notables: PQ Script, Tapscript VM (5 txs)"
    );
    assert_eq!(
        super::format_active_spotlight_label(
            0,
            crate::stats::heartbeat_sync::XRAY_NOTABLE_BIT_ALL
                | crate::stats::heartbeat_sync::XRAY_NOTABLE_BIT_PQ
                | crate::stats::heartbeat_sync::XRAY_NOTABLE_BIT_WHALE
                | crate::stats::heartbeat_sync::XRAY_NOTABLE_BIT_DORMANT,
            0,
            Some(9),
        ),
        "Spotlight: Notables (3 types) (9 txs)"
    );

    // Next Block chip metrics & tooltip formatting
    assert_eq!(super::format_next_block_chip_metrics(None), "Warming...");
    let quiet = crate::stats::block_projection::NextBlockProjection {
        generation: 1,
        computed_at: 1_700_000_000,
        package_aware: true,
        is_full_block: false,
        cutoff_fee: 0,
        cutoff_vsize: 1,
        cutoff_contested: false,
        contested_through_block: 0,
        contested_dominant_block: 0,
        tied_at_cutoff_count: 0,
        tied_slots_remaining_vb: 0,
        projected_tx_count: 1_420,
        projected_vbytes: 420_000,
        projected_weight: 1_680_000,
        projected_total_fees: 850_000,
        median_fee_rate_x100: 150,
        cpfp_rescued_count: 0,
        parent_blocked_count: 0,
        included_exceptions: vec![],
        included_tail_exceptions: vec![],
        excluded_exceptions: vec![],
        excluded_tail_exceptions: vec![],
        later_parent_blocked_exceptions: vec![],
        exceptions_truncated: false,
        recent_match_bps: Some(9820),
        recent_match_blocks: 5,
        upcoming_blocks: vec![],
    };
    let full = crate::stats::block_projection::NextBlockProjection {
        is_full_block: true,
        cutoff_fee: 480,
        cutoff_vsize: 200, // 2.4 sat/vB
        cutoff_contested: true,
        tied_at_cutoff_count: 340,
        tied_slots_remaining_vb: 82_000,
        projected_tx_count: 2_812,
        projected_vbytes: 997_500,
        projected_weight: 3_990_000,
        projected_total_fees: 4_520_000,
        median_fee_rate_x100: 410,
        cpfp_rescued_count: 12,
        parent_blocked_count: 5,
        ..quiet.clone()
    };
    let full_uncontested =
        crate::stats::block_projection::NextBlockProjection {
            cutoff_contested: false,
            tied_at_cutoff_count: 0,
            ..full.clone()
        };
    let quiet_hud = quiet.to_hud_summary();
    let full_hud = full.to_hud_summary();
    let full_uncontested_hud = full_uncontested.to_hud_summary();
    assert_eq!(
        super::format_next_block_chip_metrics(Some(&quiet_hud)),
        "All 1.4k"
    );
    assert_eq!(
        super::format_next_block_chip_metrics(Some(&full_hud)),
        "2.8k \u{00b7} ~2.4"
    );
    assert_eq!(
        super::format_next_block_chip_metrics(Some(&full_uncontested_hud)),
        "2.8k \u{00b7} \u{2265}2.4"
    );
    let tip = super::format_next_block_tooltip(Some(&full_hud), true, true);
    assert!(tip.contains("Projected Next Block"));
    assert!(tip.contains("3.992 MWU"));
    assert!(tip.contains("12 CPFP rescued \u{00b7} 5 parent-blocked"));
    assert!(tip.contains("Fee floor tie: 340 txs"));
    assert!(tip.contains("Recent accuracy: 98.2% (last 5 blocks)"));
    // No upcoming blocks populated on `full`, so multi-block hint stays hidden.
    assert!(!tip.contains("Combine 2+ blocks"));
    assert!(!tip.contains('\u{2014}'));

    // Footer fee aligns with live Block 1 projection cutoff (matching the chip)
    // and falls back cleanly when non-full or warming up.
    let (f_cont, tip_cont) =
        super::format_next_block_footer_fee(Some(&full_hud), None);
    assert_eq!(f_cont, "~2.4 sat/vB");
    assert!(tip_cont.contains("3.992 MWU"));
    let (f_uncont, _) =
        super::format_next_block_footer_fee(Some(&full_uncontested_hud), None);
    assert_eq!(f_uncont, "\u{2265}2.4 sat/vB");
    let live_sample = sample_live_stats(100, 50_000, true, false, 600e18);
    let mut live_low_min = live_sample.clone();
    live_low_min.mempool.mempoolminfee = 0.000001; // 0.10 sat/vB
    let (f_nonfull, tip_nonfull) = super::format_next_block_footer_fee(
        Some(&quiet_hud),
        Some(&live_low_min),
    );
    assert_eq!(f_nonfull, "\u{2265}0.10 sat/vB");
    assert!(tip_nonfull.contains("minimum relay fee"));
    let (f_warm, tip_warm) =
        super::format_next_block_footer_fee(None, Some(&live_sample));
    assert_eq!(f_warm, "2.0 sat/vB");
    assert!(tip_warm.contains("estimatesmartfee"));
    let (f_none, _) = super::format_next_block_footer_fee(None, None);
    assert_eq!(f_none, "-- sat/vB");
}

#[test]
fn multi_block_ui_labels_tooltips_and_queue_tiers_format_cleanly() {
    use crate::stats::block_projection::{
        BlockProjectionTier, NextBlockProjection, ProjectedBlockSummary,
    };
    use crate::stats::heartbeat_sync::QueuePosition;

    // Block mask labels
    assert_eq!(super::format_block_mask_label(0), None);
    assert_eq!(
        super::format_block_mask_label(0b0001).as_deref(),
        Some("Next Block")
    );
    assert_eq!(
        super::format_block_mask_label(0b0010).as_deref(),
        Some("Block +2")
    );
    assert_eq!(
        super::format_block_mask_label(0b0011).as_deref(),
        Some("Blocks +1\u{2013}+2")
    );
    assert_eq!(
        super::format_block_mask_label(0b1111).as_deref(),
        Some("Blocks +1\u{2013}+4")
    );
    assert_eq!(
        super::format_block_mask_label(0b0101).as_deref(),
        Some("Blocks +1, +3")
    );
    assert_eq!(
        super::format_block_mask_label(0b1011).as_deref(),
        Some("Blocks +1, +2, +4")
    );
    assert_eq!(
        super::format_active_spotlight_label(0, 1 << 3, 0b0011, Some(180)),
        "Spotlight: Blocks +1\u{2013}+2 + Taproot (180 txs)"
    );

    let b2 = ProjectedBlockSummary {
        block_offset: 2,
        is_full_block: true,
        cutoff_fee: 420,
        cutoff_vsize: 200, // 2.1 sat/vB
        cutoff_contested: true,
        contested_through_block: 3,
        contested_dominant_block: 0,
        tied_at_cutoff_count: 150,
        tied_slots_remaining_vb: 48_000,
        tx_count: 2_600,
        vbytes: 995_000,
        weight: 3_980_000,
        total_fees: 3_100_000,
        median_fee_rate_x100: 250,
        cpfp_rescued_count: 9,
        included_exceptions: vec![],
        included_tail_exceptions: vec![],
        excluded_exceptions: vec![],
    };
    let b3 = ProjectedBlockSummary {
        block_offset: 3,
        is_full_block: true,
        cutoff_fee: 200,
        cutoff_vsize: 200, // 1.0 sat/vB
        cutoff_contested: false,
        contested_through_block: 0,
        contested_dominant_block: 0,
        tied_at_cutoff_count: 0,
        tied_slots_remaining_vb: 0,
        tx_count: 840,
        vbytes: 310_000,
        weight: 1_240_000,
        total_fees: 450_000,
        median_fee_rate_x100: 110,
        cpfp_rescued_count: 0,
        included_exceptions: vec![],
        included_tail_exceptions: vec![],
        excluded_exceptions: vec![],
    };
    let b4_single = ProjectedBlockSummary {
        block_offset: 4,
        is_full_block: false,
        cutoff_fee: 0,
        cutoff_vsize: 1,
        cutoff_contested: false,
        contested_through_block: 0,
        contested_dominant_block: 0,
        tied_at_cutoff_count: 0,
        tied_slots_remaining_vb: 0,
        tx_count: 1,
        vbytes: 200,
        weight: 800,
        total_fees: 200,
        median_fee_rate_x100: 100,
        cpfp_rescued_count: 0,
        included_exceptions: vec![],
        included_tail_exceptions: vec![],
        excluded_exceptions: vec![],
    };
    let mut proj = NextBlockProjection::empty(1, 1_700_000_000, true);
    proj.is_full_block = true;
    proj.cutoff_contested = false;
    proj.upcoming_blocks = vec![b2.clone(), b3.clone(), b4_single.clone()];

    let proj_hud = proj.to_hud_summary();
    assert_eq!(super::available_block_mask(&proj_hud), 0b1111);
    assert!(!super::any_selected_block_contested(
        Some(&proj_hud),
        0b0001
    ));
    assert!(super::any_selected_block_contested(Some(&proj_hud), 0b0010));
    // b2's contested floor spills into b3 (through_block = 3), so selecting +3
    // alone includes contested-floor txs and must report contested = true; +4
    // is outside the span and remains false.
    assert!(super::any_selected_block_contested(Some(&proj_hud), 0b0100));
    assert!(!super::any_selected_block_contested(
        Some(&proj_hud),
        0b1000
    ));

    let tip1_hint =
        super::format_next_block_tooltip(Some(&proj_hud), false, true);
    assert!(tip1_hint.contains("Combine 2+ blocks"));
    let tip1_nohint =
        super::format_next_block_tooltip(Some(&proj_hud), true, false);
    assert!(!tip1_nohint.contains("Combine 2+ blocks"));

    let tip2 = super::format_upcoming_block_tooltip(
        &proj_hud.upcoming_blocks[0],
        false,
        true,
    );
    assert!(tip2.contains("2nd Upcoming Block (~20m"));
    assert!(tip2.contains("9 CPFP rescued into 2nd block"));
    assert!(tip2.contains("Fee floor tie: 150 txs"));
    assert!(tip2.contains("Combine 2+ blocks"));
    assert!(!tip2.contains('\u{2014}'));

    let tip4 = super::format_upcoming_block_tooltip(
        &proj_hud.upcoming_blocks[2],
        true,
        false,
    );
    assert!(tip4.contains("4th Upcoming Block (~40m"));
    assert!(tip4.contains("Remaining 1 mempool tx clears here"));
    assert!(tip4.contains("Active"));
    assert!(!tip4.contains("Combine 2+ blocks"));
    assert!(!tip4.contains('\u{2014}'));

    // Multi-block QueuePosition formatting
    let (p2, d2, c2) = super::format_queue_position(QueuePosition {
        txs_ahead: 3_100,
        vbytes_ahead: 1_250_000,
        est_blocks: 2,
        unenriched_count: 0,
        next_block_status: None,
        projected_block: Some(BlockProjectionTier::InBlock {
            block: 2,
            via_cpfp: false,
        }),
        projected_horizon: 4,
    });
    assert_eq!(p2, "In ~2 blocks (~20m)");
    assert!(d2.contains("2nd upcoming block"));
    assert_eq!(c2, "#38bdf8");

    // Parent-blocked in Block 1 that clears in Block 2 surfaces parent-blocked reason
    let (p2_pb, d2_pb, _) = super::format_queue_position(QueuePosition {
        txs_ahead: 0,
        vbytes_ahead: 0,
        est_blocks: 1,
        unenriched_count: 0,
        next_block_status: Some(
            crate::stats::block_projection::NextBlockStatus::LaterBlock {
                blocked_by_parent: true,
            },
        ),
        projected_block: Some(BlockProjectionTier::InBlock {
            block: 2,
            via_cpfp: false,
        }),
        projected_horizon: 4,
    });
    assert_eq!(p2_pb, "In ~2 blocks (~20m)");
    assert!(d2_pb.contains("Held out of next block by a lower-fee parent"));
    assert!(!d2_pb.contains("Top of mempool"));

    let (p3_cpfp, d3_cpfp, c3_cpfp) =
        super::format_queue_position(QueuePosition {
            txs_ahead: 9_000,
            vbytes_ahead: 3_500_000,
            est_blocks: 4,
            unenriched_count: 0,
            next_block_status: None,
            projected_block: Some(BlockProjectionTier::InBlock {
                block: 3,
                via_cpfp: true,
            }),
            projected_horizon: 4,
        });
    assert_eq!(p3_cpfp, "In ~3 blocks (via CPFP)");
    assert!(d3_cpfp.contains("Pulled into the 3rd upcoming block"));
    assert_eq!(c3_cpfp, "#a3e635");

    let (p_span, d_span, c_span) =
        super::format_queue_position(QueuePosition {
            txs_ahead: 2_000,
            vbytes_ahead: 950_000,
            est_blocks: 1,
            unenriched_count: 0,
            next_block_status: None,
            projected_block: Some(BlockProjectionTier::ContestedFloor {
                block: 1,
                through_block: 3,
            }),
            projected_horizon: 4,
        });
    assert_eq!(p_span, "Contested (~1\u{2013}3 blocks)");
    assert!(d_span.contains("spans blocks 1 to 3"));
    assert_eq!(c_span, "#e5b83b");

    // Later tier clamps primary blocks above projected_horizon so it never
    // contradicts "beyond next 4 blocks" with "~4 blocks".
    let (p_later, d_later, _) = super::format_queue_position(QueuePosition {
        txs_ahead: 5_100,
        vbytes_ahead: 3_800_000,
        est_blocks: 4,
        unenriched_count: 0,
        next_block_status: None,
        projected_block: Some(BlockProjectionTier::Later {
            blocked_by_parent: false,
        }),
        projected_horizon: 4,
    });
    assert_eq!(p_later, "~5 blocks");
    assert!(d_later.contains("beyond next 4 blocks"));

    let (p_later_h1, d_later_h1, _) =
        super::format_queue_position(QueuePosition {
            txs_ahead: 800,
            vbytes_ahead: 400_000,
            est_blocks: 1,
            unenriched_count: 0,
            next_block_status: None,
            projected_block: Some(BlockProjectionTier::Later {
                blocked_by_parent: false,
            }),
            projected_horizon: 1,
        });
    assert_eq!(p_later_h1, "~2 blocks");
    assert!(d_later_h1.contains("outside projected next block"));
}
