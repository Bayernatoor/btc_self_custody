//! The sequence socket is the only writer of the shadow reducer. RPC work is
//! polled alongside receipt; its completion must present the original ticket.
use std::collections::HashSet;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use tokio::task::JoinSet;
use tokio::time::Instant;
use zeromq::{Socket, SocketRecv, SubSocket};

use super::{block_jobs::BlockJob, StatsError};
use super::{bytes_to_hex, observe_block, HeartbeatEvent, StatsState};
use crate::stats::db;
use crate::stats::heartbeat_membership::{
    BlockTicket, CheckpointTicket, HeartbeatMembership, Notification,
};
use crate::stats::heartbeat_sync::{Coverage, TxFlags, TxMetadataHydration};
use crate::stats::rpc::{BlockTxids, MembershipCheckpoint};

// While coverage is complete, every A/R delta is verified sequentially, so a
// 5-minute periodic checkpoint suffices as a safety audit without duplicating
// the 60s legacy DB reconcile. Incomplete coverage still reconciles immediately.
const RECONCILE: Duration = Duration::from_secs(300);
const CAPACITY_BACKOFF: Duration = Duration::from_secs(60);
const POST_CONNECT_FALLBACK: Duration = Duration::from_secs(90);
const POST_CONNECT_UNTRACKED_DELAY: Duration = Duration::from_secs(5);
const RETRY: Duration = Duration::from_secs(5);
const BATCH_CAP: usize = 2000;

type CheckpointResult =
    (CheckpointTicket, Result<MembershipCheckpoint, StatsError>);
type InclusionResult = (
    Arc<BlockJob>,
    Option<BlockTicket>,
    Result<Arc<BlockTxids>, StatsError>,
);

/// Core ZMQ publishes hashes in display order. Only the independent frame
/// counter and the A/R mempool counter are little endian integers.
pub(super) fn decode_sequence(
    body: &[u8],
    counter: &[u8],
) -> Option<(u32, Notification)> {
    let frame = u32::from_le_bytes(counter.try_into().ok()?);
    let id = bytes_to_hex(body.get(..32)?);
    let event = match (*body.get(32)?, &body[33..]) {
        (kind @ (b'A' | b'R'), tail) => {
            let sequence = u64::from_le_bytes(tail.try_into().ok()?);
            if sequence == 0 || sequence == u64::MAX {
                return None;
            }
            if kind == b'A' {
                Notification::Add { txid: id, sequence }
            } else {
                Notification::Remove { txid: id, sequence }
            }
        }
        (b'C', []) => Notification::Connect { hash: id },
        (b'D', []) => Notification::Disconnect { hash: id },
        _ => return None,
    };
    Some((frame, event))
}

pub(crate) fn spawn_sequence(state: Arc<StatsState>, url: String) {
    tokio::spawn(async move {
        let mut view = HeartbeatMembership::default();
        loop {
            if let Err(e) = subscribe(&state, &url, &mut view).await {
                tracing::warn!(
                    "heartbeat sequence subscription restarting: {e}"
                );
            }
            view.transport_gap();
            let coverage = if state.heartbeat_store.is_initialized() {
                Coverage::Partial {
                    reason: "transport_gap".to_string(),
                }
            } else {
                Coverage::Unknown {
                    reason: "transport_gap".to_string(),
                }
            };
            state.heartbeat_store.set_coverage(coverage);
            tokio::time::sleep(RETRY).await;
        }
    });
}

async fn subscribe(
    state: &Arc<StatsState>,
    url: &str,
    view: &mut HeartbeatMembership,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let mut socket = SubSocket::new();
    socket.connect(url).await?;
    socket.subscribe("sequence").await?;
    let mut seen_frame = false;
    let mut last_frame = Instant::now();
    let mut next_checkpoint = Instant::now();
    // Preflight the first request and any retry after exceeding the budget.
    let mut capacity_limited = true;
    let mut checks = JoinSet::<CheckpointResult>::new();
    let mut inclusions = JoinSet::<InclusionResult>::new();
    let mut legacy_removed = HashSet::new();
    let mut store_removed = HashSet::new();
    let mut flush = tokio::time::interval(Duration::from_millis(500));
    flush.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

    loop {
        let step: Result<(), Box<dyn std::error::Error + Send + Sync>> = tokio::select! {
            message = socket.recv() => {
                match message {
                    Err(e) => Err(e.into()),
                    Ok(msg) => {
                        let frames = msg.into_vec();
                        let result: Result<(), Box<dyn std::error::Error + Send + Sync>> = (|| {
                            let [topic, body, counter] = frames.as_slice() else { return Err("incomplete sequence frames".into()) };
                            if topic.as_ref() != b"sequence" { return Err("unexpected sequence topic".into()); }
                            let (frame, event) = decode_sequence(body, counter).ok_or("invalid sequence frames")?;
                            if !seen_frame { tracing::info!("heartbeat shadow receiving sequence"); }
                            seen_frame = true;
                            last_frame = Instant::now();
                            enum ShadowAction {
                                Add(String),
                                Remove(String),
                                Connect(String),
                                Disconnect,
                            }
                            let now = now_unix_secs();
                            let action = match &event {
                                Notification::Add { txid, .. } => {
                                    legacy_removed.remove(txid);
                                    ShadowAction::Add(txid.clone())
                                }
                                Notification::Remove { txid, .. } => {
                                    legacy_removed.insert(txid.clone());
                                    ShadowAction::Remove(txid.clone())
                                }
                                Notification::Disconnect { hash } => {
                                    super::retire_block(state, hash);
                                    tracing::info!(source = "sequence", stage = "disconnect", %hash, "heartbeat_block");
                                    ShadowAction::Disconnect
                                }
                                Notification::Connect { hash } => {
                                    ShadowAction::Connect(hash.clone())
                                }
                            };
                            let was_complete = view.complete();
                            let applied = view.notify(frame, event);
                            if applied {
                                match &action {
                                    ShadowAction::Add(txid) => {
                                        store_removed.remove(txid);
                                        state
                                            .heartbeat_store
                                            .observe_add(txid.clone(), now);
                                    }
                                    ShadowAction::Remove(txid) => {
                                        // Evict from the server projection DAG immediately
                                        // (before the 500ms SSE remove batch flushes) so
                                        // RBF-replaced parents are never double-counted
                                        // alongside their replacement in `GreedyAncestorPacker`.
                                        state
                                            .heartbeat_store
                                            .remove_from_dag(txid);
                                        store_removed.insert(txid.clone());
                                    }
                                    ShadowAction::Connect(_)
                                    | ShadowAction::Disconnect => {}
                                }
                            }
                            if was_complete && !view.complete() {
                                tracing::info!(frame, "heartbeat shadow coverage incomplete; reconciling");
                                let reason = match &action {
                                    ShadowAction::Connect(_) => {
                                        "block_connected"
                                    }
                                    ShadowAction::Disconnect => {
                                        "block_disconnected"
                                    }
                                    ShadowAction::Add(_)
                                    | ShadowAction::Remove(_) => "sequence_gap",
                                };
                                state.heartbeat_store.set_coverage(
                                    Coverage::Partial {
                                        reason: reason.to_string(),
                                    },
                                );
                                if !matches!(action, ShadowAction::Connect(_)) {
                                    next_checkpoint = Instant::now();
                                }
                            }
                            match action {
                                ShadowAction::Connect(hash) => {
                                    tracing::info!(source = "sequence", stage = "connect", %hash, "heartbeat_block");
                                    if let Some(job) = observe_block(state, &hash, "sequence") {
                                        let ticket = view.block_ticket(&hash);
                                        if inclusions.len() < 4 {
                                            let state = Arc::clone(state);
                                            inclusions.spawn(async move {
                                                let result = job
                                                    .accepted_ids(&state.rpc)
                                                    .await;
                                                (job, ticket, result)
                                            });
                                        } else {
                                            tracing::warn!(%hash, "heartbeat shadow inclusion workers busy; relying on checkpoint");
                                        }
                                    }
                                    // Wait for in-flight block inclusion(s) before issuing the
                                    // post-Connect getrawmempool checkpoint so mined txids are
                                    // confirmed first rather than racing at 5s.
                                    next_checkpoint = if !inclusions.is_empty() {
                                        Instant::now() + POST_CONNECT_FALLBACK
                                    } else {
                                        Instant::now()
                                            + POST_CONNECT_UNTRACKED_DELAY
                                    };
                                }
                                ShadowAction::Disconnect => {
                                    next_checkpoint = Instant::now();
                                }
                                ShadowAction::Add(_)
                                | ShadowAction::Remove(_) => {}
                            }
                            Ok(())
                        })();
                        result
                    }
                }
            }
            Some(joined) = checks.join_next(), if !checks.is_empty() => {
                match joined {
                    Err(e) if e.is_cancelled() => Ok(()),
                    Err(e) => Err(e.into()),
                    Ok((ticket, result)) => {
                        let capacity_hit = matches!(result, Err(StatsError::CheckpointCapacity));
                        if capacity_hit {
                            capacity_limited = true;
                        } else if result.is_ok() {
                            capacity_limited = false;
                        }
                        let defer_for_inclusion = state
                            .heartbeat_store
                            .has_pending_inclusion(
                                now_unix_secs(),
                                POST_CONNECT_FALLBACK.as_secs(),
                            );
                        let was_complete = view.complete();
                        let mut installed = if defer_for_inclusion {
                            view.abort_checkpoint(ticket);
                            tracing::info!(
                                "deferring heartbeat checkpoint until pending block inclusion arrives"
                            );
                            false
                        } else {
                            match result {
                                Ok(cp) => view.finish_checkpoint(
                                    ticket,
                                    cp.txids,
                                    cp.mempool_sequence,
                                    true,
                                ),
                                Err(e) => {
                                    view.abort_checkpoint(ticket);
                                    tracing::warn!("heartbeat checkpoint unavailable: {e}");
                                    false
                                }
                            }
                        };
                        if installed {
                            // `view.members()` already reflects the post-fence
                            // snapshot plus any replayed A/R deltas, so drop
                            // buffered pre-checkpoint removals before syncing
                            // the store.
                            store_removed.clear();
                            let was_uninitialized =
                                !state.heartbeat_store.is_initialized();
                            let initial_hydration = if was_uninitialized {
                                load_sqlite_hydration(Arc::clone(state)).await
                            } else {
                                Vec::new()
                            };
                            let members_owned: Vec<String> =
                                view.members().cloned().collect();
                            let complete = view.complete();
                            let store = Arc::clone(&state.heartbeat_store);
                            let ts = now_unix_secs();
                            match tokio::task::spawn_blocking(move || {
                                let refs: Vec<&String> =
                                    members_owned.iter().collect();
                                store.install_checkpoint_with_hydration(
                                    &refs,
                                    complete,
                                    ts,
                                    &initial_hydration,
                                );
                            })
                            .await
                            {
                                Ok(()) => {
                                    state.heartbeat_store.warm_snapshot_async();
                                }
                                Err(err) => {
                                    installed = false;
                                    tracing::error!(
                                        error = %err,
                                        "heartbeat shadow checkpoint install task failed"
                                    );
                                }
                            }
                        } else if was_complete && !view.complete() {
                            state.heartbeat_store.set_coverage(
                                Coverage::Partial {
                                    reason: if defer_for_inclusion {
                                        "block_connected".to_string()
                                    } else {
                                        "checkpoint_failed".to_string()
                                    },
                                },
                            );
                        }
                        tracing::info!(installed, deferred = defer_for_inclusion, members = view.members().len(), complete = view.complete(), "heartbeat shadow checkpoint");
                        next_checkpoint = Instant::now() + if installed {
                            RECONCILE
                        } else if defer_for_inclusion {
                            RETRY
                        } else if capacity_hit {
                            CAPACITY_BACKOFF
                        } else if !inclusions.is_empty() {
                            POST_CONNECT_FALLBACK
                        } else {
                            RETRY
                        };
                        Ok(())
                    }
                }
            }
            Some(joined) = inclusions.join_next(), if !inclusions.is_empty() => {
                match joined {
                    Err(e) => Err(e.into()),
                    Ok((job, ticket, result)) => {
                        if let Ok(info) = result {
                            state.heartbeat_blocks.publish_inclusion_if_current(
                                state, &job, &info,
                            );
                            if let Some(ticket) = ticket {
                                state.heartbeat_blocks.if_current(&job, || {
                                    view.apply_block(ticket, &info.hash, &info.txids)
                                });
                            }
                        }
                        if inclusions.is_empty() && !view.complete() {
                            next_checkpoint = Instant::now();
                        }
                        Ok(())
                    }
                }
            }
            _ = flush.tick() => {
                // Refresh a potentially half-open transport. Silence says nothing
                // about mining, readiness or the cause of a departure.
                flush_removals(state, &mut legacy_removed, &mut store_removed);
                if last_frame.elapsed() > Duration::from_secs(120) {
                    Err("refreshing quiet sequence subscription".into())
                } else {
                    Ok(())
                }
            }
        };
        if let Err(e) = step {
            flush_removals(state, &mut legacy_removed, &mut store_removed);
            return Err(e);
        }
        if legacy_removed.len() >= BATCH_CAP || store_removed.len() >= BATCH_CAP
        {
            flush_removals(state, &mut legacy_removed, &mut store_removed);
        }
        if seen_frame && checks.is_empty() && Instant::now() >= next_checkpoint
        {
            if state.heartbeat_store.has_pending_inclusion(
                now_unix_secs(),
                POST_CONNECT_FALLBACK.as_secs(),
            ) {
                next_checkpoint = Instant::now() + RETRY;
            } else if let Some(ticket) = view.begin_checkpoint() {
                let state = Arc::clone(state);
                checks.spawn(async move {
                    let result =
                        state.rpc.membership_checkpoint(capacity_limited).await;
                    (ticket, result)
                });
            }
        }
    }
}

fn flush_removals(
    state: &StatsState,
    legacy_removed: &mut HashSet<String>,
    store_removed: &mut HashSet<String>,
) {
    if !store_removed.is_empty() {
        let txids: Vec<String> = store_removed.drain().collect();
        state.heartbeat_store.observe_remove(txids);
    }
    if !legacy_removed.is_empty() {
        if state.heartbeat_tx.receiver_count() > 0 {
            let txids: Vec<String> = legacy_removed.drain().collect();
            let _ =
                state.heartbeat_tx.send(HeartbeatEvent::TxRemoved { txids });
        } else {
            legacy_removed.clear();
        }
    }
}

async fn load_sqlite_hydration(
    state: Arc<StatsState>,
) -> Vec<TxMetadataHydration> {
    tokio::task::spawn_blocking(move || {
        let conn = match state.db.get() {
            Ok(conn) => conn,
            Err(e) => {
                tracing::warn!(
                    "heartbeat SQLite hydration: DB pool error: {e}"
                );
                return Vec::new();
            }
        };
        match db::query_recent_mempool_txs(&conn, 0, 200_000) {
            Ok(rows) => {
                let entries: Vec<TxMetadataHydration> = rows
                    .into_iter()
                    .map(|row| TxMetadataHydration {
                        txid: row.txid,
                        first_seen: (row.first_seen > 0)
                            .then_some(row.first_seen),
                        fee: Some(row.fee),
                        vsize: Some(row.vsize),
                        value: (row.value > 0).then_some(row.value),
                        flags: row.tx_flags
                            | TxFlags::from_notable_type(
                                row.notable_type.as_deref(),
                            ),
                        op_return_text: row.op_return_text,
                    })
                    .collect();
                tracing::info!(
                    total = entries.len(),
                    "heartbeat SQLite pre-checkpoint hydration loaded"
                );
                entries
            }
            Err(e) => {
                tracing::warn!(
                    "heartbeat SQLite hydration: query_recent_mempool_txs failed: {e}"
                );
                Vec::new()
            }
        }
    })
    .await
    .unwrap_or_default()
}

fn now_unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}
