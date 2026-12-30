//! Vital signs tiles, network pulse & blood-pressure calculations, landmarks,
//! mempool display formatting, and liveness status precedence.

use leptos::prelude::*;

use crate::routes::observatory::metric_tips::{MetricTip, MetricTipDef};
use crate::stats::hall_of_fame_data::HALL_OF_FAME;
use crate::stats::types::HofCategory;

pub(super) const RETARGET_PERIOD: u64 = 2016;
pub(super) const BRADYCARDIA_THRESHOLD: f64 = 0.7;
pub(super) const TACHYCARDIA_THRESHOLD: f64 = 1.3;

// ---------------------------------------------------------------------------
// Vital Signs Tile component
// ---------------------------------------------------------------------------

/// Optional thin progress meter rendered at the bottom of a `VitalTile`
/// (used by the Temperature tile for node mempool RAM usage).
#[derive(Clone, Debug, PartialEq)]
pub(super) struct TileMeter {
    pub(super) pct: f64,
    pub(super) color: &'static str,
    pub(super) caption: String,
}

#[component]
pub(super) fn VitalTile(
    label: &'static str,
    #[prop(into)] value: Signal<String>,
    unit: &'static str,
    #[prop(into)] status: Signal<String>,
    color: ReadSignal<String>,
    #[prop(optional, into)] subtitle: Option<Signal<String>>,
    #[prop(optional, into)] meter: Option<Signal<Option<TileMeter>>>,
    tip: MetricTipDef,
) -> impl IntoView {
    view! {
        <div class="bg-[#0d2137] border border-white/10 rounded-xl px-3 sm:px-4 py-2.5 sm:py-3 flex flex-col gap-1 min-w-0">
            <div class="inline-flex items-center gap-1.5 min-w-0">
                <span class="text-[11px] xl:text-xs text-white/75 font-semibold uppercase tracking-wider truncate">{label}</span>
                <MetricTip tip=tip label=label/>
            </div>
            <div class="flex flex-wrap items-baseline gap-x-1 gap-y-0">
                <span
                    class="text-lg sm:text-xl xl:text-3xl font-mono font-bold tabular-nums"
                    style=move || format!("color: {}", color.get())
                >
                    {value}
                </span>
                <span
                    class="text-[11px] xl:text-xs font-medium"
                    style=move || format!("color: {}cc", color.get())
                >
                    {unit}
                </span>
            </div>
            <span
                class="text-[11px] xl:text-xs font-medium truncate"
                style=move || format!("color: {}", color.get())
            >
                {status}
            </span>
            {subtitle.map(|sub| view! {
                <span class="text-[11px] xl:text-xs text-white/75 tabular-nums">{sub}</span>
            })}
            {meter.map(|m| view! {
                {move || m.get().map(|tm| {
                    let clamped = tm.pct.clamp(0.0, 100.0);
                    view! {
                        <div class="mt-1 space-y-1">
                            <div class="h-1.5 w-full rounded-full bg-white/15 overflow-hidden">
                                <div
                                    class="h-full rounded-full transition-all duration-300"
                                    style=format!("width:{clamped:.1}%;background:{}", tm.color)
                                ></div>
                            </div>
                            <span class="block text-[11px] xl:text-xs text-white/80 font-mono tabular-nums truncate">
                                {tm.caption}
                            </span>
                        </div>
                    }
                })}
            })}
        </div>
    }
}

/// Format the rolling 60s mempool arrival rate (`tx/s`) for the canvas footer.
pub(super) fn format_arrival_rate(rate: Option<f64>) -> Option<String> {
    let r = rate.filter(|v| v.is_finite() && *v >= 0.0)?;
    if r >= 100.0 {
        Some(format!("{r:.0} tx/s"))
    } else {
        Some(format!("{r:.1} tx/s"))
    }
}

/// Format node mempool RAM usage (`usage / maxmempool`) plus elevated eviction
/// minimum fee (`mempoolminfee`) for the Temperature vital tile.
pub(super) fn format_mempool_ram(
    live: Option<&crate::stats::types::LiveStats>,
) -> Option<TileMeter> {
    let live = live.filter(|l| l.mempool_available)?;
    let max = live.mempool.maxmempool;
    if max == 0 {
        return None;
    }
    let usage = live.mempool.usage;
    let pct = (usage as f64 / max as f64 * 100.0).clamp(0.0, 100.0);
    let usage_mb = (usage as f64 / 1_000_000.0).round() as u64;
    let max_mb = (max as f64 / 1_000_000.0).round() as u64;
    let color = if pct >= 90.0 {
        "#d47878"
    } else if pct >= 75.0 {
        "#f7931a"
    } else {
        "#6897b8"
    };
    // Bitcoin Core reports `mempoolminfee` in BTC/kvB (`* 1e5` -> sat/vB).
    let min_sat_vb = live.mempool.mempoolminfee * 100_000.0;
    let caption = if min_sat_vb > 1.05 {
        format!(
            "RAM {usage_mb} / {max_mb} MB ({pct:.0}%) \u{00b7} Min {min_sat_vb:.1} sat/vB"
        )
    } else {
        format!("RAM {usage_mb} / {max_mb} MB ({pct:.0}%)")
    };
    Some(TileMeter {
        pct,
        color,
        caption,
    })
}

/// Formatted node-aggregate mempool figures shared by the bottom info bar and
/// the Temperature vital tile so the two displays can never disagree.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct MempoolDisplay {
    pub(super) bar: String,
    pub(super) tile_vmb: String,
    pub(super) tile_tx_label: String,
}

/// Format node-aggregate mempool totals from `LiveStats`.
///
/// Distinguishes a verified empty mempool (`mempool_available == true`,
/// `size == 0`) from an unavailable RPC (`None` or `!mempool_available`) so
/// the UI clears prior positive counts on an empty mempool and never renders
/// a fabricated `0` when `getmempoolinfo` fails.
pub(super) fn format_mempool_summary(
    live: Option<&crate::stats::types::LiveStats>,
) -> MempoolDisplay {
    match live {
        Some(live) if live.mempool_available => {
            let count = crate::routes::observatory::helpers::format_number(
                live.mempool.size,
            );
            let vmb = format!("{:.1}", live.mempool.bytes as f64 / 1_000_000.0);
            MempoolDisplay {
                bar: format!("{count} tx ({vmb} vMB)"),
                tile_vmb: vmb,
                tile_tx_label: format!("{count} tx in mempool"),
            }
        }
        _ => MempoolDisplay {
            bar: "-- tx (-- vMB)".to_string(),
            tile_vmb: "--.-".to_string(),
            tile_tx_label: "-- tx in mempool".to_string(),
        },
    }
}

/// Serialize blocks to JSON for the JS animation engine.
/// Computes exact signed inter-block intervals from consecutive parent timestamps,
/// emitting `null` when no immediate parent block is available (never fabricating 600s).
pub(super) fn blocks_to_json(
    blocks: &[crate::stats::types::BlockSummary],
) -> String {
    blocks_to_json_with_parent(blocks, None)
}

/// Serialize blocks to JSON, optionally using an immediately preceding `parent` block
/// to compute the exact signed `inter_block_seconds` for `blocks[0]`.
pub(super) fn blocks_to_json_with_parent(
    blocks: &[crate::stats::types::BlockSummary],
    parent: Option<&crate::stats::types::BlockSummary>,
) -> String {
    use std::fmt::Write;
    let mut buf = String::from("[");
    for (i, b) in blocks.iter().enumerate() {
        let prev = if i > 0 { Some(&blocks[i - 1]) } else { parent };
        let inter: Option<i64> = prev.and_then(|p| {
            (p.height.checked_add(1) == Some(b.height))
                .then(|| b.timestamp as i64 - p.timestamp as i64)
        });
        if i > 0 {
            buf.push(',');
        }
        let hash_json =
            serde_json::to_string(&b.hash).unwrap_or_else(|_| "\"\"".into());
        let miner_json =
            serde_json::to_string(&b.miner).unwrap_or_else(|_| "\"\"".into());
        let _ = write!(
            buf,
            r#"{{"height":{},"hash":{},"timestamp":{},"tx_count":{},"total_fees":{},"size":{},"weight":{},"miner":{},"inter_block_seconds":"#,
            b.height,
            hash_json,
            b.timestamp,
            b.tx_count,
            b.total_fees,
            b.size,
            b.weight,
            miner_json,
        );
        match inter {
            Some(secs) => {
                let _ = write!(buf, "{secs}}}");
            }
            None => {
                buf.push_str("null}");
            }
        }
    }
    buf.push(']');
    buf
}

/// Record a `(height, timestamp)` pair in ascending height order (retracting any
/// orphaned entries at or above `height` on reorg) and keep the newest 25 entries.
pub(super) fn record_recent_block_pair(
    pairs: &mut Vec<(u64, u64)>,
    height: u64,
    timestamp: u64,
) {
    pairs.retain(|&(h, _)| h < height);
    pairs.push((height, timestamp));
    if pairs.len() > 25 {
        let drop_n = pairs.len() - 25;
        pairs.drain(..drop_n);
    }
}

/// Compute average inter-block interval in seconds over the most recent up to 20
/// consecutive block pairs `(height, timestamp)`.
pub(super) fn compute_recent_avg_block_secs(
    pairs: &[(u64, u64)],
) -> Option<f64> {
    if pairs.len() < 2 {
        return None;
    }
    let mut total_secs: i64 = 0;
    let mut count: u64 = 0;
    for win in pairs.windows(2).rev() {
        let (h0, t0) = win[0];
        let (h1, t1) = win[1];
        if h0.checked_add(1) == Some(h1) {
            total_secs += t1 as i64 - t0 as i64;
            count += 1;
            if count == 20 {
                break;
            }
        }
    }
    if count == 0 || total_secs <= 0 {
        None
    } else {
        Some(total_secs as f64 / count as f64)
    }
}

/// Rust-computed live Network Pulse diagnostic card view model.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct HeartbeatLandmark {
    pub(super) title: &'static str,
    pub(super) description: &'static str,
    pub(super) category: HofCategory,
    pub(super) date: &'static str,
    pub(super) height: u64,
}

/// Curated historic blocks derived directly from `HALL_OF_FAME` (the single
/// source of truth shared with The Archives and The Almanac), deduplicated by
/// block height so each famous block appears once under its primary entry.
pub(super) fn heartbeat_landmarks() -> Vec<HeartbeatLandmark> {
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    for entry in HALL_OF_FAME {
        if let Some(height) = entry.block {
            if seen.insert(height) {
                out.push(HeartbeatLandmark {
                    title: entry.title,
                    description: entry.description,
                    category: entry.category,
                    date: entry.date,
                    height,
                });
            }
        }
    }
    out
}

#[cfg(feature = "hydrate")]
pub(super) fn landmarks_to_json() -> String {
    let mut map = serde_json::Map::new();
    for item in heartbeat_landmarks() {
        map.insert(
            item.height.to_string(),
            serde_json::json!({
                "title": item.title,
                "description": item.description,
                "category": item.category.label(),
                "color": item.category.color(),
                "date": item.date,
            }),
        );
    }
    serde_json::Value::Object(map).to_string()
}

/// Case-insensitive filter across category, title, description, date, and block
/// height (matching both `409008` and `#409,008`).
pub(super) fn landmark_matches(
    item: &HeartbeatLandmark,
    category: Option<HofCategory>,
    query: &str,
) -> bool {
    if let Some(cat) = category {
        if item.category != cat {
            return false;
        }
    }
    let q = query.trim().to_ascii_lowercase();
    if q.is_empty() {
        return true;
    }
    let digits_q = q.trim_start_matches('#').replace(',', "");
    let height_raw = item.height.to_string();
    let height_fmt =
        crate::routes::observatory::helpers::format_number(item.height);
    item.title.to_ascii_lowercase().contains(&q)
        || item.description.to_ascii_lowercase().contains(&q)
        || item.date.to_ascii_lowercase().contains(&q)
        || item.category.label().to_ascii_lowercase().contains(&q)
        || (!digits_q.is_empty() && height_raw.contains(&digits_q))
        || height_fmt.contains(&q)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct NetworkPulse {
    pub(super) headline: &'static str,
    pub(super) color: &'static str,
    pub(super) summary: String,
    pub(super) depth_pill: String,
    pub(super) cadence_pill: String,
    pub(super) fee_pill: String,
}

/// Convert Bitcoin Core's `mempoolminfee` (BTC/kvB) into sat/vB, rounded to
/// 0.1 sat/vB with a 0.1 sat/vB floor for any positive non-zero reading.
pub(super) fn btc_per_kvb_to_sat_per_vb(raw: f64) -> f64 {
    if !raw.is_finite() || raw <= 0.0 {
        return 0.0;
    }
    let rounded = ((raw * 1e8 / 1000.0) * 10.0).round() / 10.0;
    if rounded < 0.1 {
        0.1
    } else {
        rounded
    }
}

/// Compute a factual, authoritative Network Pulse diagnosis directly in Rust
/// from live node, mempool, fee, block-wait, and recent-cadence telemetry.
#[allow(clippy::too_many_arguments)]
pub(super) fn compute_network_pulse(
    node_stale: bool,
    mempool_available: bool,
    mempool_tx_count: u64,
    mempool_vbytes: u64,
    next_block_fee: f64,
    mempool_min_fee: f64,
    elapsed_secs: u64,
    avg_block_secs: Option<f64>,
    pending_block_age: Option<u64>,
) -> NetworkPulse {
    let mempool_vmb = mempool_vbytes as f64 / 1_000_000.0;
    let clean_next_fee = if next_block_fee.is_finite() && next_block_fee > 0.0 {
        next_block_fee
    } else {
        0.0
    };
    let clean_min_fee = if mempool_min_fee.is_finite() && mempool_min_fee > 0.0
    {
        mempool_min_fee
    } else {
        0.0
    };
    let clean_avg = avg_block_secs.filter(|a| a.is_finite() && *a > 0.0);

    let depth_pill = if !mempool_available {
        "--".to_string()
    } else if mempool_vbytes == 0 {
        "0 blks".to_string()
    } else if mempool_vmb < 1.0 {
        "<1 blk".to_string()
    } else {
        let blks = mempool_vmb.round() as u64;
        if blks == 1 {
            "~1 blk".to_string()
        } else {
            format!(
                "~{} blks",
                crate::routes::observatory::helpers::format_number(blks)
            )
        }
    };

    let cadence_pill = match clean_avg {
        Some(avg) => format!("{:.1}m / blk", avg / 60.0),
        None => "--.-m / blk".to_string(),
    };

    let fee_pill = if clean_next_fee > 0.0 {
        if clean_next_fee < 1.0 {
            format!("~{clean_next_fee:.2} sat/vB")
        } else {
            format!("~{clean_next_fee:.1} sat/vB")
        }
    } else if mempool_available && mempool_tx_count == 0 {
        "~0.0 sat/vB".to_string()
    } else {
        "-- sat/vB".to_string()
    };

    let (headline, color) = if node_stale {
        ("Node Stale", "#f7931a")
    } else if pending_block_age.is_some_and(|age| age >= 2) {
        ("Block Received", "#6897b8")
    } else if !mempool_available {
        if elapsed_secs >= 2700 {
            ("Extended Drought", "#d47878")
        } else if elapsed_secs >= 1500 {
            ("Long Wait", "#df7e48")
        } else {
            ("Awaiting telemetry", "#94a3b8")
        }
    } else if clean_next_fee >= 30.0 {
        ("High Fees", "#d47878")
    } else if mempool_vmb >= 100.0 || clean_next_fee >= 15.0 {
        ("Congested", "#df7e48")
    } else if elapsed_secs >= 2700 {
        ("Extended Drought", "#9d8ec4")
    } else if elapsed_secs >= 1500 {
        ("Long Wait", "#df7e48")
    } else if mempool_vmb >= 20.0 && clean_next_fee < 5.0 {
        ("Backlog Building", "#6897b8")
    } else if clean_avg.is_some_and(|avg| avg < 420.0) {
        ("Rapid Blocks", "#6eaa8b")
    } else if clean_avg.is_some_and(|avg| avg > 840.0) {
        ("Slow Cadence", "#f7931a")
    } else if mempool_vmb < 5.0 && clean_next_fee <= 2.0 {
        ("Quiet", "#6eaa8b")
    } else {
        ("Steady", "#6eaa8b")
    };

    let tx_str =
        crate::routes::observatory::helpers::format_number(mempool_tx_count);
    let wait_mins = elapsed_secs / 60;

    let summary = if node_stale {
        "Node telemetry is delayed; showing the last confirmed readings until the node responds."
            .to_string()
    } else if let Some(age) = pending_block_age.filter(|&a| a >= 2) {
        format!(
            "New block observed {age}s ago; fetching full block measurements and transaction list from the node."
        )
    } else if !mempool_available && elapsed_secs == 0 && clean_avg.is_none() {
        "Awaiting live node telemetry.".to_string()
    } else {
        match headline {
            "Awaiting telemetry" => {
                "Mempool telemetry is temporarily unavailable; displaying the latest confirmed chain state."
                    .to_string()
            }
            "High Fees" => {
                if clean_min_fee >= 2.0 {
                    format!(
                        "Heavy fee competition for next-block space ({clean_next_fee:.1} sat/vB) with {tx_str} transactions queued across {mempool_vmb:.1} vMB and an eviction floor at {clean_min_fee:.1} sat/vB."
                    )
                } else {
                    format!(
                        "Heavy fee competition for next-block space ({clean_next_fee:.1} sat/vB) with {tx_str} transactions queued across {mempool_vmb:.1} vMB."
                    )
                }
            }
            "Congested" => {
                if clean_min_fee >= 2.0 {
                    format!(
                        "Sustained demand is filling the mempool ({mempool_vmb:.1} vMB across {tx_str} transactions), pushing the eviction floor to {clean_min_fee:.1} sat/vB."
                    )
                } else {
                    format!(
                        "Sustained demand is filling the mempool ({mempool_vmb:.1} vMB across {tx_str} transactions), keeping confirmation fees elevated."
                    )
                }
            }
            "Extended Drought" => format!(
                "No block mined in {wait_mins} minutes; transactions continue to queue while miners search for the next valid hash."
            ),
            "Long Wait" => format!(
                "{wait_mins} minutes since the last block, within normal Poisson variance as pending transactions accumulate."
            ),
            "Backlog Building" => format!(
                "Low-fee transactions ({tx_str} across {mempool_vmb:.1} vMB) are queuing behind the tip, while priority fee rates stay calm."
            ),
            "Rapid Blocks" => {
                "Blocks are arriving faster than the 10-minute target, clearing fee-paying demand quickly."
                    .to_string()
            }
            "Slow Cadence" => {
                "Recent block intervals are running slower than the 10-minute target, giving the mempool more time to build between blocks."
                    .to_string()
            }
            "Quiet" => format!(
                "Light mempool activity ({tx_str} transactions across {mempool_vmb:.1} vMB) with minimal fee competition for upcoming blocks."
            ),
            _ => format!(
                "Block cadence and mempool demand are balanced, with {tx_str} unconfirmed transactions queued across {mempool_vmb:.1} vMB."
            ),
        }
    };

    NetworkPulse {
        headline,
        color,
        summary,
        depth_pill,
        cadence_pill,
        fee_pill,
    }
}

/// Format a single fee rate (sat/vB) for the Blood Pressure tile.
fn format_bp_fee(rate: f64) -> String {
    if !rate.is_finite() || rate <= 0.0 {
        "--".to_string()
    } else if rate < 0.1 {
        format!("{rate:.2}")
    } else {
        format!("{rate:.1}")
    }
}

/// Compute the Blood Pressure vital tile purely in Rust from Bitcoin Core's
/// `estimatesmartfee(1)` (next block, systolic) and `estimatesmartfee(6)`
/// (~1 hour, diastolic), falling back to `mempoolminfee` only when `hour_fee`
/// is unavailable (for example on regtest or a freshly-started node).
pub(super) fn compute_blood_pressure(
    next_block_fee: f64,
    hour_fee: f64,
    mempool_min_fee_btc_kvb: f64,
    mempool_available: bool,
) -> (String, String, &'static str) {
    let systolic = if next_block_fee.is_finite() && next_block_fee > 0.0 {
        next_block_fee
    } else {
        0.0
    };
    let diastolic = if hour_fee.is_finite() && hour_fee > 0.0 {
        hour_fee
    } else if mempool_available {
        btc_per_kvb_to_sat_per_vb(mempool_min_fee_btc_kvb)
    } else {
        0.0
    };

    if systolic == 0.0 && diastolic == 0.0 {
        return (
            "-- / --".to_string(),
            "Awaiting fees".to_string(),
            "#94a3b8",
        );
    }

    let display =
        format!("{} / {}", format_bp_fee(systolic), format_bp_fee(diastolic));
    let bp_avg = if systolic > 0.0 && diastolic > 0.0 {
        (systolic + diastolic) / 2.0
    } else {
        systolic.max(diastolic)
    };
    let (label, color) = if bp_avg < 10.0 {
        ("Normal \u{00b7} Low fee pressure", "#6eaa8b")
    } else if bp_avg < 30.0 {
        ("Elevated \u{00b7} Moderate fee pressure", "#f7931a")
    } else if bp_avg < 80.0 {
        ("High \u{00b7} High fee pressure", "#df7e48")
    } else {
        ("Critical \u{00b7} Extreme fee pressure", "#d47878")
    };
    (display, label.to_string(), color)
}

/// Minimal JSON parsing for vital signs (avoids serde dependency).
pub(super) struct Vitals {
    pub(super) temp_c: f64,
    pub(super) temp_label: String,
    pub(super) temp_color: String,
    pub(super) immune_eh: f64,
    pub(super) immune_label: String,
    pub(super) immune_color: String,
}

pub(super) fn extract_json_f64(json: &str, key: &str) -> f64 {
    let needle = format!("\"{}\":", key);
    if let Some(pos) = json.find(&needle) {
        let start = pos + needle.len();
        let rest = &json[start..];
        let end = rest.find([',', '}']).unwrap_or(rest.len());
        rest[..end].trim().parse().unwrap_or(0.0)
    } else {
        0.0
    }
}

fn extract_json_str(json: &str, key: &str) -> String {
    let needle = format!("\"{}\":\"", key);
    if let Some(pos) = json.find(&needle) {
        let start = pos + needle.len();
        let rest = &json[start..];
        let end = rest.find('"').unwrap_or(rest.len());
        rest[..end].to_string()
    } else {
        String::new()
    }
}

pub(super) fn parse_vitals_json(json: &str) -> Option<Vitals> {
    if json.len() < 3 {
        return None;
    }
    Some(Vitals {
        temp_c: extract_json_f64(json, "temp_c"),
        temp_label: extract_json_str(json, "temp_label"),
        temp_color: extract_json_str(json, "temp_color"),
        immune_eh: extract_json_f64(json, "immune_eh"),
        immune_label: extract_json_str(json, "immune_label"),
        immune_color: extract_json_str(json, "immune_color"),
    })
}

/// Colour, label and explanation for the liveness badge.
///
/// **Worst-known state wins**, because a reader needs the most severe reason
/// the numbers might be wrong, not the first one that happens to match.
///
/// Pure, and separate from the signals that call it, so the precedence can be
/// tested without a reactive runtime. The two inputs are independent
/// failures: `conn` is the browser's SSE stream, `node_stale` is whether the
/// server fell back to a cached RPC value. On 2026-10-23 the node lost its
/// peers for hours while the stream stayed healthy, and the badge read LIVE
/// over data that had stopped moving, because only the first input was
/// consulted.
pub(super) fn status_for(
    conn: &str,
    node_stale: bool,
) -> (&'static str, &'static str, &'static str) {
    match conn {
        "disconnected" => (
            "#d47878",
            "RECONNECTING",
            "The live connection to this site dropped and is retrying. The chart holds its last known state until it comes back.",
        ),
        "stale" => (
            "#f7931a",
            "STALE",
            "The live connection is open but has gone quiet. Nothing new has arrived for a while.",
        ),
        // Named apart from the stream's own staleness: the stream is fine
        // here, and knowing which link broke is the difference between
        // waiting and going to look at the node.
        _ if node_stale => (
            "#f7931a",
            "NODE STALE",
            "The connection is fine, but the Bitcoin node behind it did not answer, so these figures are the last values it gave and may be out of date.",
        ),
        "syncing" => (
            "#6897b8",
            "SYNCING",
            "Syncing mempool snapshot from this site's Bitcoin node.",
        ),
        "partial" => (
            "#f7931a",
            "PARTIAL",
            "Live stream connected, but mempool coverage is currently partial while syncing with the node.",
        ),
        _ => ("#6eaa8b", "LIVE", "Live from this site's own Bitcoin node."),
    }
}
