//! Leptos server functions bridging frontend components to the backend.
//!
//! Each `#[server]` function is callable from both server-side rendering and
//! WASM client code. On the server, they extract the shared [`StatsState`] from
//! Axum extensions, query the database (or RPC), and return shared types from
//! `super::types`. On the client, Leptos auto-generates HTTP POST calls to
//! `/api/<endpoint>`.
//!
//! ## Error Handling
//!
//! All server functions use the [`internal_err`] helper which logs the full error
//! server-side (including SQL, RPC details) but returns only a generic "Internal
//! server error" message to the client, preventing information leakage.
//!
//! ## Caching
//!
//! Several functions implement server-side in-memory caching with TTLs:
//! - `fetch_stats_summary`: 60s TTL
//! - `fetch_live_stats`: 10s TTL
//! - `fetch_daily_aggregates`: 120s TTL (keyed by from/to range)
//! - `fetch_signaling` / `fetch_signaling_periods`: 60s TTL (keyed by method+range)
//! - `fetch_price_history`: 1 hour TTL (full dataset cached)
//! - `fetch_range_summary` / `fetch_extremes` / `fetch_mining_price_summary`: 1h TTL + `OnNewBlock` (and `OnPriceRefresh` for mining/price), with full-chain `ALL` canonicalized onto `ALL_RANGE_CACHE_KEY` and pre-warmed in background
//! - `fetch_block_timestamp`: cached forever (block timestamps are immutable)

use leptos::prelude::*;
use leptos::server;

use super::types::*;

#[cfg(feature = "ssr")]
use axum::extract::Extension;

/// Log error details server-side, return generic message to client.
#[cfg(feature = "ssr")]
fn internal_err(context: &str, err: impl std::fmt::Display) -> ServerFnError {
    tracing::error!("{context}: {err}");
    ServerFnError::new("Internal server error")
}

/// A client-side mistake, reported as such.
///
/// `ServerFnError::new` is what every validation path here used: probing the
/// endpoints showed ten of them answering a reversed range or an out-of-range
/// date with `500 ServerError|Invalid ...`. A caller asking for something
/// impossible has not broken the server, and reporting it that way both
/// misattributes the failure and buries genuine faults in the error log.
///
/// **This does not change the status code, and cannot.** `server_fn` 0.8.11
/// hardcodes `INTERNAL_SERVER_ERROR` in `Res::error_response`
/// (`src/response/http.rs`), so every `ServerFnError` is a 500 regardless of
/// content. What this fixes is the half that is reachable: the log level drops
/// from `error` to `warn` so client mistakes stop burying real faults, and the
/// message is prefixed so the class is unmistakable to a caller and greppable
/// in logs. Returning a true 4xx needs a custom error type implementing
/// `FromServerFnError`, which is its own change.
///
/// The axum handlers are not affected by this limitation and do return real
/// 4xx codes; see `StatsError::BadRequest` and `StatsError::NotFound`.
#[cfg(feature = "ssr")]
fn bad_request(message: &str) -> ServerFnError {
    tracing::warn!("Rejected request: {message}");
    ServerFnError::new(format!("Bad request: {message}"))
}

/// Pull the shared [`StatsState`](super::api::StatsState) out of the request's
/// Axum extensions.
///
/// Every server function needs this and the extraction has to happen per
/// request, so it cannot be hoisted out of the functions entirely; but it also
/// does not need to be written out 26 times. The turbofish-heavy `Extension`
/// destructuring obscured what each function actually does, and the error
/// context string had to be repeated identically at every site to keep the
/// client-facing message uniform.
#[cfg(feature = "ssr")]
async fn state() -> Result<std::sync::Arc<super::api::StatsState>, ServerFnError>
{
    let Extension(state): Extension<std::sync::Arc<super::api::StatsState>> =
        leptos_axum::extract()
            .await
            .map_err(|e| internal_err("Stats unavailable", e))?;
    Ok(state)
}

/// Execute a SQLite query on Tokio's blocking pool so neither `r2d2::Pool::get()`
/// nor query execution stalls the async worker threads (S5).
///
/// Connections are acquired and dropped inside the blocking closure, so no
/// server function can accidentally hold a pooled connection across an `.await`
/// or a cache hit.
#[cfg(feature = "ssr")]
async fn run_db_query<T, F>(
    pool: &super::db::DbPool,
    f: F,
) -> Result<T, ServerFnError>
where
    T: Send + 'static,
    F: FnOnce(&rusqlite::Connection) -> Result<T, ServerFnError>
        + Send
        + 'static,
{
    super::db::run_db(pool, move |conn| f(conn))
        .await
        .map_err(|e| internal_err("DB task", e))?
}

#[server(prefix = "/api", endpoint = "stats_summary")]
pub async fn fetch_stats_summary() -> Result<StatsSummary, ServerFnError> {
    let state = state().await?;

    state
        .stats_summary_cache
        .clone()
        .get_or_compute((), || async move {
            run_db_query(&state.db, |conn| {
                let stats = super::db::query_stats(conn)
                    .map_err(|e| internal_err("DB query", e))?;
                Ok(match stats {
                    Some(s) => StatsSummary {
                        block_count: s.block_count,
                        min_height: s.min_height,
                        max_height: s.max_height,
                        latest_timestamp: s.latest_timestamp,
                    },
                    None => StatsSummary {
                        block_count: 0,
                        min_height: 0,
                        max_height: 0,
                        latest_timestamp: 0,
                    },
                })
            })
            .await
        })
        .await
}

/// Fetch the most recent `count` blocks straight from the DB (droplet-local),
/// deriving the tip from `db::max_height`: NO node RPC. The heartbeat's initial
/// timeline uses this so the page renders the historical EKG immediately even
/// when the home node is unreachable, instead of blocking on live stats.
#[server(prefix = "/api", endpoint = "stats_recent_blocks")]
pub async fn fetch_recent_blocks(
    count: u64,
) -> Result<Vec<BlockSummary>, ServerFnError> {
    let count = count.min(MAX_PER_BLOCK_RANGE); // matches fetch_blocks range guard
    let state = state().await?;
    run_db_query(&state.db, move |conn| {
        let tip = super::db::max_height(conn)
            .map_err(|e| internal_err("DB query", e))?
            .unwrap_or(0);
        if tip == 0 {
            return Ok(Vec::new());
        }
        // query_blocks is inclusive on both ends, so subtract count-1 to return
        // exactly `count` blocks (tip-count+1 ..= tip), matching the doc contract.
        let from = tip.saturating_sub(count.saturating_sub(1));
        let rows = super::db::query_blocks(conn, from, tip)
            .map_err(|e| internal_err("DB query", e))?;
        Ok(rows.into_iter().map(BlockSummary::from).collect())
    })
    .await
}

#[server(prefix = "/api", endpoint = "stats_blocks")]
pub async fn fetch_blocks(
    from: u64,
    to: u64,
) -> Result<Vec<BlockSummary>, ServerFnError> {
    if from > to {
        return Err(bad_request("from must not exceed to"));
    }
    // Limit range to prevent DoS via huge queries. Must match the client's
    // per-block mode switch exactly: anything the client will request in
    // per-block mode has to be servable here. See MAX_PER_BLOCK_RANGE.
    if block_range_too_large(from, to) {
        return Err(bad_request(&format!(
            "block range too large: max {MAX_PER_BLOCK_RANGE} blocks"
        )));
    }
    let state = state().await?;
    run_db_query(&state.db, move |conn| {
        let rows = super::db::query_blocks(conn, from, to)
            .map_err(|e| internal_err("DB query", e))?;
        Ok(rows.into_iter().map(BlockSummary::from).collect())
    })
    .await
}

/// Fetch blocks by timestamp range (for custom date ranges).
#[server(prefix = "/api", endpoint = "stats_blocks_by_ts")]
pub async fn fetch_blocks_by_ts(
    from_ts: u64,
    to_ts: u64,
) -> Result<Vec<BlockSummary>, ServerFnError> {
    if from_ts > to_ts {
        return Err(bad_request("from_ts must not exceed to_ts"));
    }
    let state = state().await?;
    run_db_query(&state.db, move |conn| {
        let rows = super::db::query_blocks_by_ts(
            conn,
            from_ts,
            to_ts,
            MAX_PER_BLOCK_RANGE + 1,
        )
        .map_err(|e| internal_err("DB query", e))?;
        // The client only takes this path for windows it estimated at
        // MAX_PER_BLOCK_RANGE blocks or fewer, using span/600. That estimate
        // under-counts whenever blocks came faster than 10 minutes, and nothing
        // stops a direct call asking for the whole chain, so the cap is enforced
        // here rather than trusted from the caller. Fetching one row beyond the
        // cap distinguishes "exactly full" from "truncated".
        if rows.len() as u64 > MAX_PER_BLOCK_RANGE {
            return Err(bad_request(&format!(
                "block range too large: max {MAX_PER_BLOCK_RANGE} blocks"
            )));
        }
        Ok(rows.into_iter().map(BlockSummary::from).collect())
    })
    .await
}

#[server(prefix = "/api", endpoint = "stats_block_detail")]
pub async fn fetch_block_detail(
    height: u64,
) -> Result<Option<BlockDetail>, ServerFnError> {
    let state = state().await?;
    run_db_query(&state.db, move |conn| {
        let row = super::db::query_block_by_height(conn, height)
            .map_err(|e| internal_err("DB query", e))?;
        Ok(row.map(|r| BlockDetail {
            height: r.height,
            hash: r.hash,
            timestamp: r.timestamp,
            tx_count: r.tx_count,
            size: r.size,
            weight: r.weight,
            difficulty: r.difficulty,
            op_return_count: r.op_return_count,
            op_return_bytes: r.op_return_bytes,
            runes_count: r.runes_count,
            runes_bytes: r.runes_bytes,
            data_carrier_count: r.data_carrier_count,
            data_carrier_bytes: r.data_carrier_bytes,
            inscription_count: r.inscription_count,
            inscription_bytes: r.inscription_bytes,
            inscription_envelope_bytes: r.inscription_envelope_bytes,
            version: r.version,
            total_fees: r.total_fees,
            median_fee: r.median_fee,
            median_fee_rate: r.median_fee_rate,
            coinbase_locktime: r.coinbase_locktime,
            coinbase_sequence: r.coinbase_sequence,
            miner: r.miner,
            segwit_spend_count: r.segwit_spend_count,
            taproot_spend_count: r.taproot_spend_count,
        }))
    })
    .await
}

/// Total block data size (bytes) for all blocks below a given height.
/// Used by the chain size chart to calculate the cumulative offset.
#[server(prefix = "/api", endpoint = "stats_cumulative_size")]
pub async fn fetch_cumulative_size(
    below_height: u64,
) -> Result<u64, ServerFnError> {
    let state = state().await?;
    let db = state.db.clone();
    state
        .cumulative_size_cache
        .clone()
        .get_or_compute((false, below_height), || async move {
            run_db_query(&db, move |conn| {
                super::db::query_cumulative_size(conn, below_height)
                    .map_err(|e| internal_err("DB query", e))
            })
            .await
        })
        .await
}

/// Total block data size (bytes) for all blocks before a given timestamp.
/// Used by the chain size overlay for custom date ranges.
#[server(prefix = "/api", endpoint = "stats_cumulative_size_ts")]
pub async fn fetch_cumulative_size_before_ts(
    before_ts: u64,
) -> Result<u64, ServerFnError> {
    let state = state().await?;
    // Normalize sentinel whole-chain timestamps (>= 4e9) onto one shared key
    // that startup/`OnNewBlock` pre-warms.
    let key_ts = if before_ts >= 4_000_000_000 {
        4_000_000_000
    } else {
        before_ts
    };
    let db = state.db.clone();
    state
        .cumulative_size_cache
        .clone()
        .get_or_compute((true, key_ts), || async move {
            run_db_query(&db, move |conn| {
                super::db::query_cumulative_size_before_ts(conn, key_ts)
                    .map_err(|e| internal_err("DB query", e))
            })
            .await
        })
        .await
}

#[server(prefix = "/api", endpoint = "stats_live")]
pub async fn fetch_live_stats() -> Result<LiveStats, ServerFnError> {
    let state = state().await?;

    // No handler-level cache here: the underlying RPCs are cached in
    // BitcoinRpc per method (see rpc_cache.rs) with singleflight dedup
    // and stale-on-error fallback. The price fetch below has its own
    // 60s cache since it hits an external HTTP API, not Core RPC.

    // Get block height + difficulty from the DB (always current from 60s poll).
    // This avoids stale data when getblockchaininfo RPC is slow/fails.
    let db_stats = run_db_query(&state.db, |conn| {
        super::db::query_stats(conn).map_err(|e| internal_err("DB query", e))
    })
    .await?;
    let db_height = db_stats.as_ref().map(|s| s.max_height).unwrap_or(0);
    let db_timestamp =
        db_stats.as_ref().map(|s| s.latest_timestamp).unwrap_or(0);

    // Parallelize RPC calls: all are non-fatal (fall back to defaults).
    // Each returns `(value, is_stale)`; OR the staleness flags together
    // so the response surfaces a single `stale: true` if any RPC fell back
    // to its cached-on-error value.
    let (blockchain_res, mempool_res, hashrate_res, fee_res, hour_fee_res) = tokio::join!(
        state.rpc.get_blockchain_info(),
        state.rpc.get_mempool_info(),
        state.rpc.get_network_hashps(),
        state.rpc.estimate_smart_fee(1),
        state.rpc.estimate_smart_fee(6),
    );

    let mut stale = false;

    // Use RPC blockchain info if available, but override block height with DB
    // (DB is always up-to-date from the poll, RPC might be stale/failed)
    let blockchain = match blockchain_res {
        Ok((info, s)) => {
            stale |= s;
            info
        }
        Err(e) => {
            tracing::warn!("Failed to fetch blockchain info: {e}");
            stale = true;
            super::rpc::BlockchainInfo {
                blocks: db_height,
                chain: "main".to_string(),
                difficulty: 0.0,
                verification_progress: 1.0,
                size_on_disk: 0,
                bestblockhash: String::new(),
                time: db_timestamp,
            }
        }
    };
    // Always use DB height: it's the source of truth (updated by poll)
    let block_height = db_height.max(blockchain.blocks);

    let now_secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let (mempool, mempool_available) = match mempool_res {
        Ok((info, s)) => {
            let observed_at = now_secs.saturating_sub(
                state.rpc.mempool_cache_age_secs().unwrap_or(0),
            );
            state.heartbeat_store.update_node_mempool(Some(
                super::heartbeat_sync::NodeMempoolAggregate {
                    tx_count: info.size,
                    vbytes: info.bytes,
                    observed_at,
                    stale: s,
                },
            ));
            stale |= s;
            (info, true)
        }
        Err(e) => {
            state.heartbeat_store.update_node_mempool(None);
            tracing::warn!("Failed to fetch mempool info: {e}");
            stale = true;
            (
                super::rpc::MempoolInfo {
                    size: 0,
                    bytes: 0,
                    usage: 0,
                    total_fee: 0.0,
                    maxmempool: 300_000_000,
                    mempoolminfee: 0.0,
                },
                false,
            )
        }
    };
    let hashrate = match hashrate_res {
        Ok((h, s)) => {
            stale |= s;
            h
        }
        Err(e) => {
            tracing::warn!("Failed to fetch hashrate: {e}");
            stale = true;
            0.0
        }
    };
    let next_block_fee = match fee_res {
        Ok((f, s)) => {
            stale |= s;
            f
        }
        Err(e) => {
            tracing::warn!("Failed to fetch fee estimate: {e}");
            stale = true;
            0.0
        }
    };
    let hour_fee = match hour_fee_res {
        Ok((f, s)) => {
            stale |= s;
            f
        }
        Err(e) => {
            tracing::warn!("Failed to fetch 6-block fee estimate: {e}");
            stale = true;
            0.0
        }
    };

    // Price via CachedSlot SWR (60s TTL, 5s timeout, stale-on-error) so a
    // mempool.space outage never stalls live stats for 30s or drops price to 0
    // while a previous reading exists.
    let price_usd = match state.rpc.fetch_price_cached_swr().await {
        Ok((price, _stale)) => {
            let usd = price.usd;
            state.price_cache.insert((), price);
            usd
        }
        Err(e) => {
            tracing::warn!("Failed to fetch price: {e}");
            state.price_cache.get(&()).map(|p| p.usd).unwrap_or(0.0)
        }
    };

    const MAX_SUPPLY: f64 = 21_000_000.0;

    let total_supply = super::types::calc_supply(block_height);

    let percent_issued = (total_supply / MAX_SUPPLY) * 100.0;
    let sats_per_dollar = if price_usd > 0.0 {
        (100_000_000.0 / price_usd).round() as u64
    } else {
        0
    };
    let market_cap = price_usd * total_supply;
    let chain_size_gb = blockchain.size_on_disk as f64 / 1_000_000_000.0;
    let utxo_count = state.utxo_count.get(&()).unwrap_or(0);

    Ok(LiveStats {
        blockchain: LiveBlockchain {
            blocks: block_height,
            chain: blockchain.chain,
            difficulty: blockchain.difficulty,
            verification_progress: blockchain.verification_progress,
            size_on_disk: blockchain.size_on_disk,
            bestblockhash: blockchain.bestblockhash,
            time: blockchain.time,
        },
        mempool: LiveMempool {
            size: mempool.size,
            bytes: mempool.bytes,
            usage: mempool.usage,
            total_fee: mempool.total_fee,
            maxmempool: mempool.maxmempool,
            mempoolminfee: mempool.mempoolminfee,
            tx_per_sec: state.heartbeat_store.arrival_rate_tx_per_sec(),
        },
        next_block_fee,
        hour_fee,
        network: LiveNetwork {
            price_usd,
            sats_per_dollar,
            market_cap_usd: market_cap,
            total_supply,
            max_supply: MAX_SUPPLY,
            percent_issued: (percent_issued * 100.0).round() / 100.0,
            utxo_count,
            chain_size_gb: (chain_size_gb * 10.0).round() / 10.0,
            hashrate,
        },
        stale,
        mempool_available,
    })
}

#[server(prefix = "/api", endpoint = "stats_daily_aggregates")]
pub async fn fetch_daily_aggregates(
    from_ts: u64,
    to_ts: u64,
) -> Result<Vec<DailyAggregate>, ServerFnError> {
    if from_ts > to_ts {
        return Err(bad_request("from_ts must not exceed to_ts"));
    }

    let state = state().await?;

    state
        .daily_cache
        .clone()
        .get_or_compute((from_ts, to_ts), || async move {
            run_db_query(&state.db, move |conn| {
                let rows = super::db::query_daily_aggregates_fast(
                    conn, from_ts, to_ts,
                )
                .map_err(|e| internal_err("DB query", e))?;
                Ok(rows.into_iter().map(DailyAggregate::from).collect())
            })
            .await
        })
        .await
}

/// The difficulty retargets inside a window, plus the epoch before it.
///
/// Separate from `stats_daily_aggregates` rather than folded into it because
/// the two have different shapes: a day per row against a retarget per row,
/// roughly one every two weeks. Only the Difficulty Adjustment chart reads it,
/// and only at daily resolution, where the day's mean difficulty cannot
/// recover either the date or the percentage of a retarget.
///
/// Uncached, unlike the daily aggregates. The query is 2.1ms warm and returns
/// at most ~480 rows for the whole chain, so a cache would cost more state
/// than it saves. Revisit if it ever appears in a profile.
#[server(prefix = "/api", endpoint = "stats_retargets")]
pub async fn fetch_retargets(
    from_ts: u64,
    to_ts: u64,
) -> Result<Vec<Retarget>, ServerFnError> {
    if from_ts > to_ts {
        return Err(bad_request("from_ts must not exceed to_ts"));
    }
    let state = state().await?;
    run_db_query(&state.db, move |conn| {
        super::db::query_retargets_for_window(conn, from_ts, to_ts)
            .map_err(|e| internal_err("DB query", e))
    })
    .await
}

#[server(prefix = "/api", endpoint = "stats_signaling")]
pub async fn fetch_signaling(
    bit: u32,
    method: String,
    from: u64,
    to: u64,
) -> Result<(Vec<SignalingBlock>, PeriodStats), ServerFnError> {
    if version_bit_out_of_range(bit) {
        return Err(bad_request(&format!("bit must be 0..={MAX_VERSION_BIT}")));
    }
    if from > to {
        return Err(bad_request("from must not exceed to"));
    }
    if signaling_range_too_large(from, to) {
        return Err(bad_request(&format!(
            "Signaling range too large (max {MAX_SIGNALING_RANGE} blocks)"
        )));
    }
    let state = state().await?;

    // Cache key includes method, bit, and range
    let cache_key = if method == "locktime" {
        format!("locktime:{from}:{to}")
    } else {
        format!("bit:{bit}:{from}:{to}")
    };

    state
        .signaling_blocks_cache
        .clone()
        .get_or_compute(cache_key, || async move {
            let use_locktime = method == "locktime";
            run_db_query(&state.db, move |conn| {
                let blocks = if use_locktime {
                    super::db::query_signaling_locktime(conn, from, to)
                } else {
                    super::db::query_signaling_bit(conn, bit, from, to)
                }
                .map_err(|e| internal_err("DB query", e))?;

                let period_start = (to / 2016) * 2016;
                let period_end = period_start + 2015;
                let period_blocks = if use_locktime {
                    super::db::query_signaling_locktime(
                        conn,
                        period_start,
                        period_end,
                    )
                } else {
                    super::db::query_signaling_bit(
                        conn,
                        bit,
                        period_start,
                        period_end,
                    )
                }
                .map_err(|e| internal_err("DB query", e))?;

                // **One population for both halves, and it is the whole period.**
                //
                // `period_start` is the first block of the 2,016-block signalling
                // period and belongs to that population: it signals or it does
                // not, exactly like the other 2,015. The denominator used to drop
                // it, borrowed from mempool.space's "blocks since adjustment",
                // which is a different quantity, so the card divided 361
                // signalling blocks by 360 mined ones and could read over 100%.
                //
                // Fixing that by dropping the block from the numerator instead was
                // the wrong half: it erased a genuinely signalling block, and the
                // period-history chart on the same page groups by `height / 2016`
                // and counts the full period, so the card and the chart reported
                // different numbers for the same epoch (183/464 against 184/465,
                // measured 2026-09-22). Counting the whole period in both halves
                // makes the card, the chart and the progress bar agree.
                let signaled_count =
                    period_blocks.iter().filter(|b| b.signaled).count() as u64;
                let mined = period_blocks.len() as u64;
                let pct = if mined > 0 {
                    signaled_count as f64 / mined as f64 * 100.0
                } else {
                    0.0
                };

                let signaling_blocks: Vec<SignalingBlock> = blocks
                    .into_iter()
                    .map(|b| SignalingBlock {
                        height: b.height,
                        timestamp: b.timestamp,
                        signaled: b.signaled,
                        miner: b.miner,
                    })
                    .collect();

                let period_stats = PeriodStats {
                    period_start,
                    period_end,
                    total_blocks: mined,
                    signaled_count,
                    signaled_pct: pct,
                };

                Ok((signaling_blocks, period_stats))
            })
            .await
        })
        .await
}

#[server(prefix = "/api", endpoint = "stats_signaling_periods")]
pub async fn fetch_signaling_periods(
    bit: u32,
    method: String,
) -> Result<Vec<SignalingPeriod>, ServerFnError> {
    if version_bit_out_of_range(bit) {
        return Err(bad_request(&format!("bit must be 0..={MAX_VERSION_BIT}")));
    }
    let state = state().await?;

    // Cache key: "bit:4" or "locktime"
    let cache_key = if method == "locktime" {
        "locktime".to_string()
    } else {
        format!("bit:{bit}")
    };

    // Cache stores the DB rows (Vec<db::SignalingPeriod>); we map to the
    // public type only on the way out so cache hits and misses share one
    // storage shape.
    let periods = state
        .signaling_periods_cache
        .clone()
        .get_or_compute(cache_key, || async move {
            let use_locktime = method == "locktime";
            run_db_query(&state.db, move |conn| {
                if use_locktime {
                    super::db::query_signaling_periods_locktime(conn)
                } else {
                    super::db::query_signaling_periods_bit(conn, bit)
                }
                .map_err(|e| internal_err("DB query", e))
            })
            .await
        })
        .await?;

    Ok(periods
        .into_iter()
        .map(|p| SignalingPeriod {
            start_height: p.start_height,
            end_height: p.end_height,
            signaled_count: p.signaled_count,
            total_blocks: p.total_blocks,
            signaled_pct: p.signaled_pct,
        })
        .collect())
}

#[server(prefix = "/api", endpoint = "stats_miner_dominance")]
pub async fn fetch_miner_dominance(
    from: u64,
    to: u64,
) -> Result<Vec<MinerShare>, ServerFnError> {
    if from > to {
        return Err(bad_request("from must not exceed to"));
    }
    let state = state().await?;
    let db = state.db.clone();
    state
        .miner_dominance_cache
        .clone()
        .get_or_compute((false, from, to), || async move {
            tokio::task::spawn_blocking(move || {
                let conn = db.get().map_err(|e| internal_err("DB pool", e))?;
                let rows = super::db::query_miner_dominance(&conn, from, to)
                    .map_err(|e| internal_err("DB query", e))?;
                let total: u64 = rows.iter().map(|r| r.count).sum();
                Ok::<_, ServerFnError>(
                    rows.into_iter()
                        .map(|r| MinerShare {
                            miner: r.miner,
                            count: r.count,
                            percentage: if total > 0 {
                                (r.count as f64 / total as f64 * 100.0 * 100.0)
                                    .round()
                                    / 100.0
                            } else {
                                0.0
                            },
                        })
                        .collect(),
                )
            })
            .await
            .map_err(|e| internal_err("Task join", e))?
        })
        .await
}

#[server(prefix = "/api", endpoint = "stats_miner_dominance_daily")]
pub async fn fetch_miner_dominance_daily(
    from_ts: u64,
    to_ts: u64,
) -> Result<Vec<MinerShare>, ServerFnError> {
    if from_ts > to_ts {
        return Err(bad_request("from_ts must not exceed to_ts"));
    }
    let state = state().await?;
    let ((q_from, q_to), _) =
        canonicalize_logbook_range(&state, from_ts, to_ts).await?;
    let db = state.db.clone();
    state
        .miner_dominance_cache
        .clone()
        .get_or_compute((true, q_from, q_to), || async move {
            tokio::task::spawn_blocking(move || {
                let conn = db.get().map_err(|e| internal_err("DB pool", e))?;
                let rows =
                    super::db::query_miner_dominance_daily(&conn, q_from, q_to)
                        .map_err(|e| internal_err("DB query", e))?;
                let total: u64 = rows.iter().map(|r| r.count).sum();
                Ok::<_, ServerFnError>(
                    rows.into_iter()
                        .map(|r| MinerShare {
                            miner: r.miner,
                            count: r.count,
                            percentage: if total > 0 {
                                (r.count as f64 / total as f64 * 100.0 * 100.0)
                                    .round()
                                    / 100.0
                            } else {
                                0.0
                            },
                        })
                        .collect(),
                )
            })
            .await
            .map_err(|e| internal_err("Task join", e))?
        })
        .await
}

/// The block heights spanned by a date window.
///
/// The mining charts group by pool and by month and so query by height, while
/// the range picker deals in dates. Converting between the two needs the
/// chain, not arithmetic: block intervals have varied from seconds to hours,
/// so counting back from the tip at 600 seconds each drifts by thousands of
/// blocks over a historical window and cannot express a *position* at all.
///
/// `None` means no block falls in the window.
#[server(prefix = "/api", endpoint = "stats_height_range")]
pub async fn fetch_height_range(
    from_ts: u64,
    to_ts: u64,
) -> Result<Option<(u64, u64)>, ServerFnError> {
    if from_ts > to_ts {
        return Err(bad_request("from_ts must not exceed to_ts"));
    }
    let state = state().await?;
    run_db_query(&state.db, move |conn| {
        super::db::query_height_range_for_window(conn, from_ts, to_ts)
            .map_err(|e| internal_err("DB query", e))
    })
    .await
}

/// Empty blocks per calendar month, aggregated in SQL.
///
/// Replaces a per-row query that returned every empty block in range: 89,926
/// rows at ALL, which the client then folded into ~210 monthly bars. Both
/// empty-block charts only ever group, so the rows were never needed.
#[server(prefix = "/api", endpoint = "stats_empty_blocks_monthly")]
pub async fn fetch_empty_blocks_monthly(
    from: u64,
    to: u64,
) -> Result<Vec<HistogramBucket>, ServerFnError> {
    if from > to {
        return Err(bad_request("from must not exceed to"));
    }
    let state = state().await?;
    let db = state.db.clone();
    state
        .empty_blocks_monthly_cache
        .clone()
        .get_or_compute((from, to), || async move {
            tokio::task::spawn_blocking(move || {
                let conn = db.get().map_err(|e| internal_err("DB pool", e))?;
                let rows =
                    super::db::query_empty_blocks_monthly(&conn, from, to)
                        .map_err(|e| internal_err("DB query", e))?;
                Ok::<_, ServerFnError>(
                    rows.into_iter()
                        .map(|(label, count)| HistogramBucket { label, count })
                        .collect(),
                )
            })
            .await
            .map_err(|e| internal_err("Task join", e))?
        })
        .await
}

/// Empty blocks per mining pool, aggregated in SQL, highest first.
#[server(prefix = "/api", endpoint = "stats_empty_blocks_by_pool")]
pub async fn fetch_empty_blocks_by_pool(
    from: u64,
    to: u64,
) -> Result<Vec<HistogramBucket>, ServerFnError> {
    if from > to {
        return Err(bad_request("from must not exceed to"));
    }
    let state = state().await?;
    let db = state.db.clone();
    state
        .empty_blocks_by_pool_cache
        .clone()
        .get_or_compute((from, to), || async move {
            tokio::task::spawn_blocking(move || {
                let conn = db.get().map_err(|e| internal_err("DB pool", e))?;
                let rows =
                    super::db::query_empty_blocks_by_pool(&conn, from, to)
                        .map_err(|e| internal_err("DB query", e))?;
                Ok::<_, ServerFnError>(
                    rows.into_iter()
                        .map(|(label, count)| HistogramBucket { label, count })
                        .collect(),
                )
            })
            .await
            .map_err(|e| internal_err("Task join", e))?
        })
        .await
}

#[server(prefix = "/api", endpoint = "stats_price_history")]
pub async fn fetch_price_history(
    from_ts: u64,
    to_ts: u64,
) -> Result<Vec<PricePoint>, ServerFnError> {
    // Silence unused warnings: range filtering now happens client-side
    let _ = (from_ts, to_ts);

    let state = state().await?;

    // Full dataset cached as a singleton; the from/to args are
    // accepted for API stability but the cache returns the entire
    // set regardless and clients filter as needed.
    state
        .price_history_cache
        .clone()
        .get_or_compute((), || async move {
            let prices = state
                .rpc
                .fetch_price_history_all()
                .await
                .map_err(|e| internal_err("Price history", e))?;
            Ok::<_, ServerFnError>(
                prices
                    .into_iter()
                    .map(|(ts_ms, price)| PricePoint {
                        timestamp_ms: ts_ms,
                        price_usd: price,
                    })
                    .collect(),
            )
        })
        .await
}

#[server(prefix = "/api", endpoint = "stats_block_timestamp")]
pub async fn fetch_block_timestamp(
    height: u64,
) -> Result<Option<u64>, ServerFnError> {
    let state = state().await?;

    // Block timestamps are immutable, cache forever. Conditional cache:
    // only insert positive results so a not-yet-existent height won't
    // cache None (the height may exist later as the chain extends).
    if let Some(ts) = state.block_ts_cache.get(&height) {
        return Ok(Some(ts));
    }
    let result = run_db_query(&state.db, move |conn| {
        super::db::query_block_timestamp(conn, height)
            .map_err(|e| internal_err("DB query", e))
    })
    .await?;
    if let Some(ts) = result {
        state.block_ts_cache.insert(height, ts);
    }
    Ok(result)
}

#[cfg(feature = "ssr")]
async fn cached_daily_prices(
    state: &std::sync::Arc<super::api::StatsState>,
) -> super::daily_prices::PriceTable {
    let db = state.db.clone();
    state
        .daily_price_table_cache
        .clone()
        .get_or_compute((), || async move {
            tokio::task::spawn_blocking(move || {
                db.get()
                    .ok()
                    .and_then(|conn| {
                        super::daily_prices::PriceTable::load(&conn).ok()
                    })
                    .unwrap_or_default()
            })
            .await
            .map_err(|e| internal_err("Task join", e))
        })
        .await
        .unwrap_or_default()
}

/// Compute historical USD output volume by valuing each UTC day's non-coinbase
/// output satoshis at that UTC day's BTC/USD close.
///
/// Uses `local_prices` (`daily_prices`) when populated; falls back to
/// `fallback_prices` with the same carry-forward rule if `daily_prices` is
/// empty. Pre-market days (before `FIRST_MARKET_PRICE_DATE`) contribute `$0`.
#[cfg(feature = "ssr")]
fn compute_historical_usd_volume(
    daily_output_volumes: &[(i64, u64)],
    local_prices: &super::daily_prices::PriceTable,
    fallback_prices: &[PricePoint],
) -> f64 {
    if daily_output_volumes.is_empty() {
        return 0.0;
    }
    if !local_prices.is_empty() {
        let mut total = 0.0f64;
        for &(day, sats) in daily_output_volumes {
            if sats == 0 || day < 0 {
                continue;
            }
            let price =
                local_prices.price_at((day as u64).saturating_mul(86_400));
            if price > 0.0 && price.is_finite() {
                total += (sats as f64 / 100_000_000.0) * price;
            }
        }
        return total;
    }
    if fallback_prices.is_empty() {
        return 0.0;
    }
    let first_market_day = super::daily_prices::date_str_to_day(
        super::daily_prices::FIRST_MARKET_PRICE_DATE,
    )
    .unwrap_or(14_839);
    let mut by_day: std::collections::BTreeMap<i64, f64> =
        std::collections::BTreeMap::new();
    for p in fallback_prices {
        if p.price_usd > 0.0 && p.price_usd.is_finite() {
            let day = ((p.timestamp_ms / 1000) / 86_400) as i64;
            if day >= first_market_day {
                by_day.insert(day, p.price_usd);
            }
        }
    }
    let mut total = 0.0f64;
    for &(day, sats) in daily_output_volumes {
        if sats == 0 || day < first_market_day {
            continue;
        }
        let price = by_day
            .get(&day)
            .copied()
            .or_else(|| by_day.range(..=day).next_back().map(|(_, &p)| p))
            .unwrap_or(0.0);
        if price > 0.0 {
            total += (sats as f64 / 100_000_000.0) * price;
        }
    }
    total
}

/// Assemble [`MiningPriceSummary`] from raw pool block counts, per-UTC-day
/// output volumes, and a daily price lookup table. Shared between
/// [`fetch_mining_price_summary`] and the startup / `OnNewBlock` `ALL`-range
/// pre-warmer so both produce identical values.
#[cfg(feature = "ssr")]
pub(crate) fn assemble_mining_price_summary(
    miners: &[super::db::MinerCount],
    daily_output_volumes: &[(i64, u64)],
    local_prices: &super::daily_prices::PriceTable,
    fallback_prices: &[PricePoint],
    from_ts: u64,
    price_to_ts: u64,
) -> MiningPriceSummary {
    // Mining dominance: fold OCEAN sub-tags into "OCEAN" and exclude "Unknown"
    // from named-pool leadership / pool count, matching `miner-dominance` & `diversity`.
    let total_mined: u64 = miners.iter().map(|m| m.count).sum();
    let mut named_pools: std::collections::HashMap<String, u64> =
        std::collections::HashMap::new();
    for m in miners {
        if m.miner.is_empty() || m.miner == "Unknown" {
            continue;
        }
        let key = if m.miner.starts_with("OCEAN") {
            "OCEAN".to_string()
        } else {
            m.miner.clone()
        };
        *named_pools.entry(key).or_insert(0) += m.count;
    }
    let pool_count = named_pools.len() as u64;
    let (top_name, top_blocks) = named_pools
        .into_iter()
        .max_by_key(|(_, c)| *c)
        .unwrap_or_else(|| ("Unknown".to_string(), 0));
    let top_pct = if total_mined > 0 {
        top_blocks as f64 / total_mined as f64 * 100.0
    } else {
        0.0
    };

    let (price_start, price_end) = if !local_prices.is_empty() {
        (
            local_prices.start_price_for_range(from_ts, price_to_ts),
            local_prices.price_at(price_to_ts),
        )
    } else {
        let from_ms = from_ts.saturating_mul(1000);
        let to_ms = price_to_ts.saturating_mul(1000);
        let p_start = fallback_prices
            .iter()
            .filter(|p| p.timestamp_ms >= from_ms && p.price_usd > 0.0)
            .map(|p| p.price_usd)
            .next()
            .unwrap_or(0.0);
        let p_end = fallback_prices
            .iter()
            .rev()
            .filter(|p| p.timestamp_ms <= to_ms)
            .map(|p| p.price_usd)
            .next()
            .unwrap_or(0.0);
        (p_start, p_end)
    };
    let price_change_pct = if price_start > 0.0 {
        (price_end - price_start) / price_start * 100.0
    } else {
        0.0
    };
    let total_output_value_usd = compute_historical_usd_volume(
        daily_output_volumes,
        local_prices,
        fallback_prices,
    );

    MiningPriceSummary {
        top_pool_name: top_name,
        top_pool_blocks: top_blocks,
        top_pool_pct: top_pct,
        pool_count,
        price_start,
        price_end,
        price_change_pct,
        total_output_value_usd,
    }
}

/// Normalize full-chain `ALL` requests (`from_ts == 0` with `to_ts` at or past
/// the chain tip) onto [`super::api::ALL_RANGE_CACHE_KEY`] (`(0, u64::MAX)`),
/// returning `(cache_and_query_key, safe_price_to_ts)`.
///
/// This bridges the frontend's hour-snapped `(0, now_rounded)` key and the
/// startup/`OnNewBlock` pre-warmer so `ALL` hits RAM in <5 ms instead of
/// running cold 980k-row scans.
#[cfg(feature = "ssr")]
async fn canonicalize_logbook_range(
    state: &super::api::StatsState,
    from_ts: u64,
    to_ts: u64,
) -> Result<((u64, u64), u64), ServerFnError> {
    let now_ts = chrono::Utc::now().timestamp().max(0) as u64;
    if from_ts != 0 {
        let clamped_to = to_ts.min(i64::MAX as u64);
        let price_to = clamped_to.min(now_ts.saturating_add(86_400));
        return Ok(((from_ts, clamped_to), price_to));
    }
    let tip_ts = if let Some(summary) = state.stats_summary_cache.get(&()) {
        summary.latest_timestamp
    } else {
        let db = state.db.clone();
        tokio::task::spawn_blocking(move || {
            let conn = db.get().map_err(|e| internal_err("DB pool", e))?;
            super::db::latest_block_timestamp(&conn)
                .map_err(|e| internal_err("DB query", e))
        })
        .await
        .map_err(|e| internal_err("Task join", e))??
        .unwrap_or(0)
    };
    if to_ts == u64::MAX || (tip_ts > 0 && to_ts >= tip_ts) {
        Ok((super::api::ALL_RANGE_CACHE_KEY, tip_ts.max(now_ts)))
    } else {
        let clamped_to = to_ts.min(i64::MAX as u64);
        Ok(((from_ts, clamped_to), clamped_to))
    }
}

#[server(prefix = "/api", endpoint = "mining_price_summary")]
pub async fn fetch_mining_price_summary(
    from_ts: u64,
    to_ts: u64,
) -> Result<MiningPriceSummary, ServerFnError> {
    if from_ts > to_ts {
        return Err(bad_request("from_ts must not exceed to_ts"));
    }
    let state = state().await?;
    let ((q_from, q_to), price_to_ts) =
        canonicalize_logbook_range(&state, from_ts, to_ts).await?;
    let state_for_compute = std::sync::Arc::clone(&state);

    state
        .mining_price_cache
        .clone()
        .get_or_compute((q_from, q_to), || async move {
            let db = state_for_compute.db.clone();
            let (miners, daily_vols) = tokio::task::spawn_blocking(move || {
                let conn = db.get().map_err(|e| internal_err("DB pool", e))?;
                let miners =
                    super::db::query_miner_dominance_daily(&conn, q_from, q_to)
                        .map_err(|e| internal_err("DB query", e))?;
                let daily_vols =
                    super::db::query_daily_output_volumes(&conn, q_from, q_to)
                        .map_err(|e| internal_err("DB query", e))?;
                Ok::<_, ServerFnError>((miners, daily_vols))
            })
            .await
            .map_err(|e| internal_err("Task join", e))??;

            // Price context: use cached local `daily_prices` (starting at earliest
            // recorded market price ~$0.07 for pre-2010 ranges like ALL), falling
            // back to `fetch_price_history` only if empty.
            let local_prices = cached_daily_prices(&state_for_compute).await;
            let fallback_prices = if local_prices.is_empty() {
                fetch_price_history(0, 4_000_000_000)
                    .await
                    .unwrap_or_default()
            } else {
                Vec::new()
            };

            Ok::<_, ServerFnError>(assemble_mining_price_summary(
                &miners,
                &daily_vols,
                &local_prices,
                &fallback_prices,
                q_from,
                price_to_ts,
            ))
        })
        .await
}

/// Fetch block fullness histogram (10 buckets) for a timestamp range.
/// Computed server-side so ALL range works without sending 940k rows.
#[server(prefix = "/api", endpoint = "fullness_histogram")]
pub async fn fetch_fullness_histogram(
    from_ts: u64,
    to_ts: u64,
) -> Result<Vec<HistogramBucket>, ServerFnError> {
    if from_ts > to_ts {
        return Err(bad_request("from_ts must not exceed to_ts"));
    }
    let state = state().await?;
    let ((q_from, q_to), _) =
        canonicalize_logbook_range(&state, from_ts, to_ts).await?;
    let db = state.db.clone();
    state
        .fullness_histogram_cache
        .clone()
        .get_or_compute((q_from, q_to), || async move {
            tokio::task::spawn_blocking(move || {
                let conn = db.get().map_err(|e| internal_err("DB pool", e))?;
                let buckets =
                    super::db::query_fullness_histogram(&conn, q_from, q_to)
                        .map_err(|e| internal_err("DB query", e))?;
                Ok::<_, ServerFnError>(
                    buckets
                        .into_iter()
                        .map(|(label, count)| HistogramBucket { label, count })
                        .collect(),
                )
            })
            .await
            .map_err(|e| internal_err("Task join", e))?
        })
        .await
}

/// Fetch block time distribution histogram (61 buckets) for a timestamp range.
#[server(prefix = "/api", endpoint = "block_time_histogram")]
pub async fn fetch_block_time_histogram(
    from_ts: u64,
    to_ts: u64,
) -> Result<Vec<HistogramBucket>, ServerFnError> {
    if from_ts > to_ts {
        return Err(bad_request("from_ts must not exceed to_ts"));
    }
    let state = state().await?;
    let ((q_from, q_to), _) =
        canonicalize_logbook_range(&state, from_ts, to_ts).await?;
    let db = state.db.clone();
    state
        .time_histogram_cache
        .clone()
        .get_or_compute((q_from, q_to), || async move {
            tokio::task::spawn_blocking(move || {
                let conn = db.get().map_err(|e| internal_err("DB pool", e))?;
                let buckets =
                    super::db::query_block_time_histogram(&conn, q_from, q_to)
                        .map_err(|e| internal_err("DB query", e))?;
                Ok::<_, ServerFnError>(
                    buckets
                        .into_iter()
                        .map(|(label, count)| HistogramBucket { label, count })
                        .collect(),
                )
            })
            .await
            .map_err(|e| internal_err("Task join", e))?
        })
        .await
}

/// Documented pre-exchange BTC/USD prices, oldest first, used only when the
/// blockchain.info series has no point within two days of the target date.
/// Keys are zero-padded `YYYY-MM` (or bare `YYYY`) so lexicographic order is
/// chronological.
#[cfg(feature = "ssr")]
const EARLY_PRICES: &[(&str, f64)] = &[
    ("2009", 0.0),      // no market price
    ("2010-01", 0.0),   // no market
    ("2010-03", 0.003), // early BitcoinMarket.com trades
    ("2010-05", 0.004), // Pizza Day era (~$0.0041)
    ("2010-07", 0.05),  // Mt. Gox opens
    ("2010-08", 0.06),
    ("2010-10", 0.10),
    ("2010-11", 0.25), // brief spike
    ("2010-12", 0.25),
    ("2011-01", 0.30),
    ("2011-02", 1.00), // BTC reaches $1
];

/// Most recent entry in [`EARLY_PRICES`] at or before `year`-`month`, or 0.0
/// (rendered as "unavailable") for any month past the table's last entry.
///
/// The bound is the important part. This is a fallback for when the price
/// series has no point near the target date, and the series covers 2010-07-19
/// onward, so the table is the only source only for dates before that. But the
/// fallback also fires for *every* date when the price fetch fails outright,
/// and an unbounded carry-forward then reports the table's last entry, $1.00
/// from February 2011, as the price of a 2026 date. That is worse than
/// reporting nothing: the Almanac shows an em-dash and hides market cap for
/// 0.0, so "unknown" is representable and honest, whereas "$1" reads as a real
/// figure and is off by orders of magnitude.
///
/// So carry-forward is deliberately confined to the era the table documents.
/// Filling months after it would mean publishing a guess, and 2011 alone moved
/// far enough that the February figure does not describe the rest of it.
#[cfg(feature = "ssr")]
pub(crate) fn early_price_for(year: u32, month: u32) -> f64 {
    let year_month = format!("{}-{:02}", year, month);
    let Some((last_documented, _)) = EARLY_PRICES.last() else {
        return 0.0;
    };
    if year_month.as_str() > *last_documented {
        return 0.0;
    }
    EARLY_PRICES
        .iter()
        .rfind(|(prefix, _)| *prefix <= year_month.as_str())
        .map(|(_, price)| *price)
        .unwrap_or(0.0)
}

/// USD price for a date: the nearest series point within two days, else the
/// documented early-price table.
///
/// **A zero from the series is treated as absent, and that distinction is the
/// whole point.** The blockchain.info series carries entries with
/// `price_usd: 0.0` for dates before a liquid market existed, so `Some(0.0)`
/// means "the series covers this date and had nothing to report", not "the
/// price was zero". Accepting it as a value short-circuits the early-price
/// table for exactly the window that table exists to serve: Pizza Day
/// rendered as unavailable while the table held $0.004 for 2010-05.
///
/// An earlier version of this claimed the series "has no data" before 2011.
/// It has rows; their values are zero. Absent and zero are different, and
/// conflating them is what broke the headline case of the fix that introduced
/// the table lookup.
#[cfg(feature = "ssr")]
fn resolve_price_usd(
    prices: &[PricePoint],
    target_ms: u64,
    year: u32,
    month: u32,
) -> f64 {
    let two_days_ms = 2 * 86_400 * 1000;
    let nearest = prices
        .iter()
        .filter(|p| {
            p.timestamp_ms >= target_ms.saturating_sub(two_days_ms)
                && p.timestamp_ms <= target_ms + two_days_ms
        })
        .min_by_key(|p| {
            (p.timestamp_ms as i64 - target_ms as i64).unsigned_abs()
        })
        .map(|p| p.price_usd)
        .filter(|p| *p > 0.0);

    match nearest {
        Some(p) => p,
        None => early_price_for(year, month),
    }
}

#[server(prefix = "/api", endpoint = "on_this_day")]
pub async fn fetch_on_this_day(
    month: u32,
    day: u32,
) -> Result<OnThisDayData, ServerFnError> {
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return Err(bad_request("month must be 1..=12 and day 1..=31"));
    }
    let state = state().await?;
    state
        .on_this_day_cache
        .clone()
        .get_or_compute((month, day), || async move {
            let month_day = format!("{:02}-{:02}", month, day);
            let db = state.db.clone();
            let md_query = month_day.clone();
            let (rows, notables_by_year) =
                tokio::task::spawn_blocking(move || {
                    let conn =
                        db.get().map_err(|e| internal_err("DB pool", e))?;
                    let rows = super::db::query_on_this_day(&conn, &md_query)
                        .map_err(|e| internal_err("DB query", e))?;
                    let mut by_year: std::collections::HashMap<
                        u32,
                        Vec<AlmanacNotableTx>,
                    > = std::collections::HashMap::with_capacity(rows.len());
                    for row in &rows {
                        let year = row.0;
                        let first_block = row.10;
                        let last_block = row.11;
                        if let Ok(txs) = super::db::query_almanac_notable_txs(
                            &conn,
                            first_block,
                            last_block,
                            3,
                        ) {
                            if !txs.is_empty() {
                                by_year.insert(year, txs);
                            }
                        }
                    }
                    Ok::<_, ServerFnError>((rows, by_year))
                })
                .await
                .map_err(|e| internal_err("Task join", e))??;

            // Prefer cached local deterministic `daily_prices` (instant & offline-proof),
            // falling back to `fetch_price_history` / early-2010 table when needed.
            let local_prices = cached_daily_prices(&state).await;
            let prices = if local_prices.is_empty() {
                fetch_price_history(0, 4_000_000_000)
                    .await
                    .unwrap_or_default()
            } else {
                Vec::new()
            };

            let years: Vec<OnThisDayYear> = rows
                .into_iter()
                .map(
                    |(
                        year,
                        block_count,
                        total_tx,
                        total_fees,
                        avg_size,
                        avg_weight,
                        inscriptions,
                        runes,
                        segwit_txs,
                        taproot_outputs,
                        first_block,
                        last_block,
                        counterparty,
                        stamps,
                    )| {
                        // Closest price for this date: local daily_prices first, then
                        // early-2010 / external fallback.
                        let price_usd = chrono::NaiveDate::from_ymd_opt(
                            year as i32,
                            month,
                            day,
                        )
                        .and_then(|d| d.and_hms_opt(12, 0, 0))
                        .map(|dt| {
                            let ts = dt.and_utc().timestamp() as u64;
                            let local_p = local_prices.price_at(ts);
                            if local_p > 0.0 {
                                local_p
                            } else {
                                resolve_price_usd(
                                    &prices,
                                    ts * 1000,
                                    year,
                                    month,
                                )
                            }
                        })
                        .unwrap_or(0.0);

                        // Collect events for this date AND year
                        let mut events = Vec::new();
                        // Events come from the Archives, which is the one curated
                        // list of Bitcoin history this site keeps. There used to be a
                        // second list inline here with 31 entries, and the two had
                        // drifted: half the Archives entries had no Almanac
                        // counterpart, so their date link landed on a page with year
                        // cards and no event row, and the three events both lists did
                        // hold carried different dates. An entry appears here only if
                        // it has `short_context`, because the full description does
                        // not fit this layout, and only if `almanac` is set, which is
                        // how the three entries that would restate a same-day sibling
                        // stay on their Archives card without printing a second row
                        // about the same subject here.
                        for entry in super::hall_of_fame_data::HALL_OF_FAME {
                            let Some(context) = entry.short_context else {
                                continue;
                            };
                            if !entry.almanac {
                                continue;
                            }
                            // date is "YYYY-MM-DD"; compare the tail to "MM-DD" and
                            // the head to the year being rendered.
                            let matches = entry.date.len() == 10
                                && entry.date[5..] == month_day
                                && entry.date[..4].parse::<u32>() == Ok(year);
                            if matches {
                                events.push(NotableEvent {
                                    title: entry.title.to_string(),
                                    context: context.to_string(),
                                    block: entry.block,
                                    txid: entry.txid.map(str::to_string),
                                });
                            }
                        }

                        let segwit_pct = if total_tx > block_count {
                            segwit_txs as f64 / (total_tx - block_count) as f64
                                * 100.0
                        } else {
                            0.0
                        };

                        let avg_weight_util = avg_weight / 4_000_000.0 * 100.0;
                        let notable_txs = notables_by_year
                            .get(&year)
                            .cloned()
                            .unwrap_or_default();

                        OnThisDayYear {
                            year,
                            block_count,
                            total_tx,
                            total_fees,
                            avg_block_size: avg_size,
                            avg_weight_util,
                            total_inscriptions: inscriptions,
                            total_runes: runes,
                            total_counterparty: counterparty,
                            total_stamps: stamps,
                            segwit_pct,
                            taproot_outputs,
                            price_usd,
                            events,
                            notable_txs,
                            first_block,
                            last_block,
                        }
                    },
                )
                .collect();

            Ok::<_, ServerFnError>(OnThisDayData { month, day, years })
        })
        .await
}

#[server(prefix = "/api", endpoint = "range_summary")]
pub async fn fetch_range_summary(
    from_ts: u64,
    to_ts: u64,
) -> Result<RangeSummary, ServerFnError> {
    if from_ts > to_ts {
        return Err(bad_request("from_ts must not exceed to_ts"));
    }

    let state = state().await?;
    let ((q_from, q_to), _) =
        canonicalize_logbook_range(&state, from_ts, to_ts).await?;
    let db = state.db.clone();

    state
        .range_summary_cache
        .clone()
        .get_or_compute((q_from, q_to), || async move {
            tokio::task::spawn_blocking(move || {
                let conn = db.get().map_err(|e| internal_err("DB pool", e))?;
                super::db::query_range_summary(&conn, q_from, q_to)
                    .map_err(|e| internal_err("DB query", e))
            })
            .await
            .map_err(|e| internal_err("Task join", e))?
        })
        .await
}

#[server(prefix = "/api", endpoint = "extremes")]
pub async fn fetch_extremes(
    from_ts: u64,
    to_ts: u64,
) -> Result<ExtremesData, ServerFnError> {
    if from_ts > to_ts {
        return Err(bad_request("from_ts must not exceed to_ts"));
    }

    let state = state().await?;
    let ((q_from, q_to), _) =
        canonicalize_logbook_range(&state, from_ts, to_ts).await?;
    let db = state.db.clone();

    state
        .extremes_cache
        .clone()
        .get_or_compute((q_from, q_to), || async move {
            tokio::task::spawn_blocking(move || {
                let conn = db.get().map_err(|e| internal_err("DB pool", e))?;
                super::db::query_extremes_with_heights(&conn, q_from, q_to)
                    .map_err(|e| internal_err("DB query", e))
            })
            .await
            .map_err(|e| internal_err("Task join", e))?
        })
        .await
}

#[server(prefix = "/api", endpoint = "empty_blocks")]
pub async fn fetch_empty_blocks(
    from_ts: u64,
    to_ts: u64,
    limit: u64,
) -> Result<Vec<EmptyBlockEntry>, ServerFnError> {
    if from_ts > to_ts {
        return Err(bad_request("from_ts must not exceed to_ts"));
    }
    if from_ts > i64::MAX as u64 {
        return Ok(Vec::new());
    }
    let cap = limit.clamp(1, 200);
    let safe_to = to_ts.min(i64::MAX as u64);
    let state = state().await?;
    let db = state.db.clone();
    tokio::task::spawn_blocking(move || {
        let conn = db.get().map_err(|e| internal_err("DB pool", e))?;
        super::db::query_empty_blocks_in_range(&conn, from_ts, safe_to, cap)
            .map_err(|e| internal_err("DB query", e))
    })
    .await
    .map_err(|e| internal_err("Task join", e))?
}

// ═══════════════════════════════════════════════════════════════════════════
// Notable Transactions (Whale Watch) server functions
// ═══════════════════════════════════════════════════════════════════════════

#[server(prefix = "/api", endpoint = "notable_txs")]
pub async fn fetch_notable_txs(
    filter: NotableTxFilter,
    limit: u64,
    offset: u64,
) -> Result<NotableTxPage, ServerFnError> {
    // Cap limit to prevent abuse
    let limit = limit.min(500);
    let state = state().await?;
    let db = state.db.clone();

    let norm_txid_prefix = filter
        .txid_prefix
        .as_deref()
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| {
            (4..=64).contains(&s.len())
                && s.bytes().all(|b| b.is_ascii_hexdigit())
        });

    let norm_notable_type = filter
        .notable_type
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("all"))
        .map(str::to_string);

    let norm_template_hash = filter
        .template_hash
        .as_deref()
        .map(|s| s.trim().trim_start_matches('#').to_ascii_lowercase())
        .filter(|s| {
            (8..=32).contains(&s.len())
                && s.bytes().all(|b| b.is_ascii_hexdigit())
        });

    let db_filter = super::db::NotableFilter {
        notable_type: norm_notable_type,
        since: filter.since.filter(|&s| s > 0),
        until: filter.until,
        min_value_usd: filter.min_value_usd,
        confirmed_only: filter.confirmed_only,
        unconfirmed_only: filter.unconfirmed_only,
        txid_prefix: norm_txid_prefix,
        block_height: filter.block_height,
        template_hash: norm_template_hash,
    };

    // On plain ALL-time browsing/pagination (including `Confirmed` status,
    // which otherwise scans all 4.56M confirmed rows on idx_notable_confirmed_height
    // taking ~6.5s on Consolidations!), reuse the pre-warmed `notable_stats_cache(0)`
    // count in O(1), subtracting the tiny (<0.2ms) `confirmed_height IS NULL`
    // unconfirmed count when `confirmed_only` is active.
    let is_plain_all_browse = db_filter.since.is_none()
        && db_filter.until.is_none()
        && db_filter.min_value_usd.is_none()
        && !db_filter.unconfirmed_only
        && db_filter.txid_prefix.is_none()
        && db_filter.block_height.is_none()
        && db_filter.template_hash.is_none();
    let cached_all_total = if is_plain_all_browse {
        state.notable_stats_cache.get(&0).and_then(|stats| {
            match db_filter.notable_type.as_deref() {
                None => Some(stats.total_count),
                Some(
                    slug @ ("whale" | "fee_outlier" | "consolidation"
                    | "fan_out" | "large_inscription" | "op_return_msg"
                    | "dormant_coin" | "non_standard" | "quantum_safe"
                    | "tapscript_vm"),
                ) => Some(
                    stats
                        .by_type
                        .iter()
                        .find(|(s, _, _)| s == slug)
                        .map(|(_, c, _)| *c)
                        .unwrap_or(0),
                ),
                Some(_) => None,
            }
        })
    } else {
        None
    };

    let (rows, total) = tokio::task::spawn_blocking(move || {
        let conn = db.get().map_err(|e| internal_err("DB pool", e))?;
        let rows =
            super::db::query_notable_txs(&conn, &db_filter, limit, offset)
                .map_err(|e| internal_err("DB query", e))?;
        let total = match cached_all_total {
            Some(all_total) if !db_filter.confirmed_only => all_total,
            Some(all_total) => {
                // `confirmed = all - unconfirmed`. Counting `confirmed_height IS NULL`
                // hits `idx_notable_confirmed_height (confirmed_height=?)` in <0.2ms
                // instead of scanning 4.56M confirmed rows (6.5s).
                let unconf_filter = super::db::NotableFilter {
                    notable_type: db_filter.notable_type.clone(),
                    since: None,
                    until: None,
                    min_value_usd: None,
                    confirmed_only: false,
                    unconfirmed_only: true,
                    txid_prefix: None,
                    block_height: None,
                    template_hash: None,
                };
                let unconf =
                    super::db::count_notable_txs(&conn, &unconf_filter)
                        .map_err(|e| internal_err("DB count", e))?;
                all_total.saturating_sub(unconf)
            }
            None => super::db::count_notable_txs(&conn, &db_filter)
                .map_err(|e| internal_err("DB count", e))?,
        };
        Ok::<_, ServerFnError>((rows, total))
    })
    .await
    .map_err(|e| internal_err("Task join", e))??;

    let mut items: Vec<NotableTxInfo> =
        rows.into_iter().map(NotableTxInfo::from).collect();
    if let Ok(reg) = state.template_registry.read() {
        for item in &mut items {
            reg.hydrate_notable_info(item);
        }
    }

    Ok(NotableTxPage {
        items,
        total,
        offset,
        limit,
    })
}

#[server(prefix = "/api", endpoint = "notable_stats")]
pub async fn fetch_notable_stats(
    since: u64,
) -> Result<NotableStatsInfo, ServerFnError> {
    let state = state().await?;
    // Bucket non-zero sliding windows to 60s so concurrent visitors share one
    // cached scan; `since == 0` (ALL) stays exact and is pre-warmed at startup.
    let key = if since == 0 { 0 } else { since - (since % 60) };
    let db = state.db.clone();
    state
        .notable_stats_cache
        .clone()
        .get_or_compute(key, || async move {
            tokio::task::spawn_blocking(move || {
                let conn = db.get().map_err(|e| internal_err("DB pool", e))?;
                let stats = super::db::query_notable_stats(&conn, key)
                    .map_err(|e| internal_err("DB query", e))?;
                Ok::<_, ServerFnError>(NotableStatsInfo {
                    total_count: stats.total_count,
                    total_value_usd: stats.total_value_usd,
                    by_type: stats.by_type,
                    top_value_usd: stats.top_value_usd,
                    top_txid: stats.top_txid,
                })
            })
            .await
            .map_err(|e| internal_err("Task join", e))?
        })
        .await
}

/// Fetch top N notable txs in a time window (leaderboard), optionally filtered
/// by category and confirmation status.
#[server(prefix = "/api", endpoint = "notable_top")]
pub async fn fetch_notable_top(
    since: u64,
    limit: u64,
    notable_type: Option<String>,
    confirmed_only: Option<bool>,
    unconfirmed_only: Option<bool>,
) -> Result<Vec<NotableTxInfo>, ServerFnError> {
    let limit = limit.min(50);
    let conf_only = confirmed_only.unwrap_or(false);
    let unconf_only = unconfirmed_only.unwrap_or(false);
    let norm_type = notable_type
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty() && *s != "all")
        .map(str::to_string);

    // Prevent crafted ancient `since` values from triggering multi-million-row
    // sorts on non-indexed categories. `whale`, `dormant_coin` (indexed by
    // `idx_notable_dormant_age`), `quantum_safe` (`idx_notable_flag_quantum_safe`),
    // and `tapscript_vm` (`idx_notable_flag_tapscript_vm`) support all-time
    // leaderboards cleanly.
    if let Some(ref t) = norm_type {
        if t != "whale"
            && t != "dormant_coin"
            && t != "quantum_safe"
            && t != "tapscript_vm"
            && !unconf_only
        {
            let now = chrono::Utc::now().timestamp().max(0) as u64;
            let min_allowed = now.saturating_sub(35 * 86_400);
            if since == 0 || since < min_allowed {
                return Ok(Vec::new());
            }
        }
    }

    let state = state().await?;
    let db = state.db.clone();
    let rows = tokio::task::spawn_blocking(move || {
        let conn = db.get().map_err(|e| internal_err("DB pool", e))?;
        super::db::query_notable_top(
            &conn,
            since,
            limit,
            norm_type.as_deref(),
            conf_only,
            unconf_only,
        )
        .map_err(|e| internal_err("DB query", e))
    })
    .await
    .map_err(|e| internal_err("Task join", e))??;
    let mut items: Vec<NotableTxInfo> =
        rows.into_iter().map(NotableTxInfo::from).collect();
    if let Ok(reg) = state.template_registry.read() {
        for item in &mut items {
            reg.hydrate_notable_info(item);
        }
    }
    Ok(items)
}

/// Paginated distinct structural script templates for The Lookout Unique Templates view.
#[server(prefix = "/api", endpoint = "script_templates")]
pub async fn fetch_script_templates(
    notable_type: Option<String>,
    sort: Option<String>,
    limit: u64,
    offset: u64,
) -> Result<ScriptTemplatePage, ServerFnError> {
    let limit = limit.clamp(1, 200);
    let norm_type = notable_type
        .as_deref()
        .map(str::trim)
        .filter(|s| *s == "quantum_safe" || *s == "tapscript_vm")
        .map(str::to_string);
    let norm_sort = match sort.as_deref().map(str::trim) {
        Some("rarest") => "rarest".to_string(),
        Some("most_seen") => "most_seen".to_string(),
        Some("recent") => "recent".to_string(),
        _ => "newest".to_string(),
    };
    let state = state().await?;
    let ready = state
        .template_registry
        .read()
        .map(|r| r.is_ready())
        .unwrap_or(false);
    let db = state.db.clone();
    let (items, total, total_sightings) =
        tokio::task::spawn_blocking(move || {
            let conn = db.get().map_err(|e| internal_err("DB pool", e))?;
            super::db::query_script_templates(
                &conn,
                norm_type.as_deref(),
                &norm_sort,
                limit,
                offset,
            )
            .map_err(|e| internal_err("DB query", e))
        })
        .await
        .map_err(|e| internal_err("Task join", e))??;

    Ok(ScriptTemplatePage {
        items,
        total,
        total_sightings,
        ready,
    })
}

/// Fetch one structural script template summary by exact 32-char hash or 8..=31-char prefix.
#[server(prefix = "/api", endpoint = "script_template_detail")]
pub async fn fetch_script_template_detail(
    template_hash: String,
) -> Result<Option<ScriptTemplateInfo>, ServerFnError> {
    let state = state().await?;
    if let Ok(reg) = state.template_registry.read() {
        if let Some(full) = reg.resolve_prefix(&template_hash) {
            if let Some(info) = reg.get(&full) {
                return Ok(Some(info));
            }
        }
    }
    let db = state.db.clone();
    tokio::task::spawn_blocking(move || {
        let conn = db.get().map_err(|e| internal_err("DB pool", e))?;
        let Some(full) =
            super::db::resolve_script_template_prefix(&conn, &template_hash)
                .map_err(|e| internal_err("DB query", e))?
        else {
            return Ok::<_, ServerFnError>(None);
        };
        super::db::query_script_template_by_hash(&conn, &full)
            .map_err(|e| internal_err("DB query", e))
    })
    .await
    .map_err(|e| internal_err("Task join", e))?
}

/// Fast count of observed script-level post-quantum spends (`TxFlags::QUANTUM_SAFE`)
/// for the Post-Quantum page cross-link to The Lookout.
#[server(prefix = "/api", endpoint = "quantum_safe_count")]
pub async fn fetch_quantum_safe_count() -> Result<u64, ServerFnError> {
    let state = state().await?;
    let db = state.db.clone();
    state
        .quantum_safe_count_cache
        .clone()
        .get_or_compute((), || async move {
            tokio::task::spawn_blocking(move || {
                let conn = db.get().map_err(|e| internal_err("DB pool", e))?;
                super::db::count_quantum_safe_notables(&conn)
                    .map_err(|e| internal_err("DB query", e))
            })
            .await
            .map_err(|e| internal_err("Task join", e))?
        })
        .await
}

// ═══════════════════════════════════════════════════════════════════════════
// Sweep 16 Extended Stats & Merged Mining server functions
// ═══════════════════════════════════════════════════════════════════════════

/// Fetch Sweep 16 extended block analytics (UTXO stock deltas, CoinJoin,
/// timelocks, witness split, sub-1 sat/vB, unclaimed rewards).
///
/// When `daily == true`, `from_bound` and `to_bound` are Unix timestamps;
/// when `daily == false`, they are contiguous block heights (capped at
/// `MAX_PER_BLOCK_RANGE`) so midnight timestamp inversions never omit deltas.
#[server(prefix = "/api", endpoint = "extended_series")]
pub async fn fetch_extended_series(
    from_bound: u64,
    to_bound: u64,
    daily: bool,
) -> Result<ExtendedSeriesData, ServerFnError> {
    if from_bound > to_bound {
        return Err(bad_request("from_bound must not exceed to_bound"));
    }
    if !daily && super::types::block_range_too_large(from_bound, to_bound) {
        return Err(bad_request(&format!(
            "block range too large: max {} blocks",
            super::types::MAX_PER_BLOCK_RANGE
        )));
    }
    let state = state().await?;
    let db = state.db.clone();
    state
        .extended_series_cache
        .clone()
        .get_or_compute((from_bound, to_bound, daily), || async move {
            tokio::task::spawn_blocking(move || {
                let conn = db.get().map_err(|e| internal_err("DB pool", e))?;
                super::db::ensure_daily_extended_stats_populated(&conn)
                    .map_err(|e| internal_err("DB rollup", e))?;
                if daily {
                    super::db::query_extended_series_daily(
                        &conn, from_bound, to_bound,
                    )
                } else {
                    super::db::query_extended_series_blocks(
                        &conn, from_bound, to_bound,
                    )
                }
                .map_err(|e| internal_err("DB query", e))
            })
            .await
            .map_err(|e| internal_err("Task join", e))?
        })
        .await
}

/// Fetch merged-mining commitment counts (Rootstock, CoreDAO, exSat, Hathor,
/// Syscoin) from coinbase `OP_RETURN` outputs.
///
/// When `daily == true`, `from_bound`/`to_bound` are Unix timestamps; when
/// `daily == false`, they are contiguous block heights.
#[server(prefix = "/api", endpoint = "merged_mining_series")]
pub async fn fetch_merged_mining_series(
    from_bound: u64,
    to_bound: u64,
    daily: bool,
) -> Result<MergedMiningSeriesData, ServerFnError> {
    if from_bound > to_bound {
        return Err(bad_request("from_bound must not exceed to_bound"));
    }
    if !daily && super::types::block_range_too_large(from_bound, to_bound) {
        return Err(bad_request(&format!(
            "block range too large: max {} blocks",
            super::types::MAX_PER_BLOCK_RANGE
        )));
    }
    let state = state().await?;
    let db = state.db.clone();
    state
        .merged_mining_cache
        .clone()
        .get_or_compute((from_bound, to_bound, daily), || async move {
            tokio::task::spawn_blocking(move || {
                let conn = db.get().map_err(|e| internal_err("DB pool", e))?;
                if daily {
                    super::db::ensure_daily_extended_stats_populated(&conn)
                        .map_err(|e| internal_err("DB rollup", e))?;
                    super::db::query_merged_mining_series_daily(
                        &conn, from_bound, to_bound,
                    )
                } else {
                    super::db::query_merged_mining_series_blocks(
                        &conn, from_bound, to_bound,
                    )
                }
                .map_err(|e| internal_err("DB query", e))
            })
            .await
            .map_err(|e| internal_err("Task join", e))?
        })
        .await
}

// ═══════════════════════════════════════════════════════════════════════════
// Horizon (BIP version-bit scanner & soft-fork activation history)
// ═══════════════════════════════════════════════════════════════════════════

/// Scan all BIP-9 version bits across the current 2,016-block retarget window.
#[server(prefix = "/api", endpoint = "horizon_bit_scan")]
pub async fn fetch_horizon_bit_scan() -> Result<HorizonBitScan, ServerFnError> {
    let state = state().await?;
    let db = state.db.clone();
    state
        .horizon_bit_scan_cache
        .clone()
        .get_or_compute((), || async move {
            tokio::task::spawn_blocking(move || {
                let conn = db.get().map_err(|e| internal_err("DB pool", e))?;
                super::db::query_horizon_bit_scan(&conn)
                    .map_err(|e| internal_err("DB query", e))
            })
            .await
            .map_err(|e| internal_err("Task join", e))?
        })
        .await
}

/// Reconstruct historical soft-fork and failed-proposal activation curves
/// directly from stored `blocks` rows.
#[server(prefix = "/api", endpoint = "horizon_activation_curves")]
pub async fn fetch_horizon_activation_curves(
) -> Result<Vec<HorizonActivationCurve>, ServerFnError> {
    let state = state().await?;
    let db = state.db.clone();
    state
        .horizon_history_cache
        .clone()
        .get_or_compute((), || async move {
            tokio::task::spawn_blocking(move || {
                let conn = db.get().map_err(|e| internal_err("DB pool", e))?;
                super::db::query_horizon_activation_curves(&conn)
                    .map_err(|e| internal_err("DB query", e))
            })
            .await
            .map_err(|e| internal_err("Task join", e))?
        })
        .await
}

/// Fetch older confirmed blocks strictly below `before_height` (descending)
/// for lazy-loading horizontal scroll in the `/observatory` Readings block strip.
#[server(prefix = "/api", endpoint = "readings_blocks_before")]
pub async fn fetch_readings_blocks_before(
    before_height: u64,
    limit: u32,
) -> Result<Vec<ReadingsBlock>, ServerFnError> {
    let state = state().await?;
    run_db_query(&state.db, move |conn| {
        super::db::query_readings_blocks_before(conn, before_height, limit)
            .map_err(|e| internal_err("DB query", e))
    })
    .await
}

/// Fetch the unified snapshot for `/observatory` (Readings): recent 12 blocks,
/// epoch anchor timestamps, rolling 24h chain metrics, live key-exposed UTXO
/// stock, recent high-signal notables, Horizon summary, and today's Almanac
/// counts. Cached for 30s and invalidated immediately on new blocks.
#[server(prefix = "/api", endpoint = "readings_snapshot")]
pub async fn fetch_readings_snapshot() -> Result<ReadingsSnapshot, ServerFnError>
{
    let state = state().await?;
    let db = state.db.clone();
    state
        .readings_snapshot_cache
        .clone()
        .get_or_compute((), || async move {
            tokio::task::spawn_blocking(move || {
                let conn = db.get().map_err(|e| internal_err("DB pool", e))?;
                super::db::query_readings_snapshot(&conn)
                    .map_err(|e| internal_err("DB query", e))
            })
            .await
            .map_err(|e| internal_err("Task join", e))?
        })
        .await
}

#[cfg(all(test, feature = "ssr"))]
mod tests {
    use super::*;

    /// The early-price table is a "last known price" lookup. It was written as
    /// an exact prefix match, so any month not literally listed returned
    /// $0.00 even with a known earlier price: 2010-02, 2010-04, 2010-06,
    /// 2010-09 and every month of 2011 from March on. The 2010 gaps are the
    /// damaging ones, since that window predates the blockchain.info series
    /// and this table is the only source, so the Almanac showed $0.00 for
    /// dates on either side of Pizza Day while showing $0.004 for Pizza Day.
    #[test]
    fn early_price_carries_forward_the_last_known_value() {
        // Explicitly listed months are unchanged.
        assert_eq!(early_price_for(2010, 3), 0.003);
        assert_eq!(early_price_for(2010, 5), 0.004);
        assert_eq!(early_price_for(2011, 2), 1.00);

        // Gaps inside the table's era inherit the previous known price
        // instead of zeroing. These are the damaging ones: the price series
        // starts 2010-07-19, so for these months the table is the only source
        // and the fallback always fires.
        assert_eq!(early_price_for(2010, 4), 0.003, "April inherits March");
        assert_eq!(early_price_for(2010, 6), 0.004, "June inherits May");
        assert_eq!(early_price_for(2010, 9), 0.06, "September inherits August");

        // Before any market existed, and before the table starts.
        assert_eq!(early_price_for(2009, 6), 0.0);
        assert_eq!(early_price_for(2008, 1), 0.0, "predates the table");

        // Monotonic within the era: a later month can never report a lower
        // price than an earlier one, which is what a carry-forward guarantees.
        let mut prev = 0.0;
        for (y, m) in [(2009, 1), (2010, 1), (2010, 6), (2010, 12), (2011, 2)] {
            let p = early_price_for(y, m);
            assert!(p >= prev, "{y}-{m:02} fell to {p} from {prev}");
            prev = p;
        }
    }

    /// A zero in the price series must not be read as a price.
    ///
    /// This is the bug that broke the headline case of the early-price fix:
    /// the blockchain.info series carries rows with `price_usd: 0.0` for dates
    /// before a liquid market, so the nearest-point lookup returned
    /// `Some(0.0)` for 2010-05-22, short-circuited the early-price table, and
    /// the Almanac rendered Pizza Day as unavailable while the table held
    /// $0.004. Absent and zero are different things.
    #[test]
    fn a_zero_in_the_series_falls_back_to_the_early_table() {
        // 2010-05-22 12:00 UTC, the target the Almanac asks for.
        let pizza_day_ms = 1_274_529_600_000u64;

        // The series covers the date but reports zero, as it really does.
        let zeroed = vec![PricePoint {
            timestamp_ms: pizza_day_ms,
            price_usd: 0.0,
        }];
        assert_eq!(
            resolve_price_usd(&zeroed, pizza_day_ms, 2010, 5),
            0.004,
            "a zero from the series must not beat the documented table"
        );

        // No coverage at all: same answer, via the same fallback.
        assert_eq!(resolve_price_usd(&[], pizza_day_ms, 2010, 5), 0.004);

        // A real price in range wins, which is the whole point of preferring
        // the series for dates it actually covers.
        let real = vec![PricePoint {
            timestamp_ms: pizza_day_ms,
            price_usd: 123.45,
        }];
        assert_eq!(resolve_price_usd(&real, pizza_day_ms, 2010, 5), 123.45);

        // Outside the two-day window the series point is ignored.
        let far = vec![PricePoint {
            timestamp_ms: pizza_day_ms + 5 * 86_400 * 1000,
            price_usd: 123.45,
        }];
        assert_eq!(resolve_price_usd(&far, pizza_day_ms, 2010, 5), 0.004);

        // A zeroed series past the table's era still reports unknown, so the
        // bound added earlier is not undone by this change.
        assert_eq!(resolve_price_usd(&zeroed, pizza_day_ms, 2024, 4), 0.0);
    }

    /// Carry-forward must stop at the end of the table's era.
    ///
    /// The fallback fires for every date when the price fetch fails, not just
    /// for pre-exchange ones, so an unbounded version reported February 2011's
    /// $1.00 as the price of any modern date. 0.0 renders as an em-dash with
    /// market cap hidden, so "unknown" is representable; "$1" is not merely
    /// missing, it is wrong by orders of magnitude and looks deliberate.
    #[test]
    fn early_price_does_not_carry_past_the_documented_era() {
        assert_eq!(early_price_for(2011, 2), 1.00, "last documented month");
        assert_eq!(early_price_for(2011, 3), 0.0, "one month past the table");
        assert_eq!(early_price_for(2013, 11), 0.0);
        assert_eq!(early_price_for(2024, 4), 0.0, "halving day, not $1");
        assert_eq!(early_price_for(2026, 9), 0.0, "today, not $1");
    }

    #[test]
    fn assemble_mining_price_summary_computes_historical_usd_volume() {
        let pre_market =
            super::super::daily_prices::date_str_to_day("2009-05-01").unwrap();
        let d1 =
            super::super::daily_prices::date_str_to_day("2020-01-01").unwrap();
        let d2 =
            super::super::daily_prices::date_str_to_day("2024-01-01").unwrap();
        let d3 =
            super::super::daily_prices::date_str_to_day("2024-01-02").unwrap();

        // 10 BTC pre-market ($0), 2 BTC @ $10k ($20k), 3 BTC @ $50k ($150k),
        // 1 BTC on 2024-01-02 carried forward from $50k ($50k) => $220k total.
        let daily_vols = vec![
            (pre_market, 1_000_000_000),
            (d1, 200_000_000),
            (d2, 300_000_000),
            (d3, 100_000_000),
        ];

        let local_prices =
            super::super::daily_prices::PriceTable::from_pairs(&[
                ("2020-01-01", 10_000.0),
                ("2024-01-01", 50_000.0),
            ]);
        let summary = assemble_mining_price_summary(
            &[],
            &daily_vols,
            &local_prices,
            &[],
            0,
            (d3 as u64) * 86_400,
        );
        assert!((summary.total_output_value_usd - 220_000.0).abs() < 1e-6);

        // Fallback PricePoint path produces the identical historical USD sum.
        let empty_local = super::super::daily_prices::PriceTable::default();
        let fallback = vec![
            PricePoint {
                timestamp_ms: (d1 as u64) * 86_400 * 1000,
                price_usd: 10_000.0,
            },
            PricePoint {
                timestamp_ms: (d2 as u64) * 86_400 * 1000,
                price_usd: 50_000.0,
            },
        ];
        let fb_summary = assemble_mining_price_summary(
            &[],
            &daily_vols,
            &empty_local,
            &fallback,
            0,
            (d3 as u64) * 86_400,
        );
        assert!((fb_summary.total_output_value_usd - 220_000.0).abs() < 1e-6);
    }
}
