// heartbeat-sse.js: Heartbeat v2 snapshot installation and incremental
// SSE effect reconciliation (with compatibility re-exports for callers/tests).

import { getState, FLATLINE_PX_PER_SEC, HEAD_POSITION_FRAC } from './heartbeat-state.js';
import { resolveInterBlockSeconds, effectiveBlockWallTime, snapZoomClamped, syncPixelGridLock } from './heartbeat-timeline.js';
import { installNextBlockProjection } from './heartbeat-projection.js';
import { playBlockCue, playNotableCue } from './heartbeat-audio.js';
import {
    isRevealEligible, PENDING_GRACE_MS, decodeTxFlags, notableFlags,
    anyNotable, computeBrickHeight, compactTupleToTx, txidJitter,
    txidSkylineOffset, nowPerfMs, organicColCap, planOrderedSkylineColumns,
    findColumnWithRoom, ensureSegMaps, getLiveFlatline, getActiveFlatlines,
    countRemainingMempool, findPendingBlockIndex, withLiveTimeline,
    shiftSegmentAnchors, shiftSegmentBlips, compressSealedFlatline,
    reservePendingBlockSlot, registerBlipInSeg, removeBlipFromArray,
    restackColumns, reserveBlipOrderSeqRange, buildBlip, updateBlipMetadata, updateBlipMetadataDetailed,
    rebuildRevealIndex, findInFlightBlip, maybeClearRemovedTxids,
    purgeInFlightTxids
} from './heartbeat-placement.js';
import {
    lookupBlipOnTimeline, hbV2FocusTx, hbV2StepSpotlight, hbV2SetPinnedTx,
    hbV2SetPinnedLineage, hbV2FocusLineageChain, hbV2PanToLineageSide,
    hbV2FocusBlockHeight, hbV2FocusPendingSlot,
    hbV2IsPendingSlotOffscreen, hbV2SetConnectionState
} from './heartbeat-nav.js';
import {
    processLiveBlock, applyExactHarvest, drainHiddenTxsAcrossGap,
    flushTxBatch
} from './heartbeat-flush.js';
import './heartbeat-feed.js';

// Compatibility re-exports for heartbeat.js and test harnesses.
export {
    PENDING_GRACE_MS, decodeTxFlags, computeBrickHeight, compactTupleToTx,
    txidSkylineOffset, planOrderedSkylineColumns, ensureSegMaps,
    countRemainingMempool, withLiveTimeline, shiftSegmentAnchors,
    shiftSegmentBlips, compressSealedFlatline, reservePendingBlockSlot,
    registerBlipInSeg, restackColumns, buildBlip, updateBlipMetadata,
    rebuildRevealIndex, maybeClearRemovedTxids,
    hbV2FocusTx, hbV2StepSpotlight, hbV2SetPinnedTx, hbV2SetPinnedLineage,
    hbV2FocusLineageChain, hbV2PanToLineageSide,
    hbV2FocusBlockHeight, hbV2FocusPendingSlot, hbV2IsPendingSlotOffscreen,
    hbV2SetConnectionState,
    processLiveBlock, drainHiddenTxsAcrossGap, flushTxBatch
};

// ── Snapshot installation & keyed reconciliation (v2) ────────────────────

function syncBlocksFromSnapshot(_hb, payload, isResync, skipPendingReserve) {
    var missedCount = 0;
    if (!_hb._exactConfirmedByHash) _hb._exactConfirmedByHash = new Map();
    if (Array.isArray(payload.recent_confirmations)) {
        for (var ci = 0; ci < payload.recent_confirmations.length; ci++) {
            var conf = payload.recent_confirmations[ci];
            if (conf && conf.hash && Array.isArray(conf.txids)) {
                _hb._exactConfirmedByHash.set(conf.hash, {
                    height: conf.height || 0,
                    set: new Set(conf.txids)
                });
            }
        }
    }
    var recent = Array.isArray(payload.recent_blocks) ? payload.recent_blocks : [];
    if (recent.length > 0) {
        var sorted = recent.slice().sort(function(a, b) { return (a.height || 0) - (b.height || 0); });
        var hasBlocks = false;
        var maxH = 0;
        for (var ti = _hb.timeline.length - 1; ti >= 0; ti--) {
            if (_hb.timeline[ti].type === 'block') {
                hasBlocks = true;
                if (_hb.timeline[ti].height > maxH) maxH = _hb.timeline[ti].height;
            }
        }

        if (!isResync && !hasBlocks && typeof window.pushHeartbeatBlocks === 'function') {
            var replayList = [];
            for (var i = 0; i < sorted.length; i++) {
                var interSec = resolveInterBlockSeconds(sorted[i]);
                if (interSec === null && i > 0 && sorted[i].timestamp && sorted[i - 1].timestamp) {
                    interSec = sorted[i].timestamp - sorted[i - 1].timestamp;
                }
                replayList.push({
                    hash: sorted[i].hash || null,
                    height: sorted[i].height,
                    timestamp: sorted[i].timestamp,
                    observed_at: sorted[i].observed_at || 0,
                    tx_count: sorted[i].tx_count,
                    total_fees: sorted[i].total_fees,
                    size: sorted[i].size,
                    weight: sorted[i].weight,
                    miner: sorted[i].miner || null,
                    inter_block_seconds: interSec
                });
            }
            window.pushHeartbeatBlocks(JSON.stringify(replayList), true);
        } else if (hasBlocks && typeof window.pushHeartbeatBlocks === 'function') {
            // Append blocks newer than our current tip, plus any out-of-order block
            // that matches a reserved pending_block slot so it converts cleanly.
            var missed = [];
            for (var mi = 0; mi < sorted.length; mi++) {
                var mb = sorted[mi];
                var matchesPending = mb.hash && findPendingBlockIndex(_hb, mb.hash) >= 0;
                if ((mb.height || 0) > maxH || matchesPending) missed.push(mb);
            }
            if (missed.length > 0) {
                missedCount = missed.length;
                // Cancel any in-flight chunked carry before advancing across missed blocks;
                // on resync, _hbV2InstallSnapshotInner immediately installs the authoritative
                // mempool onto the final live flatline so intermediate carries are unnecessary.
                if (_hb._carryRaf) { cancelAnimationFrame(_hb._carryRaf); _hb._carryRaf = null; }
                _hb._pendingCarry = null;
                _hb._pendingCarryByTxid = null;
                var prevSuppress = _hb._suppressAnnounce;
                _hb._suppressAnnounce = true;
                for (var k = 0; k < missed.length; k++) {
                    _hb._harvestLive = !isResync;
                    _hb._revealPending = false;
                    window.pushHeartbeatBlocks(JSON.stringify([{
                        hash: missed[k].hash || null,
                        height: missed[k].height,
                        timestamp: missed[k].timestamp,
                        observed_at: missed[k].observed_at || 0,
                        tx_count: missed[k].tx_count,
                        total_fees: missed[k].total_fees,
                        size: missed[k].size,
                        weight: missed[k].weight,
                        miner: missed[k].miner || null,
                        inter_block_seconds: resolveInterBlockSeconds(missed[k])
                    }]), false);
                }
                _hb._suppressAnnounce = prevSuppress;
            }
        }

        var newestBlock = sorted[sorted.length - 1];
        var newestWall = effectiveBlockWallTime(newestBlock, Math.floor(Date.now() / 1000));
        if (newestWall > 0 && newestWall > (_hb.lastBlockTime || 0)) {
            _hb.lastBlockTime = newestWall;
        }
    }

    // Reserve pending_block slots for any snapshot pending_blocks not already on the timeline
    // (deferred until after initial pre-block backlog placement when skipPendingReserve is true).
    if (!skipPendingReserve && Array.isArray(payload.pending_blocks) && payload.pending_blocks.length > 0) {
        for (var pbi = 0; pbi < payload.pending_blocks.length; pbi++) {
            var pb = payload.pending_blocks[pbi];
            if (pb && pb.hash) {
                reservePendingBlockSlot(_hb, pb.hash, pb.observed_at);
            }
        }
    }

    // Remove any orphaned pending_block slot at the tail that is no longer in
    // payload.pending_blocks (confirmed blocks in recent_blocks were already
    // promoted above, so any remaining pending_block not in pending_blocks is stale).
    var validHashes = new Set();
    if (Array.isArray(payload.pending_blocks)) {
        for (var vp = 0; vp < payload.pending_blocks.length; vp++) {
            if (payload.pending_blocks[vp] && payload.pending_blocks[vp].hash) {
                validHashes.add(payload.pending_blocks[vp].hash);
            }
        }
    }
    for (var oi = _hb.timeline.length - 1; oi >= Math.max(0, _hb.timeline.length - 64); oi--) {
        var oSeg = _hb.timeline[oi];
        if (oSeg.type === 'pending_block' && (!oSeg.hash || !validHashes.has(oSeg.hash))) {
            var oWidth = Math.max(0, (oSeg.x_end || oSeg.x_start) - oSeg.x_start);
            var oEnd = oSeg.x_end !== null ? oSeg.x_end : (oSeg.x_start + oWidth);
            if (_hb.hoveredPendingBlock === oSeg) _hb.hoveredPendingBlock = null;
            _hb.timeline.splice(oi, 1);
            mergeAdjacentFlatlines(_hb, oi, oWidth, oEnd);
        }
    }
    return missedCount;
}

export function hbV2InstallSnapshot(payloadJson, isResync) {
    var _hb = /** @type {HeartbeatState} */ (getState());
    if (!_hb) return;

    var payload;
    try {
        payload = typeof payloadJson === 'string' ? JSON.parse(payloadJson) : payloadJson;
    } catch (err) {
        console.warn('[heartbeat] hbV2InstallSnapshot parse error:', err);
        return;
    }
    if (!payload || typeof payload !== 'object') return;

    return withLiveTimeline(_hb, function() {
        _hb.hoveredBlock = null;
        _hb._focusedBlock = null;
        return _hbV2InstallSnapshotInner(_hb, payload, isResync);
    });
}

function _hbV2InstallSnapshotInner(_hb, payload, isResync) {
    _hb._coverage = payload.coverage || { status: 'unknown' };
    _hb._lastSseEventTs = Date.now() / 1000;
    installNextBlockProjection(_hb, payload.next_block || null, { animate: false });

    // Finalize any active block reveal BEFORE syncing new snapshot blocks so its
    // sealed pre-block flatline (`oldSeg`) is stripped of unharvested bricks and
    // compressed cleanly into history. Dropping `_hb._reveal = null` afterwards
    // without doing this fossilizes `oldSeg` at full live width (~20,000px) with
    // stale bricks permanently visible between two confirmed blocks.
    if (_hb._reveal) {
        var rvOld = _hb._reveal.oldSeg;
        var rvSpike = _hb._reveal.spikeSeg;
        var rvInter = _hb._reveal.interBlock;
        if (_hb._reveal.newSeg) _hb._reveal.newSeg._revealLineEnd = undefined;
        _hb._reveal = null;
        if (rvOld) {
            rvOld._revealFade = undefined;
            rvOld._hasAbsorbing = false;
            rvOld._absorbingList = null;
            rvOld.blips = [];
            if (rvOld._blipsByTxid) rvOld._blipsByTxid.clear();
            if (rvOld._colBlips) rvOld._colBlips.clear();
            rvOld._colHeights = {};
            rvOld._maxColHeight = 0;
            if (!rvOld._compressed) {
                var rvSpikeIdx = rvSpike
                    ? _hb.timeline.indexOf(rvSpike)
                    : (_hb.timeline.indexOf(rvOld) + 1);
                compressSealedFlatline(_hb, rvOld, rvSpikeIdx, rvInter);
            }
        }
    }

    var preActiveFlatlines = getActiveFlatlines(_hb);
    var preTotalActiveBlips = 0;
    for (var pafc = 0; pafc < preActiveFlatlines.length; pafc++) {
        preTotalActiveBlips += preActiveFlatlines[pafc]._blipsByTxid.size;
    }
    var deferPendingForInitial = (!isResync || preTotalActiveBlips === 0)
        && Array.isArray(payload.pending_blocks)
        && payload.pending_blocks.length > 0;

    // Sync confirmations and recent blocks before placing mempool txs; on initial load
    // with pending_blocks, reserve the pending_block slot AFTER placing pre-block txs so
    // the waiting mempool sits to the LEFT of the pending slot ready to absorb into it.
    var missedBlocksCount = syncBlocksFromSnapshot(_hb, payload, !!isResync, deferPendingForInitial);

    var liveSeg = getLiveFlatline(_hb);
    if (!liveSeg) return;

    // Cancel any in-flight reveal or chunked snapshot/carry placement and clear
    // transient queues. Leaving _reveal/_carryRaf alive across a resync snapshot
    // (after clearing _removedTxids) would resurrect already-confirmed bricks once
    // rAF resumes or the reveal lays stale leftovers.
    if (_hb._reveal) {
        if (_hb._reveal.oldSeg) _hb._reveal.oldSeg._revealFade = undefined;
        if (_hb._reveal.newSeg) _hb._reveal.newSeg._revealLineEnd = undefined;
        _hb._reveal = null;
    }
    _hb._pendingReveal = null;
    if (_hb._historyRaf) { cancelAnimationFrame(_hb._historyRaf); _hb._historyRaf = null; }
    _hb._pendingSnapshot = null;
    if (_hb._carryRaf) { cancelAnimationFrame(_hb._carryRaf); _hb._carryRaf = null; }
    _hb._pendingCarry = null;
    _hb._pendingCarryByTxid = null;
    if (!_hb._pendingAdds) _hb._pendingAdds = new Map();
    else _hb._pendingAdds.clear();
    if (_hb._hiddenTxMap) _hb._hiddenTxMap.clear();
    if (_hb._hiddenPendingBlocks) _hb._hiddenPendingBlocks.clear();
    if (Array.isArray(_hb._blockQueue) && _hb._blockQueue.length > 0) _hb._blockQueue = [];
    if (_hb._txBatchQueue && typeof _hb._txBatchQueue.clear === 'function') _hb._txBatchQueue.clear();
    else _hb._txBatchQueue = new Map();
    if (!_hb._removedTxids) _hb._removedTxids = new Set();
    else _hb._removedTxids.clear();
    _hb._deferredDetails = new Map();

    var rawTxs = Array.isArray(payload.transactions) ? payload.transactions : [];
    var maxStack = (_hb.height || 400) * 0.35;
    var nowSec = Date.now() / 1000;
    var isHiddenNow = typeof document !== 'undefined' && document.hidden;
    // Anchor hidden-tab recovery to the authoritative resync timestamp so waking up
    // hours later does not replay an 8-hour empty gap across already-synced state.
    if (isHiddenNow && _hb._hiddenSince > 0) {
        _hb._hiddenSince = nowSec;
    }

    // ── Non-destructive keyed reconciliation on resync ──
    var activeFlatlines = getActiveFlatlines(_hb);
    var totalActiveBlips = 0;
    for (var afc = 0; afc < activeFlatlines.length; afc++) {
        totalActiveBlips += activeFlatlines[afc]._blipsByTxid.size;
    }

    // Use a clean deterministic re-layout on heavy resyncs (missed blocks, hidden tab,
    // massive churn > 500 txs, or an already distorted live flatline) while keeping
    // small visible resyncs non-destructive in place so nothing shifts under the cursor.
    var forceCleanRelayout = !isResync || totalActiveBlips === 0 || missedBlocksCount > 0 || isHiddenNow;
    if (!forceCleanRelayout && activeFlatlines.length === 1) {
        var incomingQuickSet = new Set();
        for (var qi0 = 0; qi0 < rawTxs.length; qi0++) {
            var qtx0 = rawTxs[qi0];
            var qid0 = Array.isArray(qtx0) ? qtx0[0] : (qtx0 && qtx0.txid);
            if (qid0) incomingQuickSet.add(qid0);
        }
        var estRemoved = 0;
        liveSeg._blipsByTxid.forEach(function(_, k) {
            if (!incomingQuickSet.has(k)) estRemoved++;
        });
        var estAdded = 0;
        incomingQuickSet.forEach(function(k) {
            if (!liveSeg._blipsByTxid.has(k)) estAdded++;
        });
        var hasSkyscraper = false;
        if (liveSeg._colHeights) {
            for (var hck in liveSeg._colHeights) {
                if (liveSeg._colHeights[hck] > 220) { hasSkyscraper = true; break; }
            }
        }
        if (estAdded > 500 || estRemoved > 500 || hasSkyscraper) {
            forceCleanRelayout = true;
        }
    }

    if (isResync && !forceCleanRelayout && totalActiveBlips > 0) {
        liveSeg._loadFillCount = 0;
        var incomingMap = new Map();
        var incomingOrder = [];
        for (var ii = 0; ii < rawTxs.length; ii++) {
            var parsed = compactTupleToTx(rawTxs[ii]);
            if (!parsed || !parsed.txid) continue;
            if (!incomingMap.has(parsed.txid)) {
                incomingMap.set(parsed.txid, parsed);
                incomingOrder.push(parsed);
            }
        }

        // Reconcile removals & updates across ALL active flatlines (both the open live
        // flatline and any flatline sealed by an unresolved pending_block) so resync never
        // duplicates 64k pre-block bricks onto postFlatline while a block is pending.
        var dirtyBySeg = new Map();
        for (var afi = 0; afi < activeFlatlines.length; afi++) {
            var aSeg = activeFlatlines[afi];
            var aDirty = new Set();
            var toRemove = [];
            aSeg._blipsByTxid.forEach(function(blip, txid) {
                if (!incomingMap.has(txid)) {
                    toRemove.push(txid);
                }
            });
            for (var ri = 0; ri < toRemove.length; ri++) {
                var rTxid = toRemove[ri];
                var rBlip = aSeg._blipsByTxid.get(rTxid);
                if (!rBlip) continue;
                aSeg._blipsByTxid.delete(rTxid);
                rBlip._removed = true;
                removeBlipFromArray(aSeg, rBlip);
                aDirty.add(rBlip.gridX);
                if (_hb.hoveredBlip === rBlip) _hb.hoveredBlip = null;
                // Clear the canvas blip ref if removed, but NEVER clear _hb._pinnedTxid:
                // WASM updates the pinned panel with confirmed/removed status.
                if (_hb._pinnedBlip === rBlip) _hb._pinnedBlip = null;
            }
            if (aSeg._absorbingList) {
                var keptAbsR = [];
                for (var ari = 0; ari < aSeg._absorbingList.length; ari++) {
                    var arb = aSeg._absorbingList[ari];
                    if (arb && !arb._removed && arb.fadeStart > 0) keptAbsR.push(arb);
                }
                if (keptAbsR.length > 0) {
                    aSeg._absorbingList = keptAbsR;
                } else {
                    aSeg._absorbingList = null;
                    aSeg._hasAbsorbing = false;
                }
            } else if (aSeg._hasAbsorbing && aSeg.blips.length === 0) {
                aSeg._hasAbsorbing = false;
            }
            if (aDirty.size > 0) dirtyBySeg.set(aSeg, aDirty);
        }

        var newTxs = [];
        for (var ni = 0; ni < incomingOrder.length; ni++) {
            var itx = incomingOrder[ni];
            var existing = null;
            var existingSeg = null;
            for (var afi2 = 0; afi2 < activeFlatlines.length; afi2++) {
                if (activeFlatlines[afi2]._blipsByTxid.has(itx.txid)) {
                    existingSeg = activeFlatlines[afi2];
                    existing = existingSeg._blipsByTxid.get(itx.txid);
                    break;
                }
            }
            if (existing) {
                var changeKind = updateBlipMetadataDetailed(existing, itx);
                if (changeKind === 2) {
                    var sd = dirtyBySeg.get(existingSeg);
                    if (!sd) { sd = new Set(); dirtyBySeg.set(existingSeg, sd); }
                    sd.add(existing.gridX);
                } else if (changeKind === 1 && existingSeg && existingSeg._colBlips) {
                    var lodCol = existingSeg._colBlips.get(existing.gridX);
                    if (lodCol) lodCol._lod = null;
                }
            } else {
                newTxs.push(itx);
            }
        }

        dirtyBySeg.forEach(function(cols, seg) {
            if (cols.size > 0) restackColumns(seg, cols);
        });

        // Append newly discovered txids in strict chronological order without piling
        // into skyscrapers or leaving a detached island after a sparse/disconnected
        // gap: preserve server arrival order on equal `first_seen`, anchor right after
        // the last dense brick column when empty space already exists behind headGx,
        // and place monotonically left-to-right.
        if (newTxs.length > 0) {
            newTxs.sort(function(a, b) {
                var aKnown = (a.first_seen || 0) > 0 ? 1 : 0;
                var bKnown = (b.first_seen || 0) > 0 ? 1 : 0;
                if (aKnown !== bKnown) return aKnown - bKnown;
                if (aKnown === 1 && a.first_seen !== b.first_seen) return a.first_seen - b.first_seen;
                return 0;
            });
            var resyncSoftMax = Math.min(maxStack, 160);
            var minGx = Math.ceil(liveSeg.x_start / 5) * 5;
            var newHeights = new Float32Array(newTxs.length);
            var newTotalH = 0;
            for (var nhi = 0; nhi < newTxs.length; nhi++) {
                var nt0 = newTxs[nhi];
                var nNot0 = anyNotable(notableFlags(nt0));
                var nbh0 = computeBrickHeight(nt0.vsize, nNot0, txidJitter(nt0.txid));
                newHeights[nhi] = nbh0;
                newTotalH += nbh0;
            }
            var targetCols = Math.max(1, Math.ceil(newTotalH / 65));
            var neededSpan = targetCols * 5;
            var headGx = Math.max(minGx, Math.floor(_hb.virtualX / 5) * 5);
            // Locate the rightmost column that already holds settled bricks so
            // resync recovery backfills any empty gap directly instead of jumping
            // past it and stranding older first_seen txs at the far right edge.
            var lastBrickGx = -1;
            if (liveSeg._colHeights) {
                for (var ck in liveSeg._colHeights) {
                    if (liveSeg._colHeights[ck] > 0) {
                        var gxNum = Number(ck);
                        if (gxNum >= minGx && gxNum > lastBrickGx) lastBrickGx = gxNum;
                    }
                }
            }
            var startGx;
            var hasEmptyGap = lastBrickGx >= minGx && (headGx - lastBrickGx) > 20;
            if (hasEmptyGap) {
                startGx = lastBrickGx + 5;
                var gapCols = Math.max(1, Math.floor((headGx - startGx) / 5));
                var desiredCols = Math.min(gapCols, Math.max(targetCols * 2, 20));
                if (neededSpan > (headGx - startGx)) {
                    _hb.virtualX = startGx + neededSpan + 10;
                    headGx = Math.floor(_hb.virtualX / 5) * 5;
                } else {
                    // Compact unused trailing void when no bricks exist past lastBrickGx
                    // so small resyncs (e.g. 80-120 txs over a wide gap) don't turn into dust.
                    headGx = startGx + desiredCols * 5;
                    _hb.virtualX = headGx + 10;
                    if (typeof liveSeg._snapshotTailX === 'number' && liveSeg._snapshotTailX > headGx) {
                        liveSeg._snapshotTailX = lastBrickGx >= minGx ? lastBrickGx : undefined;
                    }
                    if (typeof liveSeg._carryEndX === 'number' && liveSeg._carryEndX > headGx) {
                        liveSeg._carryEndX = lastBrickGx >= minGx ? lastBrickGx : undefined;
                    }
                }
            } else if (newTxs.length > 100) {
                startGx = headGx + 5;
                _hb.virtualX = Math.max(_hb.virtualX, startGx + neededSpan + 10);
                headGx = Math.floor(_hb.virtualX / 5) * 5;
            } else {
                startGx = Math.max(minGx, headGx - neededSpan);
                if (newTxs.length > 30 && startGx + neededSpan + 10 > _hb.virtualX) {
                    _hb.virtualX = startGx + neededSpan + 10;
                    headGx = Math.floor(_hb.virtualX / 5) * 5;
                }
            }
            var availCols = Math.max(1, Math.floor(Math.max(5, headGx - startGx) / 5));
            var usePlannedCols = hasEmptyGap || newTxs.length > 100;
            var plannedNewCols = usePlannedCols
                ? planOrderedSkylineColumns(newTxs, newHeights, newTxs.length, availCols, resyncSoftMax)
                : null;
            var resyncHardMax = Math.min(maxStack, 185);
            var incBaseMinGx = minGx;
            if (!usePlannedCols) {
                if (typeof liveSeg._carryEndX === 'number') {
                    incBaseMinGx = Math.max(incBaseMinGx, Math.ceil(liveSeg._carryEndX / 5) * 5 + 5);
                }
                if (typeof liveSeg._snapshotTailX === 'number') {
                    incBaseMinGx = Math.max(incBaseMinGx, Math.ceil(liveSeg._snapshotTailX / 5) * 5 + 5);
                }
                if (incBaseMinGx > headGx) incBaseMinGx = headGx;
            }
            // When back-placing small incremental resyncs by timestamp age, anchor any
            // leading older/unknown prefix at or left of the earliest age-placed tx so
            // an older tx never advances `lastPlacedGx` to `headGx` ahead of recent ones.
            var prefixAnchorGx = startGx;
            if (!usePlannedCols) {
                var earliestAgeGx = headGx;
                for (var ei0 = 0; ei0 < newTxs.length; ei0++) {
                    var ets0 = newTxs[ei0].first_seen || 0;
                    if (ets0 > 0) {
                        var eAge0 = Math.max(0, nowSec - ets0);
                        if (eAge0 <= 300) {
                            var eGx = Math.max(incBaseMinGx, Math.min(headGx, headGx - Math.round((eAge0 * FLATLINE_PX_PER_SEC) / 5) * 5));
                            if (eGx < earliestAgeGx) earliestAgeGx = eGx;
                        }
                    }
                }
                prefixAnchorGx = Math.max(incBaseMinGx, Math.min(startGx, earliestAgeGx));
            }
            var lastPlacedGx = usePlannedCols ? startGx : incBaseMinGx;
            for (var ai = 0; ai < newTxs.length; ai++) {
                var ntx = newTxs[ai];
                var gx;
                var nAge = ntx.first_seen > 0 ? Math.max(0, nowSec - ntx.first_seen) : -1;
                if (!usePlannedCols && nAge >= 0 && nAge <= 300) {
                    var ageCols = Math.round((nAge * FLATLINE_PX_PER_SEC) / 5);
                    gx = Math.max(incBaseMinGx, Math.min(headGx, headGx - ageCols * 5));
                } else if (plannedNewCols) {
                    gx = startGx + plannedNewCols[ai] * 5;
                } else {
                    var colIdx = Math.floor((ai * availCols) / newTxs.length);
                    gx = Math.min(headGx, prefixAnchorGx + Math.max(0, Math.min(availCols - 1, colIdx)) * 5);
                }
                if (gx < lastPlacedGx) gx = lastPlacedGx;
                var nBlip = buildBlip(ntx, gx, gx, 0, nowSec, false);
                var rSlot = findColumnWithRoom(
                    _hb, liveSeg, gx, lastPlacedGx, headGx, nBlip.brickH,
                    resyncSoftMax, resyncHardMax, 24, true, true
                );
                gx = rSlot.gx;
                var sy = rSlot.sy;
                headGx = rSlot.maxGx;
                lastPlacedGx = gx;
                nBlip.x = gx;
                nBlip.gridX = gx;
                nBlip.stackY = sy;
                nBlip.height = sy + nBlip.brickH;
                registerBlipInSeg(liveSeg, nBlip);
                if (anyNotable(notableFlags(ntx)) && window._notableFeed) {
                    window._notableFeed(ntx);
                }
            }
        }

        if (_hb._pinnedTxid) {
            _hb._pinnedBlip = null;
            for (var afi3 = 0; afi3 < activeFlatlines.length; afi3++) {
                if (activeFlatlines[afi3]._blipsByTxid.has(_hb._pinnedTxid)) {
                    _hb._pinnedBlip = activeFlatlines[afi3]._blipsByTxid.get(_hb._pinnedTxid);
                    break;
                }
            }
        }
        return;
    }

    // ── Initial ordered backlog placement (and clean full resync re-layout) ──
    // If a clean full re-layout is running while pending_block slot(s) exist on the
    // tail, unwind them so bucket 0 lands LEFT of the earliest pending slot and slots
    // are re-reserved cleanly between pre-pending and post-pending buckets.
    if (isResync && Array.isArray(payload.pending_blocks) && payload.pending_blocks.length > 0) {
        deferPendingForInitial = true;
    }
    if (deferPendingForInitial) {
        while (_hb.timeline.length >= 3) {
            var tailF = _hb.timeline[_hb.timeline.length - 1];
            var prevP = _hb.timeline[_hb.timeline.length - 2];
            if (tailF.type === 'flatline' && tailF.x_end === null
                && (isResync || !tailF.blips || tailF.blips.length === 0)
                && prevP.type === 'pending_block') {
                _hb.timeline.pop(); // empty post-flatline
                var poppedP = _hb.timeline.pop(); // pending_block
                if (_hb.hoveredPendingBlock === poppedP) _hb.hoveredPendingBlock = null;
                var prevPre = _hb.timeline[_hb.timeline.length - 1];
                if (prevPre && prevPre.type === 'flatline') {
                    prevPre.x_end = null;
                    prevPre._pendingForHash = null;
                    _hb.virtualX = Math.max(prevPre.x_start, poppedP.x_start);
                }
            } else {
                break;
            }
        }
        liveSeg = getLiveFlatline(_hb);
        if (!liveSeg) return;
    }

    // Sort pending blocks chronologically and partition rawTxs into buckets:
    // bucket 0 (left of pending[0]), buckets 1..N-1 (between pending[k-1] and pending[k]),
    // and bucket N (right of pending[N-1]).
    var sortedPending = [];
    /** @type {any[][]} */
    var postPendingBuckets = [];
    if (deferPendingForInitial) {
        for (var epo = 0; epo < payload.pending_blocks.length; epo++) {
            var epb = payload.pending_blocks[epo];
            if (epb && epb.hash) {
                sortedPending.push(epb);
            }
        }
        sortedPending.sort(function(a, b) {
            return (a.observed_at || 0) - (b.observed_at || 0);
        });
        for (var pbi0 = 0; pbi0 < sortedPending.length; pbi0++) {
            postPendingBuckets.push([]);
        }
    }

    var TARGET_COL_H = 65;
    var parsedTxs = new Array(rawTxs.length);
    var parsedHeights = new Float32Array(rawTxs.length);
    var parsedCount = 0;
    var totalBrickH = 0;
    var needsChronoSort = false;
    var prevParsedTs = 0;
    for (var pi = 0; pi < rawTxs.length; pi++) {
        var ptx = compactTupleToTx(rawTxs[pi]);
        if (!ptx || !ptx.txid) continue;
        if (_hb._removedTxids && _hb._removedTxids.has(ptx.txid)) continue;
        if (deferPendingForInitial && sortedPending.length > 0) {
            var placedBucket = -1;
            for (var pbi1 = sortedPending.length - 1; pbi1 >= 0; pbi1--) {
                var pOrd = sortedPending[pbi1].observed_order || 0;
                var pObs = sortedPending[pbi1].observed_at || 0;
                if (pOrd > 0 && ptx.observed_order != null && ptx.observed_order > 0) {
                    if (ptx.observed_order > pOrd) {
                        placedBucket = pbi1;
                        break;
                    }
                } else if (pObs > 0 && ptx.first_seen > pObs) {
                    placedBucket = pbi1;
                    break;
                }
            }
            if (placedBucket >= 0) {
                postPendingBuckets[placedBucket].push(ptx);
                continue;
            }
        }
        var pTs = ptx.first_seen > 0 ? ptx.first_seen : 0;
        if (parsedCount > 0 && pTs < prevParsedTs) needsChronoSort = true;
        prevParsedTs = pTs;
        var pFlags = notableFlags(ptx);
        var pNotable = anyNotable(pFlags);
        var pJitter = txidJitter(ptx.txid);
        var pH = computeBrickHeight(ptx.vsize, pNotable, pJitter);
        parsedTxs[parsedCount] = ptx;
        parsedHeights[parsedCount] = pH;
        parsedCount++;
        totalBrickH += pH;
    }
    parsedTxs.length = parsedCount;
    // Server snapshots arrive pre-sorted in canonical `(first_seen, order_rank, txid)`
    // order so `needsChronoSort` is false in O(n). Only sort when an external or
    // test payload arrives out of timestamp order (stable sort preserves tie order).
    if (needsChronoSort && parsedCount > 1) {
        parsedTxs.sort(function(a, b) {
            var fa = a.first_seen > 0 ? a.first_seen : 0;
            var fb = b.first_seen > 0 ? b.first_seen : 0;
            return fa - fb;
        });
        for (var si0 = 0; si0 < parsedCount; si0++) {
            var sTx = parsedTxs[si0];
            var sJit = txidJitter(sTx.txid);
            parsedHeights[si0] = computeBrickHeight(sTx.vsize, anyNotable(notableFlags(sTx)), sJit);
        }
    }

    var CHUNK_SIZE = 4000;
    var hiddenAtInstall = typeof document !== 'undefined' && document.hidden;
    // Double-buffer heavy visible resyncs (> CHUNK_SIZE) into an off-screen staging
    // segment across rAF chunks and swap atomically on completion so returning to a
    // hidden tab never wipes the canvas blank or paints columns left-to-right.
    var stageResync = isResync && !hiddenAtInstall && parsedCount > CHUNK_SIZE;
    var deferVirtualX = stageResync && !deferPendingForInitial;
    var preStageTxids = null;
    if (deferVirtualX) {
        ensureSegMaps(liveSeg);
        preStageTxids = new Set();
        liveSeg._blipsByTxid.forEach(function(_, k) { preStageTxids.add(k); });
    } else {
        liveSeg.blips = [];
        liveSeg._blipsByTxid = new Map();
        liveSeg._colHeights = {};
        liveSeg._colBlips = new Map();
        liveSeg._maxColHeight = 0;
        liveSeg._hasAbsorbing = false;
        liveSeg._absorbingList = null;
        liveSeg._snapshotEndX = undefined;
        liveSeg._snapshotTailX = undefined;
    }

    var elapsedSinceBlock = _hb.lastBlockTime > 0 ? Math.max(0, nowSec - _hb.lastBlockTime) : 0;
    var volumeCols = Math.max(1, Math.ceil(totalBrickH / TARGET_COL_H));
    var volumeWidth = volumeCols * 5;
    // Cap elapsed-time stretch so a long slow block with a light mempool never
    // smears the snapshot into a 2px dust ribbon across tens of thousands of pixels.
    var rawTimeWidth = Math.min(elapsedSinceBlock, 300) * FLATLINE_PX_PER_SEC;
    var timeWidth = Math.min(rawTimeWidth, Math.max(volumeWidth * 2, 1500));
    var startGridX = Math.ceil(liveSeg.x_start / 5) * 5;
    var neededX = startGridX + Math.max(20, timeWidth, volumeWidth);
    var targetVirtualX = isResync ? neededX : Math.max(_hb.virtualX, neededX);
    var usableCols = Math.max(1, Math.floor((targetVirtualX - startGridX) / 5));
    var usableSpan = usableCols * 5;
    var snapshotEndX = startGridX + usableSpan;
    if (snapshotEndX + 0.01 > targetVirtualX) {
        targetVirtualX = snapshotEndX + 0.01;
    }
    var flatlineSpan = targetVirtualX - liveSeg.x_start;
    var preserveCameraOnResync = !!(_hb._preserveCameraOnSnapshot && isResync);
    if (!deferVirtualX) {
        if (isResync) {
            // Compact away any pre-resync empty void or bloated live flatline.
            _hb.virtualX = targetVirtualX;
            liveSeg._carryEndX = undefined;
            if (!preserveCameraOnResync
                && !_hb._suppressLiveVisuals && _hb.autoFollow && !_hb._pinnedTxid
                && !_hb.isDragging && !_hb._pinching && !_hb._gestureActive && !_hb._momentumId
                && _hb.width > 0 && _hb.zoom > 0) {
                var headFracSync = _hb._liveHeadFrac || HEAD_POSITION_FRAC;
                _hb.viewOffset = _hb.virtualX - (_hb.width * headFracSync) / _hb.zoom;
            }
            if (preserveCameraOnResync) _hb._preserveCameraOnSnapshot = false;
        } else if (targetVirtualX > _hb.virtualX) {
            _hb.virtualX = targetVirtualX;
        }
        liveSeg._snapshotEndX = snapshotEndX;
        liveSeg._snapshotTailX = parsedCount > 0 ? (snapshotEndX - 5) : undefined;
        liveSeg._loadFillCount = parsedCount;
    }

    // Auto-fit zoom ONLY on initial load when auto-following and not pinned (never in history mode).
    // Only arm the load fade veil if initHeartbeat didn't already start one;
    // re-arming it after SYNCING has already faded in causes an abrupt blackout
    // flash and obscures the first half of the brick-rain cascade.
    if (!isResync && !_hb._suppressLiveVisuals && !_hb._loadFadeStart) {
        _hb._loadFadeStart = nowSec;
    }
    if (!isResync && !_hb._suppressLiveVisuals && _hb.autoFollow && !_hb._pinnedTxid && _hb.width && flatlineSpan > 10) {
        var fit = (_hb.width * 0.8) / flatlineSpan;
        var rawInitFit = Math.max(_hb.minZoom, Math.min(fit, 1.9));
        _hb.zoom = snapZoomClamped(rawInitFit, _hb.dpr, 'floor', _hb.minZoom, _hb.maxZoom).zoom;
        syncPixelGridLock(_hb);
        _hb.viewOffset = _hb.virtualX - (_hb.width * HEAD_POSITION_FRAC) / _hb.zoom;
        if (_hb.zoom < 1.5) {
            _hb._intro = { phase: 'hold', start: nowSec, fromZoom: _hb.zoom };
            _hb._introMinZoomStart = 0;
        }
    }

    // Strict chronological rate-modulated skyline: O(n) variable-capacity column
    // planning preserves exact left-to-right parent/child order across tabs while
    // real arrival-rate bursts & lulls shape the skyline organically. Within each
    // column, bricks stack strictly bottom-to-top in arrival order (matching live
    // gravity so same-column peel chains climb monotonically), while stamping
    // canonical `_orderSeq` so post-block carries remember sub-second order.
    var DROP_DURATION = (isResync || _hb._suppressLiveVisuals) ? 0 : 2.0;
    var dropOrigin = nowSec + ((isResync || _hb._suppressLiveVisuals) ? 0 : 0.05);
    _hb._introSweepEnd = DROP_DURATION > 0 ? (dropOrigin + DROP_DURATION) : 0;
    var softMaxStack = Math.min(maxStack, 160);
    var hardMaxStack = Math.min(maxStack, 185);
    var plannedCols = planOrderedSkylineColumns(parsedTxs, parsedHeights, parsedCount, usableCols, softMaxStack);
    var snapshotBaseSeq = reserveBlipOrderSeqRange(parsedCount);

    var planned = new Array(parsedCount);
    for (var pj = 0; pj < parsedCount; pj++) {
        planned[pj] = { tx: parsedTxs[pj], col: plannedCols[pj], orderSeq: snapshotBaseSeq + pj };
    }

    var notableTxs = [];
    var idx = 0;
    var lastPlacedCol = 0;
    var stagingSeg = stageResync ? {
        x_start: liveSeg.x_start,
        x_end: null,
        blips: [],
        _blipsByTxid: new Map(),
        _colHeights: {},
        _colBlips: new Map(),
        _maxColHeight: 0,
        _hasAbsorbing: false,
        _absorbingList: null,
        _sortedByX: false
    } : null;
    var snapRec = {
        seg: liveSeg,
        stagingSeg: stagingSeg,
        items: planned,
        nextIdx: 0,
        buildBlip: buildBlip,
        usableCols: usableCols,
        stagedStartGx: startGridX,
        endX: snapshotEndX,
        flushAll: /** @type {(() => void) | null} */ (null)
    };
    _hb._pendingSnapshot = snapRec;

    // If `curSeg.x_start` shifted mid-staging (e.g. via `compressSealedFlatline`,
    // `mergeAdjacentFlatlines`, or an out-of-order block insert), rebase every
    // already-staged brick by the exact 5px integer delta so chunks never mix
    // pre-shift and post-shift coordinates.
    var rebaseStagingIfShifted = function(curSeg) {
        if (!curSeg || !snapRec.stagingSeg) return;
        var curStartGx = Math.ceil(curSeg.x_start / 5) * 5;
        var stSeg = snapRec.stagingSeg;
        if (curStartGx === snapRec.stagedStartGx) {
            stSeg.x_start = curSeg.x_start;
            return;
        }
        var dGx = curStartGx - snapRec.stagedStartGx;
        stSeg.x_start = curSeg.x_start;
        if (stSeg.blips && stSeg.blips.length > 0) {
            ensureSegMaps(stSeg);
            stSeg._colHeights = {};
            stSeg._colBlips = new Map();
            stSeg._maxColHeight = 0;
            stSeg._sortedByX = false;
            for (var rbi = 0; rbi < stSeg.blips.length; rbi++) {
                var sb = stSeg.blips[rbi];
                if (!sb || sb._removed) continue;
                var ng = (sb.gridX !== undefined ? sb.gridX : sb.x) + dGx;
                if (ng < curStartGx) ng = curStartGx;
                sb.gridX = ng;
                sb.x = ng;
                if (sb.fadeStart === 0) {
                    var scol = stSeg._colBlips.get(ng);
                    if (!scol) { scol = []; stSeg._colBlips.set(ng, scol); }
                    scol.push(sb);
                    var ssy = stSeg._colHeights[ng] || 0;
                    sb.stackY = ssy;
                    sb.height = ssy + (sb.brickH || 0);
                    stSeg._colHeights[ng] = sb.height;
                    if (sb.height > stSeg._maxColHeight) stSeg._maxColHeight = sb.height;
                }
            }
        }
        snapRec.stagedStartGx = curStartGx;
    };

    // On initial load with pending_blocks, reserve each pending slot in order and
    // place each inter-pending / post-pending bucket on the flatline directly after
    // its corresponding pending slot so every tx sits on the exact side it belongs on.
    if (deferPendingForInitial && sortedPending.length > 0) {
        var postSoftMax = Math.min(maxStack, 160);
        var postHardMax = Math.min(maxStack, 185);
        for (var dpbi = 0; dpbi < sortedPending.length; dpbi++) {
            var dpb = sortedPending[dpbi];
            reservePendingBlockSlot(_hb, dpb.hash, dpb.observed_at);
            var bucketTxs = postPendingBuckets[dpbi];
            if (bucketTxs && bucketTxs.length > 0) {
                if (needsChronoSort && bucketTxs.length > 1) {
                    bucketTxs.sort(function(a, b) {
                        var fa = a.first_seen > 0 ? a.first_seen : 0;
                        var fb = b.first_seen > 0 ? b.first_seen : 0;
                        return fa - fb;
                    });
                }
                var postSeg = getLiveFlatline(_hb);
                if (postSeg) {
                    ensureSegMaps(postSeg);
                    var postMinGx = Math.ceil(postSeg.x_start / 5) * 5;
                    var postMaxGx = Math.max(postMinGx, Math.floor(_hb.virtualX / 5) * 5);
                    var postLastGx = postMinGx;
                    for (var ppi = 0; ppi < bucketTxs.length; ppi++) {
                        var pptx = bucketTxs[ppi];
                        if (postSeg._blipsByTxid.has(pptx.txid)) continue;
                        var pBlip = buildBlip(pptx, postLastGx, postLastGx, 0, nowSec, false);
                        var pCurH = postSeg._colHeights[postLastGx] || 0;
                        var pCap = Math.min(postSoftMax, organicColCap(postLastGx, postSoftMax));
                        if (pCurH > 0 && (pCurH + pBlip.brickH > pCap || pCurH + pBlip.brickH > postHardMax)) {
                            postLastGx += 5;
                            if (postLastGx > postMaxGx) postMaxGx = postLastGx;
                            pCurH = postSeg._colHeights[postLastGx] || 0;
                        }
                        pBlip.x = postLastGx;
                        pBlip.gridX = postLastGx;
                        pBlip.stackY = pCurH;
                        pBlip.height = pCurH + pBlip.brickH;
                        registerBlipInSeg(postSeg, pBlip);
                    }
                    if (postMaxGx + 5 > _hb.virtualX) _hb.virtualX = postMaxGx + 5;
                }
            }
        }
        if (!isResync && !_hb._suppressLiveVisuals && _hb.autoFollow && !_hb._pinnedTxid && _hb.width) {
            _hb.viewOffset = _hb.virtualX - (_hb.width * HEAD_POSITION_FRAC) / _hb.zoom;
        }
    }

    var finishSnapshot = function(commitStage) {
        var curSeg = snapRec.seg;
        if (commitStage && curSeg && snapRec.stagingSeg) {
            rebaseStagingIfShifted(curSeg);
            var stSeg = snapRec.stagingSeg;
            // Apply any removals or detail upgrades that arrived while staging ran.
            var stageDirty = new Set();
            if (_hb._removedTxids && _hb._removedTxids.size > 0) {
                var toDrop = [];
                stSeg._blipsByTxid.forEach(function(_, k) {
                    if (_hb._removedTxids.has(k)) toDrop.push(k);
                });
                for (var sdi = 0; sdi < toDrop.length; sdi++) {
                    var dropBlip = stSeg._blipsByTxid.get(toDrop[sdi]);
                    stSeg._blipsByTxid.delete(toDrop[sdi]);
                    if (dropBlip) {
                        dropBlip._removed = true;
                        removeBlipFromArray(stSeg, dropBlip);
                        if (dropBlip.gridX !== undefined) stageDirty.add(dropBlip.gridX);
                    }
                }
            }
            if (_hb._deferredDetails && _hb._deferredDetails.size > 0) {
                _hb._deferredDetails.forEach(function(defTx, defId) {
                    var sb2 = stSeg._blipsByTxid.get(defId);
                    if (sb2 && !sb2._removed) {
                        var hChg = updateBlipMetadata(sb2, defTx);
                        if (hChg && sb2.gridX !== undefined) stageDirty.add(sb2.gridX);
                        else if (stSeg._colBlips && sb2.gridX !== undefined) {
                            var sCol = stSeg._colBlips.get(sb2.gridX);
                            if (sCol) sCol._lod = null;
                        }
                    }
                });
            }
            if (stageDirty.size > 0) {
                restackColumns(stSeg, stageDirty);
            }
            // Recompute final end coordinates from live `curSeg.x_start` and current
            // `snapRec.usableCols` (in case `curSeg` shifted or spilled mid-staging).
            var finalStartGx = Math.ceil(curSeg.x_start / 5) * 5;
            var finalSnapEndX = finalStartGx + snapRec.usableCols * 5;
            var finalTargetVirtualX = Math.max(
                finalStartGx + Math.max(20, timeWidth, volumeWidth),
                finalSnapEndX + 0.01
            );
            // Carry over any brand-new live arrivals that landed on curSeg during staging,
            // anchored flush after the staged snapshot with organic per-column caps.
            var stageMinGx = parsedCount > 0 ? finalSnapEndX : finalStartGx;
            var stageMaxGx = Math.max(finalStartGx, stageMinGx);
            if (deferVirtualX && preStageTxids && curSeg._blipsByTxid) {
                var stageLastGx = stageMinGx;
                var stageSoftMax = Math.min(maxStack, 160);
                var stageHardMax = Math.min(maxStack, 185);
                curSeg._blipsByTxid.forEach(function(liveB, liveId) {
                    if (!liveB || liveB._removed || liveB.fadeStart > 0) return;
                    if (preStageTxids.has(liveId)) return;
                    if (stSeg._blipsByTxid.has(liveId)) return;
                    if (_hb._removedTxids && _hb._removedTxids.has(liveId)) return;
                    var lbH = liveB.brickH || 6;
                    var sCurH = stSeg._colHeights[stageLastGx] || 0;
                    var sCap = Math.min(stageSoftMax, organicColCap(stageLastGx, stageSoftMax));
                    if (sCurH > 0 && (sCurH + lbH > sCap || sCurH + lbH > stageHardMax)) {
                        stageLastGx += 5;
                        sCurH = stSeg._colHeights[stageLastGx] || 0;
                    }
                    if (stageLastGx > stageMaxGx) stageMaxGx = stageLastGx;
                    liveB.x = stageLastGx;
                    liveB.gridX = stageLastGx;
                    liveB.stackY = sCurH;
                    liveB.height = sCurH + lbH;
                    registerBlipInSeg(stSeg, liveB);
                });
            }
            // Atomic swap onto curSeg so the entire resync appears in one settled frame.
            curSeg.blips = stSeg.blips;
            curSeg._blipsByTxid = stSeg._blipsByTxid;
            curSeg._colHeights = stSeg._colHeights;
            curSeg._colBlips = stSeg._colBlips;
            curSeg._colVersion = (curSeg._colVersion || 0) + 1;
            curSeg._maxColHeight = stSeg._maxColHeight;
            curSeg._hasAbsorbing = false;
            curSeg._absorbingList = null;
            curSeg._sortedByX = false;
            curSeg._carryEndX = undefined;
            curSeg._snapshotTailX = parsedCount > 0 ? (finalSnapEndX - 5) : undefined;
            if (_hb.hoveredBlip && (!curSeg._blipsByTxid || !_hb.hoveredBlip.txid || !curSeg._blipsByTxid.has(_hb.hoveredBlip.txid))) {
                _hb.hoveredBlip = null;
            }
            if (deferVirtualX && curSeg.x_end === null) {
                _hb.virtualX = Math.max(finalTargetVirtualX, stageMaxGx + 0.01);
                var skipCamSnap = preserveCameraOnResync || !!_hb._preserveCameraOnSnapshot;
                if (skipCamSnap) _hb._preserveCameraOnSnapshot = false;
                if (!skipCamSnap
                    && !_hb._suppressLiveVisuals && _hb.autoFollow && !_hb._pinnedTxid
                    && !_hb.isDragging && !_hb._pinching && !_hb._gestureActive && !_hb._momentumId
                    && _hb.width > 0 && _hb.zoom > 0) {
                    var headFracAsync = _hb._liveHeadFrac || HEAD_POSITION_FRAC;
                    _hb.viewOffset = _hb.virtualX - (_hb.width * headFracAsync) / _hb.zoom;
                }
            }
        }
        snapRec.stagingSeg = null;
        if (curSeg) {
            curSeg._loadFillCount = 0;
            curSeg._snapshotEndX = undefined;
        }
        if (_hb._pendingSnapshot === snapRec) {
            _hb._pendingSnapshot = null;
        }
        if (_hb._deferredDetails) _hb._deferredDetails.clear();
        maybeClearRemovedTxids(_hb);
        if (_hb._pendingFocusTxid) {
            var pendingFocus = _hb._pendingFocusTxid;
            _hb._pendingFocusTxid = null;
            hbV2FocusTx(pendingFocus);
        } else if (_hb._pinnedTxid && curSeg && curSeg._blipsByTxid) {
            _hb._pinnedBlip = curSeg._blipsByTxid.get(_hb._pinnedTxid) || null;
        }
        if (notableTxs.length > 0 && window._notableFeed) {
            for (var ni = notableTxs.length - 1; ni >= 0; ni--) {
                window._notableFeed(notableTxs[ni]);
            }
        }
    };

    var placeChunk = function(drainAll) {
        var s = getState();
        if (!s) return;
        var curSeg = snapRec.seg;
        var liveTl = (s._viewMode === 'history' && s._liveBackup) ? s._liveBackup.timeline : s.timeline;
        var stillActivePrePending = !!(curSeg && curSeg._pendingForHash && liveTl.indexOf(curSeg) >= 0);
        var isLiveTail = !!(curSeg && liveTl[liveTl.length - 1] === curSeg && curSeg.x_end === null);
        if (!isLiveTail && !stillActivePrePending) {
            s._historyRaf = null;
            finishSnapshot(false);
            return;
        }
        rebaseStagingIfShifted(curSeg);
        var destSeg = snapRec.stagingSeg || curSeg;
        ensureSegMaps(destSeg);
        var isDrainAll = drainAll === true;
        var chunkStartMs = nowPerfMs();
        var chunkNowSec = Date.now() / 1000;
        var budgetMs = (s.width && s.width < 640) ? (isResync ? 5 : 8) : 10;
        // Finish synchronously when draining explicitly, when the tab is hidden
        // (browsers pause rAF while hidden), or when the resync is small (<= CHUNK_SIZE).
        // Heavy visible-tab resyncs (> 4,000 bricks) yield across rAF frames via budgetMs
        // into off-screen `stagingSeg` so a 50k-tx resync neither freezes nor sweeps.
        var hiddenNow = typeof document !== 'undefined' && document.hidden;
        var syncPass = isDrainAll || (isResync && (hiddenNow || planned.length <= CHUNK_SIZE));
        var end = syncPass ? planned.length : Math.min(idx + CHUNK_SIZE, planned.length);
        var span = Math.max(1, usableSpan);
        var chunkStartGridX = Math.ceil(curSeg.x_start / 5) * 5;
        var chunkDone = 0;
        for (; idx < end; idx++) {
            if (!syncPass && chunkDone > 0 && (chunkDone & 255) === 0 && (nowPerfMs() - chunkStartMs) >= budgetMs) {
                break;
            }
            chunkDone++;
            var item = planned[idx];
            var tx = item.tx;
            if (!tx || !tx.txid) continue;
            if (s._removedTxids && s._removedTxids.has(tx.txid)) continue;
            if (s._deferredDetails && s._deferredDetails.has(tx.txid)) {
                var deferred = s._deferredDetails.get(tx.txid);
                if (deferred.value == null && tx.value != null) deferred.value = tx.value;
                if (!deferred.first_seen && tx.first_seen) deferred.first_seen = tx.first_seen;
                tx = deferred;
                s._deferredDetails.delete(tx.txid);
            }
            if (destSeg._blipsByTxid.has(tx.txid)) continue;

            var colIdx = item.col < lastPlacedCol ? lastPlacedCol : item.col;
            var gx = chunkStartGridX + colIdx * 5;
            var sy = destSeg._colHeights[gx] || 0;
            var xFrac = Math.min(1, Math.max(0, (gx - curSeg.x_start) / span));
            // Use an uncorrelated per-brick delay (from txidSkylineOffset) plus a
            // gentle stackY offset so blue bricks rain down feathered like the
            // notables instead of launching in lockstep as one solid curved sheet.
            // On slower mobile CPUs where chunked placement catches up to the
            // scheduled left-to-right wave, clamp baseDropTs ahead of chunkNowSec
            // so right-half columns still sweep in smoothly instead of popping settled.
            var rainJitter = ((txidSkylineOffset(tx.txid) + 1) * 0.5) * 0.50;
            var stackDelay = DROP_DURATION > 0 ? (sy * 0.0025 + rainJitter) : 0;
            var baseDropTs = DROP_DURATION > 0
                ? Math.max(dropOrigin + xFrac * DROP_DURATION, chunkNowSec + 0.03)
                : dropOrigin;
            if (DROP_DURATION > 0 && s._intro && s._intro.phase === 'hold') {
                var targetEnd = Math.min(dropOrigin + DROP_DURATION + 2.2, baseDropTs + 1.25);
                if (targetEnd > (s._introMinZoomStart || 0)) {
                    s._introMinZoomStart = targetEnd;
                }
                var sweepTarget = Math.min(dropOrigin + DROP_DURATION + 1.0, baseDropTs);
                if (sweepTarget > (s._introSweepEnd || 0)) {
                    s._introSweepEnd = sweepTarget;
                }
            }
            var dropTs = baseDropTs + stackDelay;
            var blip = buildBlip(tx, gx, gx, sy, dropTs, !isResync, item.orderSeq);

            // Column capacities are already bounded below `softMaxStack` by
            // `planOrderedSkylineColumns`. Only if an async deferred detail
            // upgrade turns a pending brick into a giant inscription past
            // `hardMaxStack`, spill strictly forward (+5px) — opening a fresh
            // rightmost column on open segments if needed — and advance
            // `lastPlacedCol` so chronological order is never inverted backward.
            if (sy > 0 && sy + blip.brickH > hardMaxStack) {
                var nextCol = colIdx + 1;
                var nextGx = chunkStartGridX + nextCol * 5;
                var canGrowRight = nextCol >= snapRec.usableCols
                    && (curSeg.x_end === null || nextGx < curSeg.x_end);
                if (canGrowRight) {
                    snapRec.usableCols = nextCol + 1;
                    var grownEndX = chunkStartGridX + snapRec.usableCols * 5;
                    snapRec.endX = grownEndX;
                    if (!snapRec.stagingSeg) {
                        curSeg._snapshotEndX = grownEndX;
                        curSeg._snapshotTailX = grownEndX - 5;
                        if (curSeg.x_end === null && grownEndX + 0.01 > s.virtualX) {
                            s.virtualX = grownEndX + 0.01;
                        }
                    }
                }
                if (nextCol < snapRec.usableCols) {
                    var nextH = destSeg._colHeights[nextGx] || 0;
                    if (nextH < sy) {
                        colIdx = nextCol;
                        blip.x = nextGx;
                        blip.gridX = nextGx;
                        blip.stackY = nextH;
                        blip.height = nextH + blip.brickH;
                    }
                }
            }
            lastPlacedCol = colIdx;

            registerBlipInSeg(destSeg, blip);

            if (blip.notableType) {
                notableTxs.push(tx);
            }
        }
        if (s._pendingSnapshot === snapRec) {
            s._pendingSnapshot.nextIdx = idx;
        }
        if (idx < planned.length) {
            s._historyRaf = requestAnimationFrame(function() { placeChunk(false); });
        } else {
            s._historyRaf = null;
            finishSnapshot(true);
        }
    };
    snapRec.flushAll = function() {
        if (_hb._historyRaf) { cancelAnimationFrame(_hb._historyRaf); _hb._historyRaf = null; }
        placeChunk(true);
    };

    placeChunk(false);
    // Reset lastFrameTime after snapshot installation so heavy synchronous
    // mobile JSON/WASM parsing is never misclassified by drawFrame as a 5s+
    // hidden-tab stall (which would fire recoverTimeline mid-chunk).
    _hb.lastFrameTime = Date.now() / 1000;
}

// ── Incremental v2 effect application ────────────────────────────────────

function findBlockSegment(_hb, hash, height) {
    if (!_hb || !_hb.timeline) return null;
    for (var i = _hb.timeline.length - 1; i >= 0; i--) {
        var seg = _hb.timeline[i];
        if (seg.type !== 'block') continue;
        if (hash && seg.hash === hash) return seg;
        if (height && seg.height === height) return seg;
    }
    return null;
}

// Merge two adjacent flatlines leftSeg + rightSeg after splicing out a segment
// of width `removedWidth` between them, preserving every surviving brick cleanly.
function mergeAdjacentFlatlines(_hb, spliceIdx, removedWidth, removedEnd) {
    if (spliceIdx > 0 && spliceIdx < _hb.timeline.length &&
        _hb.timeline[spliceIdx - 1].type === 'flatline' &&
        _hb.timeline[spliceIdx].type === 'flatline') {
        var leftSeg = _hb.timeline[spliceIdx - 1];
        var rightSeg = _hb.timeline[spliceIdx];
        var effRemovedEnd = typeof removedEnd === 'number' ? removedEnd : rightSeg.x_start;
        ensureSegMaps(leftSeg);
        ensureSegMaps(rightSeg);

        // Rebuild leftSeg maps from its active blips in case they were cleared on seal
        if (leftSeg.blips && leftSeg.blips.length > 0 && leftSeg._blipsByTxid.size === 0) {
            leftSeg._colHeights = {};
            leftSeg._colBlips = new Map();
            leftSeg._maxColHeight = 0;
            for (var li = 0; li < leftSeg.blips.length; li++) {
                var lb = leftSeg.blips[li];
                if (!lb || lb._removed || lb.fadeStart > 0) continue;
                if (lb.txid) leftSeg._blipsByTxid.set(lb.txid, lb);
                var lgx = lb.gridX !== undefined ? lb.gridX : Math.round(lb.x / 5) * 5;
                lb.gridX = lgx;
                var lcol = leftSeg._colBlips.get(lgx);
                if (!lcol) { lcol = []; leftSeg._colBlips.set(lgx, lcol); }
                lcol.push(lb);
                var lsy = leftSeg._colHeights[lgx] || 0;
                lb.stackY = lsy;
                lb.height = lsy + (lb.brickH || 0);
                leftSeg._colHeights[lgx] = lb.height;
                if (lb.height > leftSeg._maxColHeight) leftSeg._maxColHeight = lb.height;
            }
        }

        leftSeg._pendingForHash = rightSeg._pendingForHash || null;
        leftSeg._compressed = false;
        leftSeg._sortedByX = false;
        leftSeg.x_end = rightSeg.x_end === null ? null : Math.max(leftSeg.x_start, rightSeg.x_end - removedWidth);
        if (leftSeg.x_end === null) {
            leftSeg.color = null;
        }
        var minLeftGx = Math.ceil(leftSeg.x_start / 5) * 5;
        var gridShift = Math.round(removedWidth / 5) * 5;
        // Clamp any inherited leftSeg anchors to actual settled bricks on leftSeg so
        // merging after a reorg never resurrects a stale pre-compression tail anchor.
        var leftMaxGx = -1;
        if (leftSeg._colHeights) {
            for (var lck in leftSeg._colHeights) {
                if (leftSeg._colHeights[lck] > 0) {
                    var lgNum = Number(lck);
                    if (lgNum >= minLeftGx && lgNum > leftMaxGx) leftMaxGx = lgNum;
                }
            }
        }
        if (typeof rightSeg._carryEndX === 'number') {
            leftSeg._carryEndX = Math.max(minLeftGx, Math.round((rightSeg._carryEndX - gridShift) / 5) * 5);
        } else if (typeof leftSeg._carryEndX === 'number') {
            leftSeg._carryEndX = leftMaxGx >= minLeftGx ? Math.min(leftSeg._carryEndX, leftMaxGx) : undefined;
        }
        if (typeof rightSeg._snapshotEndX === 'number') {
            leftSeg._snapshotEndX = Math.max(minLeftGx, Math.round((rightSeg._snapshotEndX - gridShift) / 5) * 5);
        } else if (typeof leftSeg._snapshotEndX === 'number') {
            leftSeg._snapshotEndX = leftMaxGx >= minLeftGx ? Math.min(leftSeg._snapshotEndX, leftMaxGx + 5) : undefined;
        }
        if (typeof rightSeg._snapshotTailX === 'number') {
            leftSeg._snapshotTailX = Math.max(minLeftGx, Math.round((rightSeg._snapshotTailX - gridShift) / 5) * 5);
        } else if (typeof leftSeg._snapshotTailX === 'number') {
            leftSeg._snapshotTailX = leftMaxGx >= minLeftGx ? Math.min(leftSeg._snapshotTailX, leftMaxGx) : undefined;
        }
        if (rightSeg._hasAbsorbing) {
            if (leftSeg._hasAbsorbing && !leftSeg._absorbingList && leftSeg.blips) {
                leftSeg._absorbingList = [];
                for (var lai = 0; lai < leftSeg.blips.length; lai++) {
                    var lab = leftSeg.blips[lai];
                    if (lab && !lab._removed && lab.fadeStart > 0) leftSeg._absorbingList.push(lab);
                }
            }
            leftSeg._hasAbsorbing = true;
            if (!leftSeg._absorbingList) leftSeg._absorbingList = [];
        }

        if (rightSeg.blips && rightSeg.blips.length > 0) {
            for (var rbi = 0; rbi < rightSeg.blips.length; rbi++) {
                var rb = rightSeg.blips[rbi];
                if (!rb || rb._removed) continue;
                if (rb.fadeStart === 0 && rb.txid && leftSeg._blipsByTxid.has(rb.txid)) continue;
                rb.x = Math.max(leftSeg.x_start, (rb.x || 0) - removedWidth);
                if (rb.absorbOriginX !== undefined) rb.absorbOriginX -= removedWidth;
                if (rb.absorbTargetX !== undefined) rb.absorbTargetX -= removedWidth;
                if (rb.fadeStart === 0) {
                    var rgx = (rb.gridX !== undefined ? rb.gridX : rb.x) - gridShift;
                    if (rgx < minLeftGx) rgx = minLeftGx;
                    rb.gridX = rgx;
                    rb.x = rgx;
                    var rsy = leftSeg._colHeights[rgx] || 0;
                    rb.stackY = rsy;
                    rb.height = rsy + (rb.brickH || 0);
                    registerBlipInSeg(leftSeg, rb);
                } else {
                    rb._segIdx = leftSeg.blips.length;
                    leftSeg.blips.push(rb);
                    if (leftSeg._absorbingList) leftSeg._absorbingList.push(rb);
                }
            }
        }

        if (_hb._pendingSnapshot && _hb._pendingSnapshot.seg === rightSeg) {
            _hb._pendingSnapshot.seg = leftSeg;
        }
        if (_hb._pendingCarry && _hb._pendingCarry.seg === rightSeg) {
            _hb._pendingCarry.seg = leftSeg;
        }
        rightSeg.blips = [];
        rightSeg._absorbingList = null;
        rightSeg._hasAbsorbing = false;
        if (_hb._absorbingSegs) {
            _hb._absorbingSegs.delete(rightSeg);
            if (leftSeg.x_end !== null && leftSeg._hasAbsorbing) {
                _hb._absorbingSegs.add(leftSeg);
            }
        }
        _hb.timeline.splice(spliceIdx, 1);

        // Shift any segments still to the right of the merged flatline left by -removedWidth
        for (var si = spliceIdx; si < _hb.timeline.length; si++) {
            var rs = _hb.timeline[si];
            rs.x_start -= removedWidth;
            if (rs.x_end !== null) rs.x_end -= removedWidth;
            shiftSegmentAnchors(rs, -removedWidth);
            if (rs.type === 'flatline') shiftSegmentBlips(rs, -removedWidth);
        }
        _hb.virtualX = Math.max(leftSeg.x_start, _hb.virtualX - removedWidth);
        if (removedWidth > 0) {
            if (_hb._searchHighlight && _hb._searchHighlight.x >= effRemovedEnd) {
                _hb._searchHighlight.x -= removedWidth;
                if (_hb._searchHighlight.gridX !== undefined) _hb._searchHighlight.gridX -= removedWidth;
            }
            if (_hb._reveal) {
                _hb._reveal.spikeVX -= removedWidth;
                _hb._reveal.absorbX -= removedWidth;
                if (_hb._reveal.fromOffset !== undefined) _hb._reveal.fromOffset -= removedWidth;
            }
            if (_hb._reveal || _hb.autoFollow || _hb.viewOffset >= effRemovedEnd) {
                _hb.viewOffset -= removedWidth;
            }
        }
        return;
    }

    // Fallback: not flanked by two flatlines — just shift remaining right-hand segments left
    var fallbackRemovedEnd = typeof removedEnd === 'number'
        ? removedEnd
        : (spliceIdx < _hb.timeline.length ? _hb.timeline[spliceIdx].x_start : _hb.virtualX);
    for (var si2 = spliceIdx; si2 < _hb.timeline.length; si2++) {
        var rs2 = _hb.timeline[si2];
        rs2.x_start -= removedWidth;
        if (rs2.x_end !== null) rs2.x_end -= removedWidth;
        shiftSegmentAnchors(rs2, -removedWidth);
        if (rs2.type === 'flatline') shiftSegmentBlips(rs2, -removedWidth);
    }
    var tail = _hb.timeline.length > 0 ? _hb.timeline[_hb.timeline.length - 1] : null;
    _hb.virtualX = Math.max(tail ? tail.x_start : 0, _hb.virtualX - removedWidth);
    if (removedWidth > 0) {
        if (_hb._searchHighlight && _hb._searchHighlight.x >= fallbackRemovedEnd) {
            _hb._searchHighlight.x -= removedWidth;
            if (_hb._searchHighlight.gridX !== undefined) _hb._searchHighlight.gridX -= removedWidth;
        }
        if (_hb._reveal) {
            _hb._reveal.spikeVX -= removedWidth;
            _hb._reveal.absorbX -= removedWidth;
            if (_hb._reveal.fromOffset !== undefined) _hb._reveal.fromOffset -= removedWidth;
        }
        if (_hb._reveal || _hb.autoFollow || _hb.viewOffset >= fallbackRemovedEnd) {
            _hb.viewOffset -= removedWidth;
        }
    }
}

export function hbV2ApplyEffect(effectJson) {
    var _hb = getState();
    if (!_hb) return;

    var effect;
    try {
        effect = typeof effectJson === 'string' ? JSON.parse(effectJson) : effectJson;
    } catch (err) {
        console.warn('[heartbeat] hbV2ApplyEffect parse error:', err);
        return;
    }
    if (!effect || !effect.type) return;
    if (_hb._viewMode === 'history' && _hb._liveBackup
        && (effect.type === 'block_observed'
            || effect.type === 'block_details'
            || effect.type === 'block_inclusion'
            || effect.type === 'block_disconnected')) {
        _hb._liveBackup.needsMirrorResync = true;
    }

    return withLiveTimeline(_hb, function() {
        return _hbV2ApplyEffectInner(_hb, effect);
    });
}

function _hbV2ApplyEffectInner(_hb, effect) {
    if (!_hb._pendingAdds) _hb._pendingAdds = new Map();
    if (!_hb._hiddenTxMap) _hb._hiddenTxMap = new Map();
    if (!_hb._txBatchQueue || !(_hb._txBatchQueue instanceof Map)) _hb._txBatchQueue = new Map();
    if (!_hb._removedTxids) _hb._removedTxids = new Set();
    if (!_hb._exactConfirmedByHash) _hb._exactConfirmedByHash = new Map();

    _hb._lastSseEventTs = Date.now() / 1000;
    var liveSeg = getLiveFlatline(_hb);
    var activeFlatlines = getActiveFlatlines(_hb);
    var isHidden = typeof document !== 'undefined' && document.hidden;

    switch (effect.type) {
        case 'membership_add': {
            var addTxid = effect.txid;
            if (!addTxid) return;
            _hb._removedTxids.delete(addTxid);
            for (var afi = 0; afi < activeFlatlines.length; afi++) {
                if (activeFlatlines[afi]._blipsByTxid.has(addTxid)) return;
            }
            var inFlightAdd = findInFlightBlip(_hb, addTxid);
            if (inFlightAdd && !inFlightAdd._removed) return;
            var baseTx = {
                txid: addTxid,
                first_seen: typeof effect.first_seen === 'number' ? effect.first_seen : Math.floor(Date.now() / 1000),
                fee: null,
                vsize: null,
                value: null,
                flags: 0,
                op_return_text: ''
            };
            // While the tab is hidden, rAF is paused and virtualX is frozen;
            // buffer arrivals in _hiddenTxMap so recoverTimeline spreads them
            // evenly across the elapsed gap instead of stacking a needle spike.
            if (isHidden) {
                if (!_hb._hiddenTxMap.has(addTxid)) {
                    _hb._hiddenTxMap.set(addTxid, baseTx);
                }
                return;
            }
            if (_hb._pendingAdds.has(addTxid)) return;
            _hb._pendingAdds.set(addTxid, {
                tx: baseTx,
                queuedAtMs: nowPerfMs()
            });
            return;
        }

        case 'tx_details': {
            var dtx = compactTupleToTx(effect.tx);
            if (!dtx || !dtx.txid) return;
            if (_hb._removedTxids.has(dtx.txid)) return;

            // 0. Buffered while tab was hidden -> upgrade metadata in place.
            if (_hb._hiddenTxMap.has(dtx.txid)) {
                var hiddenPrev = _hb._hiddenTxMap.get(dtx.txid);
                if (!dtx.first_seen && hiddenPrev && hiddenPrev.first_seen) {
                    dtx.first_seen = hiddenPrev.first_seen;
                }
                if (dtx.value == null && hiddenPrev && hiddenPrev.value != null) {
                    dtx.value = hiddenPrev.value;
                }
                if (hiddenPrev && typeof hiddenPrev.flags === 'number') {
                    dtx.flags = (dtx.flags || 0) | hiddenPrev.flags;
                }
                if (!dtx.op_return_text && hiddenPrev && hiddenPrev.op_return_text) {
                    dtx.op_return_text = hiddenPrev.op_return_text;
                }
                _hb._hiddenTxMap.set(dtx.txid, dtx);
                if (anyNotable(notableFlags(dtx))) {
                    playNotableCue(dtx.txid);
                }
                return;
            }

            // 1. Still waiting inside the 120ms pending-add grace buffer -> promote immediately.
            if (_hb._pendingAdds.has(dtx.txid)) {
                var pendingEntry = _hb._pendingAdds.get(dtx.txid);
                _hb._pendingAdds.delete(dtx.txid);
                if (!dtx.first_seen && pendingEntry && pendingEntry.tx.first_seen) {
                    dtx.first_seen = pendingEntry.tx.first_seen;
                }
                if (dtx.value == null && pendingEntry && pendingEntry.tx.value != null) {
                    dtx.value = pendingEntry.tx.value;
                }
                if (pendingEntry && pendingEntry.tx && typeof pendingEntry.tx.flags === 'number') {
                    dtx.flags = (dtx.flags || 0) | pendingEntry.tx.flags;
                }
                if (!dtx.op_return_text && pendingEntry && pendingEntry.tx && pendingEntry.tx.op_return_text) {
                    dtx.op_return_text = pendingEntry.tx.op_return_text;
                }
                if (isHidden) {
                    _hb._hiddenTxMap.set(dtx.txid, dtx);
                    if (anyNotable(notableFlags(dtx))) {
                        playNotableCue(dtx.txid);
                    }
                } else {
                    _hb._txBatchQueue.set(dtx.txid, dtx);
                }
                return;
            }

            // 2. Already placed on the live flatline (or a pending-sealed pre-block flatline) -> recolour & restack in place.
            for (var dfi = 0; dfi < activeFlatlines.length; dfi++) {
                var aSeg = activeFlatlines[dfi];
                if (aSeg._blipsByTxid.has(dtx.txid)) {
                    var existingBlip = aSeg._blipsByTxid.get(dtx.txid);
                    var heightChanged = updateBlipMetadata(existingBlip, dtx);
                    if (heightChanged) {
                        restackColumns(aSeg, [existingBlip.gridX]);
                    } else if (aSeg._colBlips) {
                        var lodCol = aSeg._colBlips.get(existingBlip.gridX);
                        if (lodCol) lodCol._lod = null;
                    }
                    if (anyNotable(notableFlags(dtx))) {
                        if (window._notableFeed) window._notableFeed(dtx);
                        playNotableCue(dtx.txid);
                    }
                    return;
                }
            }

            // 3. Waiting in the RAF batch queue (drained after 120ms, before RAF ran) -> O(1) upgrade in place.
            if (_hb._txBatchQueue.has(dtx.txid)) {
                var prevQ = _hb._txBatchQueue.get(dtx.txid);
                if (!dtx.first_seen && prevQ && prevQ.first_seen) dtx.first_seen = prevQ.first_seen;
                if (dtx.value == null && prevQ && prevQ.value != null) dtx.value = prevQ.value;
                if (prevQ && typeof prevQ.flags === 'number') dtx.flags = (dtx.flags || 0) | prevQ.flags;
                if (!dtx.op_return_text && prevQ && prevQ.op_return_text) dtx.op_return_text = prevQ.op_return_text;
                _hb._txBatchQueue.set(dtx.txid, dtx);
                return;
            }

            // 4. In-flight inside chunked post-block carry, pending reveal, or active reveal -> upgrade in place.
            var inFlight = findInFlightBlip(_hb, dtx.txid);
            if (inFlight && !inFlight._removed) {
                updateBlipMetadata(inFlight, dtx);
                if (anyNotable(notableFlags(dtx))) {
                    if (window._notableFeed) window._notableFeed(dtx);
                    playNotableCue(dtx.txid);
                }
                return;
            }

            // 5. Snapshot fill, carry, or reveal in flight -> stash for when placement reaches it.
            if (_hb._historyRaf || _hb._carryRaf || _hb._reveal || _hb._pendingReveal) {
                if (!_hb._deferredDetails) _hb._deferredDetails = new Map();
                var prevDef = _hb._deferredDetails.get(dtx.txid);
                if (prevDef) {
                    if (!dtx.first_seen && prevDef.first_seen) dtx.first_seen = prevDef.first_seen;
                    if (dtx.value == null && prevDef.value != null) dtx.value = prevDef.value;
                    if (typeof prevDef.flags === 'number') dtx.flags = (dtx.flags || 0) | prevDef.flags;
                    if (!dtx.op_return_text && prevDef.op_return_text) dtx.op_return_text = prevDef.op_return_text;
                }
                _hb._deferredDetails.set(dtx.txid, dtx);
            }
            return;
        }

        case 'membership_remove': {
            var remTxids = effect.txids;
            if (!Array.isArray(remTxids) || remTxids.length === 0) return;
            if (typeof window !== 'undefined' && typeof window.dispatchEvent === 'function' && typeof CustomEvent === 'function') {
                window.dispatchEvent(new CustomEvent('wehodl:tx-update', {
                    detail: { kind: 'removed', txids: remTxids }
                }));
            }
            var remSet = new Set(remTxids);
            var dirtyBySeg = new Map();

            for (var ri = 0; ri < remTxids.length; ri++) {
                var rtxid = remTxids[ri];
                if (!rtxid) continue;
                _hb._removedTxids.add(rtxid);
                _hb._pendingAdds.delete(rtxid);
                _hb._txBatchQueue.delete(rtxid);
                if (_hb._hiddenTxMap) _hb._hiddenTxMap.delete(rtxid);
                if (_hb._deferredDetails) _hb._deferredDetails.delete(rtxid);

                for (var rfi = 0; rfi < activeFlatlines.length; rfi++) {
                    var rfSeg = activeFlatlines[rfi];
                    if (rfSeg._blipsByTxid.has(rtxid)) {
                        var rBlip = rfSeg._blipsByTxid.get(rtxid);
                        rfSeg._blipsByTxid.delete(rtxid);
                        rBlip._removed = true;
                        removeBlipFromArray(rfSeg, rBlip);
                        var dCols = dirtyBySeg.get(rfSeg);
                        if (!dCols) { dCols = new Set(); dirtyBySeg.set(rfSeg, dCols); }
                        dCols.add(rBlip.gridX);
                        if (_hb.hoveredBlip === rBlip) _hb.hoveredBlip = null;
                        if (_hb._pinnedBlip === rBlip) _hb._pinnedBlip = null;
                    }
                }
            }

            purgeInFlightTxids(_hb, remTxids);

            dirtyBySeg.forEach(function(cols, seg) {
                if (cols.size > 0) restackColumns(seg, cols);
            });
            return;
        }

        case 'block_observed': {
            if (!effect.hash) return;
            if (isHidden) {
                if (!_hb._hiddenPendingBlocks) _hb._hiddenPendingBlocks = new Map();
                if (!_hb._hiddenPendingBlocks.has(effect.hash)) {
                    _hb._hiddenPendingBlocks.set(effect.hash, {
                        hash: effect.hash,
                        observed_at: effect.observed_at || Math.floor(Date.now() / 1000)
                    });
                }
                return;
            }
            reservePendingBlockSlot(_hb, effect.hash, effect.observed_at);
            return;
        }

        case 'block_details': {
            if (!effect.height) return;
            if (effect.hash && _hb._hiddenPendingBlocks) {
                _hb._hiddenPendingBlocks.delete(effect.hash);
            }
            var cueKey = effect.hash || ('h:' + effect.height);
            playBlockCue(cueKey);
            if (typeof document !== 'undefined' && document.hidden) {
                if (!_hb._blockQueue) _hb._blockQueue = [];
                _hb._blockQueue.push(effect);
                _hb._queuedBlockTime = Math.floor(Date.now() / 1000);
                return;
            }
            processLiveBlock(effect);
            return;
        }

        case 'block_inclusion': {
            if (!effect.hash || !Array.isArray(effect.confirmed_txids)) return;
            if (typeof window !== 'undefined' && typeof window.dispatchEvent === 'function' && typeof CustomEvent === 'function') {
                window.dispatchEvent(new CustomEvent('wehodl:tx-update', {
                    detail: { kind: 'confirmed', height: effect.height || 0, txids: effect.confirmed_txids }
                }));
            }
            var confSet = new Set(effect.confirmed_txids);
            _hb._exactConfirmedByHash.set(effect.hash, {
                height: effect.height || 0,
                set: confSet
            });
            // Keep confirmation cache bounded to recent blocks.
            if (_hb._exactConfirmedByHash.size > 32) {
                var oldestKey = _hb._exactConfirmedByHash.keys().next().value;
                _hb._exactConfirmedByHash.delete(oldestKey);
            }

            // 1. If a reveal is armed for THIS block and hasn't shattered yet, partition it exactly.
            var sameReveal = _hb._reveal && (
                (effect.hash && _hb._reveal.hash === effect.hash) ||
                (effect.height && _hb._reveal.height === effect.height)
            );
            if (sameReveal && !_hb._reveal.harvested) {
                applyExactHarvest(_hb._reveal, confSet);
                var rvOld = _hb._reveal.oldSeg;
                var rvDirtyBySeg = new Map();
                for (var ci0 = 0; ci0 < effect.confirmed_txids.length; ci0++) {
                    var ctxid0 = effect.confirmed_txids[ci0];
                    if (!ctxid0) continue;
                    _hb._removedTxids.add(ctxid0);
                    _hb._pendingAdds.delete(ctxid0);
                    _hb._txBatchQueue.delete(ctxid0);
                    if (_hb._hiddenTxMap) _hb._hiddenTxMap.delete(ctxid0);
                    if (_hb._deferredDetails) _hb._deferredDetails.delete(ctxid0);
                    // Remove any duplicate already sitting on post-spike flatlines
                    for (var af0 = 0; af0 < activeFlatlines.length; af0++) {
                        var f0Seg = activeFlatlines[af0];
                        if (f0Seg === rvOld) continue;
                        if (f0Seg._blipsByTxid && f0Seg._blipsByTxid.has(ctxid0)) {
                            var ghost0 = f0Seg._blipsByTxid.get(ctxid0);
                            f0Seg._blipsByTxid.delete(ctxid0);
                            if (!ghost0._removed) {
                                _hb._reveal.postClearedCount = (_hb._reveal.postClearedCount || 0) + 1;
                            }
                            ghost0._removed = true;
                            if (_hb.hoveredBlip === ghost0) _hb.hoveredBlip = null;
                            if (_hb._pinnedBlip === ghost0) _hb._pinnedBlip = null;
                            var d0 = rvDirtyBySeg.get(f0Seg);
                            if (!d0) { d0 = new Set(); rvDirtyBySeg.set(f0Seg, d0); }
                            if (ghost0.gridX !== undefined) d0.add(ghost0.gridX);
                        }
                    }
                }
                rvDirtyBySeg.forEach(function(cols, seg) {
                    if (cols.size > 0) restackColumns(seg, cols);
                });
                return;
            }

            // 2. If a reveal for THIS block is mid-harvest (harvested but leftovers not yet laid),
            // shatter any newly identified confirmed bricks from leftovers into the spike now.
            if (sameReveal && _hb._reveal.harvested && !_hb._reveal.laid) {
                var rv = _hb._reveal;
                if (!rv._revealByTxid) rebuildRevealIndex(rv);
                var rvNow = Date.now() / 1000;
                var rvDirty = false;
                for (var rci = 0; rci < effect.confirmed_txids.length; rci++) {
                    var rctxid = effect.confirmed_txids[rci];
                    if (!rctxid) continue;
                    _hb._removedTxids.add(rctxid);
                    _hb._pendingAdds.delete(rctxid);
                    _hb._txBatchQueue.delete(rctxid);
                    if (_hb._hiddenTxMap) _hb._hiddenTxMap.delete(rctxid);
                    if (_hb._deferredDetails) _hb._deferredDetails.delete(rctxid);
                    var rvBlip = rv._revealByTxid ? rv._revealByTxid.get(rctxid) : null;
                    if (rvBlip && !rvBlip._removed && rvBlip.fadeStart === 0) {
                        if (rv.oldSeg) {
                            rv.oldSeg._hasAbsorbing = true;
                            if (!rv.oldSeg._absorbingList) rv.oldSeg._absorbingList = [];
                            rv.oldSeg._absorbingList.push(rvBlip);
                            if (rv.oldSeg._colBlips && rvBlip.gridX !== undefined) {
                                var rvhCol = rv.oldSeg._colBlips.get(rvBlip.gridX);
                                if (rvhCol) rvhCol._lod = null;
                            }
                        }
                        rvBlip.fadeStart = rvNow;
                        rvBlip._confirmedHeight = rv.height || effect.height || 0;
                        rvBlip.absorbTargetX = rv.absorbX;
                        rvBlip.absorbOriginX = rvBlip.x;
                        rvBlip.particles = [];
                        for (var rpi = 0; rpi < (rv.maxParts || 2); rpi++) {
                            rvBlip.particles.push({
                                offsetX: (Math.random() - 0.5) * 8,
                                offsetY: Math.random() * (rvBlip.height || 10) * 0.8,
                                speed: 0.7 + Math.random() * 0.6,
                                arcHeight: 20 + Math.random() * 60,
                                delay: Math.random() * 0.3,
                                size: 1.5 + Math.random() * 2.5
                            });
                        }
                        rv.confirmed.push(rvBlip);
                        rvDirty = true;
                    }
                }
                if (rvDirty) {
                    rv.leftovers = rv.leftovers.filter(function(b) {
                        return b && !b._removed && b.fadeStart === 0 && (!b.txid || !confSet.has(b.txid));
                    });
                    rebuildRevealIndex(rv);
                }
                return;
            }

            // 3. Server ordering: block_inclusion often arrives BEFORE block_details.
            // If no measured block segment exists on the timeline yet AND the viewer is reveal-eligible,
            // keep the confirmed bricks intact (fadeStart === 0) on preFlatline/liveSeg and tag them
            // with _pendingInclusionHash so block_details puts them into reveal.confirmed and the
            // reveal's harvest beat visibly shatters them into the new spike.
            var blockSeg = findBlockSegment(_hb, effect.hash, effect.height);
            var pendingIdx = findPendingBlockIndex(_hb, effect.hash);
            var pendingSeg = pendingIdx >= 0 ? _hb.timeline[pendingIdx] : null;
            var revealEligible = !isHidden && isRevealEligible(_hb);

            if (!blockSeg && revealEligible) {
                for (var pci = 0; pci < effect.confirmed_txids.length; pci++) {
                    var pctxid = effect.confirmed_txids[pci];
                    if (!pctxid) continue;
                    _hb._pendingAdds.delete(pctxid);
                    _hb._txBatchQueue.delete(pctxid);
                    if (_hb._hiddenTxMap) _hb._hiddenTxMap.delete(pctxid);
                    if (_hb._deferredDetails) _hb._deferredDetails.delete(pctxid);

                    var pBlip = null;
                    for (var pfi = 0; pfi < activeFlatlines.length; pfi++) {
                        if (activeFlatlines[pfi]._blipsByTxid.has(pctxid)) {
                            pBlip = activeFlatlines[pfi]._blipsByTxid.get(pctxid);
                            break;
                        }
                    }
                    if (!pBlip) pBlip = findInFlightBlip(_hb, pctxid);
                    if (pBlip && !pBlip._removed) {
                        pBlip._pendingInclusionHash = effect.hash;
                        pBlip._confirmedHeight = effect.height || 0;
                    }
                }
                return;
            }

            // 4. Instant mode / inspecting / reveal disabled / block segment already exists / hidden:
            // tombstone confirmed txids so neither _pendingSnapshot nor placeCarriedLeftovers can
            // resurrect them, purge in-flight bricks, and shatter active bricks immediately.
            var targetSeg = blockSeg || pendingSeg;
            var absorbX = targetSeg ? (targetSeg.x_start + targetSeg.x_end) / 2 : _hb.virtualX;
            var absorbNow = Date.now() / 1000;
            var zoom = _hb.zoom || 1;
            var maxPartsPerBlip = (zoom < 0.5 || confSet.size > 1000) ? 1
                : (zoom < 1.0 || confSet.size > 500) ? 2 : 3;
            var viewLeft = _hb.viewOffset || 0;
            var viewRight = viewLeft + (_hb.width || 800) / zoom;
            var incDirtyBySeg = new Map();

            for (var ci = 0; ci < effect.confirmed_txids.length; ci++) {
                var ctxid = effect.confirmed_txids[ci];
                if (!ctxid) continue;
                _hb._removedTxids.add(ctxid);
                _hb._pendingAdds.delete(ctxid);
                _hb._txBatchQueue.delete(ctxid);
                if (_hb._hiddenTxMap) _hb._hiddenTxMap.delete(ctxid);
                if (_hb._deferredDetails) _hb._deferredDetails.delete(ctxid);

                for (var ifi = 0; ifi < activeFlatlines.length; ifi++) {
                    var incSeg = activeFlatlines[ifi];
                    if (incSeg._blipsByTxid.has(ctxid)) {
                        var cBlip = incSeg._blipsByTxid.get(ctxid);
                        incSeg._blipsByTxid.delete(ctxid);
                        if (cBlip.fadeStart === 0) {
                            incSeg._hasAbsorbing = true;
                            if (!incSeg._absorbingList) incSeg._absorbingList = [];
                            incSeg._absorbingList.push(cBlip);
                            cBlip.fadeStart = absorbNow;
                            cBlip._confirmedHeight = effect.height || 0;
                            cBlip.absorbTargetX = absorbX;
                            cBlip.absorbOriginX = cBlip.x;
                            cBlip.particles = [];
                            if (cBlip.x >= viewLeft - 50 && cBlip.x <= viewRight + 50) {
                                for (var pp = 0; pp < maxPartsPerBlip; pp++) {
                                    cBlip.particles.push({
                                        offsetX: (Math.random() - 0.5) * 8,
                                        offsetY: Math.random() * (cBlip.height || 10) * 0.8,
                                        speed: 0.7 + Math.random() * 0.6,
                                        arcHeight: 20 + Math.random() * 60,
                                        delay: Math.random() * 0.3,
                                        size: 1.5 + Math.random() * 2.5
                                    });
                                }
                            }
                            var idCols = incDirtyBySeg.get(incSeg);
                            if (!idCols) { idCols = new Set(); incDirtyBySeg.set(incSeg, idCols); }
                            idCols.add(cBlip.gridX);
                        }
                    }
                }
            }

            purgeInFlightTxids(_hb, effect.confirmed_txids);

            incDirtyBySeg.forEach(function(cols, seg) {
                if (cols.size > 0) restackColumns(seg, cols);
            });
            return;
        }

        case 'block_disconnected': {
            if (!effect.hash) return;
            if (_hb._hiddenPendingBlocks) _hb._hiddenPendingBlocks.delete(effect.hash);
            if (_hb._lastRevealKey === effect.hash || (effect.height && _hb._lastRevealKey === String(effect.height))) {
                _hb._lastRevealKey = null;
            }
            // Cancel any armed pre-start reveal for this orphaned block hash.
            if (_hb._pendingReveal && _hb._pendingReveal.spikeSeg && _hb._pendingReveal.spikeSeg.hash === effect.hash) {
                _hb._pendingReveal = null;
            }
            // If a reveal is still running for THIS orphaned block, cancel it WITHOUT
            // shattering confirmed bricks into the orphaned spike — restore them cleanly
            // onto oldSeg (resetting oldSeg.blips + maps first so zero duplicates or
            // non-monotonic _colHeights occur) so mergeAdjacentFlatlines folds everything
            // back into the live mempool. If leftovers were already laid onto newSeg
            // (`orphRev.laid === true`), leave them on newSeg for mergeAdjacentFlatlines
            // to shift left cleanly rather than duplicating them onto oldSeg.
            if (_hb._reveal && _hb._reveal.hash === effect.hash) {
                var orphRev = _hb._reveal;
                _hb._reveal = null;
                if (orphRev.oldSeg) {
                    orphRev.oldSeg._revealFade = undefined;
                    orphRev.oldSeg._hasAbsorbing = false;
                    orphRev.oldSeg._absorbingList = null;
                    orphRev.oldSeg._sortedByX = false;
                    orphRev.oldSeg.blips = [];
                    orphRev.oldSeg._blipsByTxid = new Map();
                    orphRev.oldSeg._colBlips = new Map();
                    orphRev.oldSeg._colHeights = {};
                    orphRev.oldSeg._maxColHeight = 0;
                    var restorePool = orphRev.laid
                        ? (orphRev.confirmed || [])
                        : (orphRev.confirmed || []).concat(orphRev.leftovers || []);
                    var restoredCols = new Set();
                    for (var ori = 0; ori < restorePool.length; ori++) {
                        var ob = restorePool[ori];
                        if (!ob || ob._removed) continue;
                        ob.fadeStart = 0;
                        ob.particles = null;
                        ob._pendingInclusionHash = null;
                        ob._confirmedHeight = 0;
                        if (ob.txid && !orphRev.oldSeg._blipsByTxid.has(ob.txid)) {
                            registerBlipInSeg(orphRev.oldSeg, ob);
                            if (ob.gridX !== undefined) restoredCols.add(ob.gridX);
                        }
                    }
                    if (restoredCols.size > 0) {
                        restackColumns(orphRev.oldSeg, Array.from(restoredCols));
                    }
                }
                if (orphRev.newSeg) orphRev.newSeg._revealLineEnd = undefined;
            }
            _hb._exactConfirmedByHash.delete(effect.hash);
            for (var dfi2 = 0; dfi2 < activeFlatlines.length; dfi2++) {
                var afSeg = activeFlatlines[dfi2];
                if (afSeg.blips) {
                    for (var pdi = 0; pdi < afSeg.blips.length; pdi++) {
                        var pdb = afSeg.blips[pdi];
                        if (pdb && pdb._pendingInclusionHash === effect.hash) {
                            pdb._pendingInclusionHash = null;
                            pdb._confirmedHeight = 0;
                        }
                    }
                }
            }
            if (Array.isArray(_hb._blockQueue) && _hb._blockQueue.length > 0) {
                _hb._blockQueue = _hb._blockQueue.filter(function(qb) {
                    return !qb || qb.hash !== effect.hash;
                });
            }
            var removedConfirmed = false;
            if (Array.isArray(_hb.recentBlocks)) {
                var beforeLen = _hb.recentBlocks.length;
                _hb.recentBlocks = _hb.recentBlocks.filter(function(rb) {
                    return rb.hash !== effect.hash;
                });
                if (_hb.recentBlocks.length !== beforeLen) removedConfirmed = true;
            }
            for (var bi = _hb.timeline.length - 1; bi >= 0; bi--) {
                var seg = _hb.timeline[bi];
                if ((seg.type === 'pending_block' || seg.type === 'block') && seg.hash === effect.hash) {
                    var segWidth = Math.max(0, (seg.x_end || seg.x_start) - seg.x_start);
                    var segEnd = seg.x_end !== null ? seg.x_end : (seg.x_start + segWidth);
                    if (seg.type === 'block') {
                        removedConfirmed = true;
                        if (_hb.hoveredBlock === seg) _hb.hoveredBlock = null;
                        if (_hb._focusedBlock === seg) _hb._focusedBlock = null;
                    } else {
                        if (_hb.hoveredPendingBlock === seg) _hb.hoveredPendingBlock = null;
                    }
                    _hb.timeline.splice(bi, 1);
                    mergeAdjacentFlatlines(_hb, bi, segWidth, segEnd);
                    break;
                }
            }
            if (_hb._pinnedTxid) {
                _hb._pinnedBlip = lookupBlipOnTimeline(_hb, _hb._pinnedTxid);
            }
            // Refresh lastBlockTime from the new latest remaining block segment (wall-clamped).
            var latestTs = 0;
            var discNow = Math.floor(Date.now() / 1000);
            for (var li = _hb.timeline.length - 1; li >= 0; li--) {
                if (_hb.timeline[li].type === 'block') {
                    var wallTs = effectiveBlockWallTime(_hb.timeline[li], discNow);
                    if (wallTs > 0) {
                        latestTs = wallTs;
                        break;
                    }
                }
            }
            if (latestTs > 0) _hb.lastBlockTime = latestTs;
            else if (removedConfirmed) _hb.lastBlockTime = 0;
            if (removedConfirmed && window.renderRhythmStrip && window.getHeartbeatRecentBlocks) {
                window.renderRhythmStrip('rhythm-strip-canvas', window.getHeartbeatRecentBlocks());
            }
            return;
        }

        case 'coverage_changed': {
            _hb._coverage = effect.coverage || { status: 'unknown' };
            return;
        }

        case 'metrics_updated': {
            var nm = effect.node_mempool || null;
            _hb._nodeMempool = nm;
            if (nm && typeof nm === 'object') {
                if (typeof nm.vbytes === 'number') {
                    _hb.mempoolMB = nm.vbytes / 1000000;
                } else if (typeof nm.vsize_bytes === 'number') {
                    _hb.mempoolMB = nm.vsize_bytes / 1000000;
                } else if (typeof nm.bytes === 'number') {
                    _hb.mempoolMB = nm.bytes / 1000000;
                } else if (typeof nm.mempool_mb === 'number') {
                    _hb.mempoolMB = nm.mempool_mb;
                }
                if (typeof nm.min_fee_rate === 'number') {
                    _hb.mempoolMinFee = nm.min_fee_rate;
                }
            }
            return;
        }

        case 'next_block_updated': {
            installNextBlockProjection(_hb, effect.projection || null);
            return;
        }
    }
}

