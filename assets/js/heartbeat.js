// Block Heartbeat v3: ES Module entry point
// Imports all sub-modules and wires up the window.* public API
// that the Leptos component calls via wasm_bindgen.

import { getState, setState, COLORS, BG_COLOR, POINT_WIDTH, FLATLINE_PX_PER_SEC, HEAD_POSITION_FRAC, RETARGET_PERIOD } from './heartbeat-state.js';
import { drawGrid, createBlockSegment, createFlatlineSegment, computeColor, historyFlatlineWidth, resolveInterBlockSeconds, waitColor, UNKNOWN_INTERVAL_COLOR, effectiveBlockWallTime, snapZoomClamped, crispLatticeForZoom, syncPixelGridLock, formatZoomLabel, defaultBaselineY } from './heartbeat-timeline.js';
import { setupInputHandlers, handleControlClick, initSoundButton, stopMomentum, stopZoomAnim, stopZoomHold, syncZoomPopover, clampViewOffsetY, checkAutoFollow } from './heartbeat-interaction.js';
import { installNextBlockProjection, normalizeBlockMask, activeSpotlightBlockMask } from './heartbeat-projection.js';
import {
    hbV2InstallSnapshot, hbV2ApplyEffect, hbV2FocusTx, hbV2StepSpotlight, hbV2SetPinnedTx, hbV2SetPinnedLineage,
    hbV2FocusLineageChain, hbV2PanToLineageSide,
    hbV2FocusBlockHeight, hbV2FocusPendingSlot, hbV2IsPendingSlotOffscreen,
    hbV2SetConnectionState, withLiveTimeline, compressSealedFlatline, shiftSegmentBlips, shiftSegmentAnchors,
    drainHiddenTxsAcrossGap, ensureSegMaps, restackColumns, reservePendingBlockSlot,
    registerBlipInSeg, txidSkylineOffset, planOrderedSkylineColumns, buildBlip, updateBlipMetadata,
    rebuildRevealIndex, maybeClearRemovedTxids, flushTxBatch, countRemainingMempool
} from './heartbeat-sse.js';
import { playBlockCue, playNotableCue, tuneSound, soundSettings, setSoundPreset, detachAudioUnlock } from './heartbeat-audio.js';
import { drawFrame, releaseRenderPools } from './heartbeat-render.js';
import {
    getHeartbeatVitals, renderRhythmStrip, getHeartbeatRecentBlocks,
    heartbeatCenter, heartbeatSearchTx,
    heartbeatPulse, heartbeatFlash,
    getOrganismStatus,
    heartbeatDownloadCapture
} from './heartbeat-vitals.js';

// Seconds of SSE silence before a 'live' connection is reported as 'stale'.
// Set above observed 64s quiet mempool stretches while still catching dead sockets
// (metrics_updated refreshes _lastSseEventTs every ~15s on a live node).
var HEARTBEAT_STALL_SECS = 90;

// Compute exact hardware backing pixels for the Heartbeat canvas.
// Prefers ResizeObserver `devicePixelContentBoxSize` when available and not
// down-capped below native DPR, eliminating 1px compositor stretch beats on
// 125%/150% scaled laptops and browser zoom, and derives exact effective X/Y
// scale ratios (`bw / cssW`, `bh / cssH`) so locked bricks map 1:1 to physical pixels.
function computeCanvasBacking(container, canvas, entry) {
    var r = (container || canvas).getBoundingClientRect();
    var cssW = r.width;
    var cssH = r.height;
    if (!(cssW > 0) || !(cssH > 0)) return null;

    var maxDpr = cssW <= 640 ? 3 : 2;
    var maxBackingPx = cssW <= 640 ? 4000000 : 8000000;
    var rawDpr = window.devicePixelRatio || 1;
    var targetDpr = Math.min(rawDpr, maxDpr);
    var cssArea = Math.max(1, cssW * cssH);
    if (cssArea * targetDpr * targetDpr > maxBackingPx) {
        targetDpr = Math.max(1, Math.sqrt(maxBackingPx / cssArea));
    }

    var bw, bh;
    var dpcb = entry && entry.devicePixelContentBoxSize && entry.devicePixelContentBoxSize[0];
    if (dpcb && dpcb.inlineSize > 0 && dpcb.blockSize > 0 && Math.abs(targetDpr - rawDpr) < 1e-4) {
        bw = Math.max(1, Math.round(dpcb.inlineSize));
        bh = Math.max(1, Math.round(dpcb.blockSize));
        if (bw * bh > maxBackingPx) {
            var down = Math.sqrt(maxBackingPx / (bw * bh));
            bw = Math.max(1, Math.round(bw * down));
            bh = Math.max(1, Math.round(bh * down));
        }
    } else {
        bw = Math.max(1, Math.round(cssW * targetDpr));
        bh = Math.max(1, Math.round(cssH * targetDpr));
    }
    return {
        cssW: cssW,
        cssH: cssH,
        bw: bw,
        bh: bh,
        dprX: bw / cssW,
        dprY: bh / cssH
    };
}

// ── Public API ─────────────────────────────────────────────

window.initHeartbeat = function(canvasId) {
    var canvas = /** @type {HTMLCanvasElement} */ (document.getElementById(canvasId));
    if (!canvas || canvas.isConnected === false) return false;

    if (getState()) /** @type {(expectedCanvas?: HTMLCanvasElement | null) => void} */ (window.destroyHeartbeat)();
    if (window._seenNotableTxids) window._seenNotableTxids.clear();

    var container = canvas.parentElement;
    // Pin canvas to fill container's flex-computed box even when wrap.style.height='auto'
    // in fullscreen (otherwise CSS `height: 100%` resolves against intrinsic canvas.height).
    if (canvas.style) {
        canvas.style.position = 'absolute';
        canvas.style.inset = '0';
        canvas.style.width = '100%';
        canvas.style.height = '100%';
        canvas.style.display = 'block';
    }
    var backing = computeCanvasBacking(container, canvas, null);
    var rect = (container || canvas).getBoundingClientRect();
    var dpr = backing ? backing.dprX : Math.min(window.devicePixelRatio || 1, rect.width <= 640 ? 3 : 2);
    var dprY = backing ? backing.dprY : dpr;
    var w = backing ? backing.cssW : rect.width;
    var h = backing ? backing.cssH : rect.height;

    canvas.width = backing ? backing.bw : Math.max(1, Math.round(w * dpr));
    canvas.height = backing ? backing.bh : Math.max(1, Math.round(h * dprY));

    var ctx = /** @type {CanvasRenderingContext2D} */ (canvas.getContext('2d'));
    if (typeof ctx.setTransform === 'function') {
        ctx.setTransform(dpr, 0, 0, dprY, 0, 0);
    } else {
        ctx.scale(dpr, dprY);
    }

    // Fill background and draw grid
    ctx.fillStyle = BG_COLOR;
    ctx.fillRect(0, 0, w, h);
    drawGrid(ctx, w, h);

    var initSnap = snapZoomClamped(1.6, dpr, 'nearest', 0.012, 50.0);
    var initZoom = initSnap.zoom;

    setState({
        canvas: canvas,
        ctx: ctx,
        width: w,
        height: h,
        dpr: dpr,
        _dprY: dprY,

        // Virtual timeline
        timeline: [],
        virtualX: 0,
        viewOffset: -w * HEAD_POSITION_FRAC,
        viewOffsetY: 0,
        autoFollow: true,
        paused: false,
        // Level-of-detail: when zoomed out below 1:1 Nyquist floor, renders crisp
        // power-of-2 macro-bricks (or density columns during transient gestures).
        // Toggle at runtime with window._hbToggleLod() (persisted in localStorage).
        _lodEnabled: (function() { try { return localStorage.getItem('hb_lod') !== 'off'; } catch (e) { return true; } })(),
        // Cinematic block reveal (form->harvest->unfurl->hold->return). Off = instant
        // flow (spike appears, harvest, mempool re-lays, no camera hijack; follow
        // state respected). Respects prefers-reduced-motion: reduce unless overridden.
        _revealEnabled: (function() {
            try {
                var pref = localStorage.getItem('hb_reveal');
                if (pref === 'off') return false;
                if (pref === 'on') return true;
            } catch (e) {}
            if (typeof window !== 'undefined' && typeof window.matchMedia === 'function') {
                try {
                    if (window.matchMedia('(prefers-reduced-motion: reduce)').matches) return false;
                } catch (e) {}
            }
            return true;
        })(),
        zoom: initZoom,
        _pixelGridPitch: initSnap ? initSnap.pitch : 0,
        _pixelGridGroup: initSnap ? initSnap.group : 0,
        _wheelZoomAccum: 0,
        _zoomSettleTimer: null,
        // minZoom must go low enough to fit the whole mempool ribbon + spikes on
        // one screen even during 150k-200k congestion (~75k-100k virtual px).
        minZoom: 0.012,
        maxZoom: 50.0,

        // View mode ('live' | 'history') and parked live backup while browsing history
        _viewMode: 'live',
        _liveBackup: null,
        _historyMeta: null,
        _suppressLiveVisuals: false,

        // Bidirectional infinite historical block lazy-loading state
        _fetchGen: 0,
        _histFetchLeft: false,
        _histFetchRight: false,
        _histMinReached: false,
        _histMaxReached: false,
        _histTipHeight: 0,
        _histFetchCooldownUntil: 0,
        _histPanRightPx: 0,
        _preserveCameraOnSnapshot: false,

        // Rendering
        rafId: null,
        lastFrameTime: 0,
        // First-load fade veil start (drawFrame eases the timeline up from the bg
        // over LOAD_FADE_SECS). Set at init so the fade begins when the canvas
        // appears (loader dismissed right after) and covers the spikes + bricks
        // streaming in; re-armed after a big gap-recovery so a resume also fades.
        _loadFadeStart: Date.now() / 1000,

        // Live state
        lastBlockTime: 0,
        nextBlockFee: 0,
        mempoolMB: 0,
        mempoolMinFee: 0,
        hashrateEH: 0,
        difficulty: 0,
        blockHeight: 0,
        currentColor: COLORS.healthy,
        prevColor: COLORS.healthy,
        targetColor: COLORS.healthy,
        colorLerp: 1,

        // Interaction
        isDragging: false,
        dragStartX: 0,
        dragStartOffset: 0,
        hoveredBlock: null,
        _focusedBlock: null,
        hoveredPendingBlock: null,
        hoveredBlip: null,
        _pinnedTxid: null,
        _pinnedBlip: null,
        hoveredFlatline: null,
        hoverCanvasX: 0,
        _flashTimer: null,

        // Mempool feed (v2 state owned by Rust/WASM client)
        ws: null,
        wsConnected: false,
        _v2ConnState: 'live',
        _coverage: { status: 'unknown' },
        _pendingAdds: new Map(),
        _txBatchQueue: new Map(),
        _removedTxids: new Set(),
        _absorbingSegs: new Set(),
        _lastAbsorbSweepSec: 0,
        _exactConfirmedByHash: new Map(),
        _deferredDetails: new Map(),
        _hiddenPendingBlocks: new Map(),
        _pendingCarryByTxid: null,

        // Connection overlay state
        _sseDisconnected: false,
        _sseDisconnectedSince: 0,

        // Recent blocks (kept for vital signs / rhythm strip)
        recentBlocks: []
    });

    var _hb = /** @type {HeartbeatState} */ (getState());

    // Start with a live flatline at position 0
    _hb.timeline.push(createFlatlineSegment(0, null));

    // Setup input handlers
    setupInputHandlers(canvas);
    // Re-attach document/window lifecycle hooks on every initHeartbeat so SPA
    // navigation (destroyHeartbeat -> return to Heartbeat) never strands them.
    window.removeEventListener('beforeunload', _hbBeforeUnload);
    window.addEventListener('beforeunload', _hbBeforeUnload);
    document.removeEventListener('visibilitychange', _hbVisibilityChange);
    document.addEventListener('visibilitychange', _hbVisibilityChange);
    // Paint the speaker icon from the stored preference: the markup ships in the off
    // state, so a returning visitor with sound on would otherwise see the wrong icon.
    initSoundButton();

    // Show fullscreen buttons only if the API is supported (not on iOS)
    if (document.fullscreenEnabled || document.webkitFullscreenEnabled) {
        var fsBtn = document.getElementById('heartbeat-fullscreen-btn');
        if (fsBtn) fsBtn.classList.remove('hidden');
        var fsBtnMob = document.getElementById('heartbeat-fullscreen-btn-mobile');
        if (fsBtnMob) fsBtnMob.classList.remove('hidden');
    }

    // Fullscreen sizing
    var wrap = document.getElementById('heartbeat-canvas-wrap');
    var card = document.getElementById('heartbeat-card');
    function _hbFullscreenChange() {
        var s = getState();
        if (!s || !wrap || !card) return;
        var fsEl = document.fullscreenElement || document.webkitFullscreenElement;
        var modal = document.getElementById('block-detail-modal');
        if (fsEl) {
            card.style.width = '100vw';
            card.style.height = '100vh';
            card.style.position = 'fixed';
            card.style.top = '0';
            card.style.left = '0';
            card.style.zIndex = '9999';
            card.style.borderRadius = '0';
            // Override Tailwind's sm:h-[40vh] so flex-1 fills fullscreen
            wrap.style.height = 'auto';
            wrap.style.minHeight = '0';
            // Move block detail modal inside fullscreen element so it's visible
            if (modal && modal.parentNode !== card) {
                s._modalOrigParent = modal.parentNode;
                s._modalOrigNext = modal.nextSibling;
                card.appendChild(modal);
            }
            // Center the timeline in the tall fullscreen canvas. Deferred to the
            // ResizeObserver (below) since s.height isn't updated until the canvas
            // relayouts to fullscreen.
            s._recenterPending = true;
        } else {
            card.style.width = '';
            card.style.height = '';
            card.style.position = '';
            card.style.top = '';
            card.style.left = '';
            card.style.zIndex = '';
            card.style.borderRadius = '';
            // Clear overrides, let Tailwind classes take over
            wrap.style.height = '';
            wrap.style.minHeight = '';
            // Move modal back to its original position
            if (modal && s._modalOrigParent) {
                if (s._modalOrigNext) {
                    s._modalOrigParent.insertBefore(modal, s._modalOrigNext);
                } else {
                    s._modalOrigParent.appendChild(modal);
                }
                s._modalOrigParent = null;
                s._modalOrigNext = null;
            }
            // Back to the card: reset the vertical offset to the default framing.
            s.viewOffsetY = 0;
            s._recenterPending = false;
        }
    }
    document.addEventListener('fullscreenchange', _hbFullscreenChange);
    document.addEventListener('webkitfullscreenchange', _hbFullscreenChange);
    _hb._fullscreenHandler = _hbFullscreenChange;

    // ResizeObserver for responsive canvas (uses `devicePixelContentBoxSize` when
    // supported so fractional OS scales & browser zoom map 1:1 to hardware pixels).
    if (typeof ResizeObserver !== 'undefined') {
        _hb.resizeObs = new ResizeObserver(function(entries) {
            var s = getState();
            if (!s) return;
            var entry = (entries && entries.length > 0) ? entries[0] : null;
            var nextBacking = computeCanvasBacking(container, canvas, entry);
            if (!nextBacking) return;
            var prevW = s.width;
            var prevH = s.height;
            var prevZoom = s.zoom;
            var prevDpr = s.dpr || 1;
            var prevPitch = s._pixelGridPitch || 0;
            var prevGroup = s._pixelGridGroup || 0;
            var curDpr = nextBacking.dprX;
            var curDprY = nextBacking.dprY;
            canvas.width = nextBacking.bw;
            canvas.height = nextBacking.bh;
            s.dpr = curDpr;
            s._dprY = curDprY;
            // Preserve crisp hardware pixel lock across any fractional width
            // adjustment or monitor DPR change (when not mid-gesture, including
            // the stationary first-load hold phase).
            var introZoomingRes = !!(s._intro && s._intro.phase === 'zoom');
            if (prevPitch >= 2 && !s._zoomAnimRaf && !s._zoomHoldRaf
                && !s._pinching && !s._gestureActive && !s._zoomSliderDragging
                && !introZoomingRes && !s._reveal) {
                var dprDelta = Math.abs(curDpr - prevDpr);
                if (dprDelta > 0 && dprDelta < 0.05 && prevGroup >= 1) {
                    var exactZ = prevPitch / (5 * prevGroup * curDpr);
                    if (exactZ >= s.minZoom && exactZ <= s.maxZoom) {
                        s.zoom = exactZ;
                    } else {
                        s.zoom = snapZoomClamped(exactZ, curDpr, 'nearest', s.minZoom, s.maxZoom).zoom;
                    }
                } else if (dprDelta >= 0.05 || !crispLatticeForZoom(s.zoom, curDpr)) {
                    s.zoom = snapZoomClamped(s.zoom, curDpr, 'nearest', s.minZoom, s.maxZoom).zoom;
                }
            }
            syncPixelGridLock(s);
            if (s.zoom !== prevZoom && prevZoom > 0 && prevW > 0 && (!s.autoFollow || s._viewMode === 'history')) {
                var centerVxRes = s.viewOffset + (prevW * 0.5) / prevZoom;
                s.viewOffset = centerVxRes - (nextBacking.cssW * 0.5) / s.zoom;
            }
            s.ctx = canvas.getContext('2d');
            if (s.ctx) {
                if (typeof s.ctx.setTransform === 'function') {
                    s.ctx.setTransform(curDpr, 0, 0, curDprY, 0, 0);
                } else {
                    s.ctx.scale(curDpr, curDprY);
                }
            }
            s.width = nextBacking.cssW;
            s.height = nextBacking.cssH;
            // Clear stale hover state when canvas geometry changes (e.g. Pinned
            // TX Drawer opening/closing shifts `baseline`) so ghost outlines or
            // tooltips never linger over bricks no longer under the cursor.
            if (Math.abs(nextBacking.cssW - prevW) > 0.5 || Math.abs(nextBacking.cssH - prevH) > 0.5) {
                s.hoveredBlip = null;
                s.hoveredPendingBlock = null;
                s.hoveredFlatline = null;
                s._hoverLineageNode = null;
                if (!s._focusedBlock || s.hoveredBlock !== s._focusedBlock) {
                    s.hoveredBlock = null;
                }
            }
            // On fullscreen-enter the canvas gets much taller; drop the baseline to
            // ~0.60h so the timeline sits centered (default 0.55h read top-heavy,
            // 0.66h too low: 0.60 is the midpoint). Tunable knob.
            if (s._recenterPending && nextBacking.cssH > 0) {
                s._recenterPending = false;
                var base = defaultBaselineY(s.height);
                // Only nudge downward on tall canvases (0.55h -> 0.60h); compact docked
                // fullscreen canvases already place baseline lower via defaultBaselineY.
                s.viewOffsetY = Math.max(0, s.height * 0.60 - base);
            } else {
                clampViewOffsetY(s);
            }
            // Keep the live head locked cleanly when viewport width changes (mobile
            // orientation change or address-bar resize) instead of drifting across frames.
            if (Math.abs(nextBacking.cssW - prevW) > 0.5) {
                s._histPanRightPx = 0;
                if (s._viewMode !== 'history' && s.autoFollow && !s._reveal && !s._pinnedTxid && s.zoom > 0) {
                    var headFrac = s._liveHeadFrac || HEAD_POSITION_FRAC;
                    s.viewOffset = s.virtualX - (s.width * headFrac) / s.zoom;
                }
            }
        });
        try {
            _hb.resizeObs.observe(/** @type {Element} */ (container), { box: 'device-pixel-content-box' });
        } catch (obsErr) {
            _hb.resizeObs.observe(/** @type {Element} */ (container));
        }
    }

    // Start animation loop
    _hb.rafId = requestAnimationFrame(drawFrame);

    // Sync HTML control button states only when values actually change (avoids
    // ~360 DOM lookups and style writes/sec at 60 FPS on mobile and desktop).
    /** @type {{ zoomText: string | null, paused: boolean | null, autoFollow: boolean | null }} */
    var _ctrlCache = { zoomText: null, paused: null, autoFollow: null };
    _hb._syncControls = function() {
        var s = getState();
        if (!s) return;
        var zoomText = formatZoomLabel(s.zoom);
        if (zoomText !== _ctrlCache.zoomText) {
            _ctrlCache.zoomText = zoomText;
            var zl = document.getElementById('heartbeat-zoom-label');
            if (zl) zl.textContent = zoomText;
            syncZoomPopover(s);
        }
        var isPaused = !!s.paused;
        if (isPaused !== _ctrlCache.paused) {
            _ctrlCache.paused = isPaused;
            var pauseSvg = document.getElementById('heartbeat-pause-svg');
            var playSvg = document.getElementById('heartbeat-play-svg');
            if (pauseSvg && playSvg) {
                pauseSvg.classList.toggle('hidden', isPaused);
                playSvg.classList.toggle('hidden', !isPaused);
            } else {
                var pb = document.getElementById('heartbeat-btn-pause-icon');
                if (pb) pb.textContent = isPaused ? '\u25B6' : '\u23F8';
            }
            var pauseBtn = document.getElementById('heartbeat-btn-pause');
            if (pauseBtn) {
                pauseBtn.setAttribute('aria-pressed', isPaused ? 'true' : 'false');
            }
        }
        var isFollowing = !!s.autoFollow;
        if (isFollowing !== _ctrlCache.autoFollow) {
            _ctrlCache.autoFollow = isFollowing;
            var lb = document.getElementById('heartbeat-btn-live');
            var dot = document.getElementById('heartbeat-live-dot');
            if (lb) {
                if (isFollowing) {
                    lb.style.color = '#7ed4ab';
                    lb.style.background = 'rgba(60,179,124,0.12)';
                    lb.style.borderColor = 'rgba(60,179,124,0.38)';
                    lb.style.opacity = '1';
                    if (dot) dot.style.background = '#3cb37c';
                } else {
                    lb.style.color = 'rgba(255,255,255,0.55)';
                    lb.style.background = 'rgba(255,255,255,0.05)';
                    lb.style.borderColor = 'rgba(255,255,255,0.12)';
                    lb.style.opacity = '0.9';
                    if (dot) dot.style.background = 'rgba(255,255,255,0.4)';
                }
            }
        }
    };
    return true;
};

/**
 * Harvest active bricks from `closingSeg` (plus any unplaced items queued in
 * `_pendingCarry` or `_pendingSnapshot` for `closingSeg`), partitioning strictly
 * by exact confirmed txids (`_exactConfirmedByHash.get(b.hash)`).
 * @returns {HarvestResult}
 */
function harvestFlatlineBricks(_hb, closingSeg, b, absorbX, isReplay, harvestLive, revealPending) {
    /** @type {Blip[]} */
    var carriedLeftovers = [];
    /** @type {Blip[] | null} */
    var revealConfirmed = revealPending ? [] : null;
    var maxPartsPerBlip = 2;

    if (!closingSeg) {
        return { carriedLeftovers: carriedLeftovers, revealConfirmed: revealConfirmed, maxPartsPerBlip: maxPartsPerBlip };
    }

    var exactConf = (!isReplay && b.hash && _hb._exactConfirmedByHash)
        ? _hb._exactConfirmedByHash.get(b.hash)
        : null;

    if (closingSeg.blips) {
        var absorbNow = Date.now() / 1000;
        var zoom = _hb.zoom || 1;
        var activeCount = 0;
        for (var ci = 0; ci < closingSeg.blips.length; ci++) {
            if (!closingSeg.blips[ci]._removed && closingSeg.blips[ci].fadeStart === 0) activeCount++;
        }
        if (zoom < 0.5 || activeCount > 1000) maxPartsPerBlip = 1;
        else if (zoom < 1.0 || activeCount > 500) maxPartsPerBlip = 2;
        else maxPartsPerBlip = 3 + Math.floor(Math.random() * 3);

        var isDocHidden = typeof document !== 'undefined' && document.hidden;
        var segViewLeft = _hb.viewOffset || 0;
        var segViewRight = segViewLeft + ((_hb.width || 800) / Math.max(0.01, zoom));
        var segEndVis = closingSeg.x_end !== null ? closingSeg.x_end : _hb.virtualX;
        var closingSegVisible = !isDocHidden
            && segEndVis >= (segViewLeft - 200)
            && (closingSeg.x_start || 0) <= (segViewRight + 200);

        var kept = [];
        for (var bi = 0; bi < closingSeg.blips.length; bi++) {
            var blp = closingSeg.blips[bi];
            if (!blp || blp._removed) continue;
            if (blp.fadeStart !== 0) { kept.push(blp); continue; } // already fading
            if (!isReplay && blp._pendingInclusionHash && blp._pendingInclusionHash !== b.hash) {
                // Already confirmed by a different block whose block_details has not
                // arrived yet: exclude from carriedLeftovers so it cannot survive live.
                blp._removed = true;
                continue;
            }

            var confirm;
            if (isReplay) {
                confirm = true;
            } else if (harvestLive) {
                confirm = !!(exactConf && blp.txid && exactConf.set.has(blp.txid));
            } else {
                confirm = false;
            }

            if (!confirm) {
                carriedLeftovers.push(blp);
                if (revealPending) kept.push(blp);
                continue;
            }
            blp._pendingInclusionHash = null;
            if (revealPending) {
                /** @type {Blip[]} */ (revealConfirmed).push(blp);
                kept.push(blp);
                continue;
            }
            // Skip allocating shatter particles when the sealed segment is off-screen
            // or the tab is hidden (prevents ~100-180 MB/night off-screen retention).
            if (!closingSegVisible) {
                blp._removed = true;
                continue;
            }
            closingSeg._hasAbsorbing = true;
            if (!closingSeg._absorbingList) closingSeg._absorbingList = [];
            closingSeg._absorbingList.push(blp);
            if (!_hb._absorbingSegs) _hb._absorbingSegs = new Set();
            _hb._absorbingSegs.add(closingSeg);
            blp.fadeStart = absorbNow;
            blp._confirmedHeight = b.height;
            blp.absorbTargetX = absorbX;
            blp.absorbOriginX = blp.x;
            blp.particles = [];
            for (var pi = 0; pi < maxPartsPerBlip; pi++) {
                blp.particles.push({
                    offsetX: (Math.random() - 0.5) * 8,
                    offsetY: Math.random() * (blp.height || 10) * 0.8,
                    speed: 0.7 + Math.random() * 0.6,
                    arcHeight: 20 + Math.random() * 60,
                    delay: Math.random() * 0.3,
                    size: 1.5 + Math.random() * 2.5
                });
            }
            kept.push(blp);
        }
        closingSeg.blips = kept;
        if (closingSeg._blipsByTxid) closingSeg._blipsByTxid.clear();
        if (closingSeg._colBlips) closingSeg._colBlips.clear();
        closingSeg._colHeights = {};
    }

    // Never drop bricks that were still queued in an in-flight chunked carry or
    // snapshot placement for `closingSeg` (e.g. back-to-back blocks or hidden-tab catch-up).
    if (!isReplay && harvestLive) {
        var seenCarried = null;
        var appendRemaining = function(blp) {
            if (!blp || blp._removed) return;
            if (_hb._removedTxids && blp.txid && _hb._removedTxids.has(blp.txid)) return;
            if (blp._pendingInclusionHash && blp._pendingInclusionHash !== b.hash) {
                blp._removed = true;
                return;
            }
            if (exactConf && blp.txid && exactConf.set.has(blp.txid)) return;
            if (!seenCarried) {
                seenCarried = new Set();
                for (var sc = 0; sc < carriedLeftovers.length; sc++) {
                    if (carriedLeftovers[sc] && carriedLeftovers[sc].txid) {
                        seenCarried.add(carriedLeftovers[sc].txid);
                    }
                }
            }
            if (blp.txid && seenCarried.has(blp.txid)) return;
            if (blp.txid) seenCarried.add(blp.txid);
            carriedLeftovers.push(blp);
        };
        if (_hb._pendingCarry && _hb._pendingCarry.seg === closingSeg) {
            if (_hb._carryRaf) { cancelAnimationFrame(_hb._carryRaf); _hb._carryRaf = null; }
            var pc = _hb._pendingCarry;
            _hb._pendingCarry = null;
            _hb._pendingCarryByTxid = null;
            for (var pci = pc.nextIdx; pci < pc.items.length; pci++) {
                var pItem = pc.items[pci];
                if (pItem && pItem.src) {
                    if (_hb._deferredDetails && pItem.src.txid && _hb._deferredDetails.has(pItem.src.txid)) {
                        updateBlipMetadata(pItem.src, _hb._deferredDetails.get(pItem.src.txid));
                        _hb._deferredDetails.delete(pItem.src.txid);
                    }
                    appendRemaining(pItem.src);
                }
            }
        }
        if (_hb._pendingSnapshot && _hb._pendingSnapshot.seg === closingSeg) {
            if (_hb._historyRaf) { cancelAnimationFrame(_hb._historyRaf); _hb._historyRaf = null; }
            var ps = _hb._pendingSnapshot;
            _hb._pendingSnapshot = null;
            if (ps.stagingSeg && ps.stagingSeg.blips) {
                for (var sbi = 0; sbi < ps.stagingSeg.blips.length; sbi++) {
                    var sBlp = ps.stagingSeg.blips[sbi];
                    if (sBlp && sBlp.txid && _hb._deferredDetails && _hb._deferredDetails.has(sBlp.txid)) {
                        updateBlipMetadata(sBlp, _hb._deferredDetails.get(sBlp.txid));
                        _hb._deferredDetails.delete(sBlp.txid);
                    }
                    appendRemaining(sBlp);
                }
            }
            for (var psi = ps.nextIdx; psi < ps.items.length; psi++) {
                var sItem = ps.items[psi];
                if (sItem && sItem.tx && ps.buildBlip) {
                    var sTx = sItem.tx;
                    if (_hb._removedTxids && _hb._removedTxids.has(sTx.txid)) continue;
                    if (_hb._deferredDetails && _hb._deferredDetails.has(sTx.txid)) {
                        var sDef = _hb._deferredDetails.get(sTx.txid);
                        if (sDef.value == null && sTx.value != null) sDef.value = sTx.value;
                        if (!sDef.first_seen && sTx.first_seen) sDef.first_seen = sTx.first_seen;
                        sTx = sDef;
                        _hb._deferredDetails.delete(sTx.txid);
                    }
                    var built = ps.buildBlip(sTx, 0, 0, 0, Date.now() / 1000, false, sItem.orderSeq);
                    if (sItem.orderSeq !== undefined) built._orderSeq = sItem.orderSeq;
                    appendRemaining(built);
                }
            }
        }
        // When rAF is paused/occluded overnight (e.g. monitor asleep while
        // document.hidden stays false), live arrivals accumulate in
        // `_txBatchQueue` / `_pendingAdds` across blocks without `flushTxBatch`
        // running. Fold buffered pre-block txs into `carriedLeftovers` so waking
        // up never dumps hours of stale pre-block txs past `_carryEndX`.
        var rafStalled = _hb.lastFrameTime > 0 && ((Date.now() / 1000) - _hb.lastFrameTime) > 5;
        if (rafStalled) {
            var blkWall = effectiveBlockWallTime(b, Math.floor(Date.now() / 1000));
            if (blkWall > 0) {
                var stallNow = Date.now() / 1000;
                var drainStalledPreBlock = function(map, isPendingEntry) {
                    if (!map || map.size === 0) return;
                    var moved = [];
                    map.forEach(function(val, key) {
                        var stx = isPendingEntry ? (val && val.tx) : val;
                        if (!stx || !stx.txid) return;
                        if (stx.first_seen > 0 && stx.first_seen < blkWall) {
                            moved.push(key);
                            if (_hb._removedTxids && _hb._removedTxids.has(stx.txid)) return;
                            if (exactConf && exactConf.set.has(stx.txid)) return;
                            appendRemaining(buildBlip(stx, 0, 0, 0, stallNow, false));
                        }
                    });
                    for (var mi = 0; mi < moved.length; mi++) map.delete(moved[mi]);
                };
                drainStalledPreBlock(_hb._txBatchQueue, false);
                drainStalledPreBlock(_hb._pendingAdds, true);
            }
        }
    }

    return {
        carriedLeftovers: carriedLeftovers,
        revealConfirmed: revealConfirmed,
        maxPartsPerBlip: maxPartsPerBlip
    };
}

window.pushHeartbeatBlocks = function(json, replay) {
    var _hb = getState();
    if (!_hb) return;
    var isReplay = !!replay;
    // Harvest only for genuine live blocks (set by processLiveBlock), not replay
    // /history/tab-return. Consume the one-shot flag.
    var harvestLive = !!_hb._harvestLive;
    _hb._harvestLive = false;
    // When set (by processLiveBlock for a reveal-eligible live block), defer the
    // leftover re-lay and flatline compression to the block-reveal sequencer so
    // leftovers stay visible through form/harvest before re-laying on unfurl.
    var revealPending = !!_hb._revealPending;
    _hb._revealPending = false;
    try {
        var blocks = JSON.parse(json);
        if (!Array.isArray(blocks)) return;
        // When the live snapshot arrived before the 144-block SQLite history
        // fetch (so the timeline already holds confirmed blocks, pending slots,
        // or live mempool bricks), prepend the older blocks seamlessly leftward
        // without disturbing the live flatline, bricks, virtualX, or camera.
        // Note: `initHeartbeat` always seeds one empty live flatline, so check
        // for actual live content rather than `_hb.timeline.length > 0`.
        if (isReplay && _hb.timeline && _hb.timeline.length > 0) {
            var curBounds = getTimelineBlockBounds(_hb.timeline);
            var hasLiveState = curBounds.minIdx >= 0;
            if (!hasLiveState) {
                for (var li = 0; li < _hb.timeline.length; li++) {
                    var lseg = _hb.timeline[li];
                    if (lseg.type === 'pending_block'
                        || (lseg.type === 'flatline' && lseg.blips && lseg.blips.length > 0)) {
                        hasLiveState = true;
                        break;
                    }
                }
            }
            if (hasLiveState) {
                var minH = curBounds.minIdx >= 0 ? curBounds.minH : Infinity;
                if (blocks.some(function(blk) { return blk && typeof blk.height === 'number' && blk.height < minH; })) {
                    prependHistoricalBlocks(_hb, blocks);
                }
                return;
            }
        }
        for (var i = 0; i < blocks.length; i++) {
            var b = blocks[i];

            // Deduplicate: skip if this block hash/height is already confirmed on the timeline.
            // Exception: an estimated spike (weight==0 || total_fees==0) gets upgraded when
            // authoritative data arrives.
            if (!isReplay && (b.height || b.hash)) {
                var existingSeg = null;
                for (var di = _hb.timeline.length - 1; di >= Math.max(0, _hb.timeline.length - 30); di--) {
                    var cand = _hb.timeline[di];
                    if (cand.type === 'block' && ((b.hash && cand.hash === b.hash) || (!b.hash && b.height && cand.height === b.height))) {
                        existingSeg = cand;
                        break;
                    }
                }
                if (existingSeg) {
                    if (b.hash && !existingSeg.hash) existingSeg.hash = b.hash;
                    var existingMissing = (existingSeg.weight === 0 || existingSeg.total_fees === 0);
                    var incomingHasData = (b.weight > 0 || b.total_fees > 0);
                    if (existingMissing && incomingHasData) {
                        var replacement = createBlockSegment(b, existingSeg.x_start);
                        replacement.x_start = existingSeg.x_start;
                        replacement.x_end = existingSeg.x_end;
                        existingSeg.points = replacement.points;
                        existingSeg._minY = replacement._minY;
                        existingSeg._minYIdx = replacement._minYIdx;
                        existingSeg._maxY = replacement._maxY;
                        existingSeg._maxYIdx = replacement._maxYIdx;
                        existingSeg.color = replacement.color;
                        existingSeg.tx_count = replacement.tx_count;
                        existingSeg.total_fees = replacement.total_fees;
                        existingSeg.size = replacement.size;
                        existingSeg.weight = replacement.weight;
                        if (replacement.miner) existingSeg.miner = replacement.miner;
                        existingSeg.inter_block_seconds = replacement.inter_block_seconds;
                        if (!_hb._suppressAnnounce) {
                            var heightStr = b.height.toLocaleString();
                            var feePart = b.total_fees > 0 ? (b.total_fees / 100000000).toFixed(4) + ' BTC fees \u00b7 ' : '';
                            var nowAnn = Date.now() / 1000;
                            _hb._announcement = {
                                title: 'Block #' + heightStr + ' found',
                                subtitle: feePart + (b.tx_count || 0).toLocaleString() + ' txs',
                                color: replacement.color || _hb.currentColor || COLORS.healthy,
                                start: nowAnn,
                                end: nowAnn + 12.0
                            };
                        }
                    }
                    continue;
                }
            }

            // Check whether a reserved pending_block slot exists for this block hash.
            var pendingIdx = -1;
            if (!isReplay && b.hash) {
                for (var pti = _hb.timeline.length - 1; pti >= 0; pti--) {
                    if (_hb.timeline[pti].type === 'pending_block' && /** @type {PendingBlockSegment} */ (_hb.timeline[pti]).hash === b.hash) {
                        pendingIdx = pti;
                        break;
                    }
                }
            }

            // Resolve exact signed inter_block_seconds (preserving 0 and negative MTP deltas).
            // Only measure against an immediately preceding block whose height matches b.height - 1;
            // if a pending_block sits between them or height differs, leave rawInter = null.
            var rawInter = resolveInterBlockSeconds(b);
            if (!isReplay && rawInter === null && b.timestamp) {
                var prevScanFrom = pendingIdx >= 0 ? (pendingIdx - 1) : (_hb.timeline.length - 1);
                var sawPriorBlockOrPending = false;
                for (var pbi = prevScanFrom; pbi >= 0; pbi--) {
                    var pSeg = _hb.timeline[pbi];
                    if (pSeg.type === 'pending_block') {
                        sawPriorBlockOrPending = true;
                        break;
                    }
                    if (pSeg.type === 'block') {
                        sawPriorBlockOrPending = true;
                        if (pSeg.timestamp && b.height && pSeg.height + 1 === b.height) {
                            rawInter = b.timestamp - pSeg.timestamp;
                        }
                        break;
                    }
                }
                if (rawInter === null && !sawPriorBlockOrPending && _hb.lastBlockTime > 0) {
                    rawInter = b.timestamp - _hb.lastBlockTime;
                }
            }
            var flatColorForInter = function(interVal) {
                return interVal === null ? UNKNOWN_INTERVAL_COLOR : waitColor(Math.max(0, interVal));
            };
            b.inter_block_seconds = rawInter;

            var blockSeg;
            var blockIdx = -1;
            /** @type {FlatlineSegment | null} */
            var closingSeg = null;
            var targetLiveSeg = null;
            var absorbX = _hb.virtualX;
            /** @type {HarvestResult} */
            var harvestRes = { carriedLeftovers: [], revealConfirmed: revealPending ? [] : null, maxPartsPerBlip: 2, postClearedCount: 0 };

            if (pendingIdx >= 0) {
                // ── Path A: Replace reserved pending_block slot in place ──
                var pendingSeg = /** @type {PendingBlockSegment} */ (_hb.timeline[pendingIdx]);
                if (_hb.hoveredPendingBlock === pendingSeg) _hb.hoveredPendingBlock = null;
                closingSeg = (pendingIdx > 0 && _hb.timeline[pendingIdx - 1].type === 'flatline')
                    ? /** @type {FlatlineSegment} */ (_hb.timeline[pendingIdx - 1])
                    : null;
                var postFlatline = (pendingIdx + 1 < _hb.timeline.length && _hb.timeline[pendingIdx + 1].type === 'flatline')
                    ? /** @type {FlatlineSegment} */ (_hb.timeline[pendingIdx + 1])
                    : null;

                if (closingSeg) {
                    closingSeg._pendingForHash = null;
                    closingSeg.inter_block_seconds = rawInter;
                    closingSeg.color = flatColorForInter(rawInter);
                }
                absorbX = (pendingSeg.x_start + pendingSeg.x_end) / 2;
                harvestRes = harvestFlatlineBricks(_hb, closingSeg, b, absorbX, false, harvestLive, revealPending);
                harvestRes.postClearedCount = 0;

                // B3: if block_inclusion previously tagged any confirmed brick for b.hash
                // on an active flatline to the RIGHT of pendingSeg (e.g., a race or multi-pending
                // snapshot), sweep and harvest it now so no confirmed brick survives live.
                if (harvestLive && b.hash) {
                    var postAbsorbNow = Date.now() / 1000;
                    for (var rfi = pendingIdx + 1; rfi < _hb.timeline.length; rfi++) {
                        var rfSeg = _hb.timeline[rfi];
                        if (!rfSeg || rfSeg.type !== 'flatline' || !rfSeg.blips || rfSeg.blips.length === 0) continue;
                        var rfDirty = new Set();
                        for (var rbi = 0; rbi < rfSeg.blips.length; rbi++) {
                            var rblp = rfSeg.blips[rbi];
                            if (!rblp || rblp._removed || rblp.fadeStart !== 0) continue;
                            if (rblp._pendingInclusionHash !== b.hash) continue;
                            rblp._pendingInclusionHash = null;
                            if (rfSeg._blipsByTxid && rblp.txid) rfSeg._blipsByTxid.delete(rblp.txid);
                            if (rblp.gridX !== undefined) rfDirty.add(rblp.gridX);
                            harvestRes.postClearedCount++;
                            if (revealPending && harvestRes.revealConfirmed) {
                                // Detach from post-flatline and absorb with the reveal
                                rblp._removed = true;
                                if (_hb.hoveredBlip === rblp) _hb.hoveredBlip = null;
                                if (_hb._pinnedBlip === rblp) _hb._pinnedBlip = null;
                            } else {
                                rfSeg._hasAbsorbing = true;
                                if (!rfSeg._absorbingList) rfSeg._absorbingList = [];
                                rfSeg._absorbingList.push(rblp);
                                rblp.fadeStart = postAbsorbNow;
                                rblp._confirmedHeight = b.height;
                                rblp.absorbTargetX = absorbX;
                                rblp.absorbOriginX = rblp.x;
                                rblp.particles = [];
                                for (var rpi = 0; rpi < harvestRes.maxPartsPerBlip; rpi++) {
                                    rblp.particles.push({
                                        offsetX: (Math.random() - 0.5) * 8,
                                        offsetY: Math.random() * (rblp.height || 10) * 0.8,
                                        speed: 0.7 + Math.random() * 0.6,
                                        arcHeight: 20 + Math.random() * 60,
                                        delay: Math.random() * 0.3,
                                        size: 1.5 + Math.random() * 2.5
                                    });
                                }
                            }
                        }
                        if (rfDirty.size > 0) {
                            rfSeg.blips = rfSeg.blips.filter(function(x) { return x && !x._removed; });
                            for (var reIdx = 0; reIdx < rfSeg.blips.length; reIdx++) {
                                rfSeg.blips[reIdx]._segIdx = reIdx;
                            }
                            restackColumns(rfSeg, rfDirty);
                        }
                    }
                }

                blockSeg = createBlockSegment(b, pendingSeg.x_start);
                if (revealPending) blockSeg._strikePending = true;
                else blockSeg._strikeStart = Date.now() / 1000;
                _hb.timeline[pendingIdx] = blockSeg;
                blockIdx = pendingIdx;

                // Ensure we have an open live flatline at the tail
                var tailSeg = _hb.timeline[_hb.timeline.length - 1];
                if (!tailSeg || tailSeg.type !== 'flatline' || tailSeg.x_end !== null) {
                    tailSeg = createFlatlineSegment(Math.max(_hb.virtualX, blockSeg.x_end), null);
                    _hb.timeline.push(tailSeg);
                }
                targetLiveSeg = (postFlatline && postFlatline.x_end === null) ? postFlatline : tailSeg;

                // Compress the sealed pre-block flatline immediately in non-reveal mode
                // (in reveal mode, relayRevealLeftovers compresses it after harvest).
                if (!revealPending && closingSeg) {
                    compressSealedFlatline(_hb, closingSeg, pendingIdx, rawInter);
                    absorbX = (blockSeg.x_start + blockSeg.x_end) / 2;
                }
            } else {
                // ── Path B: Direct block_details (no prior pending_block slot) ──
                // If an older block arrives out-of-order after a newer confirmed block (or
                // when a newer pending_block sits at the tail), insert in height order rather
                // than appending an older height after a newer confirmed block.
                var insertBeforeIdx = -1;
                if (!isReplay && b.height) {
                    for (var obi = _hb.timeline.length - 1; obi >= 0; obi--) {
                        var oCand = _hb.timeline[obi];
                        if (oCand.type === 'block') {
                            if (oCand.height > b.height) insertBeforeIdx = obi;
                            else break;
                        }
                    }
                }

                if (insertBeforeIdx > 0 && _hb.timeline[insertBeforeIdx - 1].type === 'flatline') {
                    var gapFlat = /** @type {FlatlineSegment} */ (_hb.timeline[insertBeforeIdx - 1]);
                    var nextConfirmed = /** @type {BlockSegment} */ (_hb.timeline[insertBeforeIdx]);
                    var oldNextStart = nextConfirmed.x_start;

                    // Re-resolve rawInter strictly against the block immediately before gapFlat.
                    rawInter = resolveInterBlockSeconds(b);
                    if (rawInter === null && b.timestamp && insertBeforeIdx >= 2) {
                        var priorSeg = _hb.timeline[insertBeforeIdx - 2];
                        if (priorSeg.type === 'block' && priorSeg.timestamp && priorSeg.height + 1 === b.height) {
                            rawInter = b.timestamp - priorSeg.timestamp;
                        }
                    }
                    b.inter_block_seconds = rawInter;

                    var gapW = historyFlatlineWidth(rawInter);
                    gapFlat.x_end = gapFlat.x_start + gapW;
                    gapFlat.inter_block_seconds = rawInter;
                    gapFlat.color = flatColorForInter(rawInter);
                    gapFlat._compressed = true;
                    gapFlat._sortedByX = false;

                    blockSeg = createBlockSegment(b, gapFlat.x_end);
                    blockSeg._strikeStart = Date.now() / 1000;

                    var afterInter = (nextConfirmed.height === b.height + 1 && b.timestamp && nextConfirmed.timestamp)
                        ? (nextConfirmed.timestamp - b.timestamp)
                        : resolveInterBlockSeconds(nextConfirmed);
                    var afterFlat = createFlatlineSegment(blockSeg.x_end, blockSeg.x_end + historyFlatlineWidth(afterInter));
                    afterFlat.inter_block_seconds = afterInter;
                    afterFlat.color = flatColorForInter(afterInter);
                    afterFlat._compressed = true;

                    var shiftDelta = /** @type {number} */ (afterFlat.x_end) - oldNextStart;
                    _hb.timeline.splice(insertBeforeIdx, 0, blockSeg, afterFlat);
                    blockIdx = insertBeforeIdx;

                    if (Math.abs(shiftDelta) > 0.001) {
                        for (var sri = insertBeforeIdx + 2; sri < _hb.timeline.length; sri++) {
                            var sSeg = _hb.timeline[sri];
                            sSeg.x_start += shiftDelta;
                            if (sSeg.x_end !== null) sSeg.x_end += shiftDelta;
                            shiftSegmentAnchors(sSeg, shiftDelta);
                            if (sSeg.type === 'flatline') shiftSegmentBlips(sSeg, shiftDelta);
                        }
                        _hb.virtualX += shiftDelta;
                        if (_hb._reveal || _hb.autoFollow || _hb.viewOffset >= oldNextStart) {
                            _hb.viewOffset += shiftDelta;
                        }
                    }
                    // Out-of-order historical/late insert does not harvest the current live mempool.
                    harvestLive = false;
                    revealPending = false;
                } else {
                    closingSeg = /** @type {FlatlineSegment | null} */ (_hb.timeline[_hb.timeline.length - 1]);
                    if (closingSeg && closingSeg.type === 'flatline' && closingSeg.x_end === null) {
                        if (isReplay) {
                            closingSeg.x_end = closingSeg.x_start + historyFlatlineWidth(rawInter);
                            closingSeg._compressed = true;
                            _hb.virtualX = closingSeg.x_end;
                            closingSeg.inter_block_seconds = rawInter;
                            closingSeg.color = flatColorForInter(rawInter);
                        } else {
                            var minLiveFlatline = Math.max(30, Math.round(20 / Math.max(_hb.zoom, 0.1)));
                            if (_hb.virtualX - closingSeg.x_start < minLiveFlatline) {
                                _hb.virtualX = closingSeg.x_start + minLiveFlatline;
                            }
                            closingSeg.x_end = _hb.virtualX;
                            closingSeg.inter_block_seconds = rawInter;
                            closingSeg.color = flatColorForInter(rawInter);
                        }
                        absorbX = _hb.virtualX;
                        harvestRes = harvestFlatlineBricks(_hb, closingSeg, b, absorbX, isReplay, harvestLive, revealPending);
                    }

                    blockSeg = createBlockSegment(b, _hb.virtualX);
                    if (!isReplay) {
                        if (revealPending) blockSeg._strikePending = true;
                        else blockSeg._strikeStart = Date.now() / 1000;
                    }
                    var blockSegIdx = _hb.timeline.length;
                    _hb.timeline.push(blockSeg);
                    blockIdx = blockSegIdx;
                    _hb.virtualX = blockSeg.x_end;

                    targetLiveSeg = createFlatlineSegment(_hb.virtualX, null);
                    _hb.timeline.push(targetLiveSeg);

                    // Compress the sealed live flatline immediately in non-reveal live mode
                    // (in reveal mode, relayRevealLeftovers compresses it cleanly after harvest).
                    if (!isReplay && !revealPending && closingSeg && closingSeg.type === 'flatline') {
                        compressSealedFlatline(_hb, closingSeg, blockSegIdx, rawInter);
                        absorbX = (blockSeg.x_start + blockSeg.x_end) / 2;
                    }
                }
            }

            // If block B (height + 1) already resolved before this block A with an unknown
            // interval, backfill B's exact interval, waveform, color, intervening flatline,
            // and recentBlocks entry now that A's timestamp is known.
            var nextBlkIdx = blockIdx >= 0 ? (blockIdx + 2) : -1;
            if (!isReplay && nextBlkIdx >= 2 && nextBlkIdx < _hb.timeline.length) {
                var nextBlk = _hb.timeline[nextBlkIdx];
                if (nextBlk && nextBlk.type === 'block' && b.height
                    && nextBlk.height === b.height + 1
                    && nextBlk.inter_block_seconds === null
                    && b.timestamp && nextBlk.timestamp) {
                    var bInter = nextBlk.timestamp - b.timestamp;
                    nextBlk.inter_block_seconds = bInter;
                    var refreshedNext = createBlockSegment(nextBlk, nextBlk.x_start);
                    nextBlk.points = refreshedNext.points;
                    nextBlk._minY = refreshedNext._minY;
                    nextBlk._minYIdx = refreshedNext._minYIdx;
                    nextBlk._maxY = refreshedNext._maxY;
                    nextBlk._maxYIdx = refreshedNext._maxYIdx;
                    nextBlk.color = refreshedNext.color;

                    var betweenFlat = _hb.timeline[blockIdx + 1];
                    if (betweenFlat && betweenFlat.type === 'flatline') {
                        betweenFlat.inter_block_seconds = bInter;
                        betweenFlat.color = flatColorForInter(bInter);
                        if (betweenFlat._compressed) {
                            betweenFlat._compressed = false;
                            compressSealedFlatline(_hb, betweenFlat, nextBlkIdx, bInter);
                        }
                    }

                    if (Array.isArray(_hb.recentBlocks)) {
                        for (var rbu = _hb.recentBlocks.length - 1; rbu >= 0; rbu--) {
                            var rbe = _hb.recentBlocks[rbu];
                            if ((nextBlk.hash && rbe.hash === nextBlk.hash) || rbe.height === nextBlk.height) {
                                rbe.inter_block_seconds = bInter;
                                break;
                            }
                        }
                    }
                }
            }

            // Update last block time using node observation wall-clock (clamped to now)
            // so a miner's future-skewed header timestamp cannot collapse live wait width.
            var wallBlockTime = effectiveBlockWallTime(b, Math.floor(Date.now() / 1000));
            if (wallBlockTime > 0 && wallBlockTime >= (_hb.lastBlockTime || 0)) {
                _hb.lastBlockTime = wallBlockTime;
            }
            if (b.height && b.height > (_hb.blockHeight || 0)) {
                _hb.blockHeight = b.height;
            }

            // Carry unconfirmed leftovers onto the open live flatline (or arm reveal even when
            // leftovers is empty so the strike & "Block #X found" banner still fire cleanly).
            var carriedLeftovers = harvestRes.carriedLeftovers;
            if (harvestLive && !isReplay) {
                if (_hb._deferCarryList) {
                    _hb._deferCarryList = carriedLeftovers;
                } else if (revealPending) {
                    _hb._pendingReveal = {
                        leftovers: carriedLeftovers,
                        confirmed: harvestRes.revealConfirmed || [],
                        postClearedCount: harvestRes.postClearedCount || 0,
                        absorbX: absorbX,
                        maxParts: harvestRes.maxPartsPerBlip,
                        oldSeg: closingSeg,
                        newSeg: targetLiveSeg,
                        spikeSeg: blockSeg,
                        interBlock: rawInter,
                        _revealByTxid: null
                    };
                    rebuildRevealIndex(_hb._pendingReveal);
                } else if (carriedLeftovers.length > 0) {
                    placeCarriedLeftovers(carriedLeftovers, _hb._instantCarry ? 0 : undefined);
                } else if (!_hb.autoFollow && !_hb._reveal && !_hb._suppressLiveVisuals && _hb.width > 0 && _hb.zoom > 0) {
                    var emptyVisW = _hb.width / _hb.zoom;
                    if (_hb.viewOffset > _hb.virtualX - emptyVisW * 0.25) {
                        _hb.viewOffset = _hb.virtualX - (_hb.width * HEAD_POSITION_FRAC) / _hb.zoom;
                    }
                }
            }

            // Maintain recentBlocks list in height order (up to 2016 for period history)
            var recEntry = {
                hash: b.hash || null,
                timestamp: b.timestamp,
                height: b.height,
                tx_count: b.tx_count,
                total_fees: b.total_fees,
                size: b.size,
                weight: b.weight,
                miner: b.miner || null,
                inter_block_seconds: b.inter_block_seconds
            };
            if (_hb.recentBlocks.length > 0 && b.height && (_hb.recentBlocks[_hb.recentBlocks.length - 1].height || 0) > b.height) {
                var insIdx = _hb.recentBlocks.length;
                while (insIdx > 0 && (_hb.recentBlocks[insIdx - 1].height || 0) > b.height) {
                    insIdx--;
                }
                _hb.recentBlocks.splice(insIdx, 0, recEntry);
            } else {
                _hb.recentBlocks.push(recEntry);
            }

            // Show block arrival announcement on the instant path (reveal owns its own banners).
            if (!isReplay && !revealPending && !_hb._suppressAnnounce && b.height) {
                var feeBtc2 = (b.total_fees || 0) / 100000000;
                var heightStr2 = b.height.toLocaleString();
                var confStr2 = (b.tx_count || 0).toLocaleString() + ' confirmed';
                var remainCount2 = harvestLive
                    ? countRemainingMempool(_hb, closingSeg, _hb._deferCarryList ? carriedLeftovers : null)
                    : 0;
                var remainPart2 = remainCount2 > 0
                    ? (' \u00b7 ' + remainCount2.toLocaleString() + ' remaining')
                    : '';
                var feePart2 = feeBtc2 > 0 ? (' \u00b7 ' + feeBtc2.toFixed(4) + ' BTC fees') : '';
                var nowAnn2 = Date.now() / 1000;
                _hb._announcement = {
                    title: 'Block #' + heightStr2 + ' found',
                    subtitle: confStr2 + remainPart2 + feePart2,
                    color: blockSeg.color || _hb.currentColor || COLORS.healthy,
                    start: nowAnn2,
                    end: nowAnn2 + 11.0
                };
            }
        }

        if (_hb.recentBlocks.length > RETARGET_PERIOD) {
            _hb.recentBlocks = _hb.recentBlocks.slice(-RETARGET_PERIOD);
        }

        // Prune very old timeline segments
        pruneTimeline();

        // After replay: fast-forward the live flatline to reflect time since last block
        if (isReplay && blocks.length > 0 && _hb.lastBlockTime > 0) {
            var nowSec = Date.now() / 1000;
            var elapsed = nowSec - _hb.lastBlockTime;
            if (elapsed > 0 && elapsed < 7200) {
                var advancePx = elapsed * FLATLINE_PX_PER_SEC;
                _hb.virtualX += advancePx;
                if (_hb.autoFollow && !_hb._pinnedTxid && !_hb._suppressLiveVisuals) {
                    _hb.zoom = snapZoomClamped(1.6, _hb.dpr, 'nearest', _hb.minZoom, _hb.maxZoom).zoom;
                    syncPixelGridLock(_hb);
                    _hb.viewOffsetY = 0;
                    _hb.viewOffset = _hb.virtualX - (_hb.width * HEAD_POSITION_FRAC) / _hb.zoom;
                }
            }
        }

    } catch (e) {
        // silently ignore malformed block JSON
    }
};

// Prune timeline segments that are far behind the viewport to limit memory
function pruneTimeline() {
    var _hb = getState();
    // Don't prune while a block reveal is running, while the user is scrolled back
    // inspecting older history (!autoFollow), or while browsing History Mode.
    if (!_hb || _hb.timeline.length < MAX_TIMELINE_SEGS || _hb._reveal || !_hb.autoFollow || _hb._viewMode === 'history') return;
    var minX = _hb.viewOffset - _hb.width * 10 / Math.max(_hb.zoom, 0.1);
    var cutIdx = 0;
    for (var i = 0; i < _hb.timeline.length; i++) {
        var seg = _hb.timeline[i];
        var segEnd = seg.type === 'block' ? seg.x_end : (seg.x_end !== null ? seg.x_end : _hb.virtualX);
        if (segEnd < minX) {
            cutIdx = i;
        } else {
            break;
        }
    }
    if (cutIdx > 0) {
        _hb.timeline = _hb.timeline.slice(cutIdx);
        _hb._histMinReached = false;
    }
}

// Re-drop carried-forward (unconfirmed) leftover bricks onto the current live
// flatline right after a block, widening it to fit them. Reuses each brick's own
// object (color/size/txid/fee preserved): same mempool txs, moved to the new
// mempool segment with a staggered drop-in. Density mirrors live/history: ~10
// bricks per 5px column, skip a column once it hits the 35%-height cap.
function placeCarriedLeftovers(leftovers, staggerSecs) {
    var _hb = /** @type {HeartbeatState} */ (getState());
    if (!_hb || !leftovers || leftovers.length === 0) return;
    var seg = _hb.timeline[_hb.timeline.length - 1];
    if (!seg || seg.type !== 'flatline' || seg.x_end !== null) return;
    ensureSegMaps(seg);

    // Filter out any txids already placed on `seg` (genuine post-block arrivals)
    // so we never duplicate or lose them.
    var filtered = [];
    for (var fi = 0; fi < leftovers.length; fi++) {
        var lf = leftovers[fi];
        if (!lf || lf._removed) continue;
        if (_hb._removedTxids && lf.txid && _hb._removedTxids.has(lf.txid)) continue;
        if (lf.txid && seg._blipsByTxid.has(lf.txid)) continue;
        filtered.push(lf);
    }
    if (filtered.length === 0) return;

    // Drop-in sweep duration: the reveal sequencer passes the (rate-based) relay
    // duration so the bricks appear in step with the camera; the non-reveal path
    // uses 2.5s; 0 finalizes instantly (abort / new block).
    var stagger = staggerSecs !== undefined ? staggerSecs : 2.5;
    var TARGET_COL_H = 65;
    var maxStack = (_hb.height || 400) * 0.35;
    var softMaxStack = Math.min(maxStack, 160);
    var hardMaxStack = Math.min(maxStack, 185);
    // Preserve deterministic chronological left-to-right order across block carries:
    // unknown-time first sorted by txid, then ascending `(firstSeen, _orderSeq, txid)`
    // so same-second parent/child peel chains never invert when a block mines.
    var ordered = filtered.slice().sort(function(a, b) {
        var aKnown = (a.firstSeen || 0) > 0 ? 1 : 0;
        var bKnown = (b.firstSeen || 0) > 0 ? 1 : 0;
        if (aKnown !== bKnown) return aKnown - bKnown;
        if (aKnown === 1) {
            if (a.firstSeen !== b.firstSeen) return a.firstSeen - b.firstSeen;
            var aOrd = a._orderSeq || 0;
            var bOrd = b._orderSeq || 0;
            if (aOrd !== bOrd) return aOrd - bOrd;
        }
        var at = a.txid || '';
        var bt = b.txid || '';
        return at < bt ? -1 : (at > bt ? 1 : 0);
    });

    var activeOrdered = [];
    var carryHeights = new Float32Array(ordered.length);
    var totalBrickH = 0;
    for (var ti = 0; ti < ordered.length; ti++) {
        var oCheck = ordered[ti];
        if (!oCheck || oCheck._removed) continue;
        if (_hb._removedTxids && oCheck.txid && _hb._removedTxids.has(oCheck.txid)) continue;
        var bh0 = (oCheck.brickH || 6);
        carryHeights[activeOrdered.length] = bh0;
        activeOrdered.push(oCheck);
        totalBrickH += bh0;
    }
    if (activeOrdered.length === 0) return;
    var numCols = Math.max(1, Math.ceil(totalBrickH / TARGET_COL_H));
    var baseStartGx = Math.ceil(seg.x_start / 5) * 5;
    var usableCols = numCols;
    var usableSpan = usableCols * 5;
    var width = usableSpan;

    // If genuine post-block bricks ALREADY landed on `seg` during a slow block_details wait,
    // shift them right so they begin flush at `carryEndX + 5` (removing any dead empty
    // gap before them while preserving their relative spacing and never duplicating any tx).
    var carryEndX = baseStartGx + (usableCols - 1) * 5;
    var hasExistingPost = seg._blipsByTxid.size > 0;
    if (hasExistingPost) {
        var minPostGx = Infinity;
        var maxPostGx = -Infinity;
        for (var mi = 0; mi < seg.blips.length; mi++) {
            var mb = seg.blips[mi];
            if (!mb || mb._removed || mb.fadeStart > 0) continue;
            var mgx = mb.gridX !== undefined ? mb.gridX : mb.x;
            if (mgx < minPostGx) minPostGx = mgx;
            if (mgx > maxPostGx) maxPostGx = mgx;
        }
        var targetPostStart = carryEndX + 5;
        var shiftCols = isFinite(minPostGx)
            ? Math.ceil((targetPostStart - minPostGx) / 5) * 5
            : Math.ceil(width / 5) * 5;
        seg._colHeights = {};
        seg._colBlips = new Map();
        seg._maxColHeight = 0;
        seg._sortedByX = false;
        for (var ei = 0; ei < seg.blips.length; ei++) {
            var eb = seg.blips[ei];
            if (!eb || eb._removed) continue;
            eb.x = (eb.x || 0) + shiftCols;
            if (eb.fadeStart === 0) {
                eb.gridX = (eb.gridX !== undefined ? eb.gridX : eb.x) + shiftCols;
                eb.x = eb.gridX;
                var ecol = seg._colBlips.get(eb.gridX);
                if (!ecol) { ecol = []; seg._colBlips.set(eb.gridX, ecol); }
                ecol.push(eb);
                var esy = seg._colHeights[eb.gridX] || 0;
                eb.stackY = esy;
                eb.height = esy + (eb.brickH || 0);
                if (stagger > 0) {
                    var postWaveSpan = Math.max(0.4, stagger * 0.78);
                    var postJit = ((txidSkylineOffset(eb.txid || '') + 1) * 0.5) * 0.6;
                    eb.isDrop = true;
                    eb.timestamp = (Date.now() / 1000) + 0.35 + postWaveSpan + 0.15 + postJit;
                }
                seg._colHeights[eb.gridX] = eb.height;
                if (eb.height > seg._maxColHeight) seg._maxColHeight = eb.height;
            }
        }
        var shiftedMaxX = isFinite(maxPostGx) ? (maxPostGx + shiftCols + 5.01) : (carryEndX + 5.01);
        _hb.virtualX = Math.max(shiftedMaxX, carryEndX + 5.01);
    } else {
        // Set the geometry UP FRONT (before placing), matching the exact carried
        // backlog footprint so the first live column sits flush at `carryEndX + 5`.
        _hb.virtualX = Math.max(_hb.virtualX, carryEndX + 5.01);
    }
    // If an inspecting viewer (!autoFollow, e.g. zoomed way in at 34x on the live
    // mempool) was stranded in empty space past the new live head when mining +
    // flatline compression shrank the mempool, pull their viewOffset back to the
    // new live head while preserving their exact zoom & paused state. (Viewers
    // inspecting older history left of seg.x_start are never touched.)
    if (!_hb.autoFollow && !_hb._reveal && !_hb._suppressLiveVisuals && _hb.width > 0 && _hb.zoom > 0) {
        var visW = _hb.width / _hb.zoom;
        if (_hb.viewOffset > _hb.virtualX - visW * 0.25) {
            _hb.viewOffset = _hb.virtualX - _hb.width * HEAD_POSITION_FRAC / _hb.zoom;
        }
    }
    var now = Date.now() / 1000;

    if (_hb._carryRaf) { cancelAnimationFrame(_hb._carryRaf); _hb._carryRaf = null; }
    _hb._pendingCarry = null;
    _hb._pendingCarryByTxid = null;
    // Clear any stale pre-block projection fade transitions when re-laying leftovers
    // onto the fresh post-block flatline so carried bricks settle in their true color.
    _hb._nextBlockTransitions = null;
    var CARRY_CHUNK = 4000;
    seg._carryEndX = carryEndX;
    seg._snapshotTailX = undefined;
    var carryCols = planOrderedSkylineColumns(activeOrdered, carryHeights, activeOrdered.length, usableCols, softMaxStack);
    var plannedCarry = new Array(activeOrdered.length);
    for (var pi = 0; pi < activeOrdered.length; pi++) {
        plannedCarry[pi] = { src: activeOrdered[pi], col: carryCols[pi] };
    }

    var pendingCarryByTxid = new Map();
    for (var pci = 0; pci < plannedCarry.length; pci++) {
        var pcSrc = plannedCarry[pci].src;
        if (pcSrc && pcSrc.txid) pendingCarryByTxid.set(pcSrc.txid, pcSrc);
    }

    var i = 0;
    var placed = 0;
    var lastPlacedCol = 0;
    var carryRec = { seg: seg, items: plannedCarry, nextIdx: 0, flushAll: /** @type {(() => void) | null} */ (null) };
    _hb._pendingCarry = carryRec;
    _hb._pendingCarryByTxid = pendingCarryByTxid;
    var placeChunk = function(drainAll) {
        var s = getState();
        if (!s) return;
        var curSeg = carryRec.seg;
        var liveTl = (s._viewMode === 'history' && s._liveBackup) ? s._liveBackup.timeline : s.timeline;
        if (!curSeg || liveTl[liveTl.length - 1] !== curSeg || curSeg.x_end !== null) {
            s._carryRaf = null;
            if ((!curSeg || !curSeg._pendingForHash) && s._pendingCarry === carryRec) {
                s._pendingCarry = null;
                s._pendingCarryByTxid = null;
            }
            return;
        }
        ensureSegMaps(curSeg);
        var isDrainAll = drainAll === true;
        var chunkStartMs = (typeof performance !== 'undefined' && performance.now) ? performance.now() : Date.now();
        var baseBudget = (s.width && s.width < 640) ? 5 : 10;
        var lastDrawMs = (typeof s._lastDrawMs === 'number' && isFinite(s._lastDrawMs)) ? s._lastDrawMs : 0;
        var budgetMs = Math.max(2, Math.min(baseBudget, 14 - lastDrawMs));
        var end = isDrainAll ? plannedCarry.length : Math.min(i + CARRY_CHUNK, plannedCarry.length);
        var span = Math.max(1, usableSpan);
        var startGridX = Math.ceil(curSeg.x_start / 5) * 5;
        curSeg._carryEndX = startGridX + (usableCols - 1) * 5;
        var chunkDone = 0;
        for (; i < end; i++) {
            if (!isDrainAll && stagger > 0 && chunkDone > 0 && (chunkDone & 255) === 0) {
                var nowMs = (typeof performance !== 'undefined' && performance.now) ? performance.now() : Date.now();
                if (nowMs - chunkStartMs >= budgetMs) break;
            }
            chunkDone++;
            var item = plannedCarry[i];
            var src = item.src;
            if (src && src.txid && s._pendingCarryByTxid) {
                s._pendingCarryByTxid.delete(src.txid);
            }
            if (!src || src._removed) continue;
            if (s._removedTxids && src.txid && s._removedTxids.has(src.txid)) continue;
            if (src.txid && curSeg._blipsByTxid.has(src.txid)) continue;
            if (s._deferredDetails && src.txid && s._deferredDetails.has(src.txid)) {
                updateBlipMetadata(src, s._deferredDetails.get(src.txid));
                s._deferredDetails.delete(src.txid);
            }

            var brickH = src.brickH || 6;
            var colIdx = item.col < lastPlacedCol ? lastPlacedCol : item.col;
            var gx = startGridX + colIdx * 5;
            var stackY = curSeg._colHeights[gx] || 0;

            // `planOrderedSkylineColumns` already bounds column heights below `softMaxStack`.
            // Only if a deferred detail upgrade turns a brick past `hardMaxStack`, spill
            // strictly forward (+5px) — opening a fresh carry column when unobstructed —
            // and advance `lastPlacedCol` so chronological order is never inverted backward.
            if (stackY > 0 && stackY + brickH > hardMaxStack) {
                var nextCol = colIdx + 1;
                var nextGx = startGridX + nextCol * 5;
                if (nextCol >= usableCols && curSeg.x_end === null && !hasExistingPost) {
                    usableCols = nextCol + 1;
                    curSeg._carryEndX = startGridX + (usableCols - 1) * 5;
                    if (curSeg._carryEndX + 5.01 > s.virtualX) s.virtualX = curSeg._carryEndX + 5.01;
                }
                if (nextCol < usableCols) {
                    var nextH = curSeg._colHeights[nextGx] || 0;
                    if (nextH < stackY) {
                        colIdx = nextCol;
                        gx = nextGx;
                        stackY = nextH;
                    }
                }
            }
            lastPlacedCol = colIdx;

            src.x = gx;
            src.gridX = gx;
            src.stackY = stackY;
            src.height = brickH + stackY;
            src.fadeStart = 0;
            src.particles = null;
            src.absorbTargetX = undefined;
            src.absorbOriginX = undefined;
            src.isDrop = stagger > 0;
            if (stagger > 0) {
                var xFrac = Math.min(1, Math.max(0, (gx - curSeg.x_start) / span));
                // Match the camera's smoothstep glide with a gentle 0.35s lead-in and
                // wide per-brick + vertical feathering so bricks rain in smoothly instead
                // of bursting ahead of the camera on frame 0.
                var smoothX = xFrac * xFrac * (3 - 2 * xFrac);
                var waveFrac = xFrac * 0.55 + smoothX * 0.45;
                var rainJitter = ((txidSkylineOffset(src.txid) + 1) * 0.5) * 0.95;
                var stackDelay = stackY * 0.0042 + rainJitter;
                var waveSpan = Math.max(0.4, stagger * 0.78);
                src.timestamp = now + 0.35 + waveFrac * waveSpan + stackDelay;
            } else {
                src.timestamp = now;
            }

            registerBlipInSeg(curSeg, src);
            if (s._pinnedTxid && src.txid === s._pinnedTxid) {
                s._pinnedBlip = src;
            }
            placed++;
        }
        if (s._pendingCarry === carryRec) {
            s._pendingCarry.nextIdx = i;
        }
        if (i < plannedCarry.length) {
            s._carryRaf = requestAnimationFrame(function() { placeChunk(false); });
        } else {
            s._carryRaf = null;
            if (s._pendingCarry === carryRec) {
                s._pendingCarry = null;
                s._pendingCarryByTxid = null;
            }
            maybeClearRemovedTxids(s);
            if (s._pinnedTxid) {
                s._pinnedBlip = curSeg._blipsByTxid.get(s._pinnedTxid) || null;
            }
        }
    };
    carryRec.flushAll = function() {
        if (_hb._carryRaf) { cancelAnimationFrame(_hb._carryRaf); _hb._carryRaf = null; }
        placeChunk(true);
    };
    placeChunk(!!_hb._instantCarry);
}
// Exposed for the block-reveal sequencer (heartbeat-render.js), which re-lays the
// carried leftovers during the relay beat with a stagger matched to the camera follow.
window._hbPlaceCarried = placeCarriedLeftovers;

// Toggle LOD (density-column) rendering vs always-individual-bricks, for A/B
// testing look vs perf. Persists to localStorage so it survives reloads. Call
// from the console: window._hbToggleLod().
window._hbToggleLod = function() {
    var s = getState();
    if (!s) return;
    s._lodEnabled = !s._lodEnabled;
    try { localStorage.setItem('hb_lod', s._lodEnabled ? 'on' : 'off'); } catch (e) {}
    console.log('[heartbeat] transient density-bar LOD ' + (s._lodEnabled
        ? 'ENABLED (crisp macro-bricks still run when settled)'
        : 'DISABLED (crisp macro-bricks still run when settled)'));
    return s._lodEnabled;
};

// Toggle the cinematic block reveal on/off. Off = the instant flow (spike appears,
// harvest, mempool re-lays, no camera hijack; follow state respected). Persists to
// localStorage. Call from the console: window._hbToggleReveal().
// Fire the block cue by hand, for testing without waiting ~10 minutes for a block.
// Enable the sound with the speaker button FIRST: a console call is not a user gesture,
// so a context created here would start suspended and stay silent.
//
// To verify the hidden-tab path (the reason the cue is fired before the hidden branch in
// heartbeat-sse.js), schedule it and switch away:
//   setTimeout(window._hbPlayBlockCue, 5000)
window._hbPlayBlockCue = function() {
    playBlockCue();
};

window._hbPlayNotableCue = function() {
    playNotableCue(null, true);
};

// Tune the cue live, without a rebuild. Values are not persisted, so a reload restores
// the module defaults. Example:
//   window._hbSoundTune({ MASTER_GAIN: 0.8, CHIME_HZ: 330 })
//   window._hbPlayBlockCue()
window._hbSoundTune = function(overrides) {
    var r = tuneSound(overrides);
    if (r.unknown.length) console.warn('[heartbeat] unknown sound params (typo?):', r.unknown);
    console.log('[heartbeat] applied:', r.applied);
    return r.applied;
};

// Print the current tuning. Also prints a paste-ready _hbSoundTune(...) of just what you
// have changed, which is the thing to hand over when baking a session into the constants
// at the top of heartbeat-audio.js.
window._hbSoundValues = function() {
    var s = soundSettings();
    console.table(s.values);
    var keys = Object.keys(s.changed);
    if (keys.length === 0) {
        console.log('[heartbeat] all values are at their defaults');
    } else {
        console.log('[heartbeat] changed from defaults:\n_hbSoundTune(' +
            JSON.stringify(s.changed, null, 2) + ')');
    }
    return s.values;
};

window._hbSoundPreset = function(name) {
    var r = setSoundPreset(name);
    if (!r.ok) {
        console.warn('[heartbeat] unknown sound preset:', name, 'available:', r.available);
    } else {
        console.log('[heartbeat] auditioning sound preset:', r.preset);
    }
    return r;
};

// Block audio cue on/off, persisted in localStorage. Mirrors the speaker button in the
// control bar. Call from the console: window._hbToggleSound().
window._hbToggleSound = function() {
    var on = handleControlClick('sound');
    console.log('[heartbeat] block sound ' + (on ? 'ENABLED' : 'DISABLED'));
    return on;
};

window._hbToggleReveal = function() {
    var s = getState();
    if (!s) return;
    s._revealEnabled = !s._revealEnabled;
    try { localStorage.setItem('hb_reveal', s._revealEnabled ? 'on' : 'off'); } catch (e) {}
    console.log('[heartbeat] cinematic reveal ' + (s._revealEnabled ? 'ENABLED' : 'DISABLED (instant flow)'));
    return s._revealEnabled;
};

window.setHeartbeatLandmarks = function(json) {
    try {
        var parsed = JSON.parse(json);
        if (parsed && typeof parsed === 'object') {
            window._hbLandmarks = parsed;
        }
    } catch (e) {
        // ignore malformed landmark map
    }
};

window.updateHeartbeatLive = function(json) {
    var _hb = getState();
    if (!_hb) return;
    try {
        var data = JSON.parse(json);
        if (data.next_block_fee !== undefined) _hb.nextBlockFee = data.next_block_fee;
        if (data.mempool_mb !== undefined) _hb.mempoolMB = data.mempool_mb;
        // Don't update lastBlockTime from LiveStats: it resets the "Last block"
        // timer before the spike appears. lastBlockTime is set exclusively by
        // pushHeartbeatBlocks when the SSE block event arrives with complete data.
        if (data.hashrate_eh !== undefined) _hb.hashrateEH = data.hashrate_eh;
        if (data.mempool_min_fee !== undefined) _hb.mempoolMinFee = data.mempool_min_fee;
        if (data.difficulty !== undefined) _hb.difficulty = data.difficulty;
        if (data.block_height !== undefined) _hb.blockHeight = data.block_height;
    } catch (e) {
        // silently ignore malformed live JSON
    }
};

// Expose handleControlClick for HTML buttons
window.handleControlClick = handleControlClick;

window.destroyHeartbeat = function(expectedCanvas) {
    var _hb = getState();
    if (!_hb) return;
    if (expectedCanvas && _hb.canvas !== expectedCanvas) return;
    _hb._fetchGen = (_hb._fetchGen || 0) + 1;
    _hb._histFetchLeft = false;
    _hb._histFetchRight = false;
    _hb._histMinReached = false;
    _hb._histMaxReached = false;
    _hb._histTipHeight = 0;
    _hb._histFetchCooldownUntil = 0;
    stopZoomAnim();
    stopZoomHold();
    stopMomentum();
    if (_hb.rafId) cancelAnimationFrame(_hb.rafId);
    if (_hb._flashTimer) clearTimeout(_hb._flashTimer);
    if (_hb.resizeObs) _hb.resizeObs.disconnect();
    // Cancel the pending SSE reconnect timeout so it can't fire connectOwnFeed
    // after teardown (its closure's captured _hb stays truthy post-destroy).
    if (_hb._sseRetryTimer) { clearTimeout(_hb._sseRetryTimer); _hb._sseRetryTimer = null; }
    if (_hb._historyRaf) { cancelAnimationFrame(_hb._historyRaf); _hb._historyRaf = null; }
    if (_hb._carryRaf) { cancelAnimationFrame(_hb._carryRaf); _hb._carryRaf = null; }
    _hb._pendingCarry = null;
    _hb._pendingCarryByTxid = null;
    _hb._nextBlockTransitions = null;
    if (_hb._hiddenPendingBlocks) _hb._hiddenPendingBlocks.clear();
    if (_hb._sse) {
        try { _hb._sse.close(); } catch(e) {}
    }
    if (_hb.ws) {
        try { _hb.ws.close(); } catch(e) {}
    }
    if (_hb._listeners) {
        for (var i = 0; i < _hb._listeners.length; i++) {
            var l = _hb._listeners[i];
            l.target.removeEventListener(l.evt, l.fn, l.opts);
        }
    }
    window.removeEventListener('beforeunload', _hbBeforeUnload);
    document.removeEventListener('visibilitychange', _hbVisibilityChange);
    if (_hb._fullscreenHandler) {
        document.removeEventListener('fullscreenchange', _hb._fullscreenHandler);
        document.removeEventListener('webkitfullscreenchange', _hb._fullscreenHandler);
    }
    if (window._seenNotableTxids) window._seenNotableTxids.clear();
    detachAudioUnlock();
    releaseRenderPools();
    setState(null);
};

// Clean up on page unload (attached per initHeartbeat, removed in destroyHeartbeat)
function _hbBeforeUnload() {
    if (window.destroyHeartbeat) window.destroyHeartbeat();
}

// When tab regains focus, preserve existing timeline and resume live flow.
// If hidden for > 5 minutes, do a full reset instead of trying to reconcile
// stale timeline state (blocks bunched up, flatline position wrong).
// Replay a single block (from _blockQueue or a catch-up fetch) as a live block.
// Harvest ON so the mempool is carried forward (top-fee shatters into the spike,
// the rest re-lays on the new flatline): same as a live block, but INSTANT (this
// isn't processLiveBlock, so no cinematic reveal is armed). Without harvest the fee
// threshold is -Infinity and the WHOLE mempool shatters into the spike, leaving the
// new flatline empty: a block you were away for would wipe the mempool.
function replayQueuedBlock(qb) {
    var _hb = getState();
    if (_hb) _hb._harvestLive = true;
    /** @type {(blocksJson: string, isReplay?: boolean) => void} */ (window.pushHeartbeatBlocks)(JSON.stringify([{
        hash: qb.hash || null,
        height: qb.height,
        timestamp: qb.timestamp || Math.floor(Date.now() / 1000),
        observed_at: qb.observed_at || 0,
        tx_count: qb.tx_count || qb.confirmed_count || 0,
        total_fees: qb.total_fees || 0,
        size: qb.size || 0,
        weight: qb.weight || 0,
        miner: qb.miner || null
    }]), false);
}

// Replay blocks queued while the tab was hidden.
// Carries surviving bricks in memory across intermediate blocks (sized
// proportionally via historyFlatlineWidth) and runs placeCarriedLeftovers ONCE
// with stagger=0 (instant, settled, no rain-down after returning to a hidden tab).
// Optional `extraPreBlockTxs` carries pre-block txs buffered in `_hiddenTxMap`
// into the carried backlog instead of clamping them onto `gapStart`.
function catchUpBlocks(queued, extraPreBlockTxs) {
    var _hb = getState();
    if (!_hb || !queued || queued.length === 0) return 0;

    var maxH = 0;
    for (var hi = _hb.timeline.length - 1; hi >= 0; hi--) {
        if (_hb.timeline[hi].type === 'block') { maxH = /** @type {BlockSegment} */ (_hb.timeline[hi]).height; break; }
    }

    // Deduplicate by height keeping only the last queued entry per height so a
    // replaced orphan can never replay alongside its replacement.
    var byHeight = new Map();
    for (var qi = 0; qi < queued.length; qi++) {
        var candB = queued[qi];
        if (candB && candB.height && candB.height > maxH) {
            byHeight.set(candB.height, candB);
        }
    }
    var q = Array.from(byHeight.values()).sort(function(a, b) { return a.height - b.height; });
    if (q.length === 0) return 0;

    var hasExtra = Array.isArray(extraPreBlockTxs) && extraPreBlockTxs.length > 0;
    var carried = null;
    var newestTs = 0;
    _hb._instantCarry = true;
    try {
        for (var i = 0; i < q.length; i++) {
            var qb = q[i];
            if (i > 0) {
                var hasPendingSlot = false;
                if (qb.hash && _hb.timeline) {
                    for (var psi = _hb.timeline.length - 1; psi >= 0; psi--) {
                        if (_hb.timeline[psi].type === 'pending_block' && /** @type {PendingBlockSegment} */ (_hb.timeline[psi]).hash === qb.hash) {
                            hasPendingSlot = true;
                            break;
                        }
                    }
                }
                if (!hasPendingSlot) {
                    var prevWall = effectiveBlockWallTime(q[i - 1], Math.floor(Date.now() / 1000));
                    var curWall = effectiveBlockWallTime(qb, Math.floor(Date.now() / 1000));
                    var gapSecs = (prevWall > 0 && curWall >= prevWall)
                        ? (curWall - prevWall)
                        : Math.max(0, (qb.timestamp || 0) - (q[i - 1].timestamp || 0));
                    _hb.virtualX += historyFlatlineWidth(gapSecs);
                }
            }
            if (i < q.length - 1) {
                // Defer chunked placement on intermediate blocks; accumulate carried bricks in memory.
                _hb._deferCarryList = [];
                replayQueuedBlock(qb);
                var stepCarried = _hb._deferCarryList;
                _hb._deferCarryList = null;
                if (carried === null) {
                    carried = stepCarried;
                } else {
                    // Filter previously carried bricks against this intermediate block's exact inclusions.
                    var conf = (qb.hash && _hb._exactConfirmedByHash) ? _hb._exactConfirmedByHash.get(qb.hash) : null;
                    if (conf && conf.set && conf.set.size > 0) {
                        carried = carried.filter(function(b) { return b && !b._removed && (!b.txid || !conf.set.has(b.txid)); });
                    }
                    if (stepCarried && stepCarried.length > 0) {
                        carried = carried.concat(stepCarried);
                    }
                }
            } else if (carried !== null || hasExtra) {
                // Final block after deferred intermediate blocks (or with extra pre-block hidden txs):
                // filter against final block's exact inclusions, merge extra pre-block txs, and carry ONCE.
                var finalConf = (qb.hash && _hb._exactConfirmedByHash) ? _hb._exactConfirmedByHash.get(qb.hash) : null;
                if (carried !== null && finalConf && finalConf.set && finalConf.set.size > 0) {
                    carried = carried.filter(function(b) { return b && !b._removed && (!b.txid || !finalConf.set.has(b.txid)); });
                }
                _hb._deferCarryList = [];
                replayQueuedBlock(qb);
                var tailCarried = _hb._deferCarryList;
                _hb._deferCarryList = null;
                if (carried === null) carried = [];
                if (tailCarried && tailCarried.length > 0) {
                    carried = carried.concat(tailCarried);
                }
                if (hasExtra) {
                    var seenIds = new Set();
                    for (var si = 0; si < carried.length; si++) {
                        if (carried[si] && carried[si].txid) seenIds.add(carried[si].txid);
                    }
                    var nowSec = Date.now() / 1000;
                    for (var ei = 0; ei < extraPreBlockTxs.length; ei++) {
                        var etx = extraPreBlockTxs[ei];
                        if (!etx || !etx.txid || seenIds.has(etx.txid)) continue;
                        if (_hb._removedTxids && _hb._removedTxids.has(etx.txid)) continue;
                        seenIds.add(etx.txid);
                        var eBlip = buildBlip(etx, 0, 0, 0, nowSec, false);
                        carried.push(eBlip);
                        if (eBlip.notableType && window._notableFeed) {
                            window._notableFeed(etx);
                        }
                    }
                }
                if (carried.length > 0) {
                    placeCarriedLeftovers(carried, 0);
                }
            } else {
                replayQueuedBlock(qb);
            }
            // Prefer node observation time over miner header timestamp for timeline
            // partitioning, since Bitcoin consensus allows block timestamps up to
            // +2h in the future (e.g. SpiderPool stamping #977,544 +4m44s ahead).
            var qbObs = (qb.observed_at && qb.observed_at > 0)
                ? qb.observed_at
                : Math.min(qb.timestamp || 0, Math.floor(Date.now() / 1000));
            newestTs = qbObs || newestTs;
        }
    } finally {
        _hb._instantCarry = false;
    }
    return newestTs;
}

window._hbDrainBlockQueue = function() {
    var _hb = getState();
    if (!_hb || document.hidden) return;
    if (!_hb._blockQueue || _hb._blockQueue.length === 0) return;
    var queued = _hb._blockQueue.slice();
    _hb._blockQueue = [];
    catchUpBlocks(queued);
};

// Recover the timeline smoothly after a hidden-tab or rAF stall without ever
// wiping state or resetting an inspecting viewer's camera or pinned tx.
// The Rust/WASM v2 client handles stream resync automatically.
function recoverTimeline(gapSecs) {
    var _hb = getState();
    if (!_hb) return;
    withLiveTimeline(_hb, function() {
        _recoverTimelineInner(_hb, gapSecs);
    });
}

function _recoverTimelineInner(_hb, gapSecs) {
    var now = Date.now() / 1000;

    // Finalize any in-progress reveal; if the viewer was following LIVE, restore
    // their entry zoom and snap cleanly back to the live head rather than leaving
    // them stranded zoomed in on an old block spike.
    if (_hb._reveal && window._hbEndReveal) window._hbEndReveal(true);

    // If a staged resync or chunked post-block carry paused mid-fill while the
    // screen/tab was idle and no newer block supersedes it, drain the remaining
    // columns now so waking up never leaves a half-filled blue cliff + empty void.
    if (_hb._pendingSnapshot && typeof _hb._pendingSnapshot.flushAll === 'function') {
        _hb._pendingSnapshot.flushAll();
    }
    if (_hb._pendingCarry && typeof _hb._pendingCarry.flushAll === 'function') {
        _hb._pendingCarry.flushAll();
    }

    var queuedBlocks = (_hb._blockQueue || []).slice();
    _hb._blockQueue = [];

    // Check whether any queued block is actually newer than our current timeline tip.
    var maxH = 0;
    for (var hi = _hb.timeline.length - 1; hi >= 0; hi--) {
        if (_hb.timeline[hi].type === 'block') { maxH = /** @type {BlockSegment} */ (_hb.timeline[hi]).height; break; }
    }
    var newQueued = queuedBlocks.filter(function(b) { return b && b.height && b.height > maxH; });

    var countBufferedHidden = function() {
        return (_hb._hiddenTxMap ? _hb._hiddenTxMap.size : 0)
            + (_hb._pendingAdds ? _hb._pendingAdds.size : 0)
            + (_hb._txBatchQueue ? _hb._txBatchQueue.size : 0);
    };

    var flushHiddenPendingSlots = function() {
        if (!_hb._hiddenPendingBlocks || _hb._hiddenPendingBlocks.size === 0) return;
        var unresolved = [];
        _hb._hiddenPendingBlocks.forEach(function(pb) {
            if (pb && pb.hash) unresolved.push(pb);
        });
        _hb._hiddenPendingBlocks.clear();
        unresolved.sort(function(a, b) { return (a.observed_at || 0) - (b.observed_at || 0); });
        for (var upi = 0; upi < unresolved.length; upi++) {
            reservePendingBlockSlot(_hb, unresolved[upi].hash, unresolved[upi].observed_at);
        }
    };

    var computeCompactGapAnchor = function() {
        var curTail = _hb.timeline && _hb.timeline.length > 0 ? _hb.timeline[_hb.timeline.length - 1] : null;
        if (!curTail || curTail.type !== 'flatline' || curTail.x_end !== null) {
            return { anchor: _hb.virtualX, minSafeX: _hb.virtualX };
        }
        var minTailGx = Math.ceil(curTail.x_start / 5) * 5;
        var lastGx = -1;
        if (curTail._colHeights) {
            for (var ck in curTail._colHeights) {
                if (curTail._colHeights[ck] > 0) {
                    var gxN = Number(ck);
                    if (gxN >= minTailGx && gxN > lastGx) lastGx = gxN;
                }
            }
        }
        if (typeof curTail._carryEndX === 'number' && curTail._carryEndX > lastGx) {
            lastGx = curTail._carryEndX;
        }
        if (typeof curTail._snapshotEndX === 'number' && curTail._snapshotEndX > lastGx) {
            lastGx = curTail._snapshotEndX;
        }
        // Never shrink virtualX while an async chunked snapshot or carry is still
        // laying planned columns onto curTail (otherwise remaining chunks land
        // to the right of the green live dot!).
        var hasInFlightFill = (_hb._pendingSnapshot && _hb._pendingSnapshot.seg === curTail)
            || (_hb._pendingCarry && _hb._pendingCarry.seg === curTail);
        var minSafeX = lastGx >= minTailGx ? (lastGx + 5) : curTail.x_start;
        if (hasInFlightFill) {
            var preserved = Math.max(_hb.virtualX, minSafeX);
            return { anchor: preserved, minSafeX: preserved };
        }
        // If trailing empty void already exists past the rightmost brick, backfill it
        // instead of carving a second empty desert past virtualX, and clamp any stale
        // `_snapshotTailX` past evicted right-edge bricks so gap drain & live flush stay aligned.
        if (lastGx >= minTailGx && (_hb.virtualX - lastGx) > 25) {
            if (typeof curTail._snapshotTailX === 'number' && curTail._snapshotTailX > lastGx) {
                curTail._snapshotTailX = lastGx;
            }
            return { anchor: lastGx + 5, minSafeX: minSafeX };
        }
        return { anchor: Math.max(_hb.virtualX, minSafeX), minSafeX: minSafeX };
    };

    if (newQueued.length > 0) {
        // Partition _hiddenTxMap BEFORE calling catchUpBlocks:
        // - pre-block txs (first_seen > 0 && first_seen < newestQueuedTs) are dropped if
        //   confirmed in any queued block and otherwise merged into the carried backlog;
        // - post-block txs (first_seen >= newestQueuedTs) stay in _hiddenTxMap for
        //   drainHiddenTxsAcrossGap across the post-block elapsed span.
        var newestQueuedTs = 0;
        var queuedConfirmedSets = [];
        for (var qi = 0; qi < newQueued.length; qi++) {
            var qb = newQueued[qi];
            var qbWall = (qb.observed_at && qb.observed_at > 0)
                ? qb.observed_at
                : Math.min(qb.timestamp || 0, Math.floor(now));
            if (qbWall > newestQueuedTs) newestQueuedTs = qbWall;
            if (qb.hash && _hb._exactConfirmedByHash && _hb._exactConfirmedByHash.has(qb.hash)) {
                var cEnt = _hb._exactConfirmedByHash.get(qb.hash);
                if (cEnt && cEnt.set && cEnt.set.size > 0) queuedConfirmedSets.push(cEnt.set);
            }
        }
        var preBlockHidden = [];
        if (newestQueuedTs > 0) {
            var collectPreBlock = function(map, isPendingEntry) {
                if (!map || map.size === 0) return;
                var toDelete = [];
                map.forEach(function(val, htxid) {
                    var htx = isPendingEntry ? (val && val.tx) : val;
                    if (htx && htx.first_seen > 0 && htx.first_seen < newestQueuedTs) {
                        toDelete.push(htxid);
                        if (_hb._removedTxids && _hb._removedTxids.has(htxid)) return;
                        for (var cs = 0; cs < queuedConfirmedSets.length; cs++) {
                            if (queuedConfirmedSets[cs].has(htxid)) return;
                        }
                        preBlockHidden.push(htx);
                    }
                });
                for (var di = 0; di < toDelete.length; di++) {
                    map.delete(toDelete[di]);
                }
            };
            collectPreBlock(_hb._txBatchQueue, false);
            collectPreBlock(_hb._pendingAdds, true);
            collectPreBlock(_hb._hiddenTxMap, false);
        }

        // Replay hidden blocks FIRST so all pre-block bricks (including pre-block
        // hidden arrivals) carry cleanly onto the post-block flatline, then advance
        // only by real elapsed time since the newest block (or volume width if
        // many txs arrived) and map timestamps over the ACTUAL post-block window.
        var newestBlockTs = catchUpBlocks(newQueued, preBlockHidden);
        var gapInfo = computeCompactGapAnchor();
        var gapStart = gapInfo.anchor;
        var actualPostElapsed = newestBlockTs > 0 ? Math.max(0, now - newestBlockTs) : Math.max(0, gapSecs);
        var postBuffered = countBufferedHidden();
        var postSpanPx;
        if (postBuffered > 0) {
            var postVolPx = Math.max(15, Math.ceil(postBuffered / 12) * 5);
            var postTimePx = Math.min(actualPostElapsed, 300) * (FLATLINE_PX_PER_SEC * 0.48);
            postSpanPx = Math.max(postVolPx, Math.min(postTimePx, Math.max(postVolPx * 1.25, 45)));
        } else {
            postSpanPx = Math.min(actualPostElapsed, 15) * (FLATLINE_PX_PER_SEC * 0.20);
        }
        if (postSpanPx > 0) {
            _hb.virtualX = Math.max(gapInfo.minSafeX, gapStart + postSpanPx);
        }
        var winStart = newestBlockTs > 0 ? newestBlockTs : (now - actualPostElapsed);
        drainHiddenTxsAcrossGap(gapStart, Math.max(gapStart, _hb.virtualX - 5), winStart, now);
        flushHiddenPendingSlots();
    } else {
        // No blocks while away: size the hidden recovery span to match snapshot/live
        // ~65 px/col (2.4 px/s) density so waking a background tab flows seamlessly
        // into both the snapshot behind it and live streaming ahead of it.
        var gapInfoNoBlk = computeCompactGapAnchor();
        var gapStartNoBlk = gapInfoNoBlk.anchor;
        var actualGap = gapSecs > 0 ? gapSecs : 0;
        var noBlkBuffered = countBufferedHidden();
        var spanPx;
        if (noBlkBuffered > 0) {
            var volPx = Math.max(15, Math.ceil(noBlkBuffered / 12) * 5);
            var timePx = Math.min(actualGap, 300) * (FLATLINE_PX_PER_SEC * 0.48);
            spanPx = Math.max(volPx, Math.min(timePx, Math.max(volPx * 1.25, 45)));
        } else {
            spanPx = Math.min(actualGap, 15) * (FLATLINE_PX_PER_SEC * 0.20);
        }
        if (spanPx > 0) {
            _hb.virtualX = Math.max(gapInfoNoBlk.minSafeX, gapStartNoBlk + spanPx);
        }
        drainHiddenTxsAcrossGap(gapStartNoBlk, Math.max(gapStartNoBlk, _hb.virtualX - 5), now - actualGap, now);
        flushHiddenPendingSlots();
    }

    if (!_hb._suppressLiveVisuals && _hb.autoFollow && !_hb._pinnedTxid && _hb.width > 0 && _hb.zoom > 0) {
        _hb.viewOffset = _hb.virtualX - (_hb.width * HEAD_POSITION_FRAC) / _hb.zoom;
    }

    _hb.lastFrameTime = now;
}
window._hbRecoverTimeline = function(gapSecs) { recoverTimeline(gapSecs); };

// ── Bidirectional Infinite Historical Block Lazy-Loading ──────────────────

var MAX_TIMELINE_SEGS = 12000;

export function getTimelineBlockBounds(timeline) {
    var minH = -1, minIdx = -1, maxH = -1, maxIdx = -1;
    if (!timeline || timeline.length === 0) {
        return { minH: minH, minIdx: minIdx, maxH: maxH, maxIdx: maxIdx };
    }
    for (var i = 0; i < timeline.length; i++) {
        if (timeline[i].type === 'block') {
            minH = timeline[i].height;
            minIdx = i;
            break;
        }
    }
    for (var j = timeline.length - 1; j >= 0; j--) {
        if (timeline[j].type === 'block') {
            maxH = timeline[j].height;
            maxIdx = j;
            break;
        }
    }
    return { minH: minH, minIdx: minIdx, maxH: maxH, maxIdx: maxIdx };
}

export function trimFarHistoricalSegments(_hb, viewLeft, viewRight) {
    if (!_hb || !_hb.timeline || _hb.timeline.length <= MAX_TIMELINE_SEGS || _hb._reveal) return;
    var tl = _hb.timeline;
    var excess = tl.length - MAX_TIMELINE_SEGS;
    var viewSpan = Math.max(100, isFinite(viewRight - viewLeft) ? (viewRight - viewLeft) : 1200);
    var farDist = 3 * viewSpan;
    var leftCutLimit = viewLeft - farDist;
    var rightCutLimit = viewRight + farDist;

    // Never touch the live open flatline (or pending_block) at the right end in 'live' mode.
    var canTrimRight = (_hb._viewMode === 'history');
    var rightEdge = tl[tl.length - 1].x_end !== null ? tl[tl.length - 1].x_end : _hb.virtualX;
    var leftDist = viewLeft - tl[0].x_start;
    var rightDist = rightEdge - viewRight;
    var rightFirst = canTrimRight && rightDist > leftDist;

    var trimLeft = function(cutLimit) {
        if (excess <= 0) return;
        var cut = 0;
        var maxCut = Math.min(excess, Math.max(0, _hb.timeline.length - 4));
        while (cut < maxCut) {
            var seg = _hb.timeline[cut];
            if (seg.x_end === null || seg.type === 'pending_block' || seg._pendingForHash) break;
            if (seg.x_end < cutLimit) cut++;
            else break;
        }
        if (cut > 0) {
            _hb.timeline = _hb.timeline.slice(cut);
            excess -= cut;
            _hb._histMinReached = false;
            if (_hb._viewMode === 'history' && _hb._historyMeta) {
                var bL = getTimelineBlockBounds(_hb.timeline);
                if (bL.minIdx >= 0) _hb._historyMeta.from_height = bL.minH;
            }
        }
    };

    var trimRight = function(cutLimit) {
        if (!canTrimRight || excess <= 0) return;
        var cut = 0;
        var maxCut = Math.min(excess, Math.max(0, _hb.timeline.length - 4));
        while (cut < maxCut) {
            var seg = _hb.timeline[_hb.timeline.length - 1 - cut];
            if (seg.x_end === null || seg.type === 'pending_block') break;
            if (seg.x_start > cutLimit) cut++;
            else break;
        }
        if (cut > 0) {
            var newLen = _hb.timeline.length - cut;
            // Keep history right edge ending on a block segment so subsequent appends stay alternating
            if (newLen > 1 && _hb.timeline[newLen - 1].type === 'flatline') {
                newLen -= 1;
                cut += 1;
            }
            _hb.timeline = _hb.timeline.slice(0, newLen);
            excess -= cut;
            _hb._histMaxReached = false;
            var newLast = _hb.timeline[_hb.timeline.length - 1];
            if (newLast && newLast.x_end !== null) _hb.virtualX = newLast.x_end;
            if (_hb._viewMode === 'history' && _hb._historyMeta) {
                var bR = getTimelineBlockBounds(_hb.timeline);
                if (bR.maxIdx >= 0) _hb._historyMeta.to_height = bR.maxH;
            }
        }
    };

    if (rightFirst) {
        trimRight(rightCutLimit);
        trimLeft(leftCutLimit);
        if (canTrimRight && excess > 0) {
            trimRight(viewRight);
            trimLeft(viewLeft);
        }
    } else {
        trimLeft(leftCutLimit);
        trimRight(rightCutLimit);
        if (canTrimRight && excess > 0) {
            trimLeft(viewLeft);
            trimRight(viewRight);
        }
    }
}

// Pick the confirmed block segment closest to the viewport center so
// scroll-promoted History Mode banners always target a block on screen.
function findViewportCenterBlock(_hb) {
    var tl = _hb && _hb.timeline;
    if (!tl || tl.length === 0) return null;
    var viewMid = (_hb.viewOffset || 0) + ((_hb.width || 800) * 0.5) / Math.max(_hb.zoom || 1, 0.01);
    var lo = 0, hi = tl.length - 1;
    while (lo < hi) {
        var mid = (lo + hi) >> 1;
        var segEnd = tl[mid].x_end !== null ? tl[mid].x_end : _hb.virtualX;
        if (segEnd < viewMid) lo = mid + 1;
        else hi = mid;
    }
    var best = null;
    var bestDist = Infinity;
    for (var k = Math.max(0, lo - 6); k <= Math.min(tl.length - 1, lo + 6); k++) {
        var s = tl[k];
        if (!s || s.type !== 'block') continue;
        var cx = (s.x_start + s.x_end) * 0.5;
        var d = Math.abs(cx - viewMid);
        if (d < bestDist) {
            bestDist = d;
            best = s;
        }
    }
    return best;
}

// Seamlessly transition from LIVE into sliding-window History Mode in place when
// the viewer scrolls past the 12,000-segment (~6,000-block) LIVE window. Keeps
// exact virtual coordinates, zoom, and viewOffset (zero camera jump), parks a
// compact live tail backup so SSE updates stay live, and lets trimRight keep
// memory bounded all the way back to Genesis #0.
function promoteLiveToHistoryInPlace(_hb, bounds) {
    if (!_hb || _hb._viewMode === 'history' || _hb._reveal) return false;
    if (!bounds || bounds.maxIdx < 0) return false;
    var tl = _hb.timeline;
    if (!tl || tl.length === 0) return false;

    // Keep a compact tail (~150 recent blocks + active live/pending flatlines) in
    // _liveBackup so Return to LIVE stays instant without retaining 12k segments.
    var liveSliceStart = Math.max(0, tl.length - 304);
    if (liveSliceStart > 0 && tl[liveSliceStart] && tl[liveSliceStart].type === 'block'
        && tl[liveSliceStart - 1] && tl[liveSliceStart - 1].type === 'flatline') {
        liveSliceStart -= 1;
    }
    var liveTail = tl.slice(liveSliceStart);
    _hb._liveBackup = {
        timeline: liveTail,
        virtualX: _hb.virtualX,
        viewOffset: _hb.viewOffset,
        zoom: _hb.zoom || 1.6,
        autoFollow: false,
        paused: _hb.paused,
        viewOffsetY: _hb.viewOffsetY || 0,
        enteredAt: Date.now() / 1000,
        needsMirrorResync: false
    };

    // Strip the open live flatline / pending slots from the far-right end so the
    // History Mode timeline ends cleanly on a confirmed block segment.
    _hb.timeline = tl.slice(0, bounds.maxIdx + 1);
    var lastBlk = _hb.timeline[_hb.timeline.length - 1];
    if (lastBlk && lastBlk.x_end !== null) {
        _hb.virtualX = lastBlk.x_end;
    }

    var tipH = Math.max(_hb._histTipHeight || 0, bounds.maxH || 0);
    _hb._histTipHeight = tipH;
    _hb._histMinReached = bounds.minH <= 0;
    _hb._histMaxReached = tipH > 0 && bounds.maxH >= tipH;
    _hb._histPanRightPx = 0;
    _hb._viewMode = 'history';
    _hb.autoFollow = false;
    _hb.hoveredPendingBlock = null;
    _hb.hoveredBlip = null;
    _hb._announcement = null;

    var centerBlk = findViewportCenterBlock(_hb);
    _hb._historyMeta = {
        target_height: centerBlk ? centerBlk.height : bounds.minH,
        target_hash: centerBlk ? (centerBlk.hash || null) : null,
        tip_height: tipH > 0 ? tipH : null,
        from_height: bounds.minH,
        to_height: bounds.maxH,
        scroll_promoted: true
    };
    return true;
}

// Prepend older historical blocks leftward (into negative virtual X as needed)
// without mutating any existing segment, blip, virtualX, or camera viewOffset.
// Works in both 'live' and 'history' modes; in 'live' mode, crossing the
// MAX_TIMELINE_SEGS (~6,000-block) cap promotes seamlessly into History Mode so
// leftward scrolling continues smoothly all the way back to Genesis #0.
export function prependHistoricalBlocks(_hb, blocks) {
    if (!_hb || !_hb.timeline || _hb.timeline.length === 0) return 0;
    if (!Array.isArray(blocks) || blocks.length === 0) {
        _hb._histMinReached = true;
        return 0;
    }

    var bounds = getTimelineBlockBounds(_hb.timeline);
    var currentMinH = bounds.minIdx >= 0 ? bounds.minH : Infinity;

    var filtered = blocks.filter(function(b) {
        return b && typeof b.height === 'number' && isFinite(b.height) && b.height >= 0 && b.height < currentMinH;
    }).sort(function(a, b) { return a.height - b.height; });

    var dedup = [];
    for (var di = 0; di < filtered.length; di++) {
        if (dedup.length === 0 || filtered[di].height !== dedup[dedup.length - 1].height) {
            dedup.push(filtered[di]);
        }
    }
    filtered = dedup;
    if (filtered.length === 0) {
        _hb._histMinReached = true;
        return 0;
    }

    var firstSeg = _hb.timeline[0];
    var cappedLive = false;
    var promotedToHistory = false;
    if (_hb._viewMode !== 'history') {
        var extraLeadFlat = (firstSeg.type === 'block' && firstSeg.height > 0) ? 1 : 0;
        var headroom = Math.floor((MAX_TIMELINE_SEGS - _hb.timeline.length - extraLeadFlat) / 2);
        if (headroom < filtered.length) {
            if (promoteLiveToHistoryInPlace(_hb, bounds)) {
                promotedToHistory = true;
            } else {
                if (headroom <= 0) {
                    _hb._histMinReached = true;
                    return 0;
                }
                filtered = filtered.slice(-headroom);
                cappedLive = true;
            }
        }
    }

    var cursor = _hb.timeline[0].x_start;
    var prefixRev = [];

    // If the leftmost segment is a block without a preceding flatline (and not genesis),
    // insert its preceding flatline ending at cursor before prepending older blocks.
    var newestPre = filtered[filtered.length - 1];
    var backfilledHeight = -1;
    /** @type {number | null} */
    var backfilledInter = null;
    if (firstSeg.type === 'block' && firstSeg.height > 0) {
        var firstRawInter = resolveInterBlockSeconds(firstSeg);
        if (firstRawInter === null && firstSeg.timestamp && newestPre.timestamp && newestPre.height === firstSeg.height - 1) {
            firstRawInter = firstSeg.timestamp - newestPre.timestamp;
            backfilledHeight = firstSeg.height;
            backfilledInter = firstRawInter;
            // Upgrade the previously gray boundary block now that its predecessor arrived.
            var upgradedFirst = createBlockSegment(
                Object.assign({}, firstSeg, { inter_block_seconds: firstRawInter }),
                firstSeg.x_start
            );
            firstSeg.inter_block_seconds = firstRawInter;
            firstSeg.points = upgradedFirst.points;
            firstSeg._minY = upgradedFirst._minY;
            firstSeg._minYIdx = upgradedFirst._minYIdx;
            firstSeg._maxY = upgradedFirst._maxY;
            firstSeg._maxYIdx = upgradedFirst._maxYIdx;
            firstSeg.color = upgradedFirst.color;
        }
        var firstFlatW = historyFlatlineWidth(firstRawInter);
        var firstFlat = createFlatlineSegment(cursor - firstFlatW, cursor);
        firstFlat.inter_block_seconds = firstRawInter;
        firstFlat.color = firstRawInter === null ? UNKNOWN_INTERVAL_COLOR : waitColor(Math.max(0, firstRawInter));
        firstFlat._compressed = true;
        cursor = firstFlat.x_start;
        prefixRev.push(firstFlat);
    } else if (bounds.minIdx >= 0) {
        // Leftmost segment is a flatline preceding `bounds.minIdx`: if that boundary
        // block arrived from a snapshot with unknown interval (`inter_block_seconds === null`),
        // backfill both the block and its preceding flatline now that `height - 1` arrived.
        var minBlk = _hb.timeline[bounds.minIdx];
        if (minBlk && minBlk.type === 'block' && resolveInterBlockSeconds(minBlk) === null
            && minBlk.timestamp && newestPre.timestamp && newestPre.height === minBlk.height - 1) {
            var filledInter = minBlk.timestamp - newestPre.timestamp;
            backfilledHeight = minBlk.height;
            backfilledInter = filledInter;
            var upgradedMin = createBlockSegment(
                Object.assign({}, minBlk, { inter_block_seconds: filledInter }),
                minBlk.x_start
            );
            minBlk.inter_block_seconds = filledInter;
            minBlk.points = upgradedMin.points;
            minBlk._minY = upgradedMin._minY;
            minBlk._minYIdx = upgradedMin._minYIdx;
            minBlk._maxY = upgradedMin._maxY;
            minBlk._maxYIdx = upgradedMin._maxYIdx;
            minBlk.color = upgradedMin.color;
            if (bounds.minIdx > 0 && _hb.timeline[bounds.minIdx - 1].type === 'flatline') {
                var leadFlat = _hb.timeline[bounds.minIdx - 1];
                leadFlat.inter_block_seconds = filledInter;
                leadFlat.color = waitColor(Math.max(0, filledInter));
            }
        }
    }

    var blockSpan = 51 * POINT_WIDTH;
    var normalizedPre = new Array(filtered.length);
    for (var i = filtered.length - 1; i >= 0; i--) {
        var b = filtered[i];
        var rawInter = resolveInterBlockSeconds(b);
        if (rawInter === null && i > 0 && b.timestamp && filtered[i - 1].timestamp && b.height === filtered[i - 1].height + 1) {
            rawInter = b.timestamp - filtered[i - 1].timestamp;
        }
        var blkInput = rawInter !== b.inter_block_seconds
            ? Object.assign({}, b, { inter_block_seconds: rawInter })
            : b;
        normalizedPre[i] = blkInput;
        var blkSeg = createBlockSegment(blkInput, cursor - blockSpan);
        if (blkSeg.x_end !== cursor) {
            var actualW = blkSeg.x_end - blkSeg.x_start;
            blkSeg.x_start = cursor - actualW;
            blkSeg.x_end = cursor;
        }
        cursor = blkSeg.x_start;
        prefixRev.push(blkSeg);

        if (b.height > 0) {
            var flatW = historyFlatlineWidth(rawInter);
            var flat = createFlatlineSegment(cursor - flatW, cursor);
            flat.inter_block_seconds = rawInter;
            flat.color = rawInter === null ? UNKNOWN_INTERVAL_COLOR : waitColor(Math.max(0, rawInter));
            flat._compressed = true;
            cursor = flat.x_start;
            prefixRev.push(flat);
        }
    }

    prefixRev.reverse();
    _hb.timeline = prefixRev.concat(_hb.timeline);

    // Keep LIVE `_hb.recentBlocks` (24h Rhythm Strip + Heart Rate) and
    // `_hb.lastBlockTime` populated when prepending recent blocks into LIVE mode
    // (never pollute LIVE vitals when scrolling deep History mode).
    if (_hb._viewMode !== 'history') {
        var byHeight = new Map();
        var existingRecent = Array.isArray(_hb.recentBlocks) ? _hb.recentBlocks : [];
        for (var ri = 0; ri < existingRecent.length; ri++) {
            var eb = existingRecent[ri];
            if (eb && typeof eb.height === 'number') byHeight.set(eb.height, eb);
        }
        if (backfilledHeight >= 0 && backfilledInter !== null && byHeight.has(backfilledHeight)) {
            var bfEntry = byHeight.get(backfilledHeight);
            if (bfEntry && resolveInterBlockSeconds(bfEntry) === null) {
                bfEntry.inter_block_seconds = backfilledInter;
            }
        }
        for (var fi = 0; fi < normalizedPre.length; fi++) {
            var fb = normalizedPre[fi];
            if (fb && typeof fb.height === 'number' && !byHeight.has(fb.height)) {
                byHeight.set(fb.height, fb);
            }
        }
        var mergedRecent = Array.from(byHeight.values()).sort(function(a, b) {
            return a.height - b.height;
        });
        if (mergedRecent.length > RETARGET_PERIOD) {
            mergedRecent = mergedRecent.slice(mergedRecent.length - RETARGET_PERIOD);
        }
        _hb.recentBlocks = mergedRecent;

        if (newestPre) {
            if (!(_hb.blockHeight > 0) || newestPre.height > _hb.blockHeight) {
                _hb.blockHeight = newestPre.height;
            }
            if (!(_hb.lastBlockTime > 0)) {
                var wallTs = effectiveBlockWallTime(newestPre, Date.now() / 1000);
                if (wallTs > 0) _hb.lastBlockTime = wallTs;
            }
        }
    }

    if (filtered[0].height === 0 || cappedLive) {
        _hb._histMinReached = true;
    }

    if (_hb.timeline.length > MAX_TIMELINE_SEGS) {
        var vLeft = _hb.viewOffset || 0;
        var vRight = vLeft + (_hb.width || 1200) / Math.max(_hb.zoom || 1, 0.01);
        trimFarHistoricalSegments(_hb, vLeft, vRight);
    }

    if (_hb._viewMode === 'history' && _hb._historyMeta) {
        var postBounds = getTimelineBlockBounds(_hb.timeline);
        if (postBounds.minIdx >= 0) _hb._historyMeta.from_height = postBounds.minH;
        if (postBounds.maxIdx >= 0) _hb._historyMeta.to_height = postBounds.maxH;
        if (_hb._historyMeta.scroll_promoted) {
            var cBlk = findViewportCenterBlock(_hb);
            if (cBlk) {
                _hb._historyMeta.target_height = cBlk.height;
                _hb._historyMeta.target_hash = cBlk.hash || null;
            }
        }
        if (typeof window.__hbHistoryModeChange === 'function') {
            window.__hbHistoryModeChange(JSON.stringify(_hb._historyMeta));
        }
    }
    if (promotedToHistory && _hb._syncControls) {
        _hb._syncControls();
    }

    return filtered.length;
}

// Append newer historical blocks rightward ('history' mode ONLY).
export function appendHistoricalBlocks(_hb, blocks) {
    if (!_hb || _hb._viewMode !== 'history' || !_hb.timeline || _hb.timeline.length === 0) return 0;
    if (!Array.isArray(blocks) || blocks.length === 0) {
        _hb._histMaxReached = true;
        return 0;
    }

    var bounds = getTimelineBlockBounds(_hb.timeline);
    var currentMaxH = bounds.maxIdx >= 0 ? bounds.maxH : -1;

    var filtered = blocks.filter(function(b) {
        return b && typeof b.height === 'number' && isFinite(b.height) && b.height > currentMaxH;
    }).sort(function(a, b) { return a.height - b.height; });

    var dedup = [];
    for (var di = 0; di < filtered.length; di++) {
        if (dedup.length === 0 || filtered[di].height !== dedup[dedup.length - 1].height) {
            dedup.push(filtered[di]);
        }
    }
    filtered = dedup;
    if (filtered.length === 0) {
        _hb._histMaxReached = true;
        return 0;
    }

    var lastSeg = _hb.timeline[_hb.timeline.length - 1];
    var cursor = lastSeg.x_end !== null ? lastSeg.x_end : _hb.virtualX;
    var prevBlk = bounds.maxIdx >= 0 ? _hb.timeline[bounds.maxIdx] : null;

    for (var i = 0; i < filtered.length; i++) {
        var b = filtered[i];
        var rawInter = resolveInterBlockSeconds(b);
        if (rawInter === null && b.timestamp && prevBlk && prevBlk.timestamp && b.height === prevBlk.height + 1) {
            rawInter = b.timestamp - prevBlk.timestamp;
        }
        var flatW = historyFlatlineWidth(rawInter);
        var flat = createFlatlineSegment(cursor, cursor + flatW);
        flat.inter_block_seconds = rawInter;
        flat.color = rawInter === null ? UNKNOWN_INTERVAL_COLOR : waitColor(Math.max(0, rawInter));
        flat._compressed = true;
        _hb.timeline.push(flat);
        cursor = flat.x_end;

        var blkInput = rawInter !== b.inter_block_seconds
            ? Object.assign({}, b, { inter_block_seconds: rawInter })
            : b;
        var blkSeg = createBlockSegment(blkInput, cursor);
        _hb.timeline.push(blkSeg);
        cursor = blkSeg.x_end;
        prevBlk = blkSeg;
    }

    _hb.virtualX = cursor;

    var lastH = filtered[filtered.length - 1].height;
    if (_hb._histTipHeight > 0 && lastH >= _hb._histTipHeight) {
        _hb._histMaxReached = true;
    }

    if (_hb.timeline.length > MAX_TIMELINE_SEGS) {
        var vLeft = _hb.viewOffset || 0;
        var vRight = vLeft + (_hb.width || 1200) / Math.max(_hb.zoom || 1, 0.01);
        trimFarHistoricalSegments(_hb, vLeft, vRight);
    }

    if (_hb._historyMeta) {
        var postAppendBounds = getTimelineBlockBounds(_hb.timeline);
        if (postAppendBounds.minIdx >= 0) _hb._historyMeta.from_height = postAppendBounds.minH;
        if (postAppendBounds.maxIdx >= 0) _hb._historyMeta.to_height = postAppendBounds.maxH;
        if (_hb._historyMeta.scroll_promoted) {
            var cBlkR = findViewportCenterBlock(_hb);
            if (cBlkR) {
                _hb._historyMeta.target_height = cBlkR.height;
                _hb._historyMeta.target_hash = cBlkR.hash || null;
            }
        }
        if (typeof window.__hbHistoryModeChange === 'function') {
            window.__hbHistoryModeChange(JSON.stringify(_hb._historyMeta));
        }
    }

    return filtered.length;
}

function findBlockByHeight(tl, height) {
    if (!Array.isArray(tl) || height == null || height < 0) return null;
    for (var i = tl.length - 1; i >= 0; i--) {
        var seg = tl[i];
        if (seg && seg.type === 'block' && seg.height === height) return seg;
    }
    return null;
}

function findLastConfirmedBlock(tl) {
    if (!Array.isArray(tl)) return null;
    for (var i = tl.length - 1; i >= 0; i--) {
        var seg = tl[i];
        if (seg && seg.type === 'block') return seg;
    }
    return null;
}

function getKnownLiveTipHeight(_hb) {
    var best = Math.max(_hb._histTipHeight || 0, _hb.blockHeight || 0);
    if (_hb._liveBackup && Array.isArray(_hb._liveBackup.timeline)) {
        var bLast = findLastConfirmedBlock(_hb._liveBackup.timeline);
        if (bLast && typeof bLast.height === 'number' && bLast.height > best) {
            best = bLast.height;
        }
    }
    return best;
}

// Called from drawFrame: triggers seamless leftward (live + history),
// rightward (history-only) historical block fetches, and seamless right-edge
// History -> LIVE return once the viewer pans back across the live tip.
export function maybeFetchMoreBlocks(_hb, viewLeft, viewRight) {
    if (!_hb || _hb._reveal) return;
    if (!_hb.timeline || _hb.timeline.length === 0) return;
    if (!isFinite(viewLeft) || !isFinite(viewRight)) return;

    var bounds = getTimelineBlockBounds(_hb.timeline);

    // Seamless History -> LIVE right-edge return (runs before fetch/cooldown
    // checks because returning to a parked live backup requires zero network).
    if (_hb._viewMode === 'history') {
        // Keep _histTipHeight synced with newer live SSE blocks so 2+ blocks
        // arriving while browsing history never deadlock right-edge fetching.
        var liveTip = getKnownLiveTipHeight(_hb);
        if (liveTip > (_hb._histTipHeight || 0)) {
            _hb._histTipHeight = liveTip;
            if (bounds.maxIdx >= 0 && bounds.maxH < liveTip) {
                _hb._histMaxReached = false;
            }
        }

        var viewSpan = Math.max(1, viewRight - viewLeft);
        var hasBackup = !!(_hb._liveBackup && Array.isArray(_hb._liveBackup.timeline) && _hb._liveBackup.timeline.length > 0);
        var atLiveTip = _hb._histMaxReached || (liveTip > 0 && bounds.maxIdx >= 0 && bounds.maxH >= liveTip);
        var canAnchorInBackup = !!(hasBackup && bounds.maxIdx >= 0 && findBlockByHeight(_hb._liveBackup.timeline, bounds.maxH));
        if (atLiveTip
            && (_hb._histPanRightPx || 0) >= 24
            && !_hb._histFetchRight
            && bounds.maxIdx >= 0
            && (liveTip === 0 || bounds.maxH >= liveTip - 1 || canAnchorInBackup)
            && hasBackup
            && typeof window.hbV2ExitHistoryMode === 'function') {
            var tipBlk = _hb.timeline[bounds.maxIdx];
            var tipEdge = tipBlk.x_end !== null ? tipBlk.x_end : _hb.virtualX;
            // Require >= 15% of the viewport (and >= 30 virtual px) open to the
            // right of the tip block so peeking near the edge never bounces early.
            if (viewRight >= tipEdge + Math.max(30, viewSpan * 0.15)) {
                var tipScreenX = (tipEdge - viewLeft) * _hb.zoom;
                window.hbV2ExitHistoryMode({
                    preserveCamera: true,
                    histAnchorHeight: bounds.maxH,
                    histAnchorScreenX: tipScreenX
                });
                return;
            }
        }
    }

    if (typeof fetch !== 'function') return;

    var nowMs = Date.now();
    if (nowMs < (_hb._histFetchCooldownUntil || 0)) return;

    var margin = Math.max(800, (viewRight - viewLeft) * 0.75);

    // Left trigger (both 'live' and 'history' modes)
    if (!_hb._histFetchLeft
        && !_hb._histMinReached
        && bounds.minIdx >= 0
        && bounds.minH > 0
        && viewLeft < _hb.timeline[0].x_start + margin) {
        var fromL = Math.max(0, bounds.minH - 250);
        var toL = bounds.minH - 1;
        _hb._histFetchLeft = true;
        var genL = _hb._fetchGen || 0;
        var modeL = _hb._viewMode;
        fetch('/api/stats/heartbeat/blocks?from=' + fromL + '&to=' + toL)
            .then(function(resp) {
                if (!resp || !resp.ok) throw new Error('HTTP ' + (resp ? resp.status : 'err'));
                return resp.json();
            })
            .then(function(data) {
                var s = getState();
                if (!s || (s._fetchGen || 0) !== genL || s._viewMode !== modeL) return;
                if (data && typeof data.tip_height === 'number' && isFinite(data.tip_height) && data.tip_height > 0) {
                    s._histTipHeight = data.tip_height;
                }
                var blks = (data && Array.isArray(data.blocks)) ? data.blocks : [];
                var added = prependHistoricalBlocks(s, blks);
                if (fromL === 0 || blks.length === 0 || added === 0) {
                    s._histMinReached = true;
                }
            })
            .catch(function() {
                var s = getState();
                if (s && (s._fetchGen || 0) === genL) {
                    s._histFetchCooldownUntil = Date.now() + 2000;
                }
            })
            .finally(function() {
                var s = getState();
                if (s && (s._fetchGen || 0) === genL) {
                    s._histFetchLeft = false;
                }
            });
    }

    // Right trigger ('history' mode ONLY)
    if (_hb._viewMode === 'history'
        && !_hb._histFetchRight
        && !_hb._histMaxReached
        && bounds.maxIdx >= 0
        && bounds.maxH >= 0
        && (_hb._histTipHeight === 0 || bounds.maxH < _hb._histTipHeight)) {
        var lastSeg = _hb.timeline[_hb.timeline.length - 1];
        var rightEdge = lastSeg.x_end !== null ? lastSeg.x_end : _hb.virtualX;
        if (viewRight > rightEdge - margin) {
            var fromR = bounds.maxH + 1;
            var toR = _hb._histTipHeight > 0
                ? Math.min(_hb._histTipHeight, fromR + 249)
                : (fromR + 249);
            _hb._histFetchRight = true;
            var genR = _hb._fetchGen || 0;
            fetch('/api/stats/heartbeat/blocks?from=' + fromR + '&to=' + toR)
                .then(function(resp) {
                    if (!resp || !resp.ok) throw new Error('HTTP ' + (resp ? resp.status : 'err'));
                    return resp.json();
                })
                .then(function(data) {
                    var s = getState();
                    if (!s || (s._fetchGen || 0) !== genR || s._viewMode !== 'history') return;
                    if (data && typeof data.tip_height === 'number' && isFinite(data.tip_height) && data.tip_height > 0) {
                        s._histTipHeight = data.tip_height;
                    }
                    var blks = (data && Array.isArray(data.blocks)) ? data.blocks : [];
                    var added = appendHistoricalBlocks(s, blks);
                    var newBounds = getTimelineBlockBounds(s.timeline);
                    if (blks.length === 0 || added === 0 || (s._histTipHeight > 0 && newBounds.maxH >= s._histTipHeight)) {
                        s._histMaxReached = true;
                    }
                })
                .catch(function() {
                    var s = getState();
                    if (s && (s._fetchGen || 0) === genR) {
                        s._histFetchCooldownUntil = Date.now() + 2000;
                    }
                })
                .finally(function() {
                    var s = getState();
                    if (s && (s._fetchGen || 0) === genR) {
                        s._histFetchRight = false;
                    }
                });
        }
    }
}

window._hbPrependHistoricalBlocks = function(a, b) {
    if (Array.isArray(a)) {
        var s = getState();
        return s ? prependHistoricalBlocks(s, a) : 0;
    }
    return a ? prependHistoricalBlocks(a, b) : 0;
};
window._hbAppendHistoricalBlocks = function(a, b) {
    if (Array.isArray(a)) {
        var s = getState();
        return s ? appendHistoricalBlocks(s, a) : 0;
    }
    return a ? appendHistoricalBlocks(a, b) : 0;
};
window._hbMaybeFetchMoreBlocks = function(hbState, viewLeft, viewRight) {
    var s = hbState || getState();
    if (!s) return;
    maybeFetchMoreBlocks(s, viewLeft, viewRight);
};

// ── On-demand Historical Block Window Mode ────────────────────────────────

window.hbV2EnterHistoryMode = function(payloadJson) {
    var _hb = getState();
    if (!_hb) return false;

    var payload;
    try {
        payload = typeof payloadJson === 'string' ? JSON.parse(payloadJson) : payloadJson;
    } catch (err) {
        console.warn('[heartbeat] hbV2EnterHistoryMode parse error:', err);
        return false;
    }
    if (!payload || !Array.isArray(payload.blocks) || payload.blocks.length === 0) return false;

    if (_hb._reveal && window._hbEndReveal) window._hbEndReveal(false);
    _hb._intro = null;
    stopZoomAnim();
    stopZoomHold();
    stopMomentum();

    // Park live state when transitioning from 'live' -> 'history'
    if (_hb._viewMode !== 'history') {
        _hb._liveBackup = {
            timeline: _hb.timeline,
            virtualX: _hb.virtualX,
            viewOffset: _hb.viewOffset,
            zoom: _hb.zoom,
            autoFollow: _hb.autoFollow,
            paused: _hb.paused,
            viewOffsetY: _hb.viewOffsetY || 0,
            enteredAt: Date.now() / 1000
        };
    }

    var sorted = payload.blocks.slice().sort(function(a, b) {
        return (a.height || 0) - (b.height || 0);
    });

    var histTimeline = [];
    var hx = 0;
    var targetSeg = null;
    for (var i = 0; i < sorted.length; i++) {
        var blk = sorted[i];
        var rawInter = resolveInterBlockSeconds(blk);
        if (rawInter === null && i > 0 && blk.timestamp && sorted[i - 1].timestamp) {
            rawInter = blk.timestamp - sorted[i - 1].timestamp;
        }
        var flatW = i === 0 ? 40 : historyFlatlineWidth(rawInter);
        var flat = createFlatlineSegment(hx, hx + flatW);
        flat._compressed = true;
        flat.inter_block_seconds = rawInter;
        flat.color = rawInter === null ? UNKNOWN_INTERVAL_COLOR : waitColor(Math.max(0, rawInter));
        histTimeline.push(flat);
        hx = /** @type {number} */ (flat.x_end);

        var blkCopy = Object.assign({}, blk, { inter_block_seconds: rawInter });
        var bSeg = createBlockSegment(blkCopy, hx);
        if ((payload.target_height != null && bSeg.height === payload.target_height)
            || (payload.target_hash && bSeg.hash === payload.target_hash)) {
            bSeg._historyTarget = true;
            targetSeg = bSeg;
        }
        histTimeline.push(bSeg);
        hx = bSeg.x_end;
    }

    _hb._fetchGen = (_hb._fetchGen || 0) + 1;
    _hb._histFetchLeft = false;
    _hb._histFetchRight = false;
    _hb._histTipHeight = (typeof payload.tip_height === 'number' && isFinite(payload.tip_height) && payload.tip_height > 0)
        ? payload.tip_height : 0;
    _hb._histMinReached = sorted[0].height <= 0;
    _hb._histMaxReached = _hb._histTipHeight > 0 && sorted[sorted.length - 1].height >= _hb._histTipHeight;
    _hb._histFetchCooldownUntil = 0;

    _hb._viewMode = 'history';
    _hb._historyMeta = {
        target_height: payload.target_height != null ? payload.target_height : (targetSeg ? targetSeg.height : sorted[0].height),
        target_hash: payload.target_hash || (targetSeg ? targetSeg.hash : null),
        tip_height: payload.tip_height != null ? payload.tip_height : null,
        from_height: sorted[0].height,
        to_height: sorted[sorted.length - 1].height
    };
    _hb.timeline = histTimeline;
    _hb.virtualX = hx;
    _hb.autoFollow = false;
    _hb.paused = false;
    _hb.viewOffsetY = 0;
    _hb.hoveredBlock = targetSeg || null;
    _hb._focusedBlock = targetSeg || null;
    _hb.hoveredPendingBlock = null;
    _hb.hoveredBlip = null;
    _hb.hoveredFlatline = null;
    _hb._announcement = null;

    _hb.zoom = snapZoomClamped(1.2, _hb.dpr, 'nearest', _hb.minZoom, _hb.maxZoom).zoom;
    syncPixelGridLock(_hb);
    var focusSeg = targetSeg || histTimeline[Math.floor(histTimeline.length / 2)];
    if (focusSeg) {
        var mid = (focusSeg.x_start + /** @type {number} */ (focusSeg.x_end)) / 2;
        _hb.viewOffset = mid - ((_hb.width || 800) * 0.5) / _hb.zoom;
    } else {
        _hb.viewOffset = 0;
    }
    _hb._histPanRightPx = 0;

    if (typeof window.__hbHistoryModeChange === 'function') {
        window.__hbHistoryModeChange(JSON.stringify(_hb._historyMeta));
    }
    if (_hb._syncControls) _hb._syncControls();
    return true;
};

window.hbV2ExitHistoryMode = function(opts) {
    var _hb = getState();
    if (!_hb || _hb._viewMode !== 'history') return false;
    var preserveCamera = !!(opts && typeof opts === 'object' && opts.preserveCamera);
    var prevOffset = _hb.viewOffset;
    var prevZoom = _hb.zoom;
    var prevOffsetY = _hb.viewOffsetY || 0;
    var prevHistTimeline = preserveCamera ? _hb.timeline : null;
    var anchorHeight = (opts && typeof opts.histAnchorHeight === 'number') ? opts.histAnchorHeight : -1;
    var anchorScreenX = (opts && typeof opts.histAnchorScreenX === 'number' && isFinite(opts.histAnchorScreenX))
        ? opts.histAnchorScreenX : null;

    stopZoomAnim();
    stopZoomHold();
    if (!preserveCamera) {
        stopMomentum();
    }

    _hb._fetchGen = (_hb._fetchGen || 0) + 1;
    _hb._histFetchLeft = false;
    _hb._histFetchRight = false;
    _hb._histMinReached = false;
    _hb._histMaxReached = false;
    _hb._histTipHeight = 0;
    _hb._histFetchCooldownUntil = 0;
    _hb._histPanRightPx = 0;

    var backup = _hb._liveBackup;
    _hb._liveBackup = null;
    _hb._historyMeta = null;
    _hb._viewMode = 'live';
    if (backup) {
        _hb.timeline = backup.timeline;
        _hb.virtualX = backup.virtualX;
        if (preserveCamera && prevZoom > 0) {
            _hb.zoom = Math.max(_hb.minZoom || 0.012, Math.min(_hb.maxZoom || 50, prevZoom));
            syncPixelGridLock(_hb);
        } else {
            _hb.zoom = snapZoomClamped(backup.zoom || 1.6, _hb.dpr, 'nearest', _hb.minZoom, _hb.maxZoom).zoom;
            syncPixelGridLock(_hb);
        }
    }
    _hb.autoFollow = !preserveCamera;
    _hb.paused = false;
    _hb.viewOffsetY = preserveCamera ? prevOffsetY : 0;
    if (preserveCamera) clampViewOffsetY(_hb);
    _hb.hoveredBlock = null;
    _hb._focusedBlock = null;
    _hb.hoveredPendingBlock = null;
    _hb.hoveredBlip = null;
    _hb.hoveredFlatline = null;

    var willMirrorResync = !!(backup && backup.needsMirrorResync && typeof window.__hbResyncCanvasFromMirror === 'function');

    // Only advance virtualX and drain buffered arrivals onto `backup.timeline`
    // when NOT running a full mirror resync (mirror resync replaces liveSeg
    // cleanly; pre-inflating virtualX beforehand would leave stale void until
    // staged rAF completion).
    if (!willMirrorResync) {
        var queuedDuringHistory = (_hb._pendingAdds ? _hb._pendingAdds.size : 0)
            + (_hb._txBatchQueue ? _hb._txBatchQueue.size : 0)
            + (_hb._hiddenTxMap ? _hb._hiddenTxMap.size : 0);
        var nowExitSec = Date.now() / 1000;
        var enteredAt = (backup && backup.enteredAt > 0) ? backup.enteredAt : nowExitSec;
        var actualAway = Math.max(0, nowExitSec - enteredAt);
        if (queuedDuringHistory > 0) {
            var gapStartExit = _hb.virtualX;
            var winStartExit = enteredAt;
            if (_hb.lastBlockTime > 0 && _hb.lastBlockTime > winStartExit && _hb.lastBlockTime < nowExitSec) {
                winStartExit = _hb.lastBlockTime;
                actualAway = Math.max(0, nowExitSec - winStartExit);
            }
            // Size the recovery span proportionally to the queued arrivals at the same
            // ~65 px/col (2.4 px/s) density used by snapshot and live streaming.
            var volSpanPx = Math.max(15, Math.ceil(queuedDuringHistory / 12) * 5);
            var timeCapPx = Math.min(actualAway, 180) * (FLATLINE_PX_PER_SEC * 0.48);
            var exitSpanPx = Math.min(Math.max(volSpanPx, Math.min(timeCapPx, Math.max(volSpanPx * 1.25, 45))), Math.max(volSpanPx, 1500));
            if (exitSpanPx > 0) {
                _hb.virtualX += exitSpanPx;
            }
            drainHiddenTxsAcrossGap(gapStartExit, Math.max(gapStartExit, _hb.virtualX - 5), winStartExit, nowExitSec);
        } else if (actualAway > 1) {
            // No queued arrivals while browsing history: keep the gap modest so
            // returning to LIVE does not drop the viewer into a 1,500px empty void.
            _hb.virtualX += Math.min(actualAway, 10) * (FLATLINE_PX_PER_SEC * 0.20);
        }
    }

    // Only force a full WASM->JS mirror resync when a block or reorg arrived
    // while browsing history. Arm `_preserveCameraOnSnapshot` when preserving
    // camera so an async staged mainnet resync (>4k txs) cannot teleport
    // `viewOffset` back to `HEAD_POSITION_FRAC` 100-250ms later.
    if (willMirrorResync && typeof window.__hbResyncCanvasFromMirror === 'function') {
        if (preserveCamera) _hb._preserveCameraOnSnapshot = true;
        window.__hbResyncCanvasFromMirror();
        if (preserveCamera && prevZoom > 0) {
            _hb.zoom = Math.max(_hb.minZoom || 0.012, Math.min(_hb.maxZoom || 50, prevZoom));
            syncPixelGridLock(_hb);
            _hb.viewOffsetY = prevOffsetY;
            clampViewOffsetY(_hb);
        }
    }

    var viewW = _hb.width || 800;
    if (preserveCamera) {
        var anchorBlk = (anchorHeight >= 0 ? findBlockByHeight(_hb.timeline, anchorHeight) : null)
            || findLastConfirmedBlock(_hb.timeline);
        if (anchorBlk && anchorScreenX !== null) {
            var clampedScreenX = Math.min(viewW * 0.88, anchorScreenX);
            _hb.viewOffset = anchorBlk.x_end - clampedScreenX / _hb.zoom;
            // Guard against landing past the live head into empty future void.
            if (_hb.virtualX < _hb.viewOffset + (viewW * 0.05) / _hb.zoom) {
                _hb.viewOffset = _hb.virtualX - (viewW * HEAD_POSITION_FRAC) / _hb.zoom;
            }
        } else {
            _hb.viewOffset = _hb.virtualX - (viewW * HEAD_POSITION_FRAC) / _hb.zoom;
        }

        // At extreme zoom-out, carry already-loaded older History blocks onto the
        // left edge of the compact live timeline synchronously so the left half
        // never flashes blank waiting for a round-trip fetch.
        if (prevHistTimeline && _hb.timeline && _hb.timeline.length > 0 && _hb.viewOffset < _hb.timeline[0].x_start) {
            var liveBounds = getTimelineBlockBounds(_hb.timeline);
            if (liveBounds.minIdx >= 0 && liveBounds.minH > 0) {
                var olderHistBlocks = [];
                var maxCarryBlocks = Math.max(0, Math.floor((MAX_TIMELINE_SEGS - _hb.timeline.length - 4) / 2));
                for (var hi = prevHistTimeline.length - 1; hi >= 0 && olderHistBlocks.length < maxCarryBlocks; hi--) {
                    var hSeg = prevHistTimeline[hi];
                    if (hSeg && hSeg.type === 'block' && typeof hSeg.height === 'number' && hSeg.height < liveBounds.minH) {
                        olderHistBlocks.push(hSeg);
                    }
                }
                if (olderHistBlocks.length > 0) {
                    prependHistoricalBlocks(_hb, olderHistBlocks);
                }
            }
        }

        // Rebase ALL active gesture anchors across the virtual coordinate handoff
        // (mouse drag, 1-finger pre-lock & locked touch drag, 2-finger pinch-pan,
        // and Safari macOS trackpad gesture) so continuing any gesture moves
        // linearly with zero teleport back into History X space.
        var offsetDelta = _hb.viewOffset - prevOffset;
        if (typeof _hb.dragStartOffset === 'number' && isFinite(_hb.dragStartOffset)) {
            _hb.dragStartOffset += offsetDelta;
        }
        if (_hb._pinching && _hb._pinchMid && _hb.zoom > 0) {
            _hb._pinchVx = _hb.viewOffset + _hb._pinchMid.x / _hb.zoom;
        }
        if (_hb._gestureActive && typeof _hb._gestureAnchorX === 'number' && _hb.zoom > 0) {
            _hb._gestureAnchorVx = _hb.viewOffset + _hb._gestureAnchorX / _hb.zoom;
        }
        // Only engage autoFollow once no drag/pinch/momentum gesture owns the camera.
        if (!_hb.isDragging && !_hb._pinching && !_hb._gestureActive && !_hb._momentumId) {
            checkAutoFollow();
        }
    } else {
        _hb._preserveCameraOnSnapshot = false;
        _hb.viewOffset = _hb.virtualX - (viewW * HEAD_POSITION_FRAC) / _hb.zoom;
    }

    if (_hb._pinnedTxid) {
        hbV2SetPinnedTx(_hb._pinnedTxid);
    }
    if (typeof window.__hbHistoryModeChange === 'function') {
        window.__hbHistoryModeChange('');
    }
    if (_hb._syncControls) _hb._syncControls();
    return true;
};

function _hbVisibilityChange() {
    var _hb = getState();
    if (!_hb) return;
    if (document.hidden) {
        _hb._hiddenSince = Date.now() / 1000;
        return;
    }
    var gapSecs = /** @type {number} */ (_hb._hiddenSince) > 0 ? (Date.now() / 1000 - /** @type {number} */ (_hb._hiddenSince)) : 0;
    _hb._hiddenSince = 0;
    recoverTimeline(gapSecs);
}

// ── Heartbeat v2 bridge entry points (called by Rust/WASM client) ────────

window.hbV2InstallSnapshot = function(payloadJson, isResync) {
    return hbV2InstallSnapshot(payloadJson, isResync);
};
window.hbV2ApplyEffect = function(effectJson) {
    return hbV2ApplyEffect(effectJson);
};
window.hbV2FocusTx = function(txid) {
    return hbV2FocusTx(txid);
};
window.hbV2SetPinnedTx = function(txidOrNull) {
    return hbV2SetPinnedTx(txidOrNull);
};
window.hbV2SetPinnedLineage = function(jsonOrNull) {
    return hbV2SetPinnedLineage(jsonOrNull);
};
window.hbV2FocusLineageChain = function() {
    return hbV2FocusLineageChain();
};
window.hbV2PanToLineageSide = function(side) {
    return hbV2PanToLineageSide(side);
};
window.hbV2SetSpotlightFilter = function(bandMask, xrayMask, blockMaskOrBool) {
    var _hb = getState();
    if (!_hb) return;
    _hb._spotlightBandMask = (typeof bandMask === 'number' && bandMask > 0) ? (bandMask & 0x1ff) : 0;
    _hb._spotlightBand = -1;
    _hb._spotlightXray = (typeof xrayMask === 'number' && xrayMask > 0) ? (xrayMask >>> 0) : 0;
    var bm = normalizeBlockMask(blockMaskOrBool);
    var prevBm = activeSpotlightBlockMask(_hb);
    _hb._spotlightBlockMask = bm;
    _hb._spotlightNextBlock = (bm & 1) !== 0;
    if (bm === 0 || bm !== prevBm) _hb._nextBlockTransitions = null;
    _hb._spotlightCursorTxid = null;
};
window.hbV2SetNextBlockProjection = function(jsonOrNull) {
    var _hb = getState();
    if (!_hb) return;
    if (!jsonOrNull) {
        installNextBlockProjection(_hb, null);
        return;
    }
    try {
        var parsed = typeof jsonOrNull === 'string' ? JSON.parse(jsonOrNull) : jsonOrNull;
        installNextBlockProjection(_hb, parsed);
    } catch (err) {
        console.warn('[heartbeat] hbV2SetNextBlockProjection parse error:', err);
    }
};
window.hbV2StepSpotlight = function(dir) {
    return hbV2StepSpotlight(dir);
};
window.hbV2SetSpotlightBand = function(band) {
    var _hb = getState();
    var mask = (typeof band === 'number' && band >= 0 && band <= 8) ? (1 << band) : 0;
    var curBlocks = activeSpotlightBlockMask(_hb);
    /** @type {(bandMask: number, xrayMask?: number, blockMaskOrBool?: number | boolean) => void} */ (window.hbV2SetSpotlightFilter)(
        mask,
        _hb ? (_hb._spotlightXray || 0) : 0,
        curBlocks
    );
};
window.hbV2FocusBlockHeight = function(height) {
    return hbV2FocusBlockHeight(height);
};
window.hbV2FocusPendingSlot = function(hash) {
    return hbV2FocusPendingSlot(hash);
};
window.hbV2IsPendingSlotOffscreen = function(hash) {
    return hbV2IsPendingSlotOffscreen(hash);
};
window.hbV2SetConnectionState = function(state) {
    return hbV2SetConnectionState(state);
};

// ── Re-export vitals functions on window ───────────────────

window.getHeartbeatVitals = function() { return getHeartbeatVitals(); };
window.renderRhythmStrip = function(id, json) { renderRhythmStrip(id, json); };
window.getHeartbeatRecentBlocks = function() { return getHeartbeatRecentBlocks(); };
// Freshest block on the live timeline (height + on-chain timestamp).
window.getHeartbeatLatestBlock = function() {
    var _hb = getState();
    if (!_hb) return '{"height":0,"timestamp":0}';
    var tl = (_hb._viewMode === 'history' && _hb._liveBackup) ? _hb._liveBackup.timeline : _hb.timeline;
    if (!tl) return '{"height":0,"timestamp":0}';
    for (var i = tl.length - 1; i >= 0; i--) {
        var seg = tl[i];
        if (seg.type === 'block') {
            return JSON.stringify({ height: seg.height || 0, timestamp: seg.timestamp || 0 });
        }
    }
    return '{"height":0,"timestamp":0}';
};
// Connection state owned by the Rust/WASM v2 client via hbV2SetConnectionState.
// Promotes 'live' or 'partial' to 'stale' after HEARTBEAT_STALL_SECS of SSE silence.
window.getHeartbeatConnectionState = function() {
    var _hb = getState();
    if (!_hb) return 'live';
    var conn = _hb._v2ConnState || 'live';
    if ((conn === 'live' || conn === 'partial')
        && /** @type {number} */ (_hb._lastSseEventTs) > 0
        && (Date.now() / 1000 - /** @type {number} */ (_hb._lastSseEventTs)) > HEARTBEAT_STALL_SECS) {
        return 'stale';
    }
    return conn;
};
window.heartbeatCenter = function() { heartbeatCenter(); };
window.heartbeatSearchTx = function(txid) { return heartbeatSearchTx(txid); };
window.heartbeatPulse = function() { heartbeatPulse(); };
window.heartbeatFlash = function() { heartbeatFlash(); };
window.getOrganismStatus = function() { return getOrganismStatus(); };
window.heartbeatDownloadCapture = function(json) { heartbeatDownloadCapture(json); };
window.hbDownloadTextFile = function(filename, mime, content) {
    try {
        var blob = new Blob([content], { type: mime || 'text/plain;charset=utf-8' });
        var url = URL.createObjectURL(blob);
        var link = document.createElement('a');
        link.download = filename || 'export.txt';
        link.href = url;
        document.body.appendChild(link);
        link.click();
        document.body.removeChild(link);
        setTimeout(function() { URL.revokeObjectURL(url); }, 1000);
    } catch (_e) {}
};
