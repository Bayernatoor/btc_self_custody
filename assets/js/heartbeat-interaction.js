// heartbeat-interaction.js: User input handling, momentum scrolling, control buttons
import { getState, HEAD_POSITION_FRAC, FLATLINE_PX_PER_SEC } from './heartbeat-state.js';
import { canvasToVirtual, virtualToCanvas, blockAtCanvasXY, pendingBlockAtVirtualX, flatlineAtVirtualX, blipAtCanvasXY } from './heartbeat-blips.js';
import {
    brickHeightScale, defaultBaselineY, snapZoomClamped,
    syncPixelGridLock, stepBrickLattice, formatZoomLabel
} from './heartbeat-timeline.js';
import { isSoundEnabled, getSoundMode, toggleSound, toggleNotableOnly, unlockAudioOnGesture } from './heartbeat-audio.js';
import { lineageNodeAtCanvasXY, lineageOffscreenPillAtCanvasXY } from './heartbeat-lineage-render.js';
import { hbV2PanToLineageSide } from './heartbeat-nav.js';

// Clamp vertical pan (viewOffsetY shifts the baseline DOWN when positive).
// Allows freely panning up/down so that even at 30x+ zoom (where brick stacks
// are taller than the entire viewport) you can drag the baseline past the bottom
// edge to inspect the top bricks of any stack, while keeping content reachable.
export function clampViewOffsetY(_hb) {
    if (!_hb) return;
    var h = _hb.height || 400;
    var base = defaultBaselineY(h);
    var zoom = _hb.zoom;
    var heightScale = brickHeightScale(zoom);
    // Measure actual tallest stack on the active live flatline when available
    // (fallback to ~160px virtual ceiling) so you can always reach the top brick
    // without scrolling into miles of empty sky.
    var tallestVirtual = 160;
    if (_hb.timeline && _hb.timeline.length > 0) {
        var tail = _hb.timeline[_hb.timeline.length - 1];
        if (tail && tail.type === 'flatline') {
            var observedMax = 0;
            if (typeof tail._maxColHeight === 'number' && tail._maxColHeight > 0) {
                observedMax = tail._maxColHeight;
            } else if (tail._colHeights) {
                for (var k in tail._colHeights) {
                    if (tail._colHeights[k] > observedMax) observedMax = tail._colHeights[k];
                }
            }
            if (observedMax > 0) tallestVirtual = Math.max(80, Math.min(observedMax + 24, 300));
        }
    }
    var maxContentTop = Math.min(tallestVirtual, h * 0.45) * heightScale;
    var topMargin = 24;
    var bottomMargin = 24;
    var defaultHi = h - bottomMargin - base;
    var topRevealHi = topMargin + maxContentTop - base;
    // Allow panning UP far enough to inspect S-dips below the baseline, and panning
    // DOWN all the way to the bottom edge of the canvas (and further at high zoom so
    // the topmost brick of tall stacks is always reachable).
    var lo = Math.min(0, h * 0.30 - base);
    var hi = Math.max(defaultHi, topRevealHi);
    var v = _hb.viewOffsetY || 0;
    if (v < lo) v = lo;
    if (v > hi) v = hi;
    _hb.viewOffsetY = v;
}

// Record genuine horizontal rightward pan distance (screen px) while in History
// mode so seamless History -> LIVE return responds ONLY to deliberate rightward
// panning (never to cursor-anchored zoom, resize, Fit, Center, or Next-block).
function recordHistoryPanDelta(_hb, screenDeltaRightPx) {
    if (!_hb || _hb._viewMode !== 'history' || !isFinite(screenDeltaRightPx)) return;
    if (screenDeltaRightPx > 0) {
        _hb._histPanRightPx = Math.min(2000, (_hb._histPanRightPx || 0) + screenDeltaRightPx);
    } else if (screenDeltaRightPx < -2) {
        _hb._histPanRightPx = 0;
    }
}

// Momentum scrolling (dt-normalized so 120Hz matches 60Hz, single rAF loop)
export function startMomentum(velocity) {
    var _hb = getState();
    if (!_hb) return;
    stopMomentum();
    _hb._momentumVel = Math.max(-60, Math.min(60, velocity)) * 15; // scale up for visible effect
    var lastTs = (typeof performance !== 'undefined' && performance.now) ? performance.now() : Date.now();

    function tick(ts) {
        // Re-read state each tick (not the captured _hb): after destroyHeartbeat's
        // setState(null) the captured ref stays truthy, so a stale tick would
        // reschedule forever. getState() goes null on teardown → the loop stops.
        var s = getState();
        if (!s || Math.abs(/** @type {number} */ (s._momentumVel)) < 0.5) {
            if (s) s._momentumId = null;
            checkAutoFollow();
            if (s && !(s._pixelGridPitch > 0)) {
                scheduleLatticeSettle((s.width || 0) / 2, 40);
            }
            return;
        }
        var nowTs = typeof ts === 'number'
            ? ts
            : ((typeof performance !== 'undefined' && performance.now) ? performance.now() : Date.now());
        var dt60 = Math.max(0.25, Math.min(2.5, (nowTs - lastTs) / 16.6667));
        lastTs = nowTs;
        var stepPx = /** @type {number} */ (s._momentumVel) * dt60;
        s.viewOffset -= stepPx / s.zoom;
        recordHistoryPanDelta(s, -stepPx);
        s._momentumVel = /** @type {number} */ (s._momentumVel) * Math.pow(0.92, dt60); // frame-rate-independent friction
        s._momentumId = requestAnimationFrame(tick);
    }
    _hb._momentumId = requestAnimationFrame(tick);
}

export function stopMomentum() {
    var _hb = getState();
    if (_hb && _hb._momentumId) {
        cancelAnimationFrame(_hb._momentumId);
        _hb._momentumId = null;
    }
}

// Log-scale zoom slider mapping (0..1000 <-> minZoom..maxZoom)
export function zoomToSliderPos(zoom, minZoom, maxZoom) {
    var lo = Math.max(0.001, minZoom || 0.012);
    var hi = Math.max(lo * 1.01, maxZoom || 50.0);
    var clamped = Math.max(lo, Math.min(hi, zoom || lo));
    var t = (Math.log(clamped) - Math.log(lo)) / (Math.log(hi) - Math.log(lo));
    return Math.round(Math.max(0, Math.min(1, t)) * 1000);
}

export function sliderPosToZoom(pos, minZoom, maxZoom) {
    var lo = Math.max(0.001, minZoom || 0.012);
    var hi = Math.max(lo * 1.01, maxZoom || 50.0);
    var t = Math.max(0, Math.min(1, (Number(pos) || 0) / 1000));
    return Math.exp(Math.log(lo) + t * (Math.log(hi) - Math.log(lo)));
}

// Classify a wheel/trackpad event into either horizontal pan or cursor-anchored zoom.
// Trackpad pinch emits synthetic wheel events with ctrlKey=true and ~8-10x smaller
// deltaY values than a mouse wheel notch, so pinch uses a higher exponential gain.
export function computeWheelAction(e) {
    var scale = e.deltaMode === 1 ? 16 : (e.deltaMode === 2 ? 400 : 1);
    var dx = (e.deltaX || 0) * scale;
    var dy = (e.deltaY || 0) * scale;

    if (e.ctrlKey) {
        var pinchDelta = Math.exp(-dy * 0.009);
        return { kind: 'zoom', factor: Math.max(0.45, Math.min(2.25, pinchDelta)) };
    }
    if (e.shiftKey) {
        // macOS shifts vertical wheel into deltaX when Shift is held; handle both.
        var panDelta = Math.abs(dx) > Math.abs(dy) ? dx : dy;
        return { kind: 'pan', dx: panDelta * 0.8 };
    }
    if (Math.abs(dx) > Math.abs(dy) * 1.2 && Math.abs(dx) > 0.5) {
        // Trackpad two-finger horizontal swipe pans naturally instead of triggering zoom.
        return { kind: 'pan', dx: dx };
    }
    var wheelDelta = Math.exp(-dy * 0.0018);
    return { kind: 'zoom', factor: Math.max(0.5, Math.min(2.0, wheelDelta)) };
}

export function cancelZoomSettle() {
    var _hb = getState();
    if (_hb && _hb._zoomSettleTimer) {
        clearTimeout(_hb._zoomSettleTimer);
        _hb._zoomSettleTimer = null;
    }
}

export function scheduleLatticeSettle(anchorX, delayMs) {
    var _hb = getState();
    if (!_hb || !(_hb.zoom > 0)) return;
    cancelZoomSettle();
    _hb._zoomSettleAnchorX = (typeof anchorX === 'number' && isFinite(anchorX))
        ? anchorX
        : ((_hb.width || 0) / 2);
    var waitMs = (typeof delayMs === 'number' && delayMs >= 0) ? delayMs : 120;
    _hb._zoomSettleTimer = setTimeout(function() {
        var s = getState();
        if (!s) return;
        s._zoomSettleTimer = null;
        if (s.isDragging || s._momentumId || s._pinching || s._gestureActive
            || s._zoomSliderDragging || s._zoomHoldRaf || s._zoomAnimRaf
            || s._reveal || s._intro) {
            return;
        }
        var snap = snapZoomClamped(s.zoom, s.dpr, 'nearest', s.minZoom, s.maxZoom);
        var clamped = snap.zoom;
        var ax = typeof s._zoomSettleAnchorX === 'number' ? s._zoomSettleAnchorX : ((s.width || 0) / 2);
        if (Math.abs(clamped - s.zoom) / Math.max(s.zoom, 1e-6) < 1e-4) {
            s.zoom = clamped;
            syncPixelGridLock(s);
            syncZoomPopover(s);
            return;
        }
        animateZoomTo(clamped, ax, 75);
    }, waitMs);
}

export function stopZoomAnim() {
    var _hb = getState();
    if (!_hb) return;
    cancelZoomSettle();
    if (_hb._zoomAnimRaf) {
        cancelAnimationFrame(_hb._zoomAnimRaf);
        _hb._zoomAnimRaf = null;
    }
    _hb._zoomAnimTarget = null;
}

export function stopZoomHold() {
    var _hb = getState();
    if (!_hb) return;
    if (_hb._zoomHoldTimer) {
        clearTimeout(_hb._zoomHoldTimer);
        _hb._zoomHoldTimer = null;
    }
    if (_hb._zoomHoldRaf) {
        cancelAnimationFrame(_hb._zoomHoldRaf);
        _hb._zoomHoldRaf = null;
    }
}

function applyZoomAt(_hb, nextZoom, anchorX) {
    if (!_hb || !(_hb.zoom > 0)) return;
    var ax = typeof anchorX === 'number' ? anchorX : ((_hb.width || 0) / 2);
    var vx = canvasToVirtual(ax);
    _hb.zoom = Math.max(_hb.minZoom, Math.min(_hb.maxZoom, nextZoom));
    _hb._pixelGridPitch = 0;
    _hb._pixelGridGroup = 0;
    _hb.viewOffset = vx - ax / _hb.zoom;
    _hb._histPanRightPx = 0;
    clampViewOffsetY(_hb);
    clearHoverState(_hb);
    checkAutoFollow();
}

export function animateZoomTo(targetZoom, anchorX, durationMs) {
    var _hb = getState();
    if (!_hb || !(_hb.zoom > 0)) return;
    stopZoomAnim();
    stopMomentum();
    if (_hb._reveal && window._hbEndReveal) window._hbEndReveal();
    _hb._intro = null;
    _hb._introSweepEnd = 0;
    clearHoverState(_hb);
    _hb._pixelGridPitch = 0;
    _hb._pixelGridGroup = 0;

    var clamped = Math.max(_hb.minZoom, Math.min(_hb.maxZoom, targetZoom));
    var ax = typeof anchorX === 'number' ? anchorX : ((_hb.width || 0) / 2);
    var reduced = typeof window !== 'undefined'
        && typeof window.matchMedia === 'function'
        && window.matchMedia('(prefers-reduced-motion: reduce)').matches;
    if (!(durationMs > 0) || reduced || typeof requestAnimationFrame !== 'function') {
        applyZoomAt(_hb, clamped, ax);
        syncPixelGridLock(_hb);
        syncZoomPopover(_hb);
        return;
    }

    var startZoom = _hb.zoom;
    if (Math.abs(clamped - startZoom) / Math.max(startZoom, 0.001) < 0.002) {
        applyZoomAt(_hb, clamped, ax);
        syncPixelGridLock(_hb);
        syncZoomPopover(_hb);
        return;
    }

    var startLog = Math.log(startZoom);
    var endLog = Math.log(clamped);
    var anchorVx = canvasToVirtual(ax);
    var startTs = (typeof performance !== 'undefined' && performance.now) ? performance.now() : Date.now();
    _hb._zoomAnimTarget = clamped;

    function tick(ts) {
        var s = getState();
        if (!s || !s._zoomAnimRaf) return;
        var nowTs = typeof ts === 'number'
            ? ts
            : ((typeof performance !== 'undefined' && performance.now) ? performance.now() : Date.now());
        var rawT = (nowTs - startTs) / durationMs;
        var t = Math.max(0, Math.min(1, rawT));
        var eased = 1 - Math.pow(1 - t, 3);
        var z = t >= 1 ? clamped : Math.exp(startLog + (endLog - startLog) * eased);
        s.zoom = Math.max(s.minZoom, Math.min(s.maxZoom, z));
        s.viewOffset = anchorVx - ax / s.zoom;
        s._histPanRightPx = 0;
        clampViewOffsetY(s);
        if (s._focusedBlock) {
            s._focusedBlock = null;
            s.hoveredBlock = null;
        }
        checkAutoFollow();
        if (t >= 1) {
            s._zoomAnimRaf = null;
            s._zoomAnimTarget = null;
            syncPixelGridLock(s);
            syncZoomPopover(s);
            return;
        }
        s._zoomAnimRaf = requestAnimationFrame(tick);
    }

    _hb._zoomAnimRaf = requestAnimationFrame(tick);
}

function setZoomPopoverOpen(open) {
    if (typeof document === 'undefined') return;
    var pop = document.getElementById('heartbeat-zoom-popover');
    var trigger = document.getElementById('heartbeat-zoom-label');
    if (!pop) return;
    pop.classList.toggle('hidden', !open);
    if (trigger) trigger.setAttribute('aria-expanded', open ? 'true' : 'false');
    if (open) {
        var s = getState();
        if (s) syncZoomPopover(s);
    }
}

export function syncZoomPopover(_hb) {
    if (!_hb || typeof document === 'undefined') return;
    var pop = document.getElementById('heartbeat-zoom-popover');
    if (!pop || pop.classList.contains('hidden')) return;
    var slider = /** @type {HTMLInputElement | null} */ (document.getElementById('heartbeat-zoom-slider'));
    if (slider && !_hb._zoomSliderDragging) {
        slider.value = String(zoomToSliderPos(_hb.zoom, _hb.minZoom, _hb.maxZoom));
    }
    var readout = document.getElementById('heartbeat-zoom-popover-val');
    if (readout) {
        readout.textContent = formatZoomLabel(_hb.zoom);
    }
    var presets = pop.querySelectorAll('[data-hb-zoom-preset]');
    for (var i = 0; i < presets.length; i++) {
        var btn = presets[i];
        var raw = btn.getAttribute('data-hb-zoom-preset');
        var num = raw && raw !== 'fit' ? parseFloat(raw) : NaN;
        var active = !isNaN(num) && Math.abs(_hb.zoom - num) / Math.max(num, 0.01) < 0.14;
        btn.setAttribute('aria-pressed', active ? 'true' : 'false');
        btn.classList.toggle('bg-[#f7931a]/20', active);
        btn.classList.toggle('text-[#f4a949]', active);
        btn.classList.toggle('border-[#f7931a]/50', active);
        btn.classList.toggle('bg-white/[0.05]', !active);
        btn.classList.toggle('text-white/80', !active);
        btn.classList.toggle('border-white/10', !active);
    }
}

// Bind press-and-hold continuous zoom (mouse, trackpad, touch) + quick-click 1.5x step
// + keyboard Enter/Space click on a zoom button.
function bindHoldZoomButton(btn, dir) {
    if (!btn) return;
    var held = false;
    var suppressClickUntil = 0;

    function startHoldLoop() {
        var s = getState();
        if (!s) return;
        held = true;
        s._zoomHoldTimer = null;
        if (s._reveal && window._hbEndReveal) window._hbEndReveal();
        s._intro = null;
        stopZoomAnim();
        stopMomentum();

        var lastTs = (typeof performance !== 'undefined' && performance.now) ? performance.now() : Date.now();
        function step(ts) {
            var cur = getState();
            if (!cur || !cur._zoomHoldRaf) return;
            var nowTs = typeof ts === 'number'
                ? ts
                : ((typeof performance !== 'undefined' && performance.now) ? performance.now() : Date.now());
            var dtSec = Math.max(0.004, Math.min(0.05, (nowTs - lastTs) / 1000));
            lastTs = nowTs;
            // ~3.15x per second continuous smooth zoom (~2.4s from 1.6x to 25x)
            var next = cur.zoom * Math.exp(dir * 1.15 * dtSec);
            applyZoomAt(cur, next, (cur.width || 0) / 2);
            if ((dir > 0 && cur.zoom >= cur.maxZoom) || (dir < 0 && cur.zoom <= cur.minZoom)) {
                cur._zoomHoldRaf = null;
                return;
            }
            cur._zoomHoldRaf = requestAnimationFrame(step);
        }
        s._zoomHoldRaf = requestAnimationFrame(step);
    }

    function endHold() {
        stopZoomHold();
        if (held) {
            held = false;
            suppressClickUntil = Date.now() + 350;
            var s = getState();
            if (s) scheduleLatticeSettle((s.width || 0) / 2, 0);
        }
    }

    listen(btn, 'pointerdown', function(e) {
        if (e.pointerType === 'mouse' && e.button !== 0) return;
        var s = getState();
        if (!s) return;
        held = false;
        stopZoomHold();
        s._zoomHoldTimer = setTimeout(startHoldLoop, 180);
    });
    listen(btn, 'pointerup', endHold);
    listen(btn, 'pointercancel', endHold);
    listen(btn, 'pointerleave', endHold);
    listen(btn, 'contextmenu', function(e) { e.preventDefault(); });
    listen(window, 'blur', endHold);

    listen(btn, 'click', function(e) {
        if (Date.now() < suppressClickUntil) {
            suppressClickUntil = 0;
            e.preventDefault();
            return;
        }
        handleControlClick(dir > 0 ? 'zoomIn' : 'zoomOut');
    });
}

function setupZoomControls() {
    if (typeof document === 'undefined') return;
    bindHoldZoomButton(document.getElementById('heartbeat-btn-zoom-out'), -1);
    bindHoldZoomButton(document.getElementById('heartbeat-btn-zoom-in'), 1);

    var trigger = document.getElementById('heartbeat-zoom-label');
    var pop = /** @type {HTMLElement} */ (document.getElementById('heartbeat-zoom-popover'));
    var cluster = document.getElementById('heartbeat-zoom-cluster');
    if (trigger && pop) {
        listen(trigger, 'click', function(e) {
            e.stopPropagation();
            var isOpen = !pop.classList.contains('hidden');
            setZoomPopoverOpen(!isOpen);
        });
        listen(document, 'pointerdown', function(e) {
            if (pop.classList.contains('hidden')) return;
            if (cluster && typeof cluster.contains === 'function' && cluster.contains(e.target)) return;
            setZoomPopoverOpen(false);
        });
    }

    var slider = /** @type {HTMLInputElement} */ (document.getElementById('heartbeat-zoom-slider'));
    if (slider) {
        listen(slider, 'input', function() {
            var s = getState();
            if (!s) return;
            s._zoomSliderDragging = true;
            if (s._reveal && window._hbEndReveal) window._hbEndReveal();
            s._intro = null;
            stopZoomAnim();
            stopZoomHold();
            stopMomentum();
            var z = sliderPosToZoom(slider.value, s.minZoom, s.maxZoom);
            applyZoomAt(s, z, (s.width || 0) / 2);
            syncZoomPopover(s);
        });
        var clearDrag = function() {
            var s = getState();
            if (s && s._zoomSliderDragging) {
                s._zoomSliderDragging = false;
                scheduleLatticeSettle((s.width || 0) / 2, 0);
            }
        };
        listen(slider, 'change', clearDrag);
        listen(slider, 'pointerup', clearDrag);
        listen(slider, 'blur', clearDrag);
        listen(window, 'pointerup', clearDrag);
        listen(window, 'pointercancel', clearDrag);
    }

    if (pop) {
        var presets = pop.querySelectorAll('[data-hb-zoom-preset]');
        for (var i = 0; i < presets.length; i++) {
            (function(btn) {
                listen(btn, 'click', function() {
                    var s = getState();
                    if (!s) return;
                    var raw = btn.getAttribute('data-hb-zoom-preset');
                    if (raw === 'fit') {
                        handleControlClick('fit');
                    } else {
                        var target = parseFloat(/** @type {string} */ (raw));
                        if (isFinite(target) && target > 0) {
                            var snapP = snapZoomClamped(target, s.dpr, 'nearest', s.minZoom, s.maxZoom);
                            animateZoomTo(snapP.zoom, (s.width || 0) / 2, 160);
                        }
                    }
                    setZoomPopoverOpen(false);
                });
            })(presets[i]);
        }
    }
}

// Pinch-to-zoom helpers
export function touchDistance(t1, t2) {
    var dx = t1.clientX - t2.clientX;
    var dy = t1.clientY - t2.clientY;
    return Math.sqrt(dx * dx + dy * dy);
}

export function touchMidpoint(t1, t2, rect) {
    return {
        x: (t1.clientX + t2.clientX) / 2 - rect.left,
        y: (t1.clientY + t2.clientY) / 2 - rect.top
    };
}

export function tryControlClick(mx, my) {
    var _hb = getState();
    if (!_hb || !_hb._ctrlBtns) return false;
    for (var i = 0; i < _hb._ctrlBtns.length; i++) {
        var btn = _hb._ctrlBtns[i];
        if (mx >= btn.x && mx <= btn.x + btn.w && my >= btn.y && my <= btn.y + btn.h) {
            handleControlClick(btn.id);
            return true;
        }
    }
    return false;
}

export function checkControlHover(mx, my) {
    var _hb = getState();
    if (!_hb || !_hb._ctrlBtns) { if (_hb) _hb._ctrlHover = null; return; }
    _hb._ctrlHover = null;
    for (var i = 0; i < _hb._ctrlBtns.length; i++) {
        var btn = _hb._ctrlBtns[i];
        if (mx >= btn.x && mx <= btn.x + btn.w && my >= btn.y && my <= btn.y + btn.h) {
            _hb._ctrlHover = btn;
            return;
        }
    }
}

export function listen(target, evt, fn, opts) {
    var _hb = /** @type {HeartbeatState} */ (getState());
    target.addEventListener(evt, fn, opts);
    /** @type {NonNullable<HeartbeatState['_listeners']>} */ (_hb._listeners).push({ target: target, evt: evt, fn: fn, opts: opts });
}

// Select and pin a brick on the canvas, notifying the Rust/WASM PinnedTxPanel
// when registered (or falling back to the legacy detail modal).
function selectBrick(_hb, blip) {
    if (!_hb || !blip || !blip.txid) return;
    _hb._pinnedTxid = blip.txid;
    _hb._pinnedBlip = blip;
    _hb.autoFollow = false;
    if (typeof window.__hbSelectTx === 'function') {
        _hb.hoveredBlip = null;
        _hb.hoveredFlatline = null;
        window.__hbSelectTx(blip.txid);
    } else if (typeof window.showTxDetail === 'function') {
        window.showTxDetail(blip.txid, {
            fee: blip.fee != null ? blip.fee : null,
            vsize: blip.vsize != null ? blip.vsize : null,
            value: blip.value != null ? blip.value : null,
            feeRate: blip.feeRate != null ? blip.feeRate : null,
            firstSeen: blip.firstSeen || null
        });
    }
}

// Handle a canvas tap (touch). On a brick: opens the live in-place PinnedTxPanel
// immediately via window.__hbSelectTx when available (else falls back to two-tap
// tooltip -> showTxDetail). On a block spike: two-tap tooltip -> showBlockDetail.
function handleCanvasTap(mx, my) {
    var _hb = getState();
    if (!_hb) return;
    var vx = canvasToVirtual(mx);
    var baseline = defaultBaselineY(_hb.height) + (_hb.viewOffsetY || 0);

    // Clickable off-screen lineage edge indicator (`← N older hops` / `N newer hops →`)
    var tappedEdgePill = lineageOffscreenPillAtCanvasXY(_hb, mx, my);
    if (tappedEdgePill) {
        hbV2PanToLineageSide(tappedEdgePill.side);
        return;
    }

    // Elevated Focus Chain node or zoomed-out lineage beacon hit-test (works at any zoom)
    var tappedLinNode = lineageNodeAtCanvasXY(_hb, mx, my, 6);
    var blip = tappedLinNode ? tappedLinNode.blip : null;
    // Brick (blip) hit-test: strictly 2D against actual rendered brick bounds
    // (with a small finger-tap tolerance) so tapping empty sky above a stack
    // never picks a random brick from that column.
    if (!blip && my < baseline + 4 && _hb.zoom >= 0.8) {
        blip = blipAtCanvasXY(mx, my, baseline, 0);
        if (!blip) blip = blipAtCanvasXY(mx, my, baseline, 5);
    }
    if (blip && blip.txid) {
        if (typeof window.__hbSelectTx === 'function') {
            _hb.hoveredBlip = null;
            _hb.hoveredBlock = null;
            _hb._focusedBlock = null;
            _hb.hoveredPendingBlock = null;
            selectBrick(_hb, blip);
        } else if (_hb._pinnedBlip === blip || _hb.hoveredBlip === blip) {
            // Legacy fallback: second tap on the same brick -> open the tx detail modal.
            selectBrick(_hb, blip);
            _hb.hoveredBlip = null;
        } else {
            // Legacy fallback: first tap -> pin + show the tooltip.
            _hb._pinnedTxid = blip.txid;
            _hb._pinnedBlip = blip;
            _hb.hoveredBlip = blip;
            _hb.hoverCanvasX = mx;
            _hb.autoFollow = false;
            _hb.hoveredBlock = null;
            _hb._focusedBlock = null;
            _hb.hoveredPendingBlock = null;
        }
        return;
    }

    // Block spike (2D: must touch the PQRST spike or its #height label).
    var tapped = blockAtCanvasXY(vx, my, baseline, 10);
    if (tapped) {
        if (_hb.hoveredBlock === tapped) {
            // Second tap on the same spike -> open the block detail modal.
            if (tapped.height != null && tapped.height >= 0 && typeof window.showBlockDetail === 'function') {
                window.showBlockDetail(tapped.height);
            }
            _hb.hoveredBlock = null;
            _hb._focusedBlock = null;
        } else {
            // First tap -> select + show the tooltip.
            _hb.hoveredBlock = tapped;
            _hb._focusedBlock = null;
            _hb.hoveredPendingBlock = null;
            _hb.hoveredBlip = null;
        }
        return;
    }

    // Pending block reserved slot (only near the baseline wire).
    var tappedPending = Math.abs(my - baseline) <= 24 ? pendingBlockAtVirtualX(vx) : null;
    if (tappedPending) {
        _hb.hoveredPendingBlock = (_hb.hoveredPendingBlock === tappedPending) ? null : tappedPending;
        _hb.hoveredBlock = null;
        _hb._focusedBlock = null;
        _hb.hoveredBlip = null;
        return;
    }

    // Tapped empty space -> dismiss hover tooltips AND pinned tx panel (matches desktop click).
    _hb.hoveredBlock = null;
    _hb._focusedBlock = null;
    _hb.hoveredPendingBlock = null;
    _hb.hoveredBlip = null;
    _hb.hoveredFlatline = null;
    if (_hb._pinnedTxid || _hb._pinnedBlip) {
        _hb._pinnedTxid = null;
        _hb._pinnedBlip = null;
        if (typeof window !== 'undefined' && typeof window.__hbClearPinnedTx === 'function') {
            window.__hbClearPinnedTx();
        }
    }
}

function clearHoverState(s) {
    if (!s) return;
    s.hoveredBlip = null;
    s.hoveredBlock = null;
    s._focusedBlock = null;
    s.hoveredPendingBlock = null;
    s.hoveredFlatline = null;
    s._hoverLineageNode = null;
}

export function setupInputHandlers(canvas) {
    var _hb = /** @type {HeartbeatState} */ (getState());
    // Track listeners for cleanup in destroyHeartbeat
    _hb._listeners = [];

    // Mouse wheel & trackpad: vertical scroll steps cleanly along the (M, K)
    // physical-pixel brick lattice (instant cursor-anchored detents);
    // ctrlKey trackpad pinch stays fluid and settles onto the nearest lattice stop
    // 120ms after input pauses; Shift+wheel or horizontal two-finger swipe pans.
    listen(canvas, 'wheel', function(e) {
        if (!_hb) return;
        e.preventDefault();

        var action = computeWheelAction(e);
        if (action.kind === 'pan') {
            if (_hb._reveal && window._hbEndReveal) window._hbEndReveal();
            if (_hb._intro) { _hb._intro = null; _hb._introSweepEnd = 0; }
            clearHoverState(_hb);
            canvas.style.cursor = 'default';
            var wasZoomingPan = !!(_hb._zoomAnimRaf || _hb._zoomHoldRaf);
            stopZoomAnim();
            stopZoomHold();
            stopMomentum();
            var wheelPanDx = /** @type {number} */ (action.dx);
            _hb.viewOffset += wheelPanDx / _hb.zoom;
            recordHistoryPanDelta(_hb, wheelPanDx);
            _hb.autoFollow = false;
            checkAutoFollow();
            if (wasZoomingPan || !(_hb._pixelGridPitch > 0)) {
                scheduleLatticeSettle((_hb.width || 0) / 2, 120);
            }
            return;
        }

        var rect = canvas.getBoundingClientRect();
        var mx = e.clientX - rect.left;
        if (e.ctrlKey) {
            if (_hb._reveal && window._hbEndReveal) window._hbEndReveal();
            if (_hb._intro) { _hb._intro = null; _hb._introSweepEnd = 0; }
            clearHoverState(_hb);
            canvas.style.cursor = 'default';
            stopZoomAnim();
            stopZoomHold();
            stopMomentum();
            // Trackpad pinch: stay 100% fluid while fingers move, then
            // gently ease onto the nearest crisp (M, K) lattice stop.
            _hb._wheelZoomAccum = 0;
            applyZoomAt(_hb, _hb.zoom * /** @type {number} */ (action.factor), mx);
            scheduleLatticeSettle(mx, 120);
            return;
        }

        var wScale = e.deltaMode === 1 ? 16 : (e.deltaMode === 2 ? 400 : 1);
        var wDy = (e.deltaY || 0) * wScale;
        if (wDy === 0) return;
        var dir = 0;
        if (e.deltaMode !== 0 || Math.abs(wDy) >= 24) {
            // Discrete mouse-wheel notch -> immediate 1-detent step
            _hb._wheelZoomAccum = 0;
            dir = wDy < 0 ? 1 : -1;
        } else {
            // Fine/free-spin wheel or smooth two-finger vertical scroll ->
            // accumulate until one detent threshold without aborting an in-flight preset jump.
            var prevAcc = _hb._wheelZoomAccum || 0;
            if (prevAcc !== 0 && ((prevAcc > 0) !== (wDy > 0))) prevAcc = 0;
            var nextAcc = prevAcc + wDy;
            if (Math.abs(nextAcc) < 32) {
                _hb._wheelZoomAccum = nextAcc;
                return;
            }
            dir = nextAcc < 0 ? 1 : -1;
            _hb._wheelZoomAccum = 0;
        }

        if (_hb._reveal && window._hbEndReveal) window._hbEndReveal();
        if (_hb._intro) { _hb._intro = null; _hb._introSweepEnd = 0; }
        clearHoverState(_hb);
        canvas.style.cursor = 'default';
        // Only chain off an in-flight target moving in the SAME direction as `dir`
        // so scrolling OUT mid-way through a 20x zoom-in preset never jumps IN.
        var prevAnimTarget = _hb._zoomAnimTarget;
        var sameDirTarget = (typeof prevAnimTarget === 'number' && prevAnimTarget > 0)
            && (dir > 0 ? prevAnimTarget >= _hb.zoom : prevAnimTarget <= _hb.zoom);
        var baseZ = sameDirTarget ? /** @type {number} */ (prevAnimTarget) : _hb.zoom;
        stopZoomAnim();
        stopZoomHold();
        stopMomentum();
        var stepped = stepBrickLattice(baseZ, _hb.dpr, dir, _hb.minZoom, _hb.maxZoom);
        animateZoomTo(stepped.zoom, mx, 0);
    }, { passive: false });

    // Safari macOS trackpad pinch (1:1 scale) + iOS Safari browser page-zoom block.
    // On iOS Safari, 2-finger touch pinch fires BOTH `touch*` and `gesture*`; always
    // preventDefault() so Safari never zooms the whole page, while letting the 2D
    // touch pinch handler own zoom/pan when `_hb._pinching` is active.
    listen(canvas, 'gesturestart', function(e) {
        if (!_hb) return;
        if (e.cancelable !== false) e.preventDefault();
        if (_hb._pinching) return;
        if (_hb._reveal && window._hbEndReveal) window._hbEndReveal();
        if (_hb._intro) { _hb._intro = null; _hb._introSweepEnd = 0; }
        clearHoverState(_hb);
        canvas.style.cursor = 'default';
        stopZoomAnim();
        stopZoomHold();
        stopMomentum();
        var rect = canvas.getBoundingClientRect();
        _hb._gestureActive = true;
        _hb._gestureStartZoom = _hb.zoom;
        _hb._gestureAnchorX = (typeof e.clientX === 'number' ? e.clientX - rect.left : _hb.width / 2);
        _hb._gestureAnchorVx = canvasToVirtual(_hb._gestureAnchorX);
    }, { passive: false });

    listen(canvas, 'gesturechange', function(e) {
        if (!_hb) return;
        if (e.cancelable !== false) e.preventDefault();
        if (_hb._pinching || !_hb._gestureActive) return;
        var scale = typeof e.scale === 'number' && e.scale > 0 ? e.scale : 1;
        var nextZoom = Math.max(_hb.minZoom, Math.min(_hb.maxZoom, /** @type {number} */ (_hb._gestureStartZoom) * scale));
        _hb.zoom = nextZoom;
        _hb._pixelGridPitch = 0;
        _hb._pixelGridGroup = 0;
        _hb.viewOffset = /** @type {number} */ (_hb._gestureAnchorVx) - /** @type {number} */ (_hb._gestureAnchorX) / nextZoom;
        _hb._histPanRightPx = 0;
        clampViewOffsetY(_hb);
        if (_hb._focusedBlock) {
            _hb._focusedBlock = null;
            _hb.hoveredBlock = null;
        }
        checkAutoFollow();
    }, { passive: false });

    listen(canvas, 'gestureend', function(e) {
        if (!_hb) return;
        if (e.cancelable !== false) e.preventDefault();
        var wasGesture = !!_hb._gestureActive;
        _hb._gestureActive = false;
        if (wasGesture) {
            scheduleLatticeSettle(_hb._gestureAnchorX, 40);
        }
    }, { passive: false });

    // Multi-touch page-zoom shield on `#heartbeat-stage` (falling back to
    // `#heartbeat-canvas-wrap`): if one finger starts on the canvas and the
    // second finger clips an overlay edge (Pinned TX panel or Spotlight HUD),
    // block browser page pinch-zoom without affecting single-finger scrolling.
    var canvasWrap = (typeof document !== 'undefined' && typeof document.getElementById === 'function')
        ? (document.getElementById('heartbeat-stage') || document.getElementById('heartbeat-canvas-wrap'))
        : null;
    if (canvasWrap && canvasWrap !== canvas) {
        listen(canvasWrap, 'touchstart', function(e) {
            if (e.touches && e.touches.length >= 2 && e.cancelable) e.preventDefault();
        }, { passive: false });
        listen(canvasWrap, 'touchmove', function(e) {
            if (e.touches && e.touches.length >= 2 && e.cancelable) e.preventDefault();
        }, { passive: false });
        listen(canvasWrap, 'gesturestart', function(e) {
            if (e.cancelable !== false) e.preventDefault();
        }, { passive: false });
        listen(canvasWrap, 'gesturechange', function(e) {
            if (e.cancelable !== false) e.preventDefault();
        }, { passive: false });
    }

    // Double-click empty canvas space to zoom in 2.5x toward cursor (Alt/Shift zooms out).
    listen(canvas, 'dblclick', function(e) {
        if (!_hb) return;
        var rect = canvas.getBoundingClientRect();
        var mx = e.clientX - rect.left;
        var my = e.clientY - rect.top;
        // Ignore clicks on bricks, block spikes, or canvas control buttons.
        if (_hb._ctrlBtns) {
            for (var bi = 0; bi < _hb._ctrlBtns.length; bi++) {
                var btn = _hb._ctrlBtns[bi];
                if (mx >= btn.x && mx <= btn.x + btn.w && my >= btn.y && my <= btn.y + btn.h) return;
            }
        }
        var baseline = defaultBaselineY(_hb.height) + (_hb.viewOffsetY || 0);
        if (lineageOffscreenPillAtCanvasXY(_hb, mx, my)) return;
        if (lineageNodeAtCanvasXY(_hb, mx, my, 3)) return;
        if (my < baseline + 4 && _hb.zoom >= 0.8 && blipAtCanvasXY(mx, my, baseline, 2)) return;
        if (blockAtCanvasXY(canvasToVirtual(mx), my, baseline, 8)) return;

        var baseZoom = _hb._zoomAnimTarget || _hb.zoom;
        var target = (e.altKey || e.shiftKey) ? (baseZoom / 2.5) : (baseZoom * 2.5);
        var snappedDbl = snapZoomClamped(target, _hb.dpr, 'nearest', _hb.minZoom, _hb.maxZoom);
        animateZoomTo(snappedDbl.zoom, mx, 180);
    });

    // Wire press-and-hold on HTML - / + zoom buttons (mouse, trackpad, & touch)
    // plus the interactive zoom-level readout popover (log slider + 4 presets).
    setupZoomControls();

    // Mouse drag: primary button click-and-drag to pan (ignore right/middle clicks)
    listen(canvas, 'mousedown', function(e) {
        if (!_hb) return;
        if (typeof e.button === 'number' && e.button !== 0) return;
        if (_hb._reveal && window._hbEndReveal) window._hbEndReveal(); // user takes over
        if (_hb._intro) _hb._intro = null;

        stopZoomAnim();
        stopZoomHold();
        stopMomentum();
        _hb.isDragging = true;
        _hb._focusedBlock = null;
        _hb.autoFollow = false; // release immediately so drag isn't fought
        _hb.dragStartX = e.clientX;
        _hb.dragStartY = e.clientY;
        _hb.dragStartOffset = _hb.viewOffset;
        _hb.dragStartOffsetY = _hb.viewOffsetY || 0;
        _hb._lastDragX = e.clientX;
        _hb._lastDragTime = Date.now();
        _hb._dragVelocity = 0;
        canvas.style.cursor = 'grabbing';
    });

    listen(window, 'blur', function() {
        if (!_hb) return;
        if (_hb.isDragging || _hb._pinching || _hb._gestureActive) {
            _hb.isDragging = false;
            _hb._pinching = false;
            _hb._gestureActive = false;
            _hb._touchLocked = null;
            _hb._dragVelocity = 0;
            canvas.style.cursor = 'default';
            stopMomentum();
            if (!(_hb._pixelGridPitch > 0)) {
                scheduleLatticeSettle((_hb.width || 0) / 2, 60);
            }
        }
    });

    listen(window, 'mousemove', function(e) {
        if (!_hb) return;

        if (_hb.isDragging) {
            var dx = e.clientX - _hb.dragStartX;
            var dy = e.clientY - (_hb.dragStartY || e.clientY);
            // Match `click`'s `dragDist > 6` tolerance so 4-6px trackpad
            // click jitter never clears `hoveredBlip` before `click` runs.
            if (Math.abs(dx) + Math.abs(dy) > 6) {
                clearHoverState(_hb);
            }
            var stepMouseRight = (_hb._lastDragX != null ? _hb._lastDragX : e.clientX) - e.clientX;
            _hb.viewOffset = _hb.dragStartOffset - dx / _hb.zoom;
            _hb.viewOffsetY = (_hb.dragStartOffsetY || 0) + dy;
            recordHistoryPanDelta(_hb, stepMouseRight);
            clampViewOffsetY(_hb);
            _hb.autoFollow = false;
            // Track velocity for momentum (clamped to prevent flyaway on tiny dt)
            var now = Date.now();
            var dt = now - (_hb._lastDragTime || now);
            if (dt > 0) {
                var rawVel = (e.clientX - (_hb._lastDragX || e.clientX)) / dt;
                _hb._dragVelocity = Math.max(-60, Math.min(60, rawVel));
            }
            _hb._lastDragX = e.clientX;
            _hb._lastDragTime = now;
            checkAutoFollow();
        } else {
            // Mobile browsers fire a synthetic compatibility `mousemove` right
            // after `touchend`, which would otherwise resurrect `hoveredBlip`
            // behind the newly opened Pinned TX Drawer.
            if (_hb._lastTouchTime && (Date.now() - _hb._lastTouchTime) < 800) {
                return;
            }
            // Real mouse motion after the synthetic touch window restores
            // desktop hover semantics on hybrid touch/mouse laptops.
            if (_hb._isTouch) _hb._isTouch = false;
            // Hover detection: ignore events whose target is an HTML overlay
            // sitting above the canvas (such as the bottom TX drawer or banners)
            // so ghost canvas tooltips never fire underneath UI chrome.
            var overCanvas = (!e.target || e.target === canvas);
            var rect = canvas.getBoundingClientRect();
            var mx = e.clientX - rect.left;
            var my = e.clientY - rect.top;
            if (overCanvas && mx >= 0 && mx <= _hb.width && my >= 0 && my <= _hb.height) {
                var vx = canvasToVirtual(mx);
                var baseline = defaultBaselineY(_hb.height) + (_hb.viewOffsetY || 0);
                _hb._focusedBlock = null;
                var overEdgePill = lineageOffscreenPillAtCanvasXY(_hb, mx, my);
                var overLinNode = overEdgePill ? null : lineageNodeAtCanvasXY(_hb, mx, my, 3);
                _hb._hoverLineageNode = overLinNode || null;
                _hb.hoveredBlock = (overEdgePill || overLinNode) ? null : blockAtCanvasXY(vx, my, baseline, 10);
                _hb.hoveredPendingBlock = (!overEdgePill && !overLinNode && !_hb.hoveredBlock && Math.abs(my - baseline) <= 24)
                    ? pendingBlockAtVirtualX(vx) : null;
                _hb.hoveredBlip = overLinNode ? overLinNode.blip : null;
                _hb.hoveredFlatline = null;

                if (!overEdgePill && !_hb.hoveredBlip && !_hb.hoveredBlock && !_hb.hoveredPendingBlock) {
                    // Strict 2D brick hit test across all interactive zoom levels
                    // (>= 0.8x): exact box first, with a 2px tolerance below 4x so
                    // slender bricks stay easy to hover while empty sky above a
                    // stack never triggers a random brick tooltip.
                    if (my < baseline + 2 && _hb.zoom >= 0.8) {
                        _hb.hoveredBlip = blipAtCanvasXY(mx, my, baseline, 0);
                        if (!_hb.hoveredBlip && _hb.zoom < 4) {
                            _hb.hoveredBlip = blipAtCanvasXY(mx, my, baseline, 2);
                        }
                    }
                    // Flatline tooltip only when cursor sits directly on the EKG
                    // baseline wire itself, never in the empty space below it.
                    if (!_hb.hoveredBlip && Math.abs(my - baseline) <= 8) {
                        _hb.hoveredFlatline = flatlineAtVirtualX(vx);
                    }
                }
                _hb.hoverCanvasX = overLinNode ? overLinNode.cx : mx;
                canvas.style.cursor = overEdgePill ? 'pointer'
                    : _hb.hoveredBlock ? 'pointer'
                    : _hb.hoveredPendingBlock ? 'help'
                    : _hb.hoveredBlip ? 'pointer'
                    : _hb.hoveredFlatline ? 'crosshair' : 'default';
            } else {
                // Keep a search-focused block highlighted/tooltipped while the
                // cursor sits over the search bar outside the canvas (e.g. Enter
                // key + feedback banner shift).
                if (!_hb._focusedBlock || _hb.hoveredBlock !== _hb._focusedBlock) {
                    _hb.hoveredBlock = null;
                }
                _hb.hoveredPendingBlock = null;
                _hb.hoveredBlip = null;
                _hb._hoverLineageNode = null;
                _hb.hoveredFlatline = null;
            }
        }
    });

    listen(window, 'mouseup', function() {
        if (!_hb) return;
        if (_hb.isDragging) {
            _hb.isDragging = false;
            canvas.style.cursor = 'default';
            // Suppress fling after a stationary hold (> 80ms since last drag move)
            var staleDrag = (Date.now() - (_hb._lastDragTime || 0)) > 80;
            var vel = staleDrag ? 0 : (_hb._dragVelocity || 0);
            if (Math.abs(vel) > 0.1) {
                startMomentum(vel);
            } else {
                checkAutoFollow();
                if (!(_hb._pixelGridPitch > 0)) {
                    scheduleLatticeSettle((_hb.width || 0) / 2, 60);
                }
            }
        }
    });

    listen(canvas, 'click', function(e) {
        if (!_hb) return;
        if (_hb._touchTapped) { _hb._touchTapped = false; return; }
        // Ignore synthetic compatibility clicks fired by mobile browsers right
        // after touch gestures so tiny thumb jitter during touchend never falls
        // through and dismisses an open Pinned TX Drawer.
        if (_hb._lastTouchTime && (Date.now() - _hb._lastTouchTime) < 800) {
            return;
        }
        var dragDist = Math.abs(e.clientX - (_hb.dragStartX != null ? _hb.dragStartX : e.clientX))
            + Math.abs(e.clientY - (_hb.dragStartY != null ? _hb.dragStartY : e.clientY));
        if (dragDist > 6) return;
        var clickRect = canvas.getBoundingClientRect();
        var clickMx = e.clientX - clickRect.left;
        var clickMy = e.clientY - clickRect.top;
        // Clickable off-screen lineage edge indicator (`← N older hops` / `N newer hops →`)
        var clickedEdgePill = lineageOffscreenPillAtCanvasXY(_hb, clickMx, clickMy);
        if (clickedEdgePill) {
            hbV2PanToLineageSide(clickedEdgePill.side);
            return;
        }
        // Elevated Focus Chain tile or zoomed-out lineage beacon takes priority over background bricks
        var clickedLinNode = lineageNodeAtCanvasXY(_hb, clickMx, clickMy, 3);
        if (clickedLinNode && clickedLinNode.blip && clickedLinNode.blip.txid) {
            selectBrick(_hb, clickedLinNode.blip);
            return;
        }
        // Click on a brick -> pin it and notify live PinnedTxPanel (or fallback detail modal)
        if (_hb.hoveredBlip && _hb.hoveredBlip.txid) {
            selectBrick(_hb, _hb.hoveredBlip);
        } else if (_hb.hoveredBlock && _hb.hoveredBlock.height != null && _hb.hoveredBlock.height >= 0 && typeof window.showBlockDetail === 'function') {
            // Clicking a block spike -> open block detail modal (including Genesis #0)
            window.showBlockDetail(_hb.hoveredBlock.height);
        } else if (!_hb.hoveredPendingBlock) {
            // Click on empty canvas space -> dismiss hover tooltips & pinned tx selection
            _hb.hoveredBlock = null;
            _hb._focusedBlock = null;
            _hb.hoveredPendingBlock = null;
            _hb.hoveredBlip = null;
            _hb.hoveredFlatline = null;
            _hb._pinnedTxid = null;
            _hb._pinnedBlip = null;
            if (typeof window.__hbClearPinnedTx === 'function') {
                window.__hbClearPinnedTx();
            }
        }
    });

    // Keyboard shortcuts (ignored when typing in inputs, composing, or holding modifiers)
    listen(window, 'keydown', function(e) {
        if (!_hb || !e || e.defaultPrevented || e.isComposing || e.metaKey || e.ctrlKey || e.altKey) return;
        var k = e.key;
        if (k === 'Escape') {
            var zoomPop = typeof document !== 'undefined'
                ? document.getElementById('heartbeat-zoom-popover')
                : null;
            if (zoomPop && !zoomPop.classList.contains('hidden')) {
                setZoomPopoverOpen(false);
                return;
            }
            var hintEl = typeof document !== 'undefined'
                ? document.getElementById('heartbeat-hint-overlay')
                : null;
            if (hintEl && !hintEl.classList.contains('hidden')) {
                hintEl.click();
                return;
            }
            var lmClose = typeof document !== 'undefined'
                ? document.getElementById('heartbeat-landmarks-close')
                : null;
            if (lmClose) {
                lmClose.click();
                return;
            }
        }
        // Never steal keyboard shortcuts (Escape, Space, arrows, L/F/M) while an
        // overlay modal such as the Package Tree Inspector or Landmarks dialog is open.
        if (typeof document !== 'undefined' && typeof document.querySelector === 'function'
            && document.querySelector('[role="dialog"][aria-modal="true"]')) {
            return;
        }
        var active = /** @type {HTMLElement | null} */ (typeof document !== 'undefined' ? document.activeElement : null);
        var activeTag = active && active.tagName ? active.tagName.toUpperCase() : '';
        if (active && (activeTag === 'INPUT' || activeTag === 'TEXTAREA' || activeTag === 'SELECT' || active.isContentEditable)) {
            return;
        }
        if (k === 'Escape') {
            var hadPinned = !!(_hb._pinnedTxid || _hb._pinnedBlip);
            _hb.hoveredBlock = null;
            _hb._focusedBlock = null;
            _hb.hoveredPendingBlock = null;
            _hb.hoveredBlip = null;
            _hb.hoveredFlatline = null;
            _hb._pinnedTxid = null;
            _hb._pinnedBlip = null;
            if (hadPinned && typeof window.__hbClearPinnedTx === 'function') {
                window.__hbClearPinnedTx();
            }
            return;
        }
        if (e.repeat) return;
        if (k === '/') {
            var searchEl = /** @type {HTMLInputElement | null} */ (typeof document !== 'undefined' ? document.getElementById('heartbeat-tx-search') : null);
            if (searchEl) {
                e.preventDefault();
                searchEl.focus();
                if (typeof searchEl.select === 'function') searchEl.select();
            }
            return;
        }
        if (k === ' ' || k === 'Spacebar') {
            if (e.shiftKey) return;
            var activeRole = (active && typeof active.getAttribute === 'function')
                ? active.getAttribute('role')
                : null;
            if (activeTag === 'BUTTON' || activeTag === 'A' || activeTag === 'SUMMARY'
                || activeRole === 'button' || activeRole === 'link') {
                return;
            }
            e.preventDefault();
            handleControlClick('pause');
        } else if (k === 'l' || k === 'L') {
            handleControlClick('live');
        } else if (k === 'f' || k === 'F') {
            handleControlClick('fit');
        } else if (k === 'ArrowLeft') {
            e.preventDefault();
            handleControlClick('prev');
        } else if (k === 'ArrowRight') {
            e.preventDefault();
            handleControlClick('next');
        } else if (k === '+' || k === '=') {
            handleControlClick('zoomIn');
        } else if (k === '-' || k === '_') {
            handleControlClick('zoomOut');
        } else if (k === 'm' || k === 'M') {
            handleControlClick('sound');
        }
    });

    // Touch support: 1 finger = pan with momentum (vertical falls through to page scroll),
    // 2 fingers = canvas pinch-to-zoom (`passive: false` + `touch-pan-y` blocks browser page zoom).
    function beginPinchGesture(t1, t2) {
        _hb._pinching = true;
        _hb._gestureWasPinch = true; // don't fire a tap when fingers lift
        _hb.isDragging = false;
        _hb._touchLocked = 'pinch';
        _hb._touchMaxTravel = 999;
        _hb.hoveredBlock = null;
        _hb.hoveredPendingBlock = null;
        _hb.hoveredBlip = null;
        _hb._hoverLineageNode = null;
        _hb.hoveredFlatline = null;
        _hb._pinchStartDist = touchDistance(t1, t2);
        _hb._pinchStartZoom = _hb.zoom;
        var rect = canvas.getBoundingClientRect();
        _hb._pinchMid = touchMidpoint(t1, t2, rect);
        _hb._pinchVx = canvasToVirtual(_hb._pinchMid.x);
        _hb._pinchLastMidY = _hb._pinchMid.y;
    }

    listen(canvas, 'touchstart', function(e) {
        if (!_hb) return;
        _hb._isTouch = true; // enables tap-to-select tooltips + "tap again" hints
        _hb._lastTouchTime = Date.now();
        if (_hb._reveal && window._hbEndReveal) window._hbEndReveal(); // user takes over
        if (_hb._focusedBlock) {
            _hb._focusedBlock = null;
            _hb.hoveredBlock = null;
        }
        stopZoomAnim();
        stopZoomHold();
        stopMomentum();

        if (e.touches.length >= 2) {
            // Prevent browser page pinch-zoom IMMEDIATELY when the 2nd finger lands
            if (e.cancelable) e.preventDefault();
            beginPinchGesture(e.touches[0], e.touches[1]);
        } else if (e.touches.length === 1) {
            // Pan start: don't commit to horizontal drag yet
            _hb._pinching = false;
            _hb._gestureWasPinch = false; // a fresh single-finger touch can be a tap
            _hb.isDragging = false;
            _hb._touchLocked = null; // null = undecided, 'h' = horizontal, 'v' = vertical
            _hb._touchMaxTravel = 0;
            _hb._touchStartX = e.touches[0].clientX;
            _hb._touchStartY = e.touches[0].clientY;
            _hb.dragStartX = e.touches[0].clientX;
            _hb.dragStartY = e.touches[0].clientY;
            _hb.dragStartOffset = _hb.viewOffset;
            _hb.dragStartOffsetY = _hb.viewOffsetY || 0;
            _hb._lastDragX = e.touches[0].clientX;
            _hb._lastDragTime = Date.now();
            _hb._dragVelocity = 0;
        }
    }, { passive: false });

    listen(canvas, 'touchmove', function(e) {
        if (!_hb) return;

        if (e.touches.length >= 2) {
            if (e.cancelable) e.preventDefault();
            if (!_hb._pinching) {
                beginPinchGesture(e.touches[0], e.touches[1]);
                return;
            }
            // Two-finger gesture = pinch-zoom AND 2D pan in one motion (maps-style).
            var rect = canvas.getBoundingClientRect();
            var dist = touchDistance(e.touches[0], e.touches[1]);
            if (!(/** @type {number} */ (_hb._pinchStartDist) > 0) || !(dist > 0)) return;
            var mid = touchMidpoint(e.touches[0], e.touches[1], rect);
            var prevMidX = _hb._pinchMid ? _hb._pinchMid.x : mid.x;
            var scale = dist / /** @type {number} */ (_hb._pinchStartDist);
            var newZoom = Math.max(_hb.minZoom, Math.min(_hb.maxZoom, /** @type {number} */ (_hb._pinchStartZoom) * scale));
            _hb.zoom = newZoom;
            _hb._pixelGridPitch = 0;
            _hb._pixelGridGroup = 0;
            _hb._pinchMid = mid;
            // Horizontal: keep the virtual point grabbed at gesture start glued under
            // the CURRENT finger midpoint, so the gesture zooms and pans left/right.
            _hb.viewOffset = /** @type {number} */ (_hb._pinchVx) - mid.x / newZoom;
            recordHistoryPanDelta(_hb, prevMidX - mid.x);
            // Vertical: accumulate the midpoint's y travel into viewOffsetY. It's a
            // screen-space offset (not zoom-scaled) to match the baseline convention
            // and the mouse-drag path. Clamp so you can reach the tallest stack only.
            _hb.viewOffsetY = (_hb.viewOffsetY || 0) + (mid.y - /** @type {number} */ (_hb._pinchLastMidY));
            _hb._pinchLastMidY = mid.y;
            clampViewOffsetY(_hb);
            _hb.autoFollow = false;
        } else if (e.touches.length === 1) {
            var tdx = Math.abs(e.touches[0].clientX - /** @type {number} */ (_hb._touchStartX));
            var tdy = Math.abs(e.touches[0].clientY - /** @type {number} */ (_hb._touchStartY));
            var travel = Math.max(tdx, tdy);
            if (travel > (_hb._touchMaxTravel || 0)) _hb._touchMaxTravel = travel;
            // Decide direction on first significant move (>= 12px Manhattan or >= 10px single-axis)
            if (!_hb._touchLocked) {
                if (travel < 10 && (tdx + tdy) < 12) return;
                _hb._touchLocked = tdx > tdy ? 'h' : 'v';
                _hb.hoveredBlock = null;
                _hb.hoveredPendingBlock = null;
                _hb.hoveredBlip = null;
                _hb._hoverLineageNode = null;
                _hb.hoveredFlatline = null;
                if (_hb._touchLocked === 'h') {
                    _hb.isDragging = true;
                    _hb.autoFollow = false;
                }
            }
            if (_hb._touchLocked === 'v') return; // let browser handle vertical scroll
            if (e.cancelable) e.preventDefault(); // horizontal pan — block scroll
            // Pan
            var dx = e.touches[0].clientX - _hb.dragStartX;
            var stepTouchRight = (_hb._lastDragX != null ? _hb._lastDragX : e.touches[0].clientX) - e.touches[0].clientX;
            _hb.viewOffset = _hb.dragStartOffset - dx / _hb.zoom;
            recordHistoryPanDelta(_hb, stepTouchRight);
            _hb.autoFollow = false;
            // Track velocity (clamped to prevent flyaway on tiny dt)
            var now = Date.now();
            var dt = now - (_hb._lastDragTime || now);
            if (dt > 0) {
                var rawVel = (e.touches[0].clientX - (_hb._lastDragX || e.touches[0].clientX)) / dt;
                _hb._dragVelocity = Math.max(-60, Math.min(60, rawVel));
            }
            _hb._lastDragX = e.touches[0].clientX;
            _hb._lastDragTime = now;
            checkAutoFollow();
        }
    }, { passive: false });

    listen(canvas, 'touchend', function(e) {
        if (!_hb) return;
        _hb._lastTouchTime = Date.now();
        var wasDragging = _hb.isDragging;
        _hb._touchLocked = null; // reset direction lock for next touch
        _hb._touchTapped = false; // reset per touchend

        if (_hb._pinching) {
            _hb._pinching = false;
            var settlePinchX = _hb._pinchMid ? _hb._pinchMid.x : ((_hb.width || 0) / 2);
            // Re-anchor remaining single finger so lifting one pinch finger
            // never teleports the viewport back to the stale pre-pinch offset.
            if (e.touches && e.touches.length === 1) {
                _hb._touchLocked = 'h';
                _hb.isDragging = true;
                _hb._touchStartX = e.touches[0].clientX;
                _hb._touchStartY = e.touches[0].clientY;
                _hb.dragStartX = e.touches[0].clientX;
                _hb.dragStartOffset = _hb.viewOffset;
                _hb._lastDragX = e.touches[0].clientX;
                _hb._lastDragTime = Date.now();
                _hb._dragVelocity = 0;
            } else {
                scheduleLatticeSettle(settlePinchX, 60);
            }
            checkAutoFollow();
            return;
        }

        if (wasDragging) {
            _hb.isDragging = false;
            // Momentum (suppressed after a stationary finger hold)
            var staleTouch = (Date.now() - (_hb._lastDragTime || 0)) > 80;
            var vel = staleTouch ? 0 : (_hb._dragVelocity || 0);
            if (Math.abs(vel) > 0.1) {
                startMomentum(vel);
            } else {
                checkAutoFollow();
                if (!(_hb._pixelGridPitch > 0)) {
                    scheduleLatticeSettle((_hb.width || 0) / 2, 60);
                }
            }
        }

        // Tap detection: only fire on a clean stationary single-finger tap
        // (never after a pinch, horizontal pan drag, or swipe that drifted >= 12px).
        if (!_hb._gestureWasPinch && !wasDragging && (_hb._touchMaxTravel || 0) < 12
            && e.changedTouches && e.changedTouches.length === 1) {
            var rect = canvas.getBoundingClientRect();
            var ex = e.changedTouches[0].clientX, ey = e.changedTouches[0].clientY;
            var movedX = Math.abs(ex - (_hb._touchStartX != null ? _hb._touchStartX : ex));
            var movedY = Math.abs(ey - (_hb._touchStartY != null ? _hb._touchStartY : ey));
            if (movedX < 12 && movedY < 12) {
                handleCanvasTap(ex - rect.left, ey - rect.top);
                _hb._touchTapped = true; // suppress the synthetic click that follows
            }
        }
    });

    listen(canvas, 'touchcancel', function() {
        if (!_hb) return;
        _hb._pinching = false;
        _hb._gestureWasPinch = false;
        _hb._gestureActive = false;
        _hb.isDragging = false;
        _hb._touchLocked = null;
        _hb._dragVelocity = 0;
        stopMomentum();
        if (!(_hb._pixelGridPitch > 0)) {
            scheduleLatticeSettle((_hb.width || 0) / 2, 60);
        }
    });
}

// Speaker icon and Notable-only desk toggle reflect the current audio mode.
function syncSoundButton() {
    var mode = getSoundMode();
    var on = mode !== 'off';
    var notableOnly = mode === 'notable';
    var onSvg = document.getElementById('heartbeat-sound-on-svg');
    var offSvg = document.getElementById('heartbeat-sound-off-svg');
    if (onSvg && offSvg) {
        onSvg.classList.toggle('hidden', !on);
        offSvg.classList.toggle('hidden', on);
    } else {
        var icon = document.getElementById('heartbeat-btn-sound-icon');
        if (icon) icon.textContent = on ? '\u{1F50A}' : '\u{1F507}';
    }
    var btn = document.getElementById('heartbeat-btn-sound');
    if (btn) {
        btn.setAttribute('aria-pressed', on ? 'true' : 'false');
        btn.setAttribute('data-tip', mode === 'notable'
            ? 'Sound on: notable txs only (M to mute)'
            : (on ? 'Block sound on (M)' : 'Sound muted (M)'));
        if (mode === 'all') {
            btn.style.color = '#7ed4ab';
            btn.style.background = 'rgba(60,179,124,0.14)';
        } else if (notableOnly) {
            btn.style.color = '#edc474';
            btn.style.background = 'rgba(224,165,60,0.14)';
        } else {
            btn.style.color = '';
            btn.style.background = '';
        }
    }
    var notableBtn = document.getElementById('heartbeat-btn-sound-notable');
    if (notableBtn) {
        notableBtn.setAttribute('aria-pressed', notableOnly ? 'true' : 'false');
        notableBtn.setAttribute('data-tip', notableOnly
            ? 'Notable-only sound active (blocks muted)'
            : 'Switch to sound only on notable txs');
        if (notableOnly) {
            notableBtn.style.color = '#edc474';
            notableBtn.style.background = 'rgba(224,165,60,0.14)';
        } else {
            notableBtn.style.color = '';
            notableBtn.style.background = '';
        }
    }
}

export function initSoundButton() {
    var on = isSoundEnabled();
    syncSoundButton();
    if (on) unlockAudioOnGesture();
}

export function handleControlClick(id) {
    // Handled before the preamble below: the sound toggles change no view state, so they
    // must not cancel an in-progress reveal the way a zoom or pause press does.
    if (id === 'sound') {
        var on = toggleSound();
        syncSoundButton();
        return on; // window._hbToggleSound() reports this
    }
    if (id === 'sound_notable') {
        var mode = toggleNotableOnly();
        syncSoundButton();
        return mode;
    }
    var _hb = getState();
    if (!_hb) return;
    // Any explicit control press ends an in-progress block reveal (finalizing the
    // leftover placement) or first-load intro so neither fights the user's view.
    var wasInterruptedIntroOrZoom = !!(_hb._intro || _hb._zoomAnimRaf || _hb._zoomHoldRaf);
    if (_hb._reveal && window._hbEndReveal) window._hbEndReveal();
    _hb._intro = null;
    if (id !== 'zoomIn' && id !== 'zoomOut') {
        stopZoomAnim();
        stopZoomHold();
        if (id !== 'fit' && wasInterruptedIntroOrZoom && !(_hb._pixelGridPitch > 0)) {
            var cSnap = snapZoomClamped(_hb.zoom, _hb.dpr, 'nearest', _hb.minZoom, _hb.maxZoom);
            var cCenterVx = canvasToVirtual((_hb.width || 0) / 2);
            _hb.zoom = cSnap.zoom;
            syncPixelGridLock(_hb);
            _hb.viewOffset = cCenterVx - ((_hb.width || 0) / 2) / _hb.zoom;
        }
    }
    switch (id) {
        case 'pause':
            _hb.paused = !_hb.paused;
            if (_hb.paused) {
                _hb.autoFollow = false;
            } else {
                // Resume: re-engage LIVE if the tip is visibly on screen, else play in place
                _hb._playResumeOffset = _hb.viewOffset;
                checkAutoFollow();
            }
            break;
        case 'prev':
            // Scroll to the previous block segment
            var centerVX = canvasToVirtual(_hb.width / 2);
            for (var i = _hb.timeline.length - 1; i >= 0; i--) {
                var seg = _hb.timeline[i];
                if (seg.type === 'block' && seg.x_end < centerVX - 10) {
                    _hb.autoFollow = false;
                    _hb.paused = true;
                    clearHoverState(_hb);
                    var mid = (seg.x_start + seg.x_end) / 2;
                    _hb.viewOffset = mid - _hb.width / 2 / _hb.zoom;
                    _hb._histPanRightPx = 0;
                    break;
                }
            }
            break;
        case 'next':
            // Scroll forward to the next block segment (works in both LIVE & Historical views)
            var centerVXNext = canvasToVirtual(_hb.width / 2);
            for (var ni = 0; ni < _hb.timeline.length; ni++) {
                var nSeg = _hb.timeline[ni];
                if (nSeg.type === 'block' && nSeg.x_start > centerVXNext + 10) {
                    _hb.autoFollow = false;
                    _hb.paused = true;
                    clearHoverState(_hb);
                    var nMid = (nSeg.x_start + nSeg.x_end) / 2;
                    _hb.viewOffset = nMid - _hb.width / 2 / _hb.zoom;
                    _hb._histPanRightPx = 0;
                    break;
                }
            }
            break;
        case 'zoomIn':
            var cx = _hb.width / 2;
            var baseIn = _hb._zoomAnimTarget || _hb.zoom;
            var effDprIn = (_hb.dpr && _hb.dpr > 0) ? _hb.dpr : 1;
            var nextInStop = stepBrickLattice(baseIn, effDprIn, 1, _hb.minZoom, _hb.maxZoom, 1.5);
            animateZoomTo(nextInStop.zoom, cx, 0);
            break;
        case 'zoomOut':
            var cx2 = _hb.width / 2;
            var baseOut = _hb._zoomAnimTarget || _hb.zoom;
            var effDprOut = (_hb.dpr && _hb.dpr > 0) ? _hb.dpr : 1;
            var nextOutStop = stepBrickLattice(baseOut, effDprOut, -1, _hb.minZoom, _hb.maxZoom, 1.5);
            animateZoomTo(nextOutStop.zoom, cx2, 0);
            break;
        case 'center':
            clearHoverState(_hb);
            if (_hb._viewMode === 'history') {
                // Re-center on the requested historical target block (or window midpoint)
                /** @type {BlockSegment | null} */
                var hTarget = null;
                for (var hti = 0; hti < _hb.timeline.length; hti++) {
                    if (/** @type {BlockSegment} */ (_hb.timeline[hti])._historyTarget) { hTarget = /** @type {BlockSegment} */ (_hb.timeline[hti]); break; }
                }
                if (hTarget) {
                    var hMid = (hTarget.x_start + hTarget.x_end) / 2;
                    _hb.viewOffset = hMid - (_hb.width * 0.5) / _hb.zoom;
                } else if (_hb.timeline.length > 0) {
                    var hFirst = _hb.timeline[0];
                    var hLast = _hb.timeline[_hb.timeline.length - 1];
                    var hSpanMid = (hFirst.x_start + (hLast.x_end !== null ? hLast.x_end : _hb.virtualX)) / 2;
                    _hb.viewOffset = hSpanMid - (_hb.width * 0.5) / _hb.zoom;
                }
                _hb.viewOffsetY = 0;
                _hb._histPanRightPx = 0;
                break;
            }
            // Center viewport on the live head and reset vertical pan
            _hb._liveHeadFrac = null;
            _hb.viewOffset = _hb.virtualX - (_hb.width * HEAD_POSITION_FRAC) / _hb.zoom;
            _hb.viewOffsetY = 0;
            break;
        case 'fit':
            if (_hb._viewMode === 'history') {
                // Frame the entire historical timeline extent
                if (_hb.timeline.length > 0) {
                    var hfFirst = _hb.timeline[0];
                    var hfLast = _hb.timeline[_hb.timeline.length - 1];
                    var hfStart = hfFirst.x_start;
                    var hfEnd = hfLast.x_end !== null ? hfLast.x_end : _hb.virtualX;
                    var hfSpan = Math.max(50, hfEnd - hfStart);
                    var hfRawZoom = Math.max(_hb.minZoom, Math.min((_hb.width * 0.9) / hfSpan, _hb.maxZoom));
                    var hfSnap = snapZoomClamped(hfRawZoom, _hb.dpr, 'floor', _hb.minZoom, _hb.maxZoom);
                    _hb.zoom = hfSnap.zoom;
                    syncPixelGridLock(_hb);
                    _hb.viewOffset = (hfStart + hfEnd) / 2 - (_hb.width * 0.5) / _hb.zoom;
                }
                _hb.autoFollow = false;
                _hb.paused = false;
                _hb.viewOffsetY = 0;
                _hb.hoveredBlock = null;
                _hb._focusedBlock = null;
                _hb.hoveredPendingBlock = null;
                _hb.hoveredBlip = null;
                _hb._histPanRightPx = 0;
                break;
            }
            // Frame the whole current mempool inside [4%, HEAD_POSITION_FRAC] with no left clip.
            var fseg = _hb.timeline[_hb.timeline.length - 1];
            var fstart = (fseg && fseg.type === 'flatline' && fseg.x_end === null)
                ? fseg.x_start : (_hb.virtualX - 100);
            var fspan = Math.max(50, _hb.virtualX - fstart);
            _hb._liveHeadFrac = null;
            var fitFrac = Math.max(0.4, HEAD_POSITION_FRAC - 0.04);
            var fitRawZoom = Math.max(_hb.minZoom, Math.min((_hb.width * fitFrac) / fspan, _hb.maxZoom));
            var fitSnap = snapZoomClamped(fitRawZoom, _hb.dpr, 'floor', _hb.minZoom, _hb.maxZoom);
            _hb.zoom = fitSnap.zoom;
            syncPixelGridLock(_hb);
            _hb.autoFollow = true;
            _hb.paused = false;
            _hb.viewOffsetY = 0;
            _hb.viewOffset = _hb.virtualX - (_hb.width * HEAD_POSITION_FRAC) / _hb.zoom;
            _hb.hoveredBlock = null;
            _hb._focusedBlock = null;
            _hb.hoveredPendingBlock = null;
            _hb.hoveredBlip = null;
            _hb._pinnedBlip = null;
            _hb._pinnedTxid = null;
            if (typeof window.__hbClearPinnedTx === 'function') {
                window.__hbClearPinnedTx();
            }
            break;
        case 'live':
            if (_hb._viewMode === 'history' && typeof window.hbV2ExitHistoryMode === 'function') {
                window.hbV2ExitHistoryMode();
                break;
            }
            // Re-engage head-follow at the CURRENT zoom (Fit is the separate
            // "frame the whole mempool" action: Live shouldn't fight it by
            // snapping back to a fixed zoom).
            _hb.autoFollow = true;
            _hb.paused = false;
            _hb.viewOffsetY = 0;
            _hb._liveHeadFrac = HEAD_POSITION_FRAC;
            _hb.viewOffset = _hb.virtualX - (_hb.width * HEAD_POSITION_FRAC) / _hb.zoom;
            _hb.hoveredBlock = null;
            _hb._focusedBlock = null;
            _hb.hoveredPendingBlock = null;
            _hb.hoveredBlip = null;
            _hb._pinnedBlip = null;
            _hb._pinnedTxid = null;
            if (typeof window.__hbClearPinnedTx === 'function') {
                window.__hbClearPinnedTx();
            }
            break;
    }
}

// Keep LIVE auto-follow engaged whenever the live tip sits visibly inside the
// canvas (5%-97% across) and the viewer is not paused, pinned, or in history mode,
// anchoring LIVE at the user's chosen horizontal position so zooming or nudging
// never kicks them out of LIVE.
export function checkAutoFollow() {
    var _hb = getState();
    if (!_hb || _hb.paused || _hb._pinnedTxid || _hb._viewMode === 'history' || !_hb.width) return;
    var headOnCanvas = virtualToCanvas(_hb.virtualX);
    if (headOnCanvas >= _hb.width * 0.05 && headOnCanvas <= _hb.width * 0.97) {
        _hb.autoFollow = true;
        _hb._liveHeadFrac = Math.max(0.05, Math.min(0.95, headOnCanvas / _hb.width));
    } else {
        _hb.autoFollow = false;
    }
}
