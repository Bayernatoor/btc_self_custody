// heartbeat-render.js: Main draw loop and core segment renderers for the heartbeat canvas.

import { getState, COLORS, BG_COLOR, POINT_WIDTH, FLATLINE_PX_PER_SEC, HEAD_POSITION_FRAC, MAX_BLIPS_PER_SEGMENT } from './heartbeat-state.js';
import {
    computeColor, lerpColor, drawGrid,
    PENDING_FEE_COLOR, UNKNOWN_INTERVAL_COLOR, activeSpotlightBandMask,
    overpayMultiple, formatOverpayBadge, formatFeeRate,
    TX_PACKAGE_1P1C, brickHeightScale, defaultBaselineY,
    buildFlatlineGradient, waitColor, resolveInterBlockSeconds,
    MAX_MACRO_GROUP
} from './heartbeat-timeline.js';
import {
    getNextBlockProjection,
    getActiveNextBlockTransition, nextBlockEmberWave,
    activeSpotlightBlockMask, spotlightTierToAlpha,
    blipMatchedBlockOffset, blockOffsetColorPrefix
} from './heartbeat-projection.js';
import { virtualToCanvas } from './heartbeat-blips.js';
import { flushTxBatch } from './heartbeat-flush.js';
import {
    NOTABLE_FRAME_STROKE, OVERPAY_STRIPE_FILL, parseRgbPrefix, roundRect,
    drawTooltipBox, drawTooltip, drawPendingBlockTooltip, drawBlipTooltip,
    drawFlatlineTooltip, drawControlBar
} from './heartbeat-tooltips.js';
import {
    LOAD_FADE_SECS, SPIKE_STRIKE_SECS, SPIKE_BAM_AT, SPIKE_SHOCKWAVE_SECS,
    smootherstep, spikeStrike, drawShockwave, runBlockReveal, runIntro
} from './heartbeat-reveal.js';
import {
    _poolSpotHalos, pushRect, blipSpotlightTier, flushSpotlightHalos,
    shouldSuppressSpotlightHalos,
    LOD_MIN_BLIPS_DESKTOP, LOD_MIN_BLIPS_MOBILE, SEPARATED_SETTLED_ALPHA,
    verticalMortarPhys,
    drawFlatlineBlipsLOD, drawFlatlineBricksBatched, drawFlatlineMacroBricks,
    releaseRenderPools
} from './heartbeat-lod.js';
import { drawPinnedLineageOverlay } from './heartbeat-lineage-render.js';

// Compatibility re-exports for heartbeat.js and test harnesses.
export {
    drawTooltipBox, drawTooltip, drawPendingBlockTooltip, drawBlipTooltip,
    drawFlatlineTooltip, drawControlBar, runBlockReveal,
    drawFlatlineBlipsLOD, drawFlatlineMacroBricks, releaseRenderPools
};

// ── Main draw loop ─────────────────────────────────────────
// Seconds without a frame that count as a "stall": the rAF loop was throttled or
// paused (window occluded, on another monitor, or the machine slept) while SSE kept
// flowing. Set well above any legitimate frame hitch, the dt clamp below already
// absorbs sub-second hitches, and nothing on an active tab stalls the loop for
// seconds: so this only fires on a genuine background/sleep gap.
var GAP_RECOVERY_SECS = 5;

// Adaptive live flatline advance rate (virtual px/sec).
// Returns 0 while in history mode, during a block reveal, or while SSE is
// disconnected/syncing so server restarts or network drops never carve empty
// voids. Calibrated to snapshot density (~65 px/col): glides smoothly from
// 1.0 px/s (quiet tip, avoiding gaps on 1-2s gossip lulls) to 2.4 px/s at
// ~65px (~5-6 tx/s), then accelerates smoothly up to 10.0 px/s (2.0x) on bursts.
export function computeLiveAdvanceRate(_hb, liveSeg) {
    if (!_hb || !liveSeg || liveSeg.type !== 'flatline' || liveSeg.x_end !== null) return 0;
    if (_hb._viewMode === 'history' || (_hb._reveal && _hb._reveal.phase !== 'return')) return 0;
    if (_hb._v2ConnState === 'disconnected' || _hb._v2ConnState === 'syncing') return 0;
    if (_hb._lastSseEventTs > 0 && ((Date.now() / 1000) - _hb._lastSseEventTs) > 90) return 0;
    var tipGx = Math.floor(_hb.virtualX / 5) * 5;
    var minTipGx = Math.ceil(liveSeg.x_start / 5) * 5;
    // Exclude pre-seam snapshot/carry columns so a freshly hydrated or post-block
    // live head doesn't inherit dense historical heights and lurch ahead on second 1.
    if (typeof liveSeg._carryEndX === 'number') {
        minTipGx = Math.max(minTipGx, Math.ceil(liveSeg._carryEndX / 5) * 5 + 5);
    }
    if (typeof liveSeg._snapshotTailX === 'number') {
        minTipGx = Math.max(minTipGx, Math.ceil(liveSeg._snapshotTailX / 5) * 5 + 5);
    }
    var tipSum = 0;
    var tipCols = 0;
    if (liveSeg._colHeights) {
        for (var tc = 0; tc < 5; tc++) {
            var cx = tipGx - tc * 5;
            if (cx < minTipGx) break;
            tipSum += (liveSeg._colHeights[cx] || 0);
            tipCols++;
        }
    }
    var avgTipH = tipCols > 0 ? (tipSum / tipCols) : 0;
    var qSize = (_hb._txBatchQueue && typeof _hb._txBatchQueue.size === 'number') ? _hb._txBatchQueue.size : 0;
    var fillRatio = Math.min(1, Math.max(avgTipH / 65, qSize > 0 ? Math.min(1, qSize / 16) : 0));
    // Above the 65px snapshot-parity target (or >16 queued txs), smoothly ramp
    // up to 2.0x (10.0 px/s) for normal bursts; if a heavy live flood (>80 queued
    // txs, e.g. 50-100+ tx/s) outruns 2.0x, smoothly accelerate forward momentum
    // up to 7.0x (35.0 px/s) so the live head keeps pace without discrete jumps.
    var tipOver = avgTipH > 65 ? Math.min(1.0, (avgTipH - 65) / 75) : 0;
    var tipBoost = 1.52 * (0.40 * tipOver + 0.60 * tipOver * tipOver);
    var isRevealOrTrickle = !!_hb._reveal || ((_hb._postRevealTrickleUntil || 0) > (Date.now() / 1000));
    var queueBoost = 0;
    if (qSize > 16) {
        if (qSize <= 80 || isRevealOrTrickle) {
            queueBoost = 1.52 * Math.min(1.0, (qSize - 16) / 64);
        } else {
            queueBoost = 1.52 + 5.0 * Math.min(1.0, (qSize - 80) / 320);
        }
    }
    var burstBoost = Math.max(tipBoost, queueBoost);
    return FLATLINE_PX_PER_SEC * (0.20 + 0.28 * fillRatio + burstBoost);
}

export function drawFrame(frameTime) {
    var _hb = getState();
    if (!_hb) return;

    var now = Date.now() / 1000;

    // Gap-aware recovery: if the loop was stalled for GAP_RECOVERY_SECS+ while the
    // tab stayed "visible" (no visibilitychange fired), virtualX froze while SSE kept
    // delivering: recover the same way a tab return does instead of grinding the
    // backlog into one column (tall stacks + clustered spikes). The hidden-tab case
    // is owned by visibilitychange (it sets _hiddenSince); exclude it here via
    // !_hb._hiddenSince so the two paths never double-fire.
    var realDt = _hb.lastFrameTime > 0 ? (now - _hb.lastFrameTime) : 0;
    if (realDt > GAP_RECOVERY_SECS && !document.hidden && !_hb._hiddenSince && window._hbRecoverTimeline) {
        window._hbRecoverTimeline(realDt);
        _hb = getState();
        if (!_hb) return;         // a long-gap reset can tear down + rebuild state
        now = Date.now() / 1000;  // recovery reset lastFrameTime to ~now
    }

    var drawStartMs = (typeof performance !== 'undefined' && performance.now) ? performance.now() : Date.now();
    var ctx = /** @type {CanvasRenderingContext2D} */ (_hb.ctx);
    var w = _hb.width;
    var h = _hb.height;
    var baseline = defaultBaselineY(h) + (_hb.viewOffsetY || 0);

    // Compute time delta (small after a recovery, since it reset lastFrameTime)
    var rawFrameDt = _hb.lastFrameTime > 0 ? (now - _hb.lastFrameTime) : 0;
    var dt = rawFrameDt > 0.5 ? 0.5 : rawFrameDt; // clamp animations/easing to avoid huge jumps on tab switch
    _hb.lastFrameTime = now;
    _hb._lastRawFrameDt = rawFrameDt;

    var isHistory = _hb._viewMode === 'history';

    // Safety net: replay any block that arrived while the tab was hidden but
    // wasn't drained by visibilitychange (would otherwise strand, canvas stuck
    // on the old block while the header shows the new one). RAF only runs at full
    // rate when visible, so this catches up within a frame of the tab showing.
    // Cheap guard: the queue is empty in normal operation.
    if (!isHistory && _hb._blockQueue && _hb._blockQueue.length > 0 && !document.hidden && window._hbDrainBlockQueue) {
        window._hbDrainBlockQueue();
    }

    // Periodic 1 Hz sweep of sealed segments with absorbing shatter blips so
    // off-screen harvested blocks release their blips + particle arrays even
    // when the camera never pans back over them (~100-180 MB/night savings).
    if (_hb._absorbingSegs && _hb._absorbingSegs.size > 0
        && now - (_hb._lastAbsorbSweepSec || 0) >= 1.0) {
        _hb._lastAbsorbSweepSec = now;
        var absorbSet = _hb._absorbingSegs;
        absorbSet.forEach(function(aseg) {
            if (!aseg || !aseg._hasAbsorbing || aseg.x_end === null) {
                absorbSet.delete(aseg);
                return;
            }
            var blipsA = aseg.blips;
            if (!blipsA || blipsA.length === 0) {
                aseg._hasAbsorbing = false;
                aseg._absorbingList = null;
                absorbSet.delete(aseg);
                return;
            }
            var anyStill = false;
            var anyExp = false;
            for (var ai = 0; ai < blipsA.length; ai++) {
                var ab = blipsA[ai];
                if (ab && ab.fadeStart > 0) {
                    if ((now - ab.fadeStart) < 6.5) anyStill = true;
                    else anyExp = true;
                }
            }
            if (anyExp) {
                aseg._sortedByX = false;
                var keptA = [];
                /** @type {Blip[] | null} */
                var keptAbsA = aseg._absorbingList ? [] : null;
                for (var ak = 0; ak < blipsA.length; ak++) {
                    var kb = blipsA[ak];
                    if (kb && kb.fadeStart > 0 && (now - kb.fadeStart) >= 6.5) {
                        kb.particles = null;
                        kb._removed = true;
                        continue;
                    }
                    keptA.push(kb);
                    if (keptAbsA && kb && kb.fadeStart > 0) keptAbsA.push(kb);
                }
                aseg.blips = keptA;
                if (keptAbsA) aseg._absorbingList = keptAbsA.length > 0 ? keptAbsA : null;
            }
            if (!anyStill) {
                aseg._hasAbsorbing = false;
                aseg._absorbingList = null;
                absorbSet.delete(aseg);
            }
        });
    }

    // ── Advance live flatline ──────────────────────────────
    var liveSeg = (!isHistory && _hb.timeline.length > 0) ? _hb.timeline[_hb.timeline.length - 1] : null;
    var targetLiveRatePx = computeLiveAdvanceRate(_hb, liveSeg);
    var liveRatePx;
    if (targetLiveRatePx <= 0) {
        _hb._smoothedLiveRate = 0;
        liveRatePx = 0;
    } else if (!_hb._smoothedLiveRate || _hb._smoothedLiveRate <= 0) {
        _hb._smoothedLiveRate = targetLiveRatePx;
        liveRatePx = targetLiveRatePx;
    } else {
        // Exponentially smooth advance speed (~0.4s time constant) so transitions
        // between quiet, normal, and fast bursts glide without sudden lurches.
        _hb._smoothedLiveRate += (targetLiveRatePx - _hb._smoothedLiveRate) * Math.min(1, dt * 2.5);
        liveRatePx = _hb._smoothedLiveRate;
    }
    if (liveRatePx > 0) {
        // When a visible tab is browser-throttled to ~0.5-2Hz (occluded/screen-off
        // window, rawFrameDt in 0.5..5s) while SSE keeps delivering txs, honour the
        // throttled elapsed time proportionally to queued arrivals so bricks keep
        // normal column spacing instead of stacking onto half a column.
        var advanceDt = dt;
        if (rawFrameDt > 0.5 && rawFrameDt <= GAP_RECOVERY_SECS) {
            var queuedNow = (_hb._txBatchQueue ? _hb._txBatchQueue.size : 0)
                + (_hb._pendingAdds ? _hb._pendingAdds.size : 0);
            if (queuedNow > 0) {
                advanceDt = Math.min(rawFrameDt, Math.max(dt, Math.ceil(queuedNow / 10)));
            }
        }
        _hb.virtualX += advanceDt * liveRatePx;
    }

    // Lay down queued mempool-tx bricks once per frame (RAF-driven), spreading
    // the work across frames instead of a 200ms off-RAF burst that hitched the
    // scroll. Placed after the virtualX advance so bricks land at the live head.
    // Suppressed in history mode and during the form/harvest/unfurl/hold beats of a
    // reveal; allowed during `return` so queued arrivals trickle smoothly onto the tip.
    if (!isHistory && (!_hb._reveal || _hb._reveal.phase === 'return')) flushTxBatch();

    // Block-reveal sequencer takes precedence when armed, it drives virtualX,
    // the leftover placement, zoom AND viewOffset (spike -> relay). It returns
    // false when it finishes or the user takes over, falling through to normal
    // handling in the same frame. In history mode, camera stays static under user control.
    if (isHistory) {
        // User owns panning/zooming in history mode; no auto-follow or play drift.
    } else if (_hb._reveal && runBlockReveal(_hb, dt, now, w)) {
        // Sequencer owns the camera this frame.
    } else if (_hb._intro && runIntro(_hb, dt, now, w)) {
        // First-load intro owns the camera this frame.
    } else if (_hb.autoFollow && !_hb.isDragging && !_hb._pinching && !_hb._gestureActive && !_hb._momentumId) {
        var activeHeadFrac = _hb._liveHeadFrac || HEAD_POSITION_FRAC;
        var targetOffset = _hb.virtualX - (w * activeHeadFrac) / _hb.zoom;
        var offDiff = targetOffset - _hb.viewOffset;
        // Ease the head-follow so a post-block fast-forward (or a frame-hitch
        // catch-up) slides into place instead of lurching. Snap only for very
        // large repositions (long tab-hide, initial load), where a slide would
        // be a disorienting blur. Frame-rate independent (dt-scaled).
        if (Math.abs(offDiff) > 1500) {
            _hb.viewOffset = targetOffset;
        } else {
            _hb.viewOffset += offDiff * Math.min(1, dt * 8);
        }
    } else if (!_hb.paused && !_hb.isDragging && !_hb._pinching && liveRatePx > 0) {
        // Play mode: scroll at the same rate as the live head (don't jump to head)
        _hb.viewOffset += dt * liveRatePx;
    }

    // ── Compute current color from live state ──────────────
    var elapsed = _hb.lastBlockTime > 0 ? Math.max(0, now - _hb.lastBlockTime) : 0;
    var targetColor = computeColor(elapsed, _hb.nextBlockFee, _hb.mempoolMB);
    var displayedColor = _hb.colorLerp < 1
        ? lerpColor(_hb.prevColor, _hb.targetColor, _hb.colorLerp)
        : _hb.currentColor;
    // Start any new blend from the exact color currently displayed and advance by
    // elapsed time (~0.85s) so low frame rates (<25 fps) never snap back.
    if (targetColor !== _hb.targetColor) {
        _hb.prevColor = displayedColor;
        _hb.currentColor = displayedColor;
        _hb.targetColor = targetColor;
        _hb.colorLerp = 0;
    } else if (_hb.colorLerp < 1) {
        var stepT = (dt > 0 ? dt : (1 / 60)) / 0.85;
        _hb.colorLerp = Math.min(_hb.colorLerp + stepT, 1);
        if (_hb.colorLerp >= 1) {
            _hb.currentColor = targetColor;
            _hb.prevColor = targetColor;
        }
    }
    var liveColor = _hb.colorLerp < 1
        ? lerpColor(_hb.prevColor, _hb.targetColor, _hb.colorLerp)
        : _hb.currentColor;

    // First-load fade-in: _loadFadeStart is set at canvas init (and re-armed after a
    // big gap-recovery), so the veil covers the spikes + bricks as they stream in and
    // eases the whole timeline up from the bg over LOAD_FADE_SECS.
    var loadFade = 1;
    if (!isHistory && _hb._loadFadeStart) {
        var lfe = now - _hb._loadFadeStart;
        if (lfe < LOAD_FADE_SECS) loadFade = smootherstep(lfe / LOAD_FADE_SECS);
    }

    // ── Clear and draw background ──────────────────────────
    ctx.fillStyle = BG_COLOR;
    ctx.fillRect(0, 0, w, h);
    drawGrid(ctx, w, h);

    // ── Visible virtual x range (zoom-aware) ────────────────
    var viewLeft = _hb.viewOffset;
    var viewRight = _hb.viewOffset + w / _hb.zoom;

    // ── Bidirectional lazy-loading of historical blocks ─────
    if (window._hbMaybeFetchMoreBlocks) {
        window._hbMaybeFetchMoreBlocks(_hb, viewLeft, viewRight);
        // Re-sync local frame variables if History -> LIVE auto-return swapped
        // timelines and camera coordinates synchronously during this frame.
        if ((_hb._viewMode === 'history') !== isHistory || _hb.viewOffset !== viewLeft) {
            isHistory = _hb._viewMode === 'history';
            viewLeft = _hb.viewOffset;
            viewRight = _hb.viewOffset + w / _hb.zoom;
            baseline = defaultBaselineY(h) + (_hb.viewOffsetY || 0);
            liveSeg = (!isHistory && _hb.timeline.length > 0) ? _hb.timeline[_hb.timeline.length - 1] : null;
            elapsed = _hb.lastBlockTime > 0 ? Math.max(0, now - _hb.lastBlockTime) : 0;
        }
    }

    // ── Draw timeline segments ─────────────────────────────
    // No vertical tremor on long waits: the flatline color shift (via
    // computeColor on elapsed) + the "last block" timer already convey the
    // wait, and a heaving baseline added motion without information.
    var spikeScreenW = 51 * POINT_WIDTH * _hb.zoom;
    var lowDetailBlock = spikeScreenW < 20;
    var skipGlow = _hb.zoom < 0.25;

    // Binary-search first segment whose end >= viewLeft (O(log N) over thousands of loaded blocks)
    var tl = _hb.timeline;
    var bLo = 0, bHi = tl.length;
    while (bLo < bHi) {
        var bMid = (bLo + bHi) >> 1;
        var bSeg = tl[bMid];
        var bEnd = (bSeg.type === 'block' || bSeg.type === 'pending_block')
            ? bSeg.x_end
            : (bSeg.x_end !== null ? bSeg.x_end : _hb.virtualX);
        if (bEnd < viewLeft) bLo = bMid + 1;
        else bHi = bMid;
    }

    var lastBlockLabelRight = -Infinity;
    var showBlockLabels = !lowDetailBlock && spikeScreenW >= 34;

    for (var si = bLo; si < tl.length; si++) {
        var seg = tl[si];
        var segStart = seg.x_start;
        var segEnd = (seg.type === 'block' || seg.type === 'pending_block')
            ? seg.x_end
            : (seg.x_end !== null ? seg.x_end : _hb.virtualX);

        if (segEnd < viewLeft) continue;   // before viewport
        if (segStart > viewRight) break;   // past viewport — all further segments are too

        if (seg.type === 'block') {
            drawBlockSegment(ctx, seg, viewLeft, baseline, liveColor, now, lowDetailBlock, skipGlow);
            // Subtle block-height timeline tick underneath each spike when zoom gives clean spacing
            // (skipped on _historyTarget since it already draws its orange #height tag above the peak)
            if (showBlockLabels && seg.height != null && !seg._historyTarget) {
                var lmMapLbl = (typeof window !== 'undefined' && window._hbLandmarks) ? window._hbLandmarks : null;
                var isLmLbl = !!(lmMapLbl && lmMapLbl[String(seg.height)]);
                var lblMidX = virtualToCanvas((seg.x_start + seg.x_end) * 0.5);
                var lblText = (isLmLbl ? '\u2605 #' : '#') + seg.height.toLocaleString();
                var lblW = lblText.length * 6.2 + 10;
                if (lblMidX - lblW * 0.5 > lastBlockLabelRight + 8) {
                    var deepestY = seg._maxY != null ? seg._maxY : 24;
                    var lblY = Math.min(h - 10, baseline + Math.max(26, deepestY + 14));
                    var isHovLbl = _hb.hoveredBlock === seg || seg._historyTarget;
                    ctx.save();
                    ctx.font = ((isHovLbl || isLmLbl) ? 'bold 10px monospace' : '10px monospace');
                    ctx.textAlign = 'center';
                    ctx.textBaseline = 'alphabetic';
                    ctx.fillStyle = isHovLbl
                        ? (seg._historyTarget ? '#f7931a' : (seg.color || '#ffffff'))
                        : (isLmLbl ? 'rgba(247, 147, 26, 0.78)' : 'rgba(255, 255, 255, 0.28)');
                    ctx.fillText(lblText, lblMidX, lblY);
                    ctx.restore();
                    lastBlockLabelRight = lblMidX + lblW * 0.5;
                }
            }
        } else if (seg.type === 'pending_block') {
            drawPendingBlockSegment(ctx, seg, baseline, now);
        } else {
            var isOpenFlat = (seg.x_end === null);
            var flatWaitSec;
            var flatColor;
            if (isOpenFlat) {
                var feeBoost = (_hb.nextBlockFee || 0) >= 30
                    ? Math.min(600, ((_hb.nextBlockFee - 30) / 120) * 600) : 0;
                flatWaitSec = elapsed + feeBoost;
                flatColor = liveColor;
            } else {
                var segInter = resolveInterBlockSeconds(seg);
                if (segInter === null && si + 1 < tl.length && tl[si + 1].type === 'block') {
                    segInter = resolveInterBlockSeconds(tl[si + 1]);
                }
                flatWaitSec = segInter === null ? null : Math.max(0, segInter);
                flatColor = seg.color || (segInter === null ? UNKNOWN_INTERVAL_COLOR : waitColor(flatWaitSec));
            }
            var drawSegEnd = (typeof seg._revealLineEnd === 'number')
                ? Math.min(segEnd, seg._revealLineEnd)
                : segEnd;
            drawFlatlineSegment(ctx, seg, drawSegEnd, viewLeft, viewRight, baseline, flatColor, isOpenFlat, now, flatWaitSec, skipGlow);
        }
    }

    // ── Draw pinned mempool lineage overlay (parents / children / arcs) ──
    // Drawn BEFORE hover tooltips so tooltips always remain legible on top of
    // arcs, rings, and role pills.
    if (!isHistory && _hb._pinnedLineage && _hb._pinnedTxid && _hb._pinnedLineage.pinned === _hb._pinnedTxid && _hb.timeline) {
        drawPinnedLineageOverlay(ctx, _hb, w, h, baseline, now);
    } else if (_hb._pinnedLineage) {
        if (_hb._pinnedLineage._hitNodes) _hb._pinnedLineage._hitNodes.length = 0;
        if (_hb._pinnedLineage._offscreenPills) _hb._pinnedLineage._offscreenPills.length = 0;
    }

    // ── Draw tooltip if hovering ───────────────────────────
    // Hover preview takes priority on desktop even while another tx is pinned in
    // the HTML panel. On touch devices, suppress hoveredBlip whenever the live
    // Pinned TX Drawer is open so tapping a brick never leaves a duplicate canvas
    // tooltip floating behind the drawer.
    var suppressTouchBlipTip = _hb._isTouch && _hb._pinnedTxid && typeof window.__hbSelectTx === 'function';
    ctx.globalAlpha = 1;
    if (_hb.hoveredBlock) {
        var hSeg = _hb.hoveredBlock;
        var midX = virtualToCanvas((hSeg.x_start + hSeg.x_end) / 2);
        drawTooltip(ctx, hSeg, midX, baseline - 30, baseline);
    } else if (_hb.hoveredPendingBlock) {
        var hpSeg = _hb.hoveredPendingBlock;
        var hpMidX = virtualToCanvas((hpSeg.x_start + hpSeg.x_end) / 2);
        drawPendingBlockTooltip(ctx, hpSeg, hpMidX, baseline - 30);
    } else if (_hb.hoveredBlip && !_hb.hoveredBlip._removed && !suppressTouchBlipTip) {
        drawBlipTooltip(ctx, _hb.hoveredBlip, _hb.hoverCanvasX, baseline);
    } else if (!isHistory && _hb._pinnedBlip && !_hb._pinnedBlip._removed && _hb._pinnedBlip.x !== undefined && typeof window.__hbSelectTx !== 'function') {
        var pbx = virtualToCanvas(_hb._pinnedBlip.x);
        drawBlipTooltip(ctx, _hb._pinnedBlip, pbx, baseline);
    } else if (_hb.hoveredFlatline) {
        drawFlatlineTooltip(ctx, _hb.hoveredFlatline, _hb.hoverCanvasX || w / 2, baseline);
    }

    // Zoom indicator is now in HTML control bar

    // Jump to Live is now in the control bar

    // ── Draw search highlight reticle (locked onto the actual brick) ──
    if (!isHistory && _hb._searchHighlight) {
        var sh = _hb._searchHighlight;
        var shElapsed = now - sh.start;
        if (shElapsed > sh.duration) {
            _hb._searchHighlight = null;
        } else {
            // Resolve the live brick reference so coordinates stay exact even if columns restack
            var targetBlip = (sh.txid && _hb._pinnedBlip && _hb._pinnedBlip.txid === sh.txid && !_hb._pinnedBlip._removed)
                ? _hb._pinnedBlip
                : (sh.blip && !sh.blip._removed ? sh.blip : null);
            var shVirtX = targetBlip ? (targetBlip.x !== undefined ? targetBlip.x : sh.x) : sh.x;
            var shCX = (shVirtX - _hb.viewOffset) * _hb.zoom;
            var shHeightScale = brickHeightScale(_hb.zoom);
            var shBW = targetBlip ? Math.max(4, (targetBlip.brickW || 4) * _hb.zoom) : Math.max(6, 4 * _hb.zoom);
            var shBH = targetBlip ? Math.max(4, (targetBlip.brickH || targetBlip.height || 6) * shHeightScale) : 8;
            var shSY = targetBlip ? (targetBlip.stackY || 0) * shHeightScale : 0;
            var shLeft = shCX - shBW * 0.5;
            var shTop = baseline - shSY - shBH;

            // Smooth lock-in over first 0.45s, then gentle breathe & clean fade-out
            var lockT = Math.min(1, shElapsed / 0.45);
            var lockEase = 1 - Math.pow(1 - lockT, 3);
            var fadeOut = shElapsed > (sh.duration - 1.2)
                ? Math.max(0, (sh.duration - shElapsed) / 1.2)
                : 1.0;
            var breathe = 0.5 + 0.5 * Math.sin(shElapsed * 5.0);
            var pad = (22 * (1 - lockEase)) + 5 + breathe * 1.8;

            var bx1 = shLeft - pad;
            var by1 = shTop - pad;
            var bx2 = shLeft + shBW + pad;
            var by2 = shTop + shBH + pad;
            var cornerLen = Math.max(6, Math.min(13, Math.min(bx2 - bx1, by2 - by1) * 0.32));

            ctx.save();
            // 1. Subtle vertical beacon column from baseline up above the target brick
            var beaconTop = Math.max(12, shTop - 36);
            var beaconGrad = ctx.createLinearGradient(0, beaconTop, 0, baseline);
            beaconGrad.addColorStop(0, 'rgba(52, 179, 122, 0)');
            beaconGrad.addColorStop(0.55, 'rgba(52, 179, 122, ' + (0.14 * fadeOut).toFixed(3) + ')');
            beaconGrad.addColorStop(1, 'rgba(52, 179, 122, ' + (0.04 * fadeOut).toFixed(3) + ')');
            ctx.fillStyle = beaconGrad;
            ctx.fillRect(shLeft - 2, beaconTop, shBW + 4, Math.max(0, baseline - beaconTop));

            // 2. Crisp 4-corner viewfinder brackets around the brick
            ctx.strokeStyle = 'rgba(52, 179, 122, ' + (0.95 * fadeOut).toFixed(3) + ')';
            ctx.lineWidth = 2;
            ctx.lineCap = 'round';
            ctx.shadowColor = '#34b37a';
            ctx.shadowBlur = 10 * fadeOut;
            ctx.beginPath();
            // Top-left
            ctx.moveTo(bx1, by1 + cornerLen); ctx.lineTo(bx1, by1); ctx.lineTo(bx1 + cornerLen, by1);
            // Top-right
            ctx.moveTo(bx2 - cornerLen, by1); ctx.lineTo(bx2, by1); ctx.lineTo(bx2, by1 + cornerLen);
            // Bottom-left
            ctx.moveTo(bx1, by2 - cornerLen); ctx.lineTo(bx1, by2); ctx.lineTo(bx1 + cornerLen, by2);
            // Bottom-right
            ctx.moveTo(bx2 - cornerLen, by2); ctx.lineTo(bx2, by2); ctx.lineTo(bx2, by2 - cornerLen);
            ctx.stroke();

            // 3. Gently bobbing downward chevron directly above the brick
            var chevY = by1 - 8 - breathe * 3.5;
            if (chevY > 10) {
                ctx.fillStyle = 'rgba(52, 179, 122, ' + (0.95 * fadeOut).toFixed(3) + ')';
                ctx.beginPath();
                ctx.moveTo(shCX, chevY + 5);
                ctx.lineTo(shCX - 5, chevY - 2);
                ctx.lineTo(shCX + 5, chevY - 2);
                ctx.closePath();
                ctx.fill();
            }
            ctx.restore();
        }
    }

    // ── Draw control bar ─────────────────────────────────
    // Control bar is now HTML (outside canvas). Sync button states.
    if (_hb._syncControls) _hb._syncControls();

    // ── Draw block arrival announcement ───────────────────
    if (_hb._announcement && now < _hb._announcement.end) {
        var ann = _hb._announcement;
        var annElapsed = now - ann.start;
        var annDuration = ann.end - ann.start;
        // Fade in 0-0.5s, hold, fade out last 1.5s
        var annAlpha;
        if (annElapsed < 0.5) {
            annAlpha = annElapsed / 0.5;
        } else if (annElapsed < annDuration - 1.5) {
            annAlpha = 1.0;
        } else {
            annAlpha = (annDuration - annElapsed) / 1.5;
        }
        annAlpha = Math.max(0, Math.min(1, annAlpha));

        ctx.save();
        ctx.textAlign = 'center';
        ctx.globalAlpha = annAlpha;

        // Block number / confirmation headline (auto-fit width for narrow mobile screens)
        var maxAnnW = Math.max(160, w - 28);
        var titlePx = 22;
        ctx.font = 'bold ' + titlePx + 'px monospace';
        var titleW = ctx.measureText(ann.title || '').width;
        if (titleW > maxAnnW && titleW > 0) {
            titlePx = Math.max(12, Math.floor(titlePx * (maxAnnW / titleW)));
            ctx.font = 'bold ' + titlePx + 'px monospace';
        }
        ctx.fillStyle = ann.color;
        ctx.fillText(ann.title, w / 2, 46);

        // Subtle horizontal accent lines
        var ruleHalf = Math.min(80, Math.floor(maxAnnW * 0.35));
        ctx.strokeStyle = ann.color;
        ctx.lineWidth = 1;
        ctx.globalAlpha = annAlpha * 0.3;
        ctx.beginPath();
        ctx.moveTo(w / 2 - ruleHalf, 52);
        ctx.lineTo(w / 2 + ruleHalf, 52);
        ctx.stroke();
        ctx.globalAlpha = annAlpha;

        // Fee + tx count subtitle (auto-fit width for narrow mobile screens)
        var subPx = 14;
        ctx.font = subPx + 'px monospace';
        var subW = ctx.measureText(ann.subtitle || '').width;
        if (subW > maxAnnW && subW > 0) {
            subPx = Math.max(10, Math.floor(subPx * (maxAnnW / subW)));
            ctx.font = subPx + 'px monospace';
        }
        ctx.fillStyle = 'rgba(255, 255, 255, 0.8)';
        ctx.fillText(ann.subtitle, w / 2, 70);

        ctx.globalAlpha = 1;
        ctx.textAlign = 'left';
        ctx.restore();
    } else if (_hb._announcement && now >= _hb._announcement.end) {
        _hb._announcement = null;
    }

    // ── Draw live indicator dot ────────────────────────────
    if (!isHistory && liveSeg && liveSeg.x_end === null) {
        var dotVirtX = (typeof liveSeg._revealLineEnd === 'number')
            ? Math.min(_hb.virtualX, liveSeg._revealLineEnd)
            : _hb.virtualX;
        var hideDotForReveal = (typeof liveSeg._revealLineEnd === 'number' && liveSeg._revealLineEnd <= liveSeg.x_start + 0.5);
        var dotX = virtualToCanvas(dotVirtX);
        if (!hideDotForReveal && dotX >= -10 && dotX <= w + 10) {
            var dotPulse = 0.5 + 0.5 * Math.sin(now * 3);
            // Outer glow ring
            ctx.beginPath();
            ctx.arc(dotX, baseline, 8, 0, Math.PI * 2);
            ctx.fillStyle = liveColor;
            ctx.globalAlpha = 0.1 + dotPulse * 0.15;
            ctx.fill();
            // Middle ring
            ctx.beginPath();
            ctx.arc(dotX, baseline, 5, 0, Math.PI * 2);
            ctx.globalAlpha = 0.2 + dotPulse * 0.2;
            ctx.fill();
            // Inner dot
            ctx.beginPath();
            ctx.arc(dotX, baseline, 2.5, 0, Math.PI * 2);
            ctx.globalAlpha = 0.6 + dotPulse * 0.4;
            ctx.fill();
            // Trailing afterglow on the flatline
            var grad = ctx.createLinearGradient(dotX - 40, 0, dotX, 0);
            grad.addColorStop(0, 'rgba(0,0,0,0)');
            grad.addColorStop(1, liveColor);
            ctx.globalAlpha = 0.15 + dotPulse * 0.1;
            ctx.fillStyle = grad;
            ctx.fillRect(dotX - 40, baseline - 1, 40, 2);
            ctx.globalAlpha = 1;
        }
    }

    // First-load / resume fade veil: covers the whole timeline SCENE, grid, spikes,
    // bricks AND the live head dot: with the bg color, retreating over LOAD_FADE_SECS
    // so it all eases up from black together. Drawn here (after the head dot, before
    // the disconnect overlay) so nothing in the scene is left un-faded. (A blanket
    // globalAlpha won't work: per-element draws set their own alpha.)
    if (loadFade < 1) {
        ctx.globalAlpha = 1 - loadFade;
        ctx.fillStyle = BG_COLOR;
        ctx.fillRect(0, 0, w, h);
        ctx.globalAlpha = 1;
    }

    // SSE disconnection overlay: semi-transparent with mining animation
    if (_hb._sseDisconnected) {
        drawDisconnectedOverlay(ctx, w, h, now);
    }

    var drawEndMs = (typeof performance !== 'undefined' && performance.now) ? performance.now() : Date.now();
    _hb._lastDrawMs = Math.max(0, drawEndMs - drawStartMs);

    _hb.rafId = requestAnimationFrame(drawFrame);
}

// Draw disconnection overlay with animated mining indicator
export function drawDisconnectedOverlay(ctx, w, h, nowSec) {
    var _hb = /** @type {HeartbeatState} */ (getState());
    // Semi-transparent dark overlay
    ctx.fillStyle = 'rgba(13, 33, 55, 0.55)';
    ctx.fillRect(0, 0, w, h);

    var cx = w / 2;
    var cy = h / 2 - 20;
    var elapsed = _hb._sseDisconnectedSince > 0 ? nowSec - _hb._sseDisconnectedSince : 0;

    // Animated pulsing block icon
    var pulse = 0.7 + Math.sin(nowSec * 3) * 0.3;
    var blockSize = 24;
    var bx = cx - blockSize / 2;
    var by = cy - blockSize / 2 - 10;

    // Draw a simple block shape (cube-like)
    ctx.globalAlpha = pulse;
    ctx.fillStyle = '#f7931a';
    ctx.fillRect(bx, by, blockSize, blockSize);
    // Top face
    ctx.fillStyle = '#ffb74d';
    ctx.beginPath();
    ctx.moveTo(bx, by);
    ctx.lineTo(bx + 8, by - 8);
    ctx.lineTo(bx + blockSize + 8, by - 8);
    ctx.lineTo(bx + blockSize, by);
    ctx.closePath();
    ctx.fill();
    // Right face
    ctx.fillStyle = '#e65100';
    ctx.beginPath();
    ctx.moveTo(bx + blockSize, by);
    ctx.lineTo(bx + blockSize + 8, by - 8);
    ctx.lineTo(bx + blockSize + 8, by + blockSize - 8);
    ctx.lineTo(bx + blockSize, by + blockSize);
    ctx.closePath();
    ctx.fill();
    ctx.globalAlpha = 1;

    // Show different text for block mining vs SSE disconnect
    var isMining = _hb._blockMiningOverlay || false;
    var dots = '.'.repeat(Math.floor(nowSec * 2) % 4);
    ctx.fillStyle = 'rgba(255, 255, 255, 0.85)';
    ctx.font = '14px monospace';
    ctx.textAlign = 'center';
    ctx.textBaseline = 'middle';
    ctx.fillText(isMining ? 'Mining' + dots : 'Reconnecting' + dots, cx, cy + 30);

    // Elapsed time (only for reconnecting, mining is expected to be brief)
    if (!isMining && elapsed > 3) {
        ctx.fillStyle = 'rgba(255, 255, 255, 0.5)';
        ctx.font = '11px monospace';
        var elapsedStr = elapsed < 60 ? Math.round(elapsed) + 's' :
            Math.floor(elapsed / 60) + 'm ' + Math.round(elapsed % 60) + 's';
        ctx.fillText('(' + elapsedStr + ')', cx, cy + 52);
    }

    ctx.textAlign = 'start';
    ctx.textBaseline = 'alphabetic';
}

// Draw a single block waveform segment
export function drawBlockSegment(ctx, seg, viewLeft, baseline, fallbackColor, now, lowDetail, skipGlow) {
    var _hb = /** @type {HeartbeatState} */ (getState());
    var pts = seg.points;
    var color = seg.color || fallbackColor;
    var isHovered = (_hb && _hb.hoveredBlock === seg);

    // Strike animation: for a live block's spike, scale the whole QRS from the
    // baseline up: a slow build then a snap with overshoot (spikeStrike). amp=1
    // (settled) after the window and for any segment without _strikeStart
    // (history/replay draw at full amplitude immediately).
    var amp = 1;
    if (seg._strikeStart && now) {
        var se = now - seg._strikeStart;
        if (se >= 0 && se < SPIKE_STRIKE_SECS) amp = spikeStrike(se / SPIKE_STRIKE_SECS);
    } else if (seg._strikePending) {
        // Reveal spike awaiting its strike. Stay flat only while an active reveal
        // still owns it (camera traveling to the head); otherwise it's orphaned
        // (reveal ended/never armed): strike it now so it can never stay flat.
        if (_hb && _hb._reveal && _hb._reveal.spikeSeg === seg) {
            amp = 0;
        } else {
            seg._strikeStart = now;
            seg._strikePending = false;
            amp = 0; // = spikeStrike(0); animates from the next frame
        }
    }

    // The shockwave + flash fire at the BAM moment (offset into the strike, when the
    // wave snaps up), not at creation, and outlive the strike slightly.
    var shockT = -1;
    if (seg._strikeStart && now) {
        var we = now - (seg._strikeStart + SPIKE_STRIKE_SECS * SPIKE_BAM_AT);
        if (we >= 0 && we < SPIKE_SHOCKWAVE_SECS) shockT = we / SPIKE_SHOCKWAVE_SECS;
    }

    var isStriking = (!!seg._strikePending && !seg._strikeStart)
        || !!(seg._strikeStart && (!now || (now - seg._strikeStart) < (SPIKE_STRIKE_SECS * SPIKE_BAM_AT + SPIKE_SHOCKWAVE_SECS)));

    // Zoomed-out LOD: draw a crisp 6-point shouldered EKG needle (flat baseline
    // lead-in -> QRS peak/trough -> flat baseline lead-out) with rounded joins
    // and zero blur so rapid back-to-back blocks stay readable as distinct EKG
    // pulses instead of collapsing into a wide sawtooth (/\/\/\).
    if (lowDetail && !isHovered && !isStriking && !seg._historyTarget) {
        var minY = seg._minY;
        var minIdx = seg._minYIdx;
        var maxY = seg._maxY;
        var maxIdx = seg._maxYIdx;
        if (minIdx === undefined || maxIdx === undefined) {
            minY = 0; minIdx = 0; maxY = 0; maxIdx = 0;
            for (var li = 0; li < pts.length; li++) {
                if (pts[li] < minY) { minY = pts[li]; minIdx = li; }
                if (pts[li] > maxY) { maxY = pts[li]; maxIdx = li; }
            }
            seg._minY = minY; seg._minYIdx = minIdx;
            seg._maxY = maxY; seg._maxYIdx = maxIdx;
        }
        var rBeforeS = minIdx <= maxIdx;
        var firstIdx = rBeforeS ? minIdx : maxIdx;
        var secondIdx = rBeforeS ? maxIdx : minIdx;
        var firstY = rBeforeS ? minY : maxY;
        var secondY = rBeforeS ? maxY : minY;
        var qStartIdx = Math.max(0, rBeforeS ? (firstIdx - 6) : (firstIdx - 3));
        var sEndIdx = Math.min(pts.length - 1, rBeforeS ? (secondIdx + 4) : (secondIdx + 6));
        var lx1 = virtualToCanvas(seg.x_start);
        var lx2 = virtualToCanvas(seg.x_end);
        var lQStartX = virtualToCanvas(seg.x_start + qStartIdx * POINT_WIDTH);
        var lFirstX = virtualToCanvas(seg.x_start + firstIdx * POINT_WIDTH);
        var lSecondX = virtualToCanvas(seg.x_start + secondIdx * POINT_WIDTH);
        var lSEndX = virtualToCanvas(seg.x_start + sEndIdx * POINT_WIDTH);
        var prevLodJoin = ctx.lineJoin;
        ctx.beginPath();
        ctx.strokeStyle = color;
        ctx.lineWidth = 1.25;
        ctx.lineJoin = 'round';
        ctx.shadowBlur = 0;
        ctx.moveTo(lx1, baseline);
        ctx.lineTo(lQStartX, baseline);
        ctx.lineTo(lFirstX, baseline + firstY * amp);
        ctx.lineTo(lSecondX, baseline + secondY * amp);
        ctx.lineTo(lSEndX, baseline);
        ctx.lineTo(lx2, baseline);
        ctx.stroke();
        ctx.lineJoin = prevLodJoin;
        return;
    }

    var fullSpikeW = (seg.x_end - seg.x_start) * (_hb ? _hb.zoom : 1);
    var prevJoin = ctx.lineJoin;
    ctx.beginPath();
    ctx.strokeStyle = color;
    ctx.lineWidth = isHovered ? 3 : (fullSpikeW < 30 ? 1.5 : 2);
    ctx.lineJoin = 'round';
    if (skipGlow && !isHovered && !isStriking) {
        ctx.shadowBlur = 0;
    } else {
        ctx.shadowColor = color;
        // Flash: extra glow peaking at the BAM and decaying.
        ctx.shadowBlur = (isHovered ? 24 : 14) + (shockT >= 0 ? (1 - shockT) * 34 : 0);
    }

    for (var i = 0; i < pts.length; i++) {
        var vx = seg.x_start + i * POINT_WIDTH;
        var cx = virtualToCanvas(vx);
        var cy = baseline + pts[i] * amp;
        if (i === 0) {
            ctx.moveTo(cx, cy);
        } else {
            ctx.lineTo(cx, cy);
        }
    }
    ctx.stroke();
    ctx.lineJoin = prevJoin;
    ctx.shadowBlur = 0;

    // Radiating shockwave from the peak, fired at the BAM.
    if (shockT >= 0) {
        var peakIdx = seg._minYIdx;
        var peakY = seg._minY;
        if (peakIdx === undefined) {
            peakIdx = 0; peakY = 0;
            for (var pk = 0; pk < pts.length; pk++) {
                if (pts[pk] < peakY) { peakY = pts[pk]; peakIdx = pk; }
            }
        }
        var peakX = virtualToCanvas(seg.x_start + peakIdx * POINT_WIDTH);
        drawShockwave(ctx, peakX, baseline + peakY * amp, shockT, color);
    }

    // Subtle amber/cyan target marker over the requested historical block spike
    if (seg._historyTarget) {
        var hPeakIdx = seg._minYIdx;
        var hPeakY = seg._minY;
        if (hPeakIdx === undefined) {
            hPeakIdx = 0; hPeakY = 0;
            for (var hpk = 0; hpk < pts.length; hpk++) {
                if (pts[hpk] < hPeakY) { hPeakY = pts[hpk]; hPeakIdx = hpk; }
            }
        }
        var hcx1 = virtualToCanvas(seg.x_start);
        var hcx2 = virtualToCanvas(seg.x_end);
        var hPeakX = virtualToCanvas(seg.x_start + hPeakIdx * POINT_WIDTH);
        var hPeakScreenY = baseline + hPeakY * amp;
        ctx.save();
        ctx.fillStyle = 'rgba(247, 147, 26, 0.08)';
        ctx.fillRect(hcx1, 8, Math.max(2, hcx2 - hcx1), (_hb ? _hb.height : 400) - 16);
        ctx.strokeStyle = 'rgba(59, 150, 200, 0.85)';
        ctx.lineWidth = 1.5;
        ctx.beginPath();
        ctx.arc(hPeakX, hPeakScreenY, 6, 0, Math.PI * 2);
        ctx.stroke();
        var tagText = '#' + (seg.height || 0).toLocaleString();
        ctx.font = 'bold 11px monospace';
        ctx.textAlign = 'center';
        ctx.fillStyle = '#f7931a';
        var tagY = Math.max(18, hPeakScreenY - 12);
        ctx.fillText(tagText, hPeakX, tagY);
        ctx.restore();
    }
}

// Draw a reserved pending_block slot: always keep the EKG baseline level (no fake
// provisional peak and no jarring cyan box on fast blocks). During the 2s grace period
// it blends seamlessly into the live baseline; only on a genuinely slow block (>= 2s)
// does it show a subtle pulsing ring on the baseline and quiet "Pending block" label.
export function drawPendingBlockSegment(ctx, seg, baseline, nowSec) {
    var _hb = /** @type {HeartbeatState} */ (getState());
    var cx1 = virtualToCanvas(seg.x_start);
    var cx2 = virtualToCanvas(seg.x_end);
    var slotW = Math.max(2, cx2 - cx1);
    var ageMs = seg.receivedWallMs ? (Date.now() - seg.receivedWallMs) : 0;
    var showPendingCue = ageMs >= 2000;
    var color = showPendingCue ? (seg.color || '#3b96c8') : ((_hb && _hb.currentColor) || COLORS.healthy);
    var pulse = 0.5 + 0.5 * Math.sin((nowSec || Date.now() / 1000) * 3.0);

    ctx.save();
    // Level EKG baseline across the reserved slot (never a fake provisional spike)
    ctx.beginPath();
    ctx.moveTo(cx1, baseline);
    ctx.lineTo(cx2, baseline);
    ctx.strokeStyle = color;
    ctx.lineWidth = (_hb && _hb.hoveredPendingBlock === seg) ? 3 : 2;
    ctx.shadowColor = color;
    ctx.shadowBlur = showPendingCue ? (8 + pulse * 4) : 8;
    ctx.stroke();
    ctx.shadowBlur = 0;

    // Quiet baseline cue ONLY after the 2s grace period (fast blocks never flash a box)
    if (showPendingCue) {
        var midX = (cx1 + cx2) / 2;
        ctx.beginPath();
        ctx.arc(midX, baseline, 4 + pulse * 2.5, 0, Math.PI * 2);
        ctx.strokeStyle = 'rgba(91, 160, 207, ' + (0.45 + pulse * 0.45).toFixed(3) + ')';
        ctx.lineWidth = 1.5;
        ctx.stroke();

        ctx.beginPath();
        ctx.arc(midX, baseline, 2.2, 0, Math.PI * 2);
        ctx.fillStyle = color;
        ctx.fill();

        if (slotW >= 24) {
            ctx.font = '10px monospace';
            ctx.textAlign = 'center';
            ctx.fillStyle = 'rgba(141, 195, 230, ' + (0.65 + pulse * 0.25).toFixed(3) + ')';
            ctx.fillText('Pending block', midX, baseline + 20);
            ctx.textAlign = 'left';
        }
    }
    ctx.restore();
}


export function drawFlatlineSegment(ctx, seg, segEnd, viewLeft, viewRight, baseline, color, isLive, nowSec, waitSec, skipGlow) {
    var _hb = /** @type {HeartbeatState} */ (getState());
    // Clamp to visible range
    var drawStart = Math.max(seg.x_start, viewLeft);
    var drawEnd = Math.min(segEnd, viewRight);

    if (drawStart >= drawEnd) return;

    var cx1 = virtualToCanvas(drawStart);
    var cx2 = virtualToCanvas(drawEnd);
    var fullCx1 = virtualToCanvas(seg.x_start);
    var fullCx2 = virtualToCanvas(segEnd);
    var y = baseline;

    // Anchor the progressive wait gradient to the full segment span so panning/zooming
    // never slides the gradient with the viewport edge. Narrow flatlines (< 18px) use
    // a solid color to avoid allocating hundreds of linear gradients per frame zoomed out.
    var strokeStyle = ((fullCx2 - fullCx1) >= 18 && typeof waitSec === 'number' && isFinite(waitSec) && waitSec > 300)
        ? buildFlatlineGradient(ctx, fullCx1, fullCx2, waitSec)
        : color;

    var noGlow = !!skipGlow && !isLive;

    // Draw the flatline
    ctx.beginPath();
    ctx.moveTo(cx1, y);
    ctx.lineTo(cx2, y);
    ctx.strokeStyle = strokeStyle;
    ctx.lineWidth = 2;
    if (noGlow) {
        ctx.shadowBlur = 0;
    } else {
        ctx.shadowBlur = 8;
        ctx.shadowColor = color;
    }
    ctx.stroke();
    ctx.shadowBlur = 0;

    // Subtle floor glow below baseline (skipped on non-live flatlines when zoomed way out)
    if (!noGlow) {
        ctx.globalAlpha = 0.06;
        ctx.fillStyle = strokeStyle;
        ctx.fillRect(cx1, baseline + 1, cx2 - cx1, 8);
        ctx.globalAlpha = 0.03;
        ctx.fillRect(cx1, baseline + 9, cx2 - cx1, 6);
        ctx.globalAlpha = 1;
    }

    var zoom = _hb.zoom || 1;

    // Draw blips
    if (seg.blips && seg.blips.length > 0) {
        // DEFAULT (2026-07-06): individual bricks are preferred; LOD only engages as
        // a performance safety valve above LOD_MIN_BLIPS (~the mempool size) AND when
        // zoomed out (bricks sub-pixel). Below that we always draw individual bricks
        //: tested smooth to ~55k, and full-fit-at-congestion is rare. The console
        // toggle (_hbToggleLod) forces bricks always (or LOD).
        // Use the load-fill target count (if a first-load fill is in progress) so
        // the choice is stable from the first frame; otherwise the real blips count.
        var lodCount = seg._loadFillCount || seg.blips.length;
        var lodMinBlips = (_hb.width && _hb.width < 640) ? LOD_MIN_BLIPS_MOBILE : LOD_MIN_BLIPS_DESKTOP;
        var effDprSeg = (_hb.dpr && _hb.dpr > 0) ? _hb.dpr : 1;
        var introZoomingSeg = !!(_hb._intro && _hb._intro.phase === 'zoom');
        var isTransientZoom = introZoomingSeg
            || !!_hb._zoomAnimRaf || !!_hb._zoomHoldRaf
            || !!_hb._pinching || !!_hb._gestureActive
            || !!_hb._zoomSliderDragging || !!_hb._reveal;
        var settledMacroGroup = _hb._pixelGridGroup || 0;
        var settledMacroPitch = _hb._pixelGridPitch || 0;
        // Crisp power-of-2 macro-bricks (`M >= 2`, `K in {2, 3}`) are the
        // primary integer brick renderer below the 1:1 Nyquist floor, so they
        // always engage when settled (including the stationary first-load hold)
        // and stay in continuous macro-brick octaves across active zoom
        // gestures for all mempool sizes, regardless of legacy `_lodEnabled`.
        var settledMacro = !!(seg._colBlips && seg._colBlips.size > 0)
            && settledMacroGroup >= 2
            && settledMacroPitch >= 2
            && !isTransientZoom
            && Math.abs(5 * zoom * effDprSeg * settledMacroGroup - settledMacroPitch) < 1e-4;
        if (settledMacro) {
            drawFlatlineMacroBricks(ctx, _hb, seg, viewLeft, viewRight, baseline, zoom, nowSec, settledMacroGroup, settledMacroPitch);
        } else if (seg._colBlips && seg._colBlips.size > 0
            && 5 * zoom * effDprSeg < 2.0 - 1e-4
            && (isTransientZoom || (_hb._lodEnabled !== false && lodCount > lodMinBlips))) {
            var physColDyn = 5 * zoom * effDprSeg;
            var dynM = 2;
            while (dynM < MAX_MACRO_GROUP && physColDyn * dynM < 2.0 - 1e-6) {
                dynM *= 2;
            }
            var hasActiveSpotDyn = activeSpotlightBandMask(_hb) !== 0
                || ((typeof _hb._spotlightXray === 'number' && _hb._spotlightXray > 0))
                || activeSpotlightBlockMask(_hb) !== 0
                || !!(_hb._pinnedLineage && _hb._pinnedLineage.hasRelatives && _hb._pinnedLineage.pinned === _hb._pinnedTxid);
            if (hasActiveSpotDyn) {
                drawFlatlineMacroBricks(ctx, _hb, seg, viewLeft, viewRight, baseline, zoom, nowSec, dynM, 0, 1.0, false);
            } else {
                // Trilinear mipmap cross-fade between octave `dynM` and `dynM / 2`:
                // smoothly dissolves silhouette/color transitions across every
                // `M = 32 -> 16 -> 8 -> 4 -> 2 -> 1` boundary with zero flash,
                // easing base alpha from 0.84 (K=2/3 settled parity) to 0.96
                // (`drawFlatlineBricksBatched` parity at `physCol = 2.0`).
                var baseAlphaDyn = 0.84 + 0.12 * Math.max(0, Math.min(1, physColDyn * 0.5));
                var groupPhysDyn = dynM * physColDyn;
                var octT = Math.max(0, Math.min(1, (groupPhysDyn - 2.0) * 0.5));
                var sOct = octT * octT * (3 - 2 * octT);
                if (sOct <= 0.005) {
                    drawFlatlineMacroBricks(ctx, _hb, seg, viewLeft, viewRight, baseline, zoom, nowSec, dynM, 0, baseAlphaDyn, false);
                } else if (sOct >= 0.995) {
                    drawFlatlineMacroBricks(ctx, _hb, seg, viewLeft, viewRight, baseline, zoom, nowSec, dynM >> 1, 0, baseAlphaDyn, false);
                } else {
                    var aCoarse = Math.pow(1 - sOct, 0.65) * baseAlphaDyn;
                    var aFine = Math.pow(sOct, 0.65) * baseAlphaDyn;
                    drawFlatlineMacroBricks(ctx, _hb, seg, viewLeft, viewRight, baseline, zoom, nowSec, dynM, 0, aCoarse, true);
                    drawFlatlineMacroBricks(ctx, _hb, seg, viewLeft, viewRight, baseline, zoom, nowSec, dynM >> 1, 0, aFine, false);
                }
            }
        } else if (_hb._lodEnabled !== false && 5 * zoom * effDprSeg < 2.0 - 1e-4 && lodCount > lodMinBlips) {
            drawFlatlineBlipsLOD(ctx, seg, viewLeft, viewRight, baseline, zoom, nowSec);
        } else if (zoom <= 4) {
            drawFlatlineBricksBatched(ctx, _hb, seg, viewLeft, viewRight, baseline, zoom, nowSec);
        } else {
        // P3: for closed (immutable) segments, lazily sort blips by x once and
        // binary-search the visible window so a zoomed-in view of a dense
        // historical region only iterates on-screen bricks. The live (open)
        // segment mutates every flush, so we don't sort it, its per-blip cull
        // below is already cheap.
        var _wStart = 0;
        var _wSorted = false;
        var _isProtectedSeg = seg.x_end === null
            || !!seg._pendingForHash
            || (_hb._reveal && _hb._reveal.oldSeg === seg)
            || (_hb._pendingReveal && _hb._pendingReveal.oldSeg === seg);
        if (!_isProtectedSeg && seg.blips.length > 512) {
            if (!seg._sortedByX) {
                seg.blips.sort(function(a, b) { return (a.x || 0) - (b.x || 0); });
                seg._sortedByX = true;
            }
            _wSorted = true;
            var _lo = 0, _hi = seg.blips.length;
            while (_lo < _hi) {
                var _mid = (_lo + _hi) >> 1;
                if ((seg.blips[_mid].x || 0) < viewLeft) _lo = _mid + 1; else _hi = _mid;
            }
            _wStart = _lo;
        }
        // Zoom-invariant per-frame constants, hoisted out of the per-brick loop
        // (recomputing these ~40k times/frame at a full zoomed-out mempool is waste).
        var heightScale = brickHeightScale(zoom);
        var lw = zoom > 10 ? 1.5 : zoom > 6 ? 1 : 0.5;
        var effDprZ = (_hb.dpr && _hb.dpr > 0) ? _hb.dpr : 1;
        var effDprYZ = (_hb._dprY && _hb._dprY > 0) ? _hb._dprY : effDprZ;
        var invDprZ = 1 / effDprZ;
        var invDprYZ = 1 / effDprYZ;
        var zLockGroup = _hb._pixelGridGroup || 1;
        var zLockK = (_hb._pixelGridPitch >= 2
            && zLockGroup === 1
            && !_hb._zoomAnimRaf && !_hb._zoomHoldRaf
            && !_hb._pinching && !_hb._gestureActive
            && !_hb._zoomSliderDragging && !introZoomingSeg && !_hb._reveal
            && Math.abs(5 * zoom * effDprZ - _hb._pixelGridPitch) < 1e-4)
            ? _hb._pixelGridPitch : 0;
        var zIsLiveCrawl = _hb._viewMode !== 'history'
            && !_hb.paused
            && !_hb.isDragging
            && !_hb._momentumId
            && !!(_hb._smoothedLiveRate && _hb._smoothedLiveRate > 0);
        var zRefCol = zLockK > 0 ? Math.floor(viewLeft * 0.2) : 0;
        var zRefScreenPhys = zLockK > 0 ? ((zRefCol * 5 - _hb.viewOffset) * zoom * effDprZ) : 0;
        var zOriginPhys = zLockK > 0
            ? ((zLockK >= 3 && zIsLiveCrawl) ? zRefScreenPhys : Math.round(zRefScreenPhys))
            : 0;
        var zBasePhys = zLockK > 0 ? Math.round(baseline * effDprYZ) : 0;
        var spotBandZoom = activeSpotlightBandMask(_hb);
        var spotXrayZoom = (typeof _hb._spotlightXray === 'number' && _hb._spotlightXray > 0) ? (_hb._spotlightXray | 0) : 0;
        var spotBlockMaskZoom = activeSpotlightBlockMask(_hb);
        var multiBlockZoom = (spotBlockMaskZoom & (spotBlockMaskZoom - 1)) !== 0;
        var nextBlockProjZoom = spotBlockMaskZoom !== 0 ? getNextBlockProjection(_hb) : null;
        var nbTransZoom = (spotBlockMaskZoom !== 0 && nextBlockProjZoom) ? getActiveNextBlockTransition(_hb, nowSec) : null;
        var spotActiveZoom = spotBandZoom !== 0 || spotXrayZoom !== 0 || spotBlockMaskZoom !== 0;
        _poolSpotHalos.len = 0;
        var linObjZoom = (_hb._pinnedLineage && _hb._pinnedLineage.hasRelatives && _hb._pinnedLineage.pinned === _hb._pinnedTxid) ? _hb._pinnedLineage : null;
        var linFamZoom = linObjZoom ? linObjZoom.family : null;
        // Build visible blip list from O(1) column index when zoomed in on a dense live
        // segment (avoids scanning 50k+ off-screen bricks at 60 FPS on mobile/desktop).
        var zoomBlips = seg.blips;
        var zoomStart = _wStart;
        var zoomSorted = _wSorted;
        var segEndZ = seg.x_end !== null ? seg.x_end : _hb.virtualX;
        var zFirstGx = Math.floor((Math.max(viewLeft, seg.x_start) - 5) / 5) * 5;
        var zLastGx = Math.ceil((Math.min(viewRight, segEndZ) + 5) / 5) * 5;
        var zVisCols = Math.floor((zLastGx - zFirstGx) / 5) + 1;
        if (!seg._hasAbsorbing && seg._colBlips && seg._colBlips.size > 0 && zVisCols > 0 && zVisCols * 8 < seg.blips.length) {
            zoomBlips = [];
            for (var zgx = zFirstGx; zgx <= zLastGx; zgx += 5) {
                var zCol = seg._colBlips.get(zgx);
                if (!zCol) continue;
                for (var zci = 0; zci < zCol.length; zci++) {
                    zoomBlips.push(zCol[zci]);
                }
            }
            zoomStart = 0;
            zoomSorted = false;
        }
        /** @type {{ rx: number, ry: number, rw: number, rh: number, useRound: boolean, cornerR: number, colorPrefix: string } | null} */
        var deferredHover = null;
        /** @type {{ rx: number, ry: number, rw: number, rh: number, useRound: boolean, cornerR: number } | null} */
        var deferredPinned = null;
        for (var bi = zoomStart; bi < zoomBlips.length; bi++) {
            var blip = zoomBlips[bi];
            if (!blip || blip._removed) continue;
            // Skip blips outside visible range. When sorted, everything past the
            // right edge is too, so stop iterating.
            if (zoomSorted && blip.x > viewRight) break;
            if (blip.x < viewLeft || blip.x > viewRight) continue;
            if (typeof seg._revealLineEnd === 'number' && blip.x > seg._revealLineEnd) continue;

            var blipX = blip.x;
            var blipH = blip.height;
            var bOpacity = blip.opacity;
            var isAbsorbing = false;
            var absorbT = 0;

            // Particle absorption: blip shatters into fragments sucked into the spike
            if (blip.fadeStart > 0 && blip.particles && blip.particles.length > 0) {
                var fadeDt = nowSec - blip.fadeStart;
                var dist = Math.abs(blip.absorbTargetX - blip.absorbOriginX);
                var animDuration = Math.max(1.5, Math.min(dist / 40, 4.0));
                // The blip's lifetime must cover the slowest particle.
                // Each particle has speed (0.7-1.3) and delay (0-0.3s),
                // so the slowest needs animDuration/0.7 + 0.3s to finish.
                var maxParticleDuration = animDuration / 0.7 + 0.3;
                absorbT = Math.min(fadeDt / maxParticleDuration, 1.0);
                if (absorbT >= 1.0) continue;
                isAbsorbing = true;

                var targetCX = virtualToCanvas(blip.absorbTargetX);
                var originCX = virtualToCanvas(blip.absorbOriginX);
                var blipColor = blip.color || 'rgba(52, 179, 122, ';

                // Spike height: cached per flatline per frame to avoid re-scanning
                // the timeline for every blip (was O(blips * segments) per frame)
                if (!seg._spikeTopFrame || seg._spikeTopFrame !== _hb.rafId) {
                    seg._spikeTopFrame = _hb.rafId;
                    seg._cachedSpikeTop = baseline - 60;
                    for (var si4 = 0; si4 < _hb.timeline.length; si4++) {
                        var tSeg = _hb.timeline[si4];
                        if (tSeg.type === 'block' && tSeg.x_start <= blip.absorbTargetX && tSeg.x_end >= blip.absorbTargetX) {
                            var peakY = 0;
                            if (tSeg.points) {
                                for (var pp = 0; pp < tSeg.points.length; pp++) {
                                    if (tSeg.points[pp] < peakY) peakY = tSeg.points[pp];
                                }
                            }
                            seg._cachedSpikeTop = baseline + peakY * 0.7;
                            break;
                        }
                    }
                }
                var spikeTop = seg._cachedSpikeTop;

                var spikeRange = baseline - spikeTop;

                for (var pi = 0; pi < blip.particles.length; pi++) {
                    var p = blip.particles[pi];
                    var pDuration = animDuration * (1 / p.speed);
                    var pt = Math.max(0, (fadeDt - p.delay) / pDuration);
                    pt = Math.min(pt, 1.0);
                    if (pt <= 0) continue;

                    // Ease-in with acceleration (gravity pull toward spike)
                    var pEase = pt * pt * pt; // cubic ease-in: slow start, fast finish

                    // Each particle targets a different point along the spike
                    var pTargetY = spikeTop + spikeRange * (p.offsetY / (blip.height || 40));
                    // Slight X spread along the waveform width
                    var pTargetX = targetCX + (p.offsetX * 3);

                    // X: lerp from origin to scattered target
                    var startX = originCX + p.offsetX;
                    var px = startX + (pTargetX - startX) * pEase;

                    // Y: lift up slightly, then accelerate down into the spike
                    var startY = baseline - p.offsetY;
                    var lift = p.arcHeight * 0.3 * Math.sin(pt * Math.PI * 0.7);
                    var py = startY + (pTargetY - startY) * pEase - lift;

                    // Particle shrinks in the last 40% (not throughout)
                    var pSize = pt < 0.6 ? p.size : p.size * (1 - (pt - 0.6) / 0.4 * 0.85);

                    // Opacity: stays bright until last 30%
                    var pOpacity = pt < 0.7 ? blip.opacity : blip.opacity * (1 - (pt - 0.7) / 0.3 * 0.8);
                    pOpacity = Math.max(0, Math.min(1, pOpacity));

                    // Draw particle (no shadowBlur: see brick-rendering note)
                    ctx.fillStyle = blipColor + pOpacity + ')';
                    ctx.fillRect(px - pSize / 2, py - pSize / 2, pSize, pSize);
                }
            } else if (blip.fadeStart > 0) {
                // Simple fade for blips without absorption target (edge case)
                var fadeDt = nowSec - blip.fadeStart;
                bOpacity = Math.max(0, blip.opacity - fadeDt * 0.4);
                if (bOpacity <= 0) continue;
            }

            // Draw normal blip as a stacked brick
            // In line mode, blips are drawn as notches in the flatline path
            if (!isAbsorbing) {
                var bx = virtualToCanvas(blip.gridX || blipX);
                var blipColor = blip.color || 'rgba(52, 179, 122, ';
                // Both width and height scale with zoom so bricks become large tiles
                var bw = (blip.brickW || 4) * zoom;
                var bh = (blip.brickH || blipH) * heightScale;
                var sy = (blip.stackY || 0) * heightScale;

                // Full-size sky-to-baseline drop at close zoom: fast opacity entry over
                // the first 18% of the fall so incoming bricks stay clearly visible from
                // high above, followed by a subtle landing bounce and brief edge glint.
                // Settled bricks (`isDrop === false`) skip drop/flash replay completely.
                var shouldDropZ = blip.isDrop !== false;
                var age = nowSec - blip.timestamp;
                if (shouldDropZ && age < 0) continue; // staggered history brick not yet visible
                var isNotable = !!blip.notableType;
                var fadeTime = isNotable ? 1.15 : 0.85;
                var fadeIn = (!shouldDropZ || age >= fadeTime) ? 1 : age / fadeTime;
                var dropOffset = 0;
                var trailAlpha = 0;
                var landingFlash = 0;
                if (fadeIn < 1) {
                    var inv = 1 - fadeIn;
                    var dropEase = Math.pow(inv, 2.2);
                    if (fadeIn > 0.78) {
                        var bounceAmt = isNotable ? 0.30 : 0.14;
                        dropEase += bounceAmt * Math.sin((fadeIn - 0.78) * (Math.PI / 0.22)) * 0.06;
                    }
                    var baseDrop = isNotable
                        ? Math.min(340, Math.max(220, baseline * 0.65))
                        : Math.min(260, Math.max(170, baseline * 0.50));
                    var hVar = 0.82 + ((blip.bobPhase || 0) / 6.2831853) * 0.36;
                    dropOffset = dropEase * baseDrop * hVar;
                    if (fadeIn < 0.78) {
                        trailAlpha = Math.sin((fadeIn / 0.78) * Math.PI) * 0.38;
                    }
                    bOpacity *= Math.min(1, fadeIn / 0.18);
                } else if (shouldDropZ && age >= fadeTime && age < fadeTime + 0.28) {
                    landingFlash = 1 - (age - fadeTime) / 0.28;
                }
                // Match the batched renderer's settled alpha seamlessly at zoom = 4.0.
                if (!blip.notableType && !blip.feePending && bOpacity > 0 && bOpacity < SEPARATED_SETTLED_ALPHA) {
                    bOpacity = Math.min(SEPARATED_SETTLED_ALPHA, bOpacity * (SEPARATED_SETTLED_ALPHA / 0.84));
                }
                // During a block reveal, the old segment's leftovers fade out
                // (harvest beat) before re-laying on the new flatline.
                if (seg._revealFade !== undefined) bOpacity *= seg._revealFade;

                // Brick rendering (same smooth gap formula as drawFlatlineBricksBatched
                // so crossing zoom = 4.0 has zero geometry jump).
                var brickBaseColor = blip.feePending
                    ? PENDING_FEE_COLOR
                    : blipColor;
                    var hGapZ = bw > 8 ? Math.min((bw - 8) * 0.08, 0.8) : 0;
                    var vGapZ = Math.min(0.95, 0.375 * heightScale);
                    if (bh < 2.6) {
                        vGapZ *= bh > 1.5 ? (bh - 1.5) / 1.1 : 0;
                    }
                    var rw = Math.max(bw - hGapZ * 2, 0.5);
                    var rh = Math.max(bh - vGapZ * 2, 0.5);
                    var rx = bx - rw * 0.5;
                    var ry = baseline - sy - bh + (bh - rh) * 0.5 - dropOffset;
                    if (zLockK > 0) {
                        var zVirtX = blip.gridX !== undefined ? blip.gridX : blipX;
                        var zColIdx = Math.round(zVirtX * 0.2);
                        var zBxPhys = Math.abs(zVirtX - zColIdx * 5) < 0.01
                            ? (zOriginPhys + (zColIdx - zRefCol) * zLockK)
                            : ((zLockK >= 3 && zIsLiveCrawl) ? (bx * effDprZ) : Math.round(bx * effDprZ));
                        var zRwPhys = Math.max(1, Math.round(rw * effDprZ));
                        rx = (zBxPhys - (zRwPhys >> 1)) * invDprZ;
                        rw = zRwPhys * invDprZ;
                        var zY0Phys = Math.round(sy * effDprYZ);
                        var zY1Phys = Math.round((sy + bh) * effDprYZ);
                        var zSpanPhys = Math.max(1, zY1Phys - zY0Phys);
                        var zVGapPhys = verticalMortarPhys(zSpanPhys, heightScale, effDprYZ);
                        var zHPhys = Math.max(1, zSpanPhys - zVGapPhys);
                        ry = (zBasePhys - zY0Phys - zHPhys) * invDprYZ - dropOffset;
                        rh = zHPhys * invDprYZ;
                    }

                    var useRound = zoom >= 5 && rw > 4 && rh > 4;
                    var cornerR = useRound ? Math.min(3.5, rw * 0.14, rh * 0.18) : 0;
                    var isHoveredBlip = (_hb.hoveredBlip === blip);

                    // Subtle vertical motion-trail streak directly above a falling brick
                    if (trailAlpha > 0.01 && rw >= 3) {
                        var trailH = Math.min(44, Math.max(16, rh * 1.4));
                        var trailTop = ry - trailH;
                        var tGrad = ctx.createLinearGradient(rx, trailTop, rx, ry);
                        tGrad.addColorStop(0, brickBaseColor + '0)');
                        tGrad.addColorStop(1, brickBaseColor + (trailAlpha * bOpacity).toFixed(3) + ')');
                        ctx.fillStyle = tGrad;
                        ctx.fillRect(rx + rw * 0.15, trailTop, rw * 0.7, trailH);
                    }

                    // Solid fill + lightweight top/bottom bevel strips at zoom >= 5
                    // (zero per-brick createLinearGradient allocations at 60 FPS).
                    var rfZoom = seg._revealFade !== undefined ? seg._revealFade : 1;
                    var isPinnedZoom = !!(_hb._pinnedTxid && blip.txid === _hb._pinnedTxid);
                    var inLinZoom = !!(linFamZoom && blip.txid && linFamZoom.has(blip.txid));
                    var spotTierZoom = spotActiveZoom ? blipSpotlightTier(blip, spotBandZoom, spotXrayZoom, spotBlockMaskZoom, nextBlockProjZoom) : 0;
                    var spotMatchZoom = spotTierZoom > 0;
                    var dimmedZoom = (!!linFamZoom && !inLinZoom) || (spotActiveZoom && !isPinnedZoom && !inLinZoom && !spotMatchZoom);
                    var dimZoomFactor = linFamZoom
                        ? (/** @type {PinnedLineage} */ (linObjZoom).focusMode ? 0.06 : 0.09)
                        : 0.14;
                    var dimZoomA = Math.max(0.04, bOpacity * dimZoomFactor);
                    var highZoomA = Math.max(bOpacity, 0.96);
                    var drawAlpha = isHoveredBlip
                        ? Math.min(1, bOpacity + 0.18)
                        : (dimmedZoom
                            ? dimZoomA
                            : (spotActiveZoom && !isPinnedZoom && !inLinZoom
                                ? spotlightTierToAlpha(spotTierZoom, dimZoomA, highZoomA)
                                : (spotMatchZoom ? highZoomA : bOpacity)));
                    var zTransitioning = false;
                    if (!isHoveredBlip && nbTransZoom && !linFamZoom && !isPinnedZoom) {
                        var curTierZoom = dimmedZoom ? 0 : spotTierZoom;
                        var prevTierZoom = blipSpotlightTier(blip, spotBandZoom, spotXrayZoom, spotBlockMaskZoom, nbTransZoom.prev);
                        var zWave = nextBlockEmberWave(Math.round((blip.x || 0) * 0.2) * 31 + Math.round(blip.stackY || 0));
                        if (prevTierZoom !== curTierZoom) {
                            zTransitioning = true;
                            var zEase = zWave === 0 ? nbTransZoom.w0 : (zWave === 1 ? nbTransZoom.w1 : nbTransZoom.w2);
                            var fromA = spotlightTierToAlpha(prevTierZoom, dimZoomA, highZoomA);
                            var toA = spotlightTierToAlpha(curTierZoom, dimZoomA, highZoomA);
                            drawAlpha = fromA + (toA - fromA) * zEase;
                        } else if (nbTransZoom.olderPrev) {
                            var olderTierZoom = blipSpotlightTier(blip, spotBandZoom, spotXrayZoom, spotBlockMaskZoom, nbTransZoom.olderPrev);
                            if (olderTierZoom !== curTierZoom) {
                                zTransitioning = true;
                                var zOlderEase = zWave === 0 ? nbTransZoom.olderW0 : (zWave === 1 ? nbTransZoom.olderW1 : nbTransZoom.olderW2);
                                var oFromA = spotlightTierToAlpha(olderTierZoom, dimZoomA, highZoomA);
                                var oToA = spotlightTierToAlpha(curTierZoom, dimZoomA, highZoomA);
                                drawAlpha = oFromA + (oToA - oFromA) * zOlderEase;
                            }
                        }
                    }
                    // Multi-block color mode: when 2+ projected blocks are active
                    // together, color matched (or actively transitioning) bricks
                    // cleanly by their projected block hue (+1 orange, +2 sky cyan,
                    // +3 electric lime, +4 violet) at every zoom level.
                    var drawColorZoom = brickBaseColor;
                    if (multiBlockZoom && !linFamZoom && nextBlockProjZoom) {
                        var zoomBlkOff = spotMatchZoom
                            ? blipMatchedBlockOffset(blip, nextBlockProjZoom, spotBlockMaskZoom)
                            : 0;
                        if (zoomBlkOff === 0 && zTransitioning && nbTransZoom) {
                            zoomBlkOff = blipMatchedBlockOffset(blip, nbTransZoom.prev, spotBlockMaskZoom);
                            if (zoomBlkOff === 0 && nbTransZoom.olderPrev) {
                                zoomBlkOff = blipMatchedBlockOffset(blip, nbTransZoom.olderPrev, spotBlockMaskZoom);
                            }
                        }
                        var zoomBlkColor = blockOffsetColorPrefix(zoomBlkOff);
                        if (zoomBlkColor) drawColorZoom = zoomBlkColor;
                    }
                    drawAlpha *= rfZoom;
                    if (!dimmedZoom && spotMatchZoom && !linFamZoom && !isPinnedZoom) {
                        pushRect(_poolSpotHalos, rx, ry, rw, rh);
                    }
                    if (isHoveredBlip && zoom >= 5) {
                        var rgbParsed = parseRgbPrefix(drawColorZoom);
                        if (rgbParsed) {
                            ctx.fillStyle = 'rgba('
                                + Math.min(rgbParsed[0] + 24, 255) + ','
                                + Math.min(rgbParsed[1] + 24, 255) + ','
                                + Math.min(rgbParsed[2] + 24, 255) + ','
                                + drawAlpha + ')';
                        } else {
                            ctx.fillStyle = drawColorZoom + drawAlpha + ')';
                        }
                    } else {
                        ctx.fillStyle = drawColorZoom + drawAlpha + ')';
                    }

                    // No shadowBlur. The glow was the dominant render cost (an
                    // offscreen blur pass per brick per frame: the "lag on large
                    // flushes") and it bled across the gaps into a blob. Notables
                    // now stand out via size + colour + a crisp bright outline
                    // (below); normal bricks via colour + the inter-brick gap.
                    if (useRound) {
                        ctx.beginPath();
                        roundRect(ctx, rx, ry, rw, rh, cornerR);
                        ctx.fill();
                    } else {
                        ctx.fillRect(rx, ry, rw, rh);
                    }
                    if (zoom >= 5 && rh > 6 && rw > 5 && (!dimmedZoom || drawAlpha > 0.20)) {
                        var bevelFade = Math.min(1, (zoom - 5) / 1.5);
                        var bevPad = useRound ? Math.max(1, cornerR * 0.65) : 0;
                        var bevW = rw - bevPad * 2;
                        if (bevW > 1 && bevelFade > 0.02) {
                            ctx.fillStyle = 'rgba(255, 255, 255, ' + (0.16 * bevelFade * drawAlpha).toFixed(3) + ')';
                            ctx.fillRect(rx + bevPad, ry + 0.5, bevW, 1.25);
                            ctx.fillStyle = 'rgba(0, 0, 0, ' + (0.20 * bevelFade * drawAlpha).toFixed(3) + ')';
                            ctx.fillRect(rx + bevPad, ry + rh - 1.75, bevW, 1.25);
                        }
                    }
                    // Notable txs: smoothly fade in a crisp >= 2px rounded platinum frame
                    // above 4x zoom (keeps overview/mid zoom pure & shimmer-free).
                    if (blip.notableType && !dimmedZoom) {
                        ctx.shadowBlur = 0;
                        var notFrameFade = Math.min(1, (zoom - 4) / 1.5);
                        if (notFrameFade > 0.02) {
                            var notLw = Math.max(2.0, Math.min(2.6, zoom * 0.36));
                            var notIns = notLw / 2;
                            ctx.strokeStyle = NOTABLE_FRAME_STROKE + (0.85 * notFrameFade).toFixed(3) + ')';
                            ctx.lineWidth = notLw;
                            if (useRound) {
                                ctx.beginPath();
                                roundRect(ctx, rx + notIns, ry + notIns, Math.max(0.5, rw - notLw), Math.max(0.5, rh - notLw), Math.max(cornerR - notIns, 0));
                                ctx.stroke();
                            } else {
                                ctx.strokeRect(rx + notIns, ry + notIns, Math.max(0.5, rw - notLw), Math.max(0.5, rh - notLw));
                            }
                        }
                    }
                    ctx.shadowBlur = 0;

                    // Outline at 4x+ zoom: subtle dashed slate outline for fee-pending bricks,
                    // crisp dark outline for priced bricks (suppressed when dimmed by spotlight).
                    if (!dimmedZoom && zoom >= 4 && !blip.notableType) {
                        if (blip.feePending) {
                            ctx.save();
                            var pendLw = Math.max(1, lw);
                            var pendIns = pendLw / 2;
                            ctx.strokeStyle = 'rgba(148, 163, 184, 0.75)';
                            ctx.lineWidth = pendLw;
                            if (typeof ctx.setLineDash === 'function') {
                                ctx.setLineDash([Math.max(2, zoom * 0.35), Math.max(2, zoom * 0.25)]);
                            }
                            if (useRound) {
                                ctx.beginPath();
                                roundRect(ctx, rx + pendIns, ry + pendIns, Math.max(0.5, rw - pendLw), Math.max(0.5, rh - pendLw), Math.max(cornerR - pendIns, 0));
                                ctx.stroke();
                            } else {
                                ctx.strokeRect(rx + pendIns, ry + pendIns, Math.max(0.5, rw - pendLw), Math.max(0.5, rh - pendLw));
                            }
                            ctx.restore();
                        } else if (zoom > 4) {
                            var borderFade = Math.min(1, (zoom - 4) / 2.0);
                            if (borderFade > 0.02) {
                                ctx.lineWidth = lw;
                                var ins = lw / 2;
                                if (useRound) {
                                    ctx.strokeStyle = 'rgba(8, 15, 30, ' + (0.55 * borderFade).toFixed(3) + ')';
                                    ctx.beginPath();
                                    roundRect(ctx, rx + ins, ry + ins, rw - lw, rh - lw, Math.max(cornerR - ins, 0));
                                    ctx.stroke();
                                    // Darker bottom edge for shadow depth
                                    if (zoom > 8 && rh > 8) {
                                        ctx.strokeStyle = 'rgba(0, 0, 0, 0.35)';
                                        ctx.lineWidth = Math.min(lw + 0.5, 2.5);
                                        var botIns = ctx.lineWidth / 2;
                                        ctx.beginPath();
                                        ctx.moveTo(rx + cornerR, ry + rh - botIns);
                                        ctx.lineTo(rx + rw - cornerR, ry + rh - botIns);
                                        ctx.stroke();
                                        ctx.lineWidth = lw;
                                    }
                                } else {
                                    ctx.strokeStyle = 'rgba(8, 15, 30, ' + (0.55 * borderFade).toFixed(3) + ')';
                                    // Inset by half lineWidth so stroke stays inside the rect
                                    ctx.strokeRect(rx + ins, ry + ins, rw - lw, rh - lw);
                                }
                            }
                        }
                    }

                    // Relative live overpay cue (>= 4x next-block fee & >= 15 sat/vB):
                    // interior left-edge electric-yellow vertical stripe (orthogonal in
                    // both hue and orientation to Notable platinum frames & top crowns).
                    var opMultZoom = (!dimmedZoom && seg.x_end === null && !blip._confirmedHeight)
                        ? overpayMultiple(blip.feeRate, blip.feePending, _hb.nextBlockFee)
                        : 0;
                    var opStripeW = 0;
                    if (opMultZoom > 0 && rw >= 4 && rh >= 4) {
                        var opInset = blip.notableType ? Math.max(2.0, Math.min(3.0, zoom * 0.40)) : 1.0;
                        var opTopInset = blip.notableType ? Math.max(opInset + 2.0, Math.min(5.0, rh * 0.12)) : opInset;
                        opStripeW = Math.max(2.0, Math.min(3.5, rw * 0.05));
                        var opStripeH = rh - opTopInset - opInset;
                        if (opStripeH >= 2) {
                            ctx.fillStyle = OVERPAY_STRIPE_FILL + '0.94)';
                            ctx.fillRect(rx + opInset, ry + opTopInset, opStripeW, opStripeH);
                        }
                    }

                    // Steel accent ring on BIP-331 0-fee 1P1C package rescues when
                    // the Packages X-Ray pill (bit 11) is active at zoom >= 4.
                    if (!dimmedZoom && (spotXrayZoom & (1 << 11)) !== 0 && ((blip.flags || 0) & TX_PACKAGE_1P1C) !== 0) {
                        var pkgLw = Math.max(1.5, Math.min(2.5, zoom * 0.35));
                        var pkgIns = pkgLw / 2;
                        ctx.strokeStyle = 'rgba(91, 160, 207, 0.95)';
                        ctx.lineWidth = pkgLw;
                        if (useRound) {
                            ctx.beginPath();
                            roundRect(ctx, rx + pkgIns, ry + pkgIns, Math.max(0.5, rw - pkgLw), Math.max(0.5, rh - pkgLw), Math.max(cornerR - pkgIns, 0));
                            ctx.stroke();
                        } else {
                            ctx.strokeRect(rx + pkgIns, ry + pkgIns, Math.max(0.5, rw - pkgLw), Math.max(0.5, rh - pkgLw));
                        }
                    }

                    // Brief crisp top-edge glint right as a falling brick lands on its stack
                    if (landingFlash > 0.02 && rw > 4 && rh > 3) {
                        ctx.save();
                        ctx.strokeStyle = 'rgba(255, 255, 255, ' + (landingFlash * 0.55).toFixed(3) + ')';
                        ctx.lineWidth = 1.5;
                        if (useRound) {
                            ctx.beginPath();
                            roundRect(ctx, rx + 0.75, ry + 0.75, Math.max(0.5, rw - 1.5), Math.max(0.5, rh - 1.5), Math.max(cornerR - 0.75, 0));
                            ctx.stroke();
                        } else {
                            ctx.strokeRect(rx + 0.75, ry + 0.75, Math.max(0.5, rw - 1.5), Math.max(0.5, rh - 1.5));
                        }
                        ctx.restore();
                    }

                    // Defer hover border until after all bricks paint so the
                    // next brick stacked above never overwrites its top edge.
                    if (isHoveredBlip && (!_hb._pinnedTxid || blip.txid !== _hb._pinnedTxid)) {
                        deferredHover = {
                            rx: rx, ry: ry, rw: rw, rh: rh,
                            useRound: useRound, cornerR: cornerR,
                            colorPrefix: drawColorZoom
                        };
                    }

                    // At zoom >= 5: show fee rate + value on brick face (sized to fit +
                    // maxWidth clamp instead of per-brick ctx.clip() stencil masks).
                    if (!dimmedZoom && zoom >= 5 && rw > 20 && rh > 11) {
                        var padX = Math.max(3, Math.min(6, rw * 0.07));
                        var leftPad = opStripeW > 0 ? Math.max(padX, opStripeW + (blip.notableType ? 4.5 : 3.5)) : padX;
                        var padY = Math.max(3, rh * 0.11);
                        var availW = Math.max(4, rw - leftPad - padX);
                        var badgeStr = (opMultZoom > 0 && rw >= 58 && rh >= 14) ? formatOverpayBadge(opMultZoom) : '';
                        var badgeFs = badgeStr ? Math.min(Math.floor(rh * 0.28), 10) : 0;
                        var badgeW = 0;
                        var badgeH = 0;
                        if (badgeStr && badgeFs >= 6) {
                            badgeW = Math.ceil(badgeStr.length * badgeFs * 0.66) + 6;
                            badgeH = badgeFs + 4;
                            if (availW - badgeW - 4 < 28) {
                                badgeStr = '';
                                badgeW = 0;
                            }
                        } else {
                            badgeStr = '';
                        }
                        var feeAvailW = badgeStr ? (availW - badgeW - 4) : availW;
                        var feeStr = blip.feePending
                            ? 'pending'
                            : (formatFeeRate(blip.feeRate) + ' s/vB');
                        // Monospace glyphs average ~0.63*fs wide; fit feeStr inside feeAvailW with zero right-edge clip.
                        var maxFsForWidth = Math.floor(feeAvailW / (Math.max(1, feeStr.length) * 0.64));
                        var fs = Math.min(Math.floor(rh * 0.34), maxFsForWidth, 13);
                        if (fs >= 5) {
                            // Fee rate text
                            ctx.font = 'bold ' + fs + 'px monospace';
                            ctx.textAlign = 'left';
                            ctx.textBaseline = 'top';
                            var textY = ry + padY;
                            // Dark text shadow for readability on any color
                            ctx.fillStyle = 'rgba(0,0,0,0.55)';
                            ctx.fillText(feeStr, rx + leftPad + 1, textY + 1, feeAvailW);
                            ctx.fillStyle = blip.feePending ? 'rgba(226,232,240,0.85)' : 'rgba(255,255,255,0.95)';
                            ctx.fillText(feeStr, rx + leftPad, textY, feeAvailW);

                            // Top-right relative overpay pill (e.g. "16×") when wide enough
                            if (badgeStr) {
                                var bxBadge = rx + rw - padX - badgeW;
                                var byBadge = Math.max(ry + 2, textY - 1);
                                ctx.fillStyle = 'rgba(15, 23, 42, 0.72)';
                                ctx.beginPath();
                                roundRect(ctx, bxBadge, byBadge, badgeW, badgeH, 3);
                                ctx.fill();
                                ctx.font = 'bold ' + badgeFs + 'px monospace';
                                ctx.textAlign = 'center';
                                ctx.textBaseline = 'middle';
                                ctx.fillStyle = '#edc474';
                                ctx.fillText(badgeStr, bxBadge + badgeW * 0.5, byBadge + badgeH * 0.5 + 0.5);
                                ctx.textAlign = 'left';
                                ctx.textBaseline = 'top';
                            }

                            // Value text (second line)
                            if (rh > 23 && fs >= 6) {
                                var valText = '';
                                if (blip.value) {
                                    var btc = blip.value / 1e8;
                                    var valStr;
                                    if (btc >= 1.0)       valStr = btc.toFixed(2);
                                    else if (btc >= 0.01) valStr = btc.toFixed(4);
                                    else if (btc >= 0.001) valStr = btc.toFixed(5);
                                    else                  valStr = btc.toFixed(6);
                                    valText = '\u{20bf}' + valStr;
                                } else if (blip.vsize) {
                                    valText = Math.round(blip.vsize) + ' vB';
                                }
                                if (valText) {
                                    var maxValFs = Math.floor(availW / (valText.length * 0.64));
                                    var valFs = Math.min(fs - 1, maxValFs);
                                    if (valFs >= 5 && (textY + fs + Math.max(3, rh * 0.08) + valFs) <= (ry + rh - 1)) {
                                        ctx.font = valFs + 'px monospace';
                                        var valY = textY + fs + Math.max(3, rh * 0.08);
                                        ctx.fillStyle = 'rgba(0,0,0,0.45)';
                                        ctx.fillText(valText, rx + leftPad + 1, valY + 1, availW);
                                        ctx.fillStyle = 'rgba(255,255,255,0.8)';
                                        ctx.fillText(valText, rx + leftPad, valY, availW);
                                    }
                                }
                            }
                            ctx.textBaseline = 'alphabetic';
                        }
                    }

                    // Defer persistent pinned highlight ring until after the
                    // brick loop so upper bricks never clip its top border.
                    if (_hb._pinnedTxid && blip.txid === _hb._pinnedTxid) {
                        deferredPinned = {
                            rx: rx, ry: ry, rw: rw, rh: rh,
                            useRound: useRound, cornerR: cornerR
                        };
                    }
            }
            ctx.shadowBlur = 0;
        }
        if (spotActiveZoom && !linFamZoom && !shouldSuppressSpotlightHalos(_hb, spotBandZoom, spotXrayZoom, spotBlockMaskZoom, nextBlockProjZoom)) {
            var zoomRf = seg._revealFade !== undefined ? seg._revealFade : 1;
            flushSpotlightHalos(ctx, _poolSpotHalos, spotBandZoom, spotXrayZoom, spotBlockMaskZoom, zoomRf, 40);
        }
        if (deferredHover) {
            ctx.save();
            ctx.strokeStyle = 'rgba(255, 255, 255, 0.92)';
            ctx.lineWidth = Math.max(1.5, Math.min(2.2, zoom * 0.2));
            ctx.shadowColor = deferredHover.colorPrefix + '0.85)';
            ctx.shadowBlur = 10;
            if (deferredHover.useRound) {
                ctx.beginPath();
                roundRect(ctx, deferredHover.rx - 0.75, deferredHover.ry - 0.75, deferredHover.rw + 1.5, deferredHover.rh + 1.5, deferredHover.cornerR + 0.75);
                ctx.stroke();
            } else {
                ctx.strokeRect(deferredHover.rx - 0.75, deferredHover.ry - 0.75, deferredHover.rw + 1.5, deferredHover.rh + 1.5);
            }
            ctx.restore();
        }
        if (deferredPinned) {
            ctx.save();
            var pPad = Math.max(2, Math.min(4, zoom * 0.35));
            var pLw = Math.max(2, Math.min(3.5, zoom * 0.3));
            ctx.strokeStyle = '#ffffff';
            ctx.lineWidth = pLw;
            ctx.shadowColor = '#34b37a';
            ctx.shadowBlur = 10;
            if (deferredPinned.useRound) {
                ctx.beginPath();
                roundRect(ctx, deferredPinned.rx - pPad, deferredPinned.ry - pPad, deferredPinned.rw + pPad * 2, deferredPinned.rh + pPad * 2, deferredPinned.cornerR + pPad * 0.5);
                ctx.stroke();
            } else {
                ctx.strokeRect(deferredPinned.rx - pPad, deferredPinned.ry - pPad, deferredPinned.rw + pPad * 2, deferredPinned.rh + pPad * 2);
            }
            ctx.strokeStyle = '#34b37a';
            ctx.lineWidth = Math.max(1, pLw * 0.5);
            ctx.shadowBlur = 0;
            var outerPad = pPad + 1.5;
            if (deferredPinned.useRound) {
                ctx.beginPath();
                roundRect(ctx, deferredPinned.rx - outerPad, deferredPinned.ry - outerPad, deferredPinned.rw + outerPad * 2, deferredPinned.rh + outerPad * 2, deferredPinned.cornerR + outerPad * 0.5);
                ctx.stroke();
            } else {
                ctx.strokeRect(deferredPinned.rx - outerPad, deferredPinned.ry - outerPad, deferredPinned.rw + outerPad * 2, deferredPinned.rh + outerPad * 2);
            }
            ctx.restore();
        }
        } // end else (non-LOD per-blip draw)

        // Prune blips: never prune the live (open) flatline, nor a flatline sealed
        // by an unresolved pending_block or active reveal, so all mempool bricks
        // persist until harvested and carried forward. Only prune finished historical segments.
        var isLiveSeg = (seg.type === 'flatline') && (
            seg.x_end === null
            || !!seg._pendingForHash
            || (_hb._reveal && _hb._reveal.oldSeg === seg)
            || (_hb._pendingReveal && _hb._pendingReveal.oldSeg === seg)
        );
        // Prune expired absorbing blips + particle arrays on sealed historical
        // flatlines once their ~6.5s shatter flight has finished (prevents
        // ~430k blips/day memory leak on sealed segments below MAX_BLIPS_PER_SEGMENT).
        // Live segments use the dedicated `else if (isLiveSeg && seg._hasAbsorbing)`
        // path below which maintains `_segIdx` and scrubs `_colBlips`.
        if (!isLiveSeg && seg._hasAbsorbing) {
            var stillAbsorbing = false;
            var hasExpiredAbsorbing = false;
            var absCheckList = seg._absorbingList || seg.blips;
            for (var abCheck = 0; abCheck < absCheckList.length; abCheck++) {
                var abb = absCheckList[abCheck];
                if (abb && !abb._removed && abb.fadeStart > 0) {
                    if ((nowSec - abb.fadeStart) < 6.5) {
                        stillAbsorbing = true;
                    } else {
                        hasExpiredAbsorbing = true;
                    }
                }
            }
            if (hasExpiredAbsorbing) {
                seg._sortedByX = false;
                var keptAfterAbs = [];
                /** @type {Blip[] | null} */
                var keptAbsS = seg._absorbingList ? [] : null;
                for (var abKeep = 0; abKeep < seg.blips.length; abKeep++) {
                    var abk = seg.blips[abKeep];
                    if (abk && abk.fadeStart > 0 && (nowSec - abk.fadeStart) >= 6.5) {
                        abk.particles = null;
                        abk._removed = true;
                        continue;
                    }
                    keptAfterAbs.push(abk);
                    if (keptAbsS && abk && abk.fadeStart > 0) keptAbsS.push(abk);
                }
                seg.blips = keptAfterAbs;
                if (keptAbsS) seg._absorbingList = keptAbsS.length > 0 ? keptAbsS : null;
            }
            if (!stillAbsorbing) {
                seg._hasAbsorbing = false;
                seg._absorbingList = null;
                if (_hb._absorbingSegs) _hb._absorbingSegs.delete(seg);
            }
        }
        if (!isLiveSeg && seg.blips.length > MAX_BLIPS_PER_SEGMENT) {
            // This block reassigns/reorders seg.blips (the concat below is not
            // x-ordered), so invalidate the P3 sort cache, the next draw will
            // re-sort lazily before binary-searching.
            seg._sortedByX = false;
            var cutoff = nowSec;
            // Always remove faded absorption particles (after max ~6.01s flight finishes)
            seg.blips = seg.blips.filter(function(b) {
                if (b.fadeStart > 0) return (cutoff - b.fadeStart) < 6.5;
                return true;
            });
            // If still over cap, only remove blips behind the viewport left edge
            if (seg.blips.length > MAX_BLIPS_PER_SEGMENT) {
                var excess = seg.blips.length - MAX_BLIPS_PER_SEGMENT;
                var offscreen = [];
                var onscreen = [];
                for (var pi = 0; pi < seg.blips.length; pi++) {
                    var bx = /** @type {number} */ (seg.blips[pi].gridX || seg.blips[pi].x);
                    if (bx < viewLeft) {
                        offscreen.push(seg.blips[pi]);
                    } else {
                        onscreen.push(seg.blips[pi]);
                    }
                }
                if (offscreen.length >= excess) {
                    offscreen.sort(function(a, b) { return (b.timestamp || 0) - (a.timestamp || 0); });
                    seg.blips = onscreen.concat(offscreen.slice(0, offscreen.length - excess));
                }
            }
        } else if (isLiveSeg && seg._hasAbsorbing) {
            // Live segment: scan the compact `_absorbingList` (~2k blips) when
            // present instead of all 100k+ mempool blips every frame for 6.5s.
            var cutoff2 = nowSec;
            var hasFaded = false;
            var anyStillAbsorbing = false;
            var liveAbsCheck = seg._absorbingList || seg.blips;
            for (var fi = 0; fi < liveAbsCheck.length; fi++) {
                var fbl = liveAbsCheck[fi];
                if (fbl && !fbl._removed && fbl.fadeStart > 0) {
                    if ((cutoff2 - fbl.fadeStart) >= 6.5) hasFaded = true;
                    else anyStillAbsorbing = true;
                }
            }
            if (hasFaded) {
                var keptLive = [];
                /** @type {Blip[] | null} */
                var keptAbsLive = seg._absorbingList ? [] : null;
                var dirtyFadeCols = seg._colBlips ? new Set() : null;
                for (var fl = 0; fl < seg.blips.length; fl++) {
                    var lb = seg.blips[fl];
                    if (!lb || lb._removed) continue;
                    if (lb.fadeStart > 0 && (cutoff2 - lb.fadeStart) >= 6.5) {
                        lb._removed = true;
                        if (dirtyFadeCols && lb.gridX !== undefined) dirtyFadeCols.add(lb.gridX);
                        continue;
                    }
                    lb._segIdx = keptLive.length;
                    keptLive.push(lb);
                    if (keptAbsLive && lb.fadeStart > 0) keptAbsLive.push(lb);
                }
                seg.blips = keptLive;
                if (keptAbsLive) seg._absorbingList = keptAbsLive.length > 0 ? keptAbsLive : null;
                if (dirtyFadeCols && dirtyFadeCols.size > 0) {
                    dirtyFadeCols.forEach(function(fgx) {
                        var fcol = seg._colBlips.get(fgx);
                        if (!fcol) return;
                        var keptCol = [];
                        for (var fci = 0; fci < fcol.length; fci++) {
                            if (fcol[fci] && !fcol[fci]._removed) keptCol.push(fcol[fci]);
                        }
                        if (keptCol.length > 0) seg._colBlips.set(fgx, keptCol);
                        else seg._colBlips.delete(fgx);
                    });
                }
                seg._colVersion = (seg._colVersion || 0) + 1;
            }
            if (!anyStillAbsorbing) {
                seg._hasAbsorbing = false;
                seg._absorbingList = null;
            }
        }
    }
}

