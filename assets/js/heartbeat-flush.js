// heartbeat-flush.js: Live block reveal arming, hidden-tab gap drain,
// and per-frame rAF transaction batch flushing.

import { getState, FLATLINE_PX_PER_SEC, HEAD_POSITION_FRAC, POINT_WIDTH } from './heartbeat-state.js';
import { resolveInterBlockSeconds } from './heartbeat-timeline.js';
import { playNotableCue } from './heartbeat-audio.js';
import {
    isRevealEligible, PENDING_GRACE_MS, CULL_THRESHOLD, CULL_TARGET,
    notableFlags, anyNotable, computeBrickHeight, txidJitter, nowPerfMs,
    organicColCap, planOrderedSkylineColumns, findColumnWithRoom,
    getLiveFlatline, findPendingBlockIndex, registerBlipInSeg,
    restackColumns, buildBlip, updateBlipMetadata, rebuildRevealIndex,
    maybeClearRemovedTxids
} from './heartbeat-placement.js';

// ── Live block processing & cinematic reveal ─────────────────────────────

export function processLiveBlock(block) {
    var _hb = getState();
    if (!_hb) return;

    // Ignore a re-broadcast of the SAME block during an active reveal; finalize
    // the reveal first if a genuinely NEW block (or same-height reorg hash) arrives mid-reveal.
    if (_hb._reveal && block && (block.hash || block.height)) {
        var sameRevealBlock = (block.hash && _hb._reveal.hash && _hb._reveal.hash === block.hash)
            || (!block.hash && block.height && _hb._reveal.height === block.height);
        if (sameRevealBlock) return;
        if (window._hbEndReveal) window._hbEndReveal();
    }

    _hb._backlogSpreadPx = 0;
    _hb._backlogSpreadStart = 0;

    // Inspection continuity rule: never hijack an inspecting, pinned, or history-mode viewer's camera.
    var revealEligible = isRevealEligible(_hb);

    var pendingIdx = block.hash ? findPendingBlockIndex(_hb, block.hash) : -1;

    // Collapse any empty processing gap past the rightmost active brick (direct path only;
    // when a pending_block slot exists, the live flatline holds genuine post-block arrivals).
    var collapsedPx = 0;
    if (pendingIdx < 0) {
        var liveSeg = getLiveFlatline(_hb);
        if (liveSeg && liveSeg.blips.length > 0) {
            var rightmost = liveSeg.x_start;
            for (var ri = 0; ri < liveSeg.blips.length; ri++) {
                var rb = liveSeg.blips[ri];
                if (!rb._removed && rb.fadeStart === 0 && rb.x > rightmost) {
                    rightmost = rb.x;
                }
            }
            var closeAt = rightmost + 5;
            if (closeAt < _hb.virtualX) {
                collapsedPx = _hb.virtualX - closeAt;
                _hb.virtualX = closeAt;
            }
        }
    }

    var blockTs = block.timestamp || Math.floor(Date.now() / 1000);
    var inter = resolveInterBlockSeconds(block);
    if (inter === null) {
        var scanFrom = pendingIdx >= 0 ? (pendingIdx - 1) : (_hb.timeline.length - 1);
        for (var pi = scanFrom; pi >= 0; pi--) {
            var pSeg = _hb.timeline[pi];
            if (pSeg.type === 'pending_block') {
                break;
            }
            if (pSeg.type === 'block') {
                var prevTs = pSeg.timestamp;
                if (prevTs > 0 && blockTs > 0 && block.height && pSeg.height + 1 === block.height) {
                    inter = blockTs - prevTs;
                }
                break;
            }
        }
    }
    var blockJson = JSON.stringify([{
        hash: block.hash || null,
        height: block.height,
        timestamp: blockTs,
        observed_at: block.observed_at || 0,
        tx_count: block.tx_count || block.confirmed_count || 0,
        total_fees: block.total_fees || 0,
        size: block.size || 0,
        weight: block.weight || 0,
        miner: block.miner || null,
        inter_block_seconds: inter
    }]);

    _hb._harvestLive = true;
    _hb._revealPending = revealEligible;
    if (typeof window.pushHeartbeatBlocks === 'function') {
        window.pushHeartbeatBlocks(blockJson, false);
    }
    _hb._revealPending = false;

    var pending = _hb._pendingReveal;
    _hb._pendingReveal = null;
    if (revealEligible && pending) {
        setupBlockReveal(_hb, pending);
    } else if (pendingIdx < 0 && collapsedPx > 40) {
        var newSeg = getLiveFlatline(_hb);
        if (newSeg) {
            _hb.virtualX += collapsedPx;
            _hb._backlogSpreadPx = collapsedPx;
            _hb._backlogSpreadStart = Date.now() / 1000;
        }
    }

    _hb._blockMiningOverlay = false;
    if (_hb._miningDelayTimeout) { clearTimeout(_hb._miningDelayTimeout); _hb._miningDelayTimeout = null; }
    if (_hb._miningTimeout) { clearTimeout(_hb._miningTimeout); _hb._miningTimeout = null; }
    var miningEl = document.getElementById('heartbeat-mining-overlay');
    if (miningEl) miningEl.classList.add('hidden');

    if (!_hb._suppressLiveVisuals) {
        if (window.heartbeatFlash) window.heartbeatFlash();
        if (window.heartbeatPulse) window.heartbeatPulse();
    }

    if (window.renderRhythmStrip && window.getHeartbeatRecentBlocks) {
        window.renderRhythmStrip('rhythm-strip-canvas', window.getHeartbeatRecentBlocks());
    }
}

// DEV: fire a fake block on demand on localhost.
window._hbFakeBlock = function(txCount) {
    if (typeof location === 'undefined' || (location.hostname !== 'localhost' && location.hostname !== '127.0.0.1')) {
        console.warn('[heartbeat] _hbFakeBlock is dev-only (localhost)');
        return;
    }
    var _hb = getState();
    if (!_hb) return;
    var h = 0;
    for (var i = _hb.timeline.length - 1; i >= 0; i--) {
        if (_hb.timeline[i].type === 'block') { h = /** @type {BlockSegment} */ (_hb.timeline[i]).height; break; }
    }
    var tc = txCount || 3000;
    processLiveBlock({
        hash: 'devfake-' + Date.now(),
        height: (h || _hb.blockHeight || 900000) + 1,
        timestamp: Math.floor(Date.now() / 1000),
        tx_count: tc,
        total_fees: 12000000,
        size: 1500000,
        weight: 3990000
    });
};

// Re-partition an armed (pre-shatter) reveal's active bricks by exact confirmed txids.
export function applyExactHarvest(r, blockSet) {
    if (!r || r.harvested) return;
    var all = r.confirmed.concat(r.leftovers);
    var conf = [], left = [];
    for (var i = 0; i < all.length; i++) {
        var b = all[i];
        if (!b || b._removed) continue;
        if (b.txid && blockSet.has(b.txid)) {
            b._pendingInclusionHash = null;
            conf.push(b);
        } else {
            left.push(b);
        }
    }
    r.confirmed = conf;
    r.leftovers = left;
    r._exact = true;
    rebuildRevealIndex(r);
}

function setupBlockReveal(_hb, pr) {
    var spikeSeg = pr.spikeSeg;
    if (!spikeSeg || !spikeSeg.points) return;
    var revealKey = spikeSeg.hash || String(spikeSeg.height);
    if (_hb._lastRevealKey === revealKey) {
        // Duplicate reveal (e.g. re-fired after a reorg): still place carried
        // leftovers immediately so the live mempool is never wiped to 0 bricks.
        if (pr.leftovers && pr.leftovers.length > 0 && window._hbPlaceCarried) {
            window._hbPlaceCarried(pr.leftovers, 0);
        }
        return;
    }
    _hb._lastRevealKey = revealKey;

    var peakIdx = 0, peakY = 0;
    for (var p = 0; p < spikeSeg.points.length; p++) {
        if (spikeSeg.points[p] < peakY) { peakY = spikeSeg.points[p]; peakIdx = p; }
    }
    _hb._momentumVel = 0;
    _hb.viewOffsetY = 0;
    _hb._intro = null;
    var wallNow = Date.now() / 1000;
    _hb._reveal = {
        phase: 'form',
        start: wallNow,
        revealWallStart: wallNow,
        hash: spikeSeg.hash || null,
        height: spikeSeg.height,
        entryZoom: _hb.zoom,
        spikeSeg: spikeSeg,
        spikeVX: spikeSeg.x_start + peakIdx * POINT_WIDTH,
        oldSeg: pr.oldSeg,
        newSeg: pr.newSeg,
        interBlock: pr.interBlock !== undefined ? pr.interBlock : null,
        leftovers: pr.leftovers || [],
        confirmed: pr.confirmed || [],
        postClearedCount: pr.postClearedCount || 0,
        absorbX: pr.absorbX,
        maxParts: pr.maxParts,
        blockFees: spikeSeg.total_fees || 0,
        blockTxCount: spikeSeg.tx_count || 0,
        blockColor: spikeSeg.color || null,
        _bannerBlockSet: false,
        _bannerRemainSet: false,
        harvested: false,
        laid: false,
        unfurlSecs: 0,
        fitZoom: 0,
        width: 0,
        fromZoom: undefined,
        fromOffset: undefined,
        _deferStrike: false,
        _revealByTxid: null
    };
    rebuildRevealIndex(_hb._reveal);

    var spikeVX = _hb._reveal.spikeVX;
    var workingZoom = Math.min(Math.max(_hb.zoom, 1.4), 2.2);
    var spikeScreenX = (spikeVX - _hb.viewOffset) * _hb.zoom;
    var headScreenX = _hb.width * HEAD_POSITION_FRAC;
    var nearHead = spikeScreenX > 0 && spikeScreenX < _hb.width
        && Math.abs(spikeScreenX - headScreenX) < _hb.width * 0.35;
    var zoomRatio = Math.max(workingZoom / Math.max(_hb.zoom, 0.001), _hb.zoom / workingZoom);
    if (nearHead && zoomRatio <= 1.25) {
        spikeSeg._strikeStart = Date.now() / 1000;
        spikeSeg._strikePending = false;
    } else {
        _hb._reveal._deferStrike = true;
    }

    // If exact block_inclusion arrived before block_details, partition immediately.
    if (spikeSeg.hash && _hb._exactConfirmedByHash && _hb._exactConfirmedByHash.has(spikeSeg.hash)) {
        applyExactHarvest(_hb._reveal, _hb._exactConfirmedByHash.get(spikeSeg.hash).set);
    }
}

// ── Per-frame RAF tx flush + pending-fee grace drain ─────────────────────

// Spread buffered hidden-tab / occlusion-stall txs evenly across [gapStart, gapEnd]
// so returning from another tab fills the elapsed stretch naturally instead of
// stacking a skyscraper needle in a single frozen column.
export function drainHiddenTxsAcrossGap(gapStart, gapEnd, windowStartSec, windowEndSec) {
    var _hb = /** @type {HeartbeatState} */ (getState());
    if (!_hb) return;
    var liveSeg = getLiveFlatline(_hb);
    if (!liveSeg) return;

    var buffered = [];
    var byId = new Map();
    var pushUnique = function(tx) {
        if (!tx || !tx.txid) return;
        if (_hb._removedTxids && _hb._removedTxids.has(tx.txid)) return;
        if (liveSeg._blipsByTxid.has(tx.txid)) return;
        var prev = byId.get(tx.txid);
        if (prev) {
            if (tx.fee != null) prev.fee = tx.fee;
            if (tx.vsize != null) prev.vsize = tx.vsize;
            if (tx.value != null) prev.value = tx.value;
            if (tx.flags) prev.flags = (prev.flags || 0) | tx.flags;
            if (tx.op_return_text) prev.op_return_text = tx.op_return_text;
            if (!prev.first_seen && tx.first_seen) prev.first_seen = tx.first_seen;
            return;
        }
        byId.set(tx.txid, tx);
        buffered.push(tx);
    };

    // Drain oldest -> newest (`_txBatchQueue`, then `_pendingAdds`, then `_hiddenTxMap`)
    // so same-second peel chains straddling tab hide preserve exact arrival order.
    if (_hb._txBatchQueue && _hb._txBatchQueue.size > 0) {
        _hb._txBatchQueue.forEach(function(tx) { pushUnique(tx); });
        _hb._txBatchQueue.clear();
    }
    if (_hb._pendingAdds && _hb._pendingAdds.size > 0) {
        _hb._pendingAdds.forEach(function(entry) {
            if (entry && entry.tx) pushUnique(entry.tx);
        });
        _hb._pendingAdds.clear();
    }
    if (_hb._hiddenTxMap && _hb._hiddenTxMap.size > 0) {
        _hb._hiddenTxMap.forEach(function(tx) { pushUnique(tx); });
        _hb._hiddenTxMap.clear();
    }

    if (buffered.length === 0) return;

    buffered.sort(function(a, b) {
        var aKnown = (a.first_seen || 0) > 0 ? 1 : 0;
        var bKnown = (b.first_seen || 0) > 0 ? 1 : 0;
        if (aKnown !== bKnown) return aKnown - bKnown;
        if (aKnown === 1 && a.first_seen !== b.first_seen) return a.first_seen - b.first_seen;
        return 0;
    });

    var minGridX = Math.ceil(liveSeg.x_start / 5) * 5;
    var startGx = Math.max(minGridX, Math.floor(gapStart / 5) * 5);
    var endGx = Math.max(startGx, Math.floor(gapEnd / 5) * 5);
    var numCols = Math.max(1, Math.floor((endGx - startGx) / 5) + 1);
    var maxStack = (_hb.height || 400) * 0.35;
    var nowSec = Date.now() / 1000;
    var drainSoftMax = Math.min(maxStack, 145);
    var drainHardMax = Math.min(maxStack, 180);

    var bufHeights = new Float32Array(buffered.length);
    var totalBufH = 0;
    for (var hi = 0; hi < buffered.length; hi++) {
        var htx = buffered[hi];
        var hbh = computeBrickHeight(htx.vsize, anyNotable(notableFlags(htx)), txidJitter(htx.txid));
        bufHeights[hi] = hbh;
        totalBufH += hbh;
    }

    // Calibrate `numCols` to the actual total brick height (~65 px/col target) so
    // hidden/occluded drains match both snapshot and live density regardless of
    // average tx vsize: compact over-wide low shelves (>1.35x volume width) and
    // widen giant-tx bursts (>105 px/col average), never shrinking past existing bricks.
    var volCols = Math.max(1, Math.ceil(totalBufH / 65));
    var maxReasonableCols = Math.max(Math.ceil(volCols * 1.35), Math.min(numCols, 10));
    if (numCols > maxReasonableCols && _hb.virtualX <= endGx + 15) {
        var existingMaxGx = startGx - 5;
        if (liveSeg._colHeights) {
            for (var eck in liveSeg._colHeights) {
                if (liveSeg._colHeights[eck] > 0) {
                    var egx = Number(eck);
                    if (egx > existingMaxGx) existingMaxGx = egx;
                }
            }
        }
        numCols = maxReasonableCols;
        endGx = startGx + (numCols - 1) * 5;
        var compactedVirt = Math.max(endGx + 5.01, existingMaxGx + 5.01);
        if (compactedVirt < _hb.virtualX) _hb.virtualX = compactedVirt;
    } else if (volCols > numCols && (totalBufH / numCols) > 105 && liveSeg.x_end === null) {
        numCols = volCols;
        endGx = startGx + (numCols - 1) * 5;
        if (endGx + 5.01 > _hb.virtualX) _hb.virtualX = endGx + 5.01;
    }

    // Use the same strictly chronological rate-modulated skyline planner as
    // snapshot & carry so multi-hour hidden/occluded drains never clamp old txs
    // into a sharp vertical cliff or carve multi-thousand-pixel deserts across
    // mostly-confirmed intervals.
    var plannedDrainCols = planOrderedSkylineColumns(buffered, bufHeights, buffered.length, numCols, drainSoftMax);
    var lastDrainCol = 0;
    for (var i = 0; i < buffered.length; i++) {
        var tx = buffered[i];
        var colIdx = plannedDrainCols[i] < lastDrainCol ? lastDrainCol : plannedDrainCols[i];
        var gx = startGx + colIdx * 5;
        var sy = liveSeg._colHeights[gx] || 0;
        var blip = buildBlip(tx, gx, gx, sy, nowSec, false);
        if (sy > 0 && sy + blip.brickH > drainHardMax) {
            var nextCol = colIdx + 1;
            var nextGx = startGx + nextCol * 5;
            if (nextCol >= numCols) {
                numCols = nextCol + 1;
                endGx = nextGx;
                if (endGx + 5.01 > _hb.virtualX) _hb.virtualX = endGx + 5.01;
            }
            var nextH = liveSeg._colHeights[nextGx] || 0;
            if (nextH < sy) {
                colIdx = nextCol;
                gx = nextGx;
                sy = nextH;
                blip.x = nextGx;
                blip.gridX = nextGx;
                blip.stackY = nextH;
                blip.height = nextH + blip.brickH;
            }
        }
        lastDrainCol = colIdx;
        registerBlipInSeg(liveSeg, blip);
        if (blip.notableType && window._notableFeed) {
            window._notableFeed(tx);
        }
    }
}

export function flushTxBatch(nowMsOverride) {
    var _hb = getState();
    if (!_hb) return;
    // Never flush into a frozen virtualX while the tab is hidden (browsers
    // throttle rAF while hidden, which would stack arrivals into one column).
    if (nowMsOverride === undefined && typeof document !== 'undefined' && document.hidden) return;
    var liveSeg = getLiveFlatline(_hb);
    if (!liveSeg) return;

    // 1. Drain any pending membership_add older than PENDING_GRACE_MS (120ms)
    // as a pending-fee slate brick so live drops never stall if getmempoolentry lags.
    var nowMs = nowMsOverride !== undefined ? nowMsOverride : nowPerfMs();
    if (_hb._pendingAdds && _hb._pendingAdds.size > 0) {
        if (!_hb._txBatchQueue || !(_hb._txBatchQueue instanceof Map)) _hb._txBatchQueue = new Map();
        var expired = [];
        _hb._pendingAdds.forEach(function(entry, txid) {
            if (nowMs - entry.queuedAtMs >= PENDING_GRACE_MS) {
                expired.push(txid);
            }
        });
        for (var ei = 0; ei < expired.length; ei++) {
            var etxid = expired[ei];
            var ent = _hb._pendingAdds.get(etxid);
            _hb._pendingAdds.delete(etxid);
            if (ent && ent.tx && ent.tx.txid) {
                _hb._txBatchQueue.set(ent.tx.txid, ent.tx);
            }
        }
    }

    if (!_hb._txBatchQueue || _hb._txBatchQueue.size === 0) {
        maybeClearRemovedTxids(_hb, 5000);
        return;
    }

    // While a block reveal is in form/harvest/unfurl/hold, hold incoming live
    // arrivals briefly so they don't pop onto the live tip off-camera; once the
    // camera begins zooming back in (return) and for 2.5s after, trickle-drain
    // them smoothly across frames so the tip comes alive gently with zero dump.
    var nowSec = Date.now() / 1000;
    var revealTrickle = false;
    if (nowMsOverride === undefined) {
        if (_hb._reveal && _hb._reveal.phase !== 'return') {
            return;
        }
        revealTrickle = !!(_hb._reveal && _hb._reveal.phase === 'return')
            || (/** @type {number} */ (_hb._postRevealTrickleUntil) > 0 && nowSec < /** @type {number} */ (_hb._postRevealTrickleUntil));
    }

    // virtualX is advanced ONLY by drawFrame (single smooth 60fps clock).
    // Never jump _hb.virtualX here; spread live bursts gently behind the head.
    var maxStack = (_hb.height || 400) * 0.35;
    var minGridX = Math.ceil(liveSeg.x_start / 5) * 5;
    var headGridX = Math.max(minGridX, Math.floor(_hb.virtualX / 5) * 5);
    var postCarryMinX = typeof liveSeg._carryEndX === 'number'
        ? (Math.ceil(liveSeg._carryEndX / 5) * 5 + 5)
        : minGridX;
    var postSnapMinX = typeof liveSeg._snapshotTailX === 'number'
        ? (Math.ceil(liveSeg._snapshotTailX / 5) * 5 + 5)
        : minGridX;
    var liveMinX = Math.min(headGridX, Math.max(minGridX, postCarryMinX, postSnapMinX));
    var liveSoftMax = Math.min(maxStack, 150);
    var liveHardMax = Math.min(maxStack, 175);
    // Capacity-gate live 60fps draining so incoming SSE bursts land strictly at
    // the advancing tip column (`headGridX`) below its organic cap, never spilling
    // backward onto older columns. When the current column fills, leave excess
    // bricks queued in `_txBatchQueue` so `computeLiveAdvanceRate` smoothly opens
    // `headGridX + 5`; only sustained floods (>=160 queued outside narrow/reveal
    // windows) advance strictly rightward column-by-column.
    var isLiveRaf = nowMsOverride === undefined && !(/** @type {number} */ (_hb._lastRawFrameDt) > 0.35);
    var isLiveFloodExtend = false;
    var maxDrain = Infinity;
    if (isLiveRaf) {
        var stripNarrow = (headGridX - liveMinX) < 100;
        if (revealTrickle || stripNarrow) {
            liveSoftMax = Math.min(liveSoftMax, 130);
            liveHardMax = Math.min(liveHardMax, 155);
        }
        if (!revealTrickle && !stripNarrow && _hb._txBatchQueue.size >= 1200) {
            isLiveFloodExtend = true;
            maxDrain = Math.min(32, _hb._txBatchQueue.size);
        } else {
            var curHeadH = (liveSeg._colHeights && liveSeg._colHeights[headGridX]) || 0;
            var curHeadCap = Math.min(liveSoftMax, organicColCap(headGridX, liveSoftMax));
            if (curHeadH > 0 && (curHeadH + 3.2) > curHeadCap) {
                return;
            }
            var headRoomPx = Math.max(0, curHeadCap - curHeadH);
            var fitHeadBricks = Math.max(1, Math.ceil(headRoomPx / 4) + 2);
            if (revealTrickle && _hb._txBatchQueue.size > 6) {
                var trickleTake = Math.max(4, Math.min(18, Math.ceil(_hb._txBatchQueue.size / 18)));
                maxDrain = Math.min(trickleTake, fitHeadBricks);
            } else {
                maxDrain = Math.min(64, fitHeadBricks);
            }
        }
    }

    var batch = [];
    var batchKeys = [];
    var drainAll = maxDrain >= _hb._txBatchQueue.size;
    if (!drainAll) {
        var iter = _hb._txBatchQueue.entries();
        for (var ti = 0; ti < maxDrain; ti++) {
            var nextEnt = iter.next();
            if (nextEnt.done) break;
            batchKeys.push(nextEnt.value[0]);
            batch.push(nextEnt.value[1]);
        }
    } else {
        _hb._txBatchQueue.forEach(function(tx, key) {
            batchKeys.push(key);
            batch.push(tx);
        });
    }

    var flatlineWidth = Math.max(0, _hb.virtualX - liveSeg.x_start);
    var visibleVirtW = (_hb.width || 800) / Math.max(_hb.zoom || 1, 0.1);
    var burstFactor = Math.min(batch.length / 20, 4);
    var spread = Math.min(flatlineWidth * 0.6, visibleVirtW * 0.35, 35 + burstFactor * 80);

    if (/** @type {number} */ (_hb._backlogSpreadPx) > 0) {
        var BACKLOG_SPREAD_SECS = 2.5;
        var bsElapsed = nowSec - (_hb._backlogSpreadStart || 0);
        if (bsElapsed < BACKLOG_SPREAD_SECS) {
            var bsWide = Math.min(/** @type {number} */ (_hb._backlogSpreadPx) * (1 - bsElapsed / BACKLOG_SPREAD_SECS), flatlineWidth);
            if (bsWide > spread) spread = bsWide;
        } else {
            _hb._backlogSpreadPx = 0;
        }
    }
    // virtualX is advanced ONLY by drawFrame's smooth 60fps clock during normal
    // live streaming so fast TX bursts never hitch or teleport the camera.
    // Allow discrete rightward overflow only when rAF is browser-throttled
    // (occluded/screen-off overnight window) or on massive wake dumps (>80 txs
    // in a single flush), preventing 500px+ overnight skyscrapers.
    var isMassiveWakeDump = batch.length > 200;
    var isThrottledOrMegaFlush = (/** @type {number} */ (_hb._lastRawFrameDt) > 0.35) || batch.length >= 80;
    var allowFlushExtend = isMassiveWakeDump || isThrottledOrMegaFlush;
    if (isMassiveWakeDump) {
        var neededBatchSpan = Math.ceil(batch.length / 8) * 5;
        if (headGridX - liveMinX < neededBatchSpan) {
            var growTo = Math.max(_hb.virtualX, liveMinX + neededBatchSpan + 10);
            _hb.virtualX = growTo;
            headGridX = Math.max(minGridX, Math.floor(_hb.virtualX / 5) * 5);
            flatlineWidth = Math.max(0, _hb.virtualX - liveSeg.x_start);
        }
        if (neededBatchSpan > spread) spread = neededBatchSpan;
    }
    var spreadCols = Math.max(1, Math.floor(spread / 5));
    var removedSet = _hb._removedTxids;
    var isCalmLive = !revealTrickle && !isMassiveWakeDump && !isThrottledOrMegaFlush && batch.length <= 8;
    // Count fresh and aged arrivals in multi-tx bursts so both fan monotonically
    // left-to-right across trailing columns instead of scrambling order with txidJitter.
    var burstFreshTotal = 0;
    var agedBurstTotal = 0;
    if (!isLiveRaf && !isCalmLive && !revealTrickle) {
        for (var bci = 0; bci < batch.length; bci++) {
            var btx0 = batch[bci];
            if (!btx0 || !btx0.txid) continue;
            if (removedSet && removedSet.has(btx0.txid)) continue;
            if (liveSeg._blipsByTxid.has(btx0.txid)) continue;
            var bAge0 = (btx0.first_seen > 0) ? (nowSec - btx0.first_seen) : 0;
            if (bAge0 > 30) agedBurstTotal++;
            else if (bAge0 <= 2.5) burstFreshTotal++;
        }
    }
    var burstSpanColsAll = Math.max(1, Math.min(spreadCols, Math.ceil(Math.max(1, burstFreshTotal) / 8)));
    var burstStartGxAll = Math.max(liveMinX, headGridX - (burstSpanColsAll - 1) * 5);
    var burstFreshIdx = 0;
    var agedBurstIdx = 0;

    var consumedCount = 0;
    for (var i = 0; i < batch.length; i++) {
        var tx = batch[i];
        if (!tx || !tx.txid) { consumedCount = i + 1; continue; }
        if (removedSet && removedSet.has(tx.txid)) { consumedCount = i + 1; continue; }

        // If already placed, update in place instead of duplicating.
        if (liveSeg._blipsByTxid.has(tx.txid)) {
            var existing = liveSeg._blipsByTxid.get(tx.txid);
            if (updateBlipMetadata(existing, tx)) {
                restackColumns(liveSeg, [existing.gridX]);
            } else if (liveSeg._colBlips) {
                var dupCol = liveSeg._colBlips.get(existing.gridX);
                if (dupCol) dupCol._lod = null;
            }
            consumedCount = i + 1;
            continue;
        }

        // During active 60fps live streaming (`isLiveRaf`), every incoming SSE tx
        // drops strictly at the advancing live head `headGridX` regardless of queue
        // wait time, delayed low-fee rebroadcast `first_seen`, or clock skew so new
        // arrivals never stack backward onto older columns. Only throttled/wake
        // catch-ups (`!isLiveRaf`) fan aged arrivals across trailing columns.
        var ageSec = (tx.first_seen > 0) ? (nowSec - tx.first_seen) : 0;
        var gridX;
        var animateDrop = true;
        var preferDirectHead = false;
        var preferForward = false;
        if (isLiveRaf || revealTrickle) {
            gridX = Math.max(liveMinX, headGridX);
            animateDrop = true;
            preferDirectHead = true;
        } else if (ageSec > 30 && !isCalmLive) {
            var agedRightGx = burstFreshTotal > 0
                ? Math.max(liveMinX, burstStartGxAll - 5)
                : headGridX;
            var agedSpanCols = Math.max(1, Math.min(
                Math.max(1, Math.floor((agedRightGx - liveMinX) / 5) + 1),
                Math.max(spreadCols, 60)
            ));
            var agedStartGx = Math.max(liveMinX, agedRightGx - (agedSpanCols - 1) * 5);
            var agedColOff = agedBurstTotal > 1
                ? Math.floor((agedBurstIdx * agedSpanCols) / agedBurstTotal)
                : 0;
            gridX = Math.min(agedRightGx, agedStartGx + agedColOff * 5);
            agedBurstIdx++;
            animateDrop = false;
            preferForward = true;
        } else if (ageSec > 2.5 && !isCalmLive) {
            var ageCols = Math.round((ageSec * FLATLINE_PX_PER_SEC) / 5);
            gridX = Math.max(liveMinX, Math.min(headGridX, headGridX - ageCols * 5));
            animateDrop = ageSec < 4.0;
            preferForward = true;
        } else if (isCalmLive) {
            gridX = Math.max(liveMinX, headGridX);
            animateDrop = true;
            preferDirectHead = true;
        } else {
            // Non-rAF single-frame bursts fan monotonically left-to-right across the
            // trailing burst span so chronological order stays intact without needle spires.
            var bColOff = burstFreshTotal > 1
                ? Math.floor((burstFreshIdx * burstSpanColsAll) / burstFreshTotal)
                : (burstSpanColsAll - 1);
            gridX = Math.min(headGridX, burstStartGxAll + bColOff * 5);
            burstFreshIdx++;
            preferForward = true;
        }
        // Sync live arrivals' drop start with the end of the initial-load
        // left-to-right rain sweep so an orphaned spire does not pop in at the
        // far right edge before the wave arrives.
        var dropStamp = nowSec;
        if (animateDrop && (!_hb._intro || _hb._intro.phase === 'hold')
            && typeof _hb._introSweepEnd === 'number' && _hb._introSweepEnd > dropStamp) {
            dropStamp = _hb._introSweepEnd;
        }
        var blip = buildBlip(tx, gridX, gridX, 0, dropStamp, animateDrop);
        var fSlot;
        var headH = (liveSeg._colHeights && liveSeg._colHeights[gridX]) || 0;
        var headCap = Math.min(liveSoftMax, organicColCap(gridX, liveSoftMax));
        if (preferDirectHead && (headH === 0 || (headH + blip.brickH) <= headCap)) {
            fSlot = { gx: gridX, sy: headH, maxGx: headGridX };
        } else if (preferDirectHead && isLiveRaf && isLiveFloodExtend) {
            // Sustained extreme live flood outrunning 2.0x advance: open the
            // next column strictly rightward instead of probing older columns
            // behind the tip. Land `virtualX` just inside `nextFloodGx` so the
            // next frame keeps filling that column up to its organic cap.
            var nextFloodGx = Math.max(liveMinX, headGridX + 5);
            if (nextFloodGx + 0.01 > _hb.virtualX) {
                _hb.virtualX = nextFloodGx + 0.01;
            }
            fSlot = {
                gx: nextFloodGx,
                sy: (liveSeg._colHeights && liveSeg._colHeights[nextFloodGx]) || 0,
                maxGx: nextFloodGx
            };
        } else if (preferDirectHead && isLiveRaf) {
            // Live head hit its organic cap: stop draining here. Unconsumed
            // entries `batch[i..]` were never deleted from `_txBatchQueue`, so
            // they remain at the exact FIFO front with zero Map copies.
            break;
        } else {
            fSlot = findColumnWithRoom(
                _hb, liveSeg, gridX, liveMinX, headGridX, blip.brickH,
                liveSoftMax, liveHardMax, Math.max(60, spreadCols), allowFlushExtend, preferForward || preferDirectHead
            );
        }
        headGridX = fSlot.maxGx;
        blip.x = fSlot.gx;
        blip.gridX = fSlot.gx;
        blip.stackY = fSlot.sy;
        blip.height = fSlot.sy + blip.brickH;

        // Stagger live drops landing in the same column so same-second bursts
        // cascade down as individual bricks from bottom to top instead of
        // falling glued together as one solid vertical rod.
        if (animateDrop && liveSeg._colBlips) {
            var existingCol = liveSeg._colBlips.get(fSlot.gx);
            if (existingCol && existingCol.length > 0) {
                var prevTop = existingCol[existingCol.length - 1];
                if (prevTop && prevTop.isDrop !== false && typeof prevTop.timestamp === 'number') {
                    var stepSec = (prevTop.timestamp - dropStamp) >= 0.30 ? 0.025 : 0.065;
                    var minNextTs = prevTop.timestamp + stepSec;
                    var maxCascadeTs = dropStamp + 0.50;
                    if (blip.timestamp < minNextTs) {
                        blip.timestamp = Math.max(dropStamp, Math.min(minNextTs, maxCascadeTs));
                    }
                }
            }
        }

        registerBlipInSeg(liveSeg, blip);

        if (blip.notableType) {
            if (window._notableFeed) window._notableFeed(tx);
            if (animateDrop) playNotableCue(tx.txid);
        }
        consumedCount = i + 1;
    }

    if (drainAll && consumedCount === batch.length) {
        _hb._txBatchQueue.clear();
    } else {
        for (var di = 0; di < consumedCount; di++) {
            _hb._txBatchQueue.delete(batchKeys[di]);
        }
    }

    // Memory backstop: evict oldest (leftmost) non-notable, non-pinned bricks while
    // keeping _blipsByTxid, _colHeights, and _colBlips strictly in sync.
    // Hysteresis (`_nextCullAt`) prevents thrashing a 220k-element rebuild every
    // frame if protected bricks keep the live segment near the threshold.
    var cullLimit = liveSeg._nextCullAt || CULL_THRESHOLD;
    if (liveSeg.blips.length > cullLimit) {
        var over = liveSeg.blips.length - CULL_TARGET;
        var flatW = Math.max(1, _hb.virtualX - liveSeg.x_start);
        var cutoffX = liveSeg.x_start + Math.min(0.95, (over / liveSeg.blips.length) * 1.15) * flatW;
        var kept = [];
        liveSeg._blipsByTxid = new Map();
        liveSeg._colHeights = {};
        liveSeg._colBlips = new Map();
        liveSeg._maxColHeight = 0;

        for (var ki = 0; ki < liveSeg.blips.length; ki++) {
            var cb = liveSeg.blips[ki];
            if (!cb || cb._removed) continue;
            var isPinned = (_hb._pinnedTxid && cb.txid === _hb._pinnedTxid);
            var keep = isPinned || cb.notableType || cb.fadeStart > 0
                || (cb.gridX !== undefined ? cb.gridX : cb.x) >= cutoffX;
            if (!keep) {
                cb._removed = true;
                cb._segIdx = -1;
                continue;
            }
            cb._segIdx = kept.length;
            kept.push(cb);
            if (cb.fadeStart === 0 && cb.txid) {
                liveSeg._blipsByTxid.set(cb.txid, cb);
            }
            if (cb.fadeStart > 0 || cb.gridX === undefined) continue;
            var col = liveSeg._colBlips.get(cb.gridX);
            if (!col) {
                col = [];
                liveSeg._colBlips.set(cb.gridX, col);
            }
            var newStackY = liveSeg._colHeights[cb.gridX] || 0;
            cb.stackY = newStackY;
            cb.height = (cb.brickH || 0) + newStackY;
            liveSeg._colHeights[cb.gridX] = cb.height;
            if (cb.height > liveSeg._maxColHeight) liveSeg._maxColHeight = cb.height;
            col.push(cb);
        }
        liveSeg.blips = kept;
        liveSeg._nextCullAt = kept.length > CULL_TARGET
            ? Math.max(CULL_THRESHOLD, kept.length + 5000)
            : CULL_THRESHOLD;
        if (_hb._pinnedTxid) {
            _hb._pinnedBlip = liveSeg._blipsByTxid.get(_hb._pinnedTxid) || null;
        }
        if (_hb.hoveredBlip && _hb.hoveredBlip._removed) _hb.hoveredBlip = null;
    }

    maybeClearRemovedTxids(_hb, 5000);
}

