//! Block ingestion pipeline with three modes:
//!
//! 1. **Forward ingestion** (startup, sync): catches up from max_height+1 to chain tip
//! 2. **Extras backfill** (background): re-fetches blocks missing version/fees/median/locktime data
//! 3. **Backward backfill** (background): fills blocks from min_height down to genesis
//!
//! All modes use parallel fetching (32 concurrent RPC calls) with batch DB inserts.
//! Background tasks yield the DB lock between batches so API requests aren't starved.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Instant;

use futures::stream::{self, StreamExt};
use rusqlite::Connection;

use super::api::StatsState;
use super::db::DbPool;
use super::rpc::{BitcoinRpc, Block};
use super::zmq_subscriber::{observe_block, retire_block};
use super::{db, error::StatsError};

#[path = "heartbeat_poll_chain.rs"]
mod poll_chain;
pub(crate) use poll_chain::PollChain;

/// Max newly-ingested blocks the poller will re-broadcast as heartbeat spikes in
/// one tick. A ZMQ-only hiccup misses 1-2 blocks; a larger batch is a startup /
/// post-outage catch-up, which the frontend picks up from history instead, we
/// don't want to fire dozens of spikes at connected clients at once.
const MAX_POLLER_BROADCAST: usize = 3;

/// Number of concurrent RPC fetch tasks. Env: `BITCOIN_STATS_RPC_CONCURRENCY` (default: 4).
///
/// Defaults to 4 to match Bitcoin Core's default `rpcthreads=4`: launching 8+
/// concurrent verbosity-2/3 `getblock` calls (~15-50 MB JSON each) queues up
/// behind Core's worker pool and saturates remote/tunneled links until every
/// in-flight request times out together.
fn concurrency() -> usize {
    std::env::var("BITCOIN_STATS_RPC_CONCURRENCY")
        .ok()
        .and_then(|s| s.parse::<usize>().ok())
        .map(|n| n.max(1))
        .unwrap_or(4)
}
/// Number of blocks to fetch before writing a batch to the database.
/// Keeps the DB lock held briefly so API queries are not starved.
const DB_BATCH_SIZE: usize = 100;

/// Max attempts per block when transient RPC errors occur during a chunk fetch.
const FETCH_MAX_ATTEMPTS: u32 = 6;

/// Fetch a set of block heights, retrying individual failures with exponential
/// backoff. Returns the full set of blocks in arbitrary order, or the last
/// error if any height fails every attempt.
async fn fetch_heights_with_retry(
    rpc: &BitcoinRpc,
    heights: &[u64],
) -> Result<Vec<Block>, StatsError> {
    let mut pending: Vec<u64> = heights.to_vec();
    let mut collected: Vec<Block> = Vec::with_capacity(heights.len());
    let mut last_err: Option<StatsError> = None;

    for attempt in 1..=FETCH_MAX_ATTEMPTS {
        let results: Vec<(u64, Result<Block, StatsError>)> =
            stream::iter(pending.iter().copied())
                .map(|h| async move { (h, rpc.fetch_block_by_height(h).await) })
                .buffer_unordered(concurrency())
                .collect()
                .await;

        let mut still_pending: Vec<u64> = Vec::new();
        for (h, res) in results {
            match res {
                Ok(b) => collected.push(b),
                Err(e) => {
                    last_err = Some(e);
                    still_pending.push(h);
                }
            }
        }

        if still_pending.is_empty() {
            return Ok(collected);
        }

        if attempt < FETCH_MAX_ATTEMPTS {
            let backoff_ms = 500u64 * (1u64 << (attempt - 1)).min(32);
            tracing::warn!(
                "Block fetch: {} failed on attempt {}/{}; retrying in {}ms (first failed height: {})",
                still_pending.len(),
                attempt,
                FETCH_MAX_ATTEMPTS,
                backoff_ms,
                still_pending.first().copied().unwrap_or(0),
            );
            tokio::time::sleep(std::time::Duration::from_millis(backoff_ms))
                .await;
        }

        pending = still_pending;
    }

    Err(last_err.expect("failed heights must have produced an error"))
}

/// Forward ingestion: catch up from max_height+1 to chain tip.
pub async fn run(
    rpc: &BitcoinRpc,
    conn: &Connection,
    initial_count: u64,
) -> Result<(), StatsError> {
    // Ingest path wants the actual latest tip, not a cached one. Bypass cache.
    let info = rpc.get_blockchain_info_fresh().await?;
    let tip = info.blocks;
    tracing::info!("Chain tip: {} ({})", tip, info.chain);

    let db_max = db::max_height(conn)?;
    let allow_empty = std::env::var("BITCOIN_STATS_ALLOW_EMPTY_INGEST")
        .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
        .unwrap_or(false);

    let start =
        match initial_start_height(db_max, tip, initial_count, allow_empty) {
            Some(s) => s,
            None => {
                tracing::error!(
                    "Refusing to ingest {} blocks into an EMPTY database. An \
                 established deployment with no rows is far more likely to be \
                 pointed at the wrong file than to be starting fresh: \
                 BITCOIN_STATS_DB_PATH may be unset, in which case the app \
                 falls back to ./bitcoin_stats.db relative to its working \
                 directory. Check which file is open, then set \
                 BITCOIN_STATS_ALLOW_EMPTY_INGEST=1 if a full ingest really \
                 is intended.",
                    initial_count
                );
                return Ok(());
            }
        };

    if start > tip {
        tracing::info!("Database is up to date");
        return Ok(());
    }

    ingest_range(rpc, conn, start, tip, "Ingesting").await
}

/// Where a fresh ingest should begin, or `None` if it must not run at all.
///
/// Split out from [`run`] so the decision can be tested without a node or a
/// database, because the case that matters is the one that is hardest to
/// reach by accident and most expensive to get wrong.
///
/// **An empty database is treated as suspicious rather than as a cue.**
/// `config.rs` falls back to `./bitcoin_stats.db` when `BITCOIN_STATS_DB_PATH`
/// is unset, resolved against the working directory, and a zero-byte file of
/// that name has sat in the production app directory since April 2026. SQLite
/// opens it happily as an empty database, and the old code read that as
/// "ingest a million blocks", which on the droplet means a million blocks over
/// a WireGuard tunnel to a home node.
fn initial_start_height(
    db_max: Option<u64>,
    tip: u64,
    initial_count: u64,
    allow_empty: bool,
) -> Option<u64> {
    match db_max {
        Some(h) => Some(h + 1),
        None if allow_empty => Some(tip.saturating_sub(initial_count)),
        None => None,
    }
}

/// Keep only the contiguous ascending prefix starting at `start` so a failed
/// mid-batch RPC fetch never inserts later heights and strands a permanent gap
/// below `db_max`. Returns `(contiguous_prefix, first_missing_height)`.
fn contiguous_prefix<T, F>(
    start: u64,
    expected_end: u64,
    sorted: Vec<T>,
    height_of: F,
) -> (Vec<T>, Option<u64>)
where
    F: Fn(&T) -> u64,
{
    let mut expected = start;
    let mut prefix = Vec::with_capacity(sorted.len());
    for item in sorted {
        let h = height_of(&item);
        if h == expected {
            prefix.push(item);
            expected = expected.saturating_add(1);
        } else if h > expected {
            return (prefix, Some(expected));
        }
    }
    if expected <= expected_end {
        (prefix, Some(expected))
    } else {
        (prefix, None)
    }
}

/// Background: check for new blocks and ingest them. Runs every 15 seconds.
/// A fresh tip identity can change even when the DB maximum height does not.
pub(crate) async fn poll_new_blocks(
    state: &Arc<StatsState>,
    chain: &mut PollChain,
) {
    let (rpc, pool) = (&state.rpc, &state.db);
    // Snapshot local claims before polling: a new connection beyond the
    // sampled tip must not be retired by an older RPC result.
    let mut known = state.heartbeat_blocks.published();
    // Poll path wants actual latest tip; the 1s cache would mask new blocks
    // during the window between a block arriving and the cache expiring.
    let (tip, tip_hash) = match rpc.get_blockchain_info_fresh().await {
        Ok(info) => (info.blocks, info.bestblockhash),
        Err(e) => {
            tracing::warn!("Poll: failed to get chain tip: {e}");
            return;
        }
    };

    let conn = match pool.get() {
        Ok(c) => c,
        Err(e) => {
            tracing::warn!("Poll: DB pool error: {e}");
            return;
        }
    };

    let db_max = db::max_height(&conn).unwrap_or(None).unwrap_or(0);

    if chain.empty() {
        for h in
            db_max.saturating_sub(super::rpc::REORG_DETECTION_DEPTH)..=db_max
        {
            if let Ok(Some(hash)) = db::query_block_hash(&conn, h) {
                known.push((h, hash));
            }
        }
    }
    drop(conn);
    let announce = match chain
        .reconcile(rpc, (tip, tip_hash), db_max, known)
        .await
    {
        Ok((orphaned, announce)) => {
            for hash in orphaned {
                retire_block(state, &hash);
            }
            for (height, hash) in &announce {
                tracing::info!(source = "poll", stage="receipt", %hash, height, "heartbeat_block");
                state.heartbeat_blocks.reserve(hash);
            }
            announce
        }
        Err(e) => {
            tracing::warn!("Poll: could not verify heartbeat ancestry: {e}");
            vec![]
        }
    };

    if db_max >= tip {
        publish_polled(state, chain, &announce).await;
        return; // already up to date
    }

    let start = db_max + 1;
    let batch_end = tip.min(start.saturating_add(DB_BATCH_SIZE as u64 - 1));
    let count = batch_end - start + 1;
    if batch_end < tip {
        tracing::info!(
            "Poll: ingesting {count} catch-up blocks ({start} -> {batch_end}, tip {tip})"
        );
    } else {
        tracing::info!("Poll: ingesting {count} new blocks ({start} -> {tip})");
    }

    let live_batch = (tip - start + 1) <= MAX_POLLER_BROADCAST as u64;
    let results: Vec<
        Result<(Block, Option<super::typed_block_v3::ParsedLiveBlockV3>), _>,
    > = stream::iter(start..=batch_end)
        .map(|height| async move {
            if live_batch {
                let mut parsed = rpc.fetch_polled_block_v3(height).await?;
                if let Some(seed) = parsed.seed.take() {
                    state.heartbeat_blocks.seed_polled(seed);
                }
                let block = parsed.block.clone();
                Ok((block, Some(parsed)))
            } else {
                rpc.fetch_block_by_height(height).await.map(|b| (b, None))
            }
        })
        .buffer_unordered(concurrency())
        .collect()
        .await;

    let mut fetched: Vec<(
        Block,
        Option<super::typed_block_v3::ParsedLiveBlockV3>,
    )> = Vec::with_capacity(results.len());
    for result in results {
        match result {
            Ok(pair) => fetched.push(pair),
            Err(e) => tracing::warn!("Poll: block fetch error: {e}"),
        }
    }
    fetched.sort_by_key(|(b, _)| b.height);
    let (fetched, first_gap) =
        contiguous_prefix(start, batch_end, fetched, |(b, _)| b.height);
    if let Some(gap_h) = first_gap {
        tracing::warn!(
            "Poll: height #{gap_h} missing from fetch batch ({start}..={batch_end}); committing only {} contiguous block(s) to prevent height gap",
            fetched.len()
        );
    }
    let ingested_count = fetched.len();
    let first_height = fetched.first().map(|(b, _)| b.height);
    let last_ingested = fetched.last().map(|(b, _)| b.height);
    let live_price = state.price_cache.get(&()).map(|p| p.usd).unwrap_or(0.0);

    // Split live-tip single-pass v3 blocks from large catch-up batches.
    let mut fallback_blocks: Vec<Block> = Vec::new();
    let mut atomic_parsed: Vec<super::typed_block_v3::ParsedLiveBlockV3> =
        Vec::new();
    for (block, parsed_opt) in fetched {
        if let Some(parsed) = parsed_opt {
            atomic_parsed.push(parsed);
        } else {
            fallback_blocks.push(block);
        }
    }

    // Atomically persist live tip blocks (`blocks` + `block_extended_stats` +
    // `notable_txs` + `daily_blocks` + `daily_extended_stats`) in ONE single
    // `BEGIN IMMEDIATE` transaction per block in ascending height order.
    // Stops on the first commit error so `db_max` never advances past an
    // uncommitted height and leaves a gap.
    if !atomic_parsed.is_empty() {
        let pool_bg = pool.clone();
        let peel_bg = Arc::clone(&state.peel_tracker);
        let tpl_bg = Arc::clone(&state.template_registry);
        let _ = tokio::task::spawn_blocking(move || {
            let Ok(conn) = pool_bg.get() else {
                tracing::error!("Poll: DB pool error during atomic block commit");
                return;
            };
            for parsed in &atomic_parsed {
                match super::notable_ingest::commit_parsed_live_block_atomic(
                    &conn,
                    parsed,
                    live_price,
                    &peel_bg,
                    Some(&tpl_bg),
                ) {
                    Ok(stats) => {
                        if stats.notable_upserted > 0
                            || stats.tentative_removed > 0
                        {
                            tracing::info!(
                                "Lookout v2 block #{}: upserted {} notable txs, removed {} tentative, suppressed {} dup op_returns",
                                stats.height,
                                stats.notable_upserted,
                                stats.tentative_removed,
                                stats.op_return_dups_suppressed,
                            );
                        }
                    }
                    Err(e) => {
                        tracing::error!(
                            "Poll: atomic block commit failed at #{}; stopping batch to prevent height gap: {e}",
                            parsed.block.height
                        );
                        break;
                    }
                }
            }
        })
        .await;
    }

    if !fallback_blocks.is_empty() {
        let pool_bg = pool.clone();
        let blocks_bg = fallback_blocks.clone();
        let _ = tokio::task::spawn_blocking(move || {
            if let Ok(conn) = pool_bg.get() {
                if let Err(e) = db::insert_blocks(&conn, &blocks_bg) {
                    tracing::error!("Poll: DB insert error: {e}");
                }
            }
        })
        .await;
    }

    publish_polled(state, chain, &announce).await;

    // Reconcile any cache-hit / moderate catch-up blocks that took the bare
    // `fallback_blocks` path via typed `getblock(..., 3)`.
    if !fallback_blocks.is_empty() {
        if ingested_count <= 500 {
            for b in &fallback_blocks {
                super::notable_ingest::reconcile_live_block(
                    &state.rpc,
                    &state.db,
                    b.height,
                    &b.hash,
                    live_price,
                    &state.peel_tracker,
                    Some(&state.template_registry),
                )
                .await;
            }
        } else if let Some(first_h) = first_height {
            tracing::warn!(
                "Poll: caught up {} blocks ({}..={tip}); skipped inline v3 reconcile — run `backfill_unified --run --from {}` to fill block_extended_stats and notable_txs",
                ingested_count,
                first_h,
                first_h
            );
        }
    }

    if let Some(max_h) = last_ingested {
        tracing::info!("Poll: ingested {ingested_count} blocks up to {max_h}");
    }

    if !live_batch {
        tracing::info!(
            "Poll: skipped heartbeat broadcast for {ingested_count} blocks (catch-up, not a live miss)",
        );
    }
}

/// RPC fetches above are parallel. Legacy publications are not: a replacement
/// at H must be seen before its child at H+1 can acquire client-side evidence.
/// Bounded wait keeps a slow 45s block from stalling the 15s poll loop.
async fn publish_polled(
    state: &Arc<StatsState>,
    chain: &mut PollChain,
    announce: &[(u64, String)],
) {
    use futures::FutureExt;
    const PARENT_WAIT_CAP: std::time::Duration =
        std::time::Duration::from_secs(5);
    for (i, (height, hash)) in announce.iter().enumerate() {
        let Some(job) = observe_block(state, hash, "poll") else {
            break;
        };
        let published = if i + 1 == announce.len() {
            // Leave the tail pending across poll ticks. A child found next
            // tick must also wait for it, and a failed attempt can be retried.
            job.wait_announcement().now_or_never() == Some(true)
        } else {
            tokio::time::timeout(PARENT_WAIT_CAP, job.wait_announcement())
                .await
                .unwrap_or(false)
        };
        if !published {
            break;
        }
        chain.dispatched(*height);
    }
}

/// Result of verifying recent blocks against the canonical chain.
pub struct ReorgVerification {
    /// Successfully replaced `(height, canonical_hash)` pairs ready for Lookout v2 reconciliation.
    pub replaced: Vec<(u64, String)>,
    /// All heights where a stale block was deleted (including any whose immediate
    /// canonical re-fetch failed transiently), so callers always evict `block_ts_cache`
    /// and trigger `OnNewBlock` invalidation (D3).
    pub invalidated_heights: Vec<u64>,
}

/// Verify the last `depth` blocks in the DB match the canonical chain.
/// If a mismatch is found (stale block from a reorg), delete and re-fetch it,
/// revoking orphaned `notable_txs` confirmation claims and returning replaced
/// `(height, canonical_hash)` pairs plus all invalidated heights.
pub async fn verify_recent_blocks(
    rpc: &BitcoinRpc,
    pool: &DbPool,
    depth: u64,
) -> ReorgVerification {
    // Snapshot the stored hashes for the last `depth` heights in one short
    // blocking call so no r2d2 connection is ever held across WireGuard RPC
    // `.await`s (S5).
    let stored_pairs: Vec<(u64, String)> = {
        let pool = pool.clone();
        tokio::task::spawn_blocking(move || {
            let Ok(conn) = pool.get() else {
                return Vec::new();
            };
            let db_max = db::max_height(&conn).unwrap_or(None).unwrap_or(0);
            if db_max == 0 {
                return Vec::new();
            }
            let check_from = db_max.saturating_sub(depth);
            (check_from..=db_max)
                .filter_map(|h| {
                    db::query_block_hash(&conn, h)
                        .ok()
                        .flatten()
                        .map(|hash| (h, hash))
                })
                .collect()
        })
        .await
        .unwrap_or_default()
    };

    let mut replaced: Vec<(u64, String)> = Vec::new();
    let mut invalidated_heights: Vec<u64> = Vec::new();

    for (height, stored_hash) in stored_pairs {
        let canonical_hash = match rpc.get_block_hash_fresh(height).await {
            Ok(h) => h,
            Err(_) => continue,
        };

        if stored_hash != canonical_hash {
            tracing::warn!(
                "Reorg detected at height {height}: stored={} canonical={}",
                &stored_hash[..16],
                &canonical_hash[..16]
            );
            invalidated_heights.push(height);

            // Log the reorg, revoke orphaned claims, capture stale day, and
            // delete the stale block off the async runtime before the RPC re-fetch.
            let stale_day: Option<u64> = {
                let pool = pool.clone();
                let stored_hash = stored_hash.clone();
                let canonical_hash = canonical_hash.clone();
                tokio::task::spawn_blocking(move || {
                    let Ok(mut conn) = pool.get() else {
                        return None;
                    };
                    let _ = db::insert_reorg(
                        &conn,
                        height,
                        &stored_hash,
                        &canonical_hash,
                    );
                    let _ =
                        db::revoke_heartbeat_claims(&mut conn, &stored_hash);
                    let stale_day =
                        db::query_block_timestamp(&conn, height).ok().flatten();
                    let _ = db::delete_block(&conn, height);
                    stale_day
                })
                .await
                .ok()
                .flatten()
            };

            // Drop the pre-reorg entries from the RPC block caches before
            // re-fetching, otherwise fetch_block_by_height would just return
            // the cached stale data for this height or hash.
            rpc.invalidate_block_caches(height, &stored_hash);

            // Re-fetch the canonical block
            match rpc.fetch_block_by_height(height).await {
                Ok(block) => {
                    let canon_hash = block.hash.clone();
                    let pool = pool.clone();
                    let inserted = tokio::task::spawn_blocking(move || {
                        let Ok(conn) = pool.get() else {
                            return Err("DB pool error".to_string());
                        };
                        db::insert_blocks(&conn, &[block])
                            .map_err(|e| e.to_string())
                    })
                    .await
                    .unwrap_or_else(|e| Err(e.to_string()));
                    if let Err(e) = inserted {
                        tracing::error!(
                            "Failed to insert canonical block at {height}: {e}"
                        );
                    } else {
                        tracing::info!("Replaced stale block at height {height} with canonical version");
                        replaced.push((height, canon_hash));
                    }
                }
                Err(e) => {
                    tracing::error!(
                        "Failed to fetch canonical block at {height}: {e}"
                    );
                    // Deleted but not replaced: re-aggregate the day so it stops
                    // reporting the removed block.
                    if let Some(ts) = stale_day {
                        let pool = pool.clone();
                        let _ = tokio::task::spawn_blocking(move || {
                            if let Ok(conn) = pool.get() {
                                if let Err(e) =
                                    db::refresh_daily_blocks_for_timestamps(
                                        &conn,
                                        [ts],
                                    )
                                {
                                    tracing::warn!(
                                        "Failed to refresh daily rollup after reorg delete at {height}: {e}"
                                    );
                                }
                            }
                        })
                        .await;
                    }
                }
            }
        }
    }

    if !replaced.is_empty() {
        tracing::info!(
            "Reorg correction: replaced {} stale blocks",
            replaced.len()
        );
    }
    ReorgVerification {
        replaced,
        invalidated_heights,
    }
}

/// Background: backfill blocks with backfill_version < BACKFILL_VERSION.
pub async fn backfill_extras(rpc: &BitcoinRpc, pool: &DbPool) {
    let needs_backfill = {
        let conn = match pool.get() {
            Ok(c) => c,
            Err(e) => {
                tracing::warn!("Backfill: DB pool error: {e}");
                return;
            }
        };
        db::count_needs_backfill(&conn).unwrap_or(0)
    };

    if needs_backfill == 0 {
        tracing::info!(
            "No blocks need backfill (all at version {})",
            db::BACKFILL_VERSION
        );
        return;
    }

    tracing::info!(
        "Backfilling {needs_backfill} blocks to version {}",
        db::BACKFILL_VERSION
    );
    let started = Instant::now();
    let mut total_done = 0u64;
    let mut total_failed = 0u64;
    let mut barren_batches = 0u32;
    const MAX_BARREN_BATCHES: u32 = 3;

    loop {
        let heights = {
            let conn = match pool.get() {
                Ok(c) => c,
                Err(e) => {
                    tracing::warn!("Backfill: DB pool error: {e}");
                    return;
                }
            };
            db::heights_needing_backfill(&conn, DB_BATCH_SIZE as u64)
                .unwrap_or_default()
        };

        if heights.is_empty() {
            break;
        }

        // The raw path, not the JSON one.
        //
        // `getblock` verbosity 2 makes the node serialize ~10 MB per block,
        // measured at 3 MB/s against the Start9, which puts a full pass at
        // about 16 days. Verbosity 0 ships the block and parses it here, at
        // 35 MB/s: roughly 12 to 14 hours. Measurements are in
        // `notes/raw-block-sweep-scope.md`.
        //
        // A raw block carries no per-transaction fees, which is why this
        // pairs with `update_block_extras_raw` below and not the full
        // statement.
        let results: Vec<Result<Block, _>> =
            stream::iter(heights.iter().copied())
                .map(|h| async move { rpc.fetch_block_raw_by_height(h).await })
                .buffer_unordered(concurrency())
                .collect()
                .await;

        let mut blocks = Vec::with_capacity(results.len());
        for result in results {
            match result {
                Ok(b) => blocks.push(b),
                Err(e) => {
                    tracing::warn!("Backfill error: {e}");
                    total_failed += 1;
                    continue;
                }
            }
        }

        let written;
        {
            let conn = match pool.get() {
                Ok(c) => c,
                Err(e) => {
                    tracing::error!("Backfill: DB pool error: {e}");
                    return;
                }
            };
            // Must stay paired with the raw fetch above: these blocks hold
            // zero in every fee-derived field, and the full statement would
            // write those zeros over ~970,000 rows of correct fee data.
            match db::update_block_extras_raw(&conn, &blocks) {
                Ok(n) => {
                    written = n;
                    if n < blocks.len() {
                        tracing::warn!(
                            "Backfill: {} of {} blocks declined on hash \
                             mismatch, likely a reorg mid-batch; they stay \
                             eligible for the next pass",
                            blocks.len() - n,
                            blocks.len()
                        );
                    }
                }
                Err(e) => {
                    tracing::error!("Backfill DB error: {e}");
                    return;
                }
            }
        }

        // Progress is rows written, not blocks fetched.
        //
        // A declined write leaves the row eligible, and a failed fetch never
        // produces one, so counting either as progress lets the loop re-select
        // the same heights forever. An earlier guard only fired when the batch
        // was non-empty and wrote nothing, which missed the case where every
        // fetch failed: `blocks` is then empty, the guard is skipped, and the
        // loop retries immediately with no backoff. A controlled responder saw
        // 893 requests in 250ms that way.
        //
        // Three consecutive batches with no write means the sweep is not
        // advancing. Stop and say why rather than hammer the node for hours.
        if written == 0 {
            barren_batches += 1;
            tracing::warn!(
                "Backfill: batch wrote nothing ({} fetched, {} failed), \
                 attempt {barren_batches} of {MAX_BARREN_BATCHES}",
                blocks.len(),
                heights.len() - blocks.len()
            );
            if barren_batches >= MAX_BARREN_BATCHES {
                tracing::error!(
                    "Backfill stalled: {MAX_BARREN_BATCHES} consecutive \
                     batches wrote nothing. Either the node is unreachable or \
                     these rows hold hashes that are no longer canonical and \
                     need repair. Stopping rather than looping."
                );
                return;
            }
            // Back off before retrying, so an unreachable node is not hit
            // flat out.
            tokio::time::sleep(std::time::Duration::from_secs(5)).await;
            continue;
        }
        barren_batches = 0;

        total_done += written as u64;
        let elapsed = started.elapsed().as_secs_f64();
        let rate = total_done as f64 / elapsed;
        let remaining = needs_backfill.saturating_sub(total_done) as f64 / rate;
        tracing::info!(
            "Backfill progress: {total_done}/{needs_backfill} — {rate:.1} blocks/sec, ~{remaining:.0}s remaining"
        );
    }

    if total_failed > 0 {
        tracing::warn!("Backfill had {total_failed} failed blocks (will retry on next restart)");
    }
    tracing::info!(
        "Backfill complete: {total_done} blocks in {:.1}s",
        started.elapsed().as_secs_f64()
    );
}

/// Background: detect and refill missing block heights below tip.
///
/// Forward-ingestion can leave gaps when the node is unreachable mid
/// chain-advance. None of the existing backfill paths see this:
/// `backfill_extras` only re-fetches rows whose `backfill_version` is
/// stale (the gap rows have no row at all); `backfill_backwards` walks
/// contiguously from `min_height` so it never reaches gaps near tip;
/// the 15s poller compares `max(stored) + 1` to current tip and does
/// nothing when those match even if intermediate heights are missing.
///
/// Cheap O(1) `count_missing_heights` runs first; the recursive CTE
/// only fires when there's actually something to find. Each cycle
/// fills up to `DB_BATCH_SIZE` blocks; the periodic task that calls
/// this re-runs on its configured cadence to drain the rest.
pub async fn backfill_gaps(state: &Arc<StatsState>) {
    let rpc = &state.rpc;
    let pool = &state.db;
    let missing_count = {
        let pool = pool.clone();
        tokio::task::spawn_blocking(move || {
            let conn = pool.get().ok()?;
            db::count_missing_heights(&conn).ok()
        })
        .await
        .ok()
        .flatten()
        .unwrap_or(0)
    };

    if missing_count == 0 {
        return;
    }

    tracing::info!(
        "backfill_gaps: {missing_count} missing height(s) below tip"
    );
    let started = Instant::now();
    let mut total_filled = 0u64;
    let mut total_failed = 0u64;

    loop {
        let heights = {
            let pool = pool.clone();
            tokio::task::spawn_blocking(move || {
                let conn = pool.get().ok()?;
                db::find_missing_heights(&conn, DB_BATCH_SIZE as u64).ok()
            })
            .await
            .ok()
            .flatten()
            .unwrap_or_default()
        };

        if heights.is_empty() {
            break;
        }

        let results: Vec<Result<Block, _>> =
            stream::iter(heights.iter().copied())
                .map(|h| async move { rpc.fetch_block_by_height(h).await })
                .buffer_unordered(concurrency())
                .collect()
                .await;

        let mut blocks = Vec::with_capacity(results.len());
        for result in results {
            match result {
                Ok(b) => blocks.push(b),
                Err(e) => {
                    tracing::warn!("backfill_gaps fetch error: {e}");
                    total_failed += 1;
                }
            }
        }

        if blocks.is_empty() {
            // All RPCs in this batch failed. Bail out of this cycle so
            // we don't tight-loop on a sustained RPC outage; the
            // periodic task will retry on its next tick.
            break;
        }

        // Sort chronologically so multi-block gap reconciliation updates
        // `PeelTracker` in height order rather than `buffer_unordered` arrival order.
        blocks.sort_by_key(|b| b.height);
        let reconciled_targets: Vec<(u64, String)> =
            blocks.iter().map(|b| (b.height, b.hash.clone())).collect();
        let inserted = {
            let pool = pool.clone();
            tokio::task::spawn_blocking(move || {
                let conn = pool.get().map_err(|e| {
                    format!("backfill_gaps: DB pool error: {e}")
                })?;
                db::insert_blocks(&conn, &blocks)
                    .map_err(|e| format!("backfill_gaps DB error: {e}"))
            })
            .await
            .unwrap_or_else(|e| Err(format!("backfill_gaps join error: {e}")))
        };
        if let Err(e) = inserted {
            tracing::error!("{e}");
            return;
        }

        // Also reconcile `block_extended_stats` + `notable_txs` for filled gap
        // blocks so recovered gaps never leave permanent holes (D6).
        let live_price =
            state.price_cache.get(&()).map(|p| p.usd).unwrap_or(0.0);
        for (h, hash) in &reconciled_targets {
            super::notable_ingest::reconcile_live_block(
                rpc,
                pool,
                *h,
                hash,
                live_price,
                &state.peel_tracker,
                Some(&state.template_registry),
            )
            .await;
        }
        total_filled += reconciled_targets.len() as u64;
    }

    if total_failed > 0 {
        tracing::warn!(
            "backfill_gaps: {total_filled} filled, {total_failed} failed (will retry next cycle)"
        );
    } else {
        tracing::info!(
            "backfill_gaps: filled {total_filled} block(s) in {:.1}s",
            started.elapsed().as_secs_f64()
        );
    }
}

/// Background: ingest blocks before current min_height down to genesis.
pub async fn backfill_backwards(rpc: &BitcoinRpc, pool: &DbPool) {
    // Wait a bit for forward ingestion and extras backfill to settle
    tokio::time::sleep(std::time::Duration::from_secs(10)).await;

    let min_height = {
        let conn = match pool.get() {
            Ok(c) => c,
            Err(e) => {
                tracing::warn!("Backward backfill: DB pool error: {e}");
                return;
            }
        };
        db::min_height(&conn).unwrap_or(Some(0)).unwrap_or(0)
    };

    if min_height == 0 {
        tracing::info!("Backward backfill not needed (already at genesis)");
        return;
    }

    let total = min_height;
    tracing::info!(
        "Backward backfill: ingesting {total} blocks (0 -> {})",
        min_height - 1
    );
    let started = Instant::now();
    let fetched = Arc::new(AtomicU64::new(0));

    // Process in chunks, going from min_height-1 down to 0 (inclusive of genesis, D7)
    let heights: Vec<u64> = (0..min_height).rev().collect();

    for chunk in heights.chunks(DB_BATCH_SIZE) {
        let fetched_ref = Arc::clone(&fetched);

        let results: Vec<Result<Block, _>> = stream::iter(
            chunk.iter().copied(),
        )
        .map(|height| async move { rpc.fetch_block_by_height(height).await })
        .buffer_unordered(concurrency())
        .collect()
        .await;

        let mut blocks = Vec::with_capacity(results.len());
        for result in results {
            match result {
                Ok(b) => blocks.push(b),
                Err(e) => {
                    tracing::warn!("Backward backfill error at block: {e}");
                    continue;
                }
            }
        }

        blocks.sort_by_key(|b| b.height);

        {
            let conn = match pool.get() {
                Ok(c) => c,
                Err(e) => {
                    tracing::error!("Backward backfill: DB pool error: {e}");
                    return;
                }
            };
            if let Err(e) = db::insert_blocks(&conn, &blocks) {
                tracing::error!("Backward backfill DB error: {e}");
                return;
            }
        }

        let count = fetched_ref
            .fetch_add(blocks.len() as u64, Ordering::Relaxed)
            + blocks.len() as u64;
        let elapsed = started.elapsed().as_secs_f64();
        let rate = count as f64 / elapsed;
        let remaining = (total - count) as f64 / rate;

        if count % 1000 < DB_BATCH_SIZE as u64 {
            tracing::info!(
                "Backward backfill: {count}/{total} — {rate:.1} blocks/sec, ~{remaining:.0}s remaining"
            );
        }
    }

    tracing::info!(
        "Backward backfill complete: {total} blocks in {:.1}s",
        started.elapsed().as_secs_f64()
    );
}

/// Shared ingestion logic for a height range.
async fn ingest_range(
    rpc: &BitcoinRpc,
    conn: &Connection,
    start: u64,
    end: u64,
    label: &str,
) -> Result<(), StatsError> {
    let total = end - start + 1;
    tracing::info!(
        "{label} {total} blocks ({start} -> {end}) with {} concurrent fetches",
        concurrency()
    );

    let started = Instant::now();
    let fetched = Arc::new(AtomicU64::new(0));

    let heights: Vec<u64> = (start..=end).collect();

    for chunk in heights.chunks(DB_BATCH_SIZE) {
        let fetched_ref = Arc::clone(&fetched);

        let mut blocks = fetch_heights_with_retry(rpc, chunk).await?;

        blocks.sort_by_key(|b| b.height);

        db::insert_blocks(conn, &blocks)?;

        let count = fetched_ref
            .fetch_add(blocks.len() as u64, Ordering::Relaxed)
            + blocks.len() as u64;
        let elapsed = started.elapsed().as_secs_f64();
        let rate = count as f64 / elapsed;
        let remaining = (total - count) as f64 / rate;

        let max_height = blocks.last().map(|b| b.height).unwrap_or(0);
        tracing::info!(
            "{label} up to block {max_height} ({count}/{total}) — {rate:.1} blocks/sec, ~{remaining:.0}s remaining"
        );
    }

    let elapsed = started.elapsed();
    tracing::info!(
        "{label} complete: {total} blocks in {:.1}s ({:.1} blocks/sec)",
        elapsed.as_secs_f64(),
        total as f64 / elapsed.as_secs_f64()
    );

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An empty database must not trigger a full-chain ingest by default.
    ///
    /// This is the guard, and it is worth stating what it is guarding against:
    /// production's app directory holds a zero-byte `bitcoin_stats.db`, and
    /// `config.rs` falls back to that relative path when the env var is unset.
    /// Opening it is indistinguishable from a first run, and the old code
    /// answered that by ingesting a million blocks over the tunnel.
    #[test]
    fn an_empty_database_does_not_start_a_full_ingest_on_its_own() {
        assert_eq!(
            initial_start_height(None, 900_000, 1_000_000, false),
            None,
            "an empty database with no explicit opt-in must refuse"
        );
        assert_eq!(
            initial_start_height(None, 900_000, 1_000_000, true),
            Some(0),
            "with the opt-in, a first run still works and saturates at 0"
        );
        assert_eq!(
            initial_start_height(None, 900_000, 1_000, true),
            Some(899_000),
            "the opt-in honours a bounded initial count"
        );
    }

    /// A populated database is unaffected, with or without the flag.
    ///
    /// The guard would be worse than useless if it could stop ordinary
    /// forward ingestion, so both paths are asserted rather than just the
    /// interesting one.
    #[test]
    fn a_populated_database_always_resumes_from_the_next_height() {
        for allow in [false, true] {
            assert_eq!(
                initial_start_height(Some(899_999), 900_000, 1_000_000, allow),
                Some(900_000),
                "resume must not depend on the empty-database opt-in \
                 (allow_empty = {allow})"
            );
        }
        assert_eq!(
            initial_start_height(Some(900_000), 900_000, 1_000_000, false),
            Some(900_001),
            "a database already at the tip returns a start above it, which \
             run() treats as up to date"
        );
    }

    #[test]
    fn contiguous_prefix_truncates_before_first_missing_height() {
        let (ok, gap) =
            contiguous_prefix(100, 102, vec![100, 101, 102], |&h| h);
        assert_eq!(ok, vec![100, 101, 102]);
        assert_eq!(gap, None);

        // Missing first height drops the entire batch so db_max never leaps past it.
        let (ok, gap) = contiguous_prefix(100, 102, vec![101, 102], |&h| h);
        assert!(ok.is_empty());
        assert_eq!(gap, Some(100));

        // Missing middle height keeps only the contiguous prefix before the hole.
        let (ok, gap) =
            contiguous_prefix(100, 103, vec![100, 101, 103], |&h| h);
        assert_eq!(ok, vec![100, 101]);
        assert_eq!(gap, Some(102));

        // Missing tail height reports the trailing gap while keeping the prefix.
        let (ok, gap) = contiguous_prefix(100, 102, vec![100, 101], |&h| h);
        assert_eq!(ok, vec![100, 101]);
        assert_eq!(gap, Some(102));
    }
}
