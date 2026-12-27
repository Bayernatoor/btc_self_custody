// heartbeat-reveal.js: Cinematic block-reveal camera, BAM strike, and first-load intro.

import { getState, COLORS, HEAD_POSITION_FRAC } from './heartbeat-state.js';
import { snapZoomClamped, syncPixelGridLock } from './heartbeat-timeline.js';
import { compressSealedFlatline, countRemainingMempool, maybeClearRemovedTxids } from './heartbeat-placement.js';

// ── Cinematic block-reveal camera ─────────────────────────────
// Block-reveal SEQUENCER. Instead of building the whole post-block state at once
// and animating a camera over the finished picture, this DRIVES the timeline
// mutations on the animation clock so the flow fits the animation. Armed by
// setupBlockReveal (heartbeat-sse.js) on a genuine live block while following an
// overview. `_hb._reveal` holds the state; runBlockReveal runs it from drawFrame.
// Five beats:
//   form: the spike sits at the CURRENT head (no jump/whip-left). Camera zooms
//             ONTO the head (spike kept AT the head, no leftward jog) so you see the
//             fresh spike ("block found"). No harvest, no fade yet.
//   harvest: the confirmed top-fee bricks fly up into the spike; the leftover
//             mempool fades out in place (oldSeg._revealFade).
//   unfurl: the leftovers re-lay on the new flatline; the camera follows that
//             placement FRONT rightward WHILE zooming OUT to frame the whole timeline
//             (early = bricks falling up close; end = the whole mempool in view).
//   hold: hold on the whole timeline (~2s): "here's the size of the mempool".
//   return: zoom back IN to the head at the ORIGINAL entry zoom, back where you were.
// Works at any entry zoom (form/harvest keep the spike at the head; the unfurl zoom-out
// + return restore the entry framing). At fit-all the unfurl/return are near-no-ops
// (already framing the whole thing). Above REVEAL_MAX_ENTRY_ZOOM (sse.js) the reveal is
// skipped entirely (instant path), as is the case when the reveal toggle is off.
// While a reveal is active it OWNS virtualX + the camera (drawFrame suppresses the
// normal advance/flush/follow). Durations are top-level constants, tune freely. The
// unfurl is RATE-based (scales with the tx count) so the fill pace stays consistent.
var REVEAL_FORM_SECS = 2.5;     // zoom onto the head; the spike appears ("block found")
var REVEAL_HARVEST_SECS = 3.5;  // confirmed bricks fly into the spike; leftovers fade
var REVEAL_RELAY_RATE = 7000;   // bricks/sec laid down in the unfurl beat
var REVEAL_RELAY_MIN = 4.0;     // unfurl beat clamps (seconds)
var REVEAL_RELAY_MAX = 9.0;
var REVEAL_HOLD_SECS = 2.0;     // hold on the whole timeline ("here's the size")
var REVEAL_RETURN_SECS = 2.8;   // smooth unhurried exponential zoom back in to the live head
var REVEAL_BANNER2_DELAY = 1.5; // how far into the unfurl the "remaining" banner appears
                                // (keeps the "Block found" banner up a bit longer)
var REVEAL_ZOOM = 1.0;          // close-up working zoom (only zooms IN from further out)
var REVEAL_FIT_MARGIN = 0.82;   // fraction of width the whole timeline fills at unfurl end

// Ease-in-out (smoothstep): 0 at t=0, 1 at t=1, zero slope at both ends, a
// deliberate cinematic glide, vs an abrupt fast start.
function smoothstep(t) { t = t < 0 ? 0 : (t > 1 ? 1 : t); return t * t * (3 - 2 * t); }
// smootherstep (Ken Perlin's 6t^5-15t^4+10t^3): like smoothstep but with zero
// FIRST AND SECOND derivative at both ends, so the ease in/out is even gentler,
// used for the reveal's big camera moves (pan-out + zoom-back) so they glide
// rather than ramp.
export function smootherstep(t) { t = t < 0 ? 0 : (t > 1 ? 1 : t); return t * t * t * (t * (t * 6 - 15) + 10); }
// easeOutBack: 0 -> 1 with an overshoot past 1 near the end, settling exactly to 1.
// Gives the spike its "BAM": shoots up, overshoots, snaps to rest.
function easeOutBack(t) {
    if (t <= 0) return 0;
    if (t >= 1) return 1;
    var c1 = 1.70158, c3 = c1 + 1, x = t - 1;
    return 1 + c3 * x * x * x + c1 * x * x;
}

// ── Block-spike strike ("BAM") ────────────────────────────────
// A live block's spike shoots up from the baseline with an overshoot, plus a
// radiating shockwave from the peak. Driven by seg._strikeStart (set on live
// blocks in pushHeartbeatBlocks) so it plays on both the cinematic reveal AND the
// instant path, and never on history/replay (which have no _strikeStart).
export var SPIKE_STRIKE_SECS = 0.75;     // total strike duration (build + snap + settle)
export var SPIKE_BAM_AT = 0.6;           // fraction of the strike spent on the slow build
                                  // before the snap; the shockwave/flash fire here
export var SPIKE_SHOCKWAVE_SECS = 0.6;   // expanding ring lifetime (from the BAM moment)
var SPIKE_SHOCKWAVE_MAX_R = 130;  // ring max radius, screen px (zoom-independent)
// First-load fade: the whole timeline (grid + spikes + bricks) eases up from the
// background over this window instead of hard-cutting in. Paired with the brick
// drop-stagger, the structure fades in and the txs settle onto it.
export var LOAD_FADE_SECS = 1.9; // smooth ease-in paired with the brick drop-in cascade

// Spike strike shape: a slow, accelerating BUILD to a low level for the first
// SPIKE_BAM_AT of the duration (you see the wave forming), then a snap up past full
// with overshoot (the "BAM"), settling to exactly 1. Continuous at the seam.
export function spikeStrike(t) {
    if (t <= 0) return 0;
    if (t >= 1) return 1;
    var BUILD_TO = 0.32;
    if (t < SPIKE_BAM_AT) {
        var u = t / SPIKE_BAM_AT;
        return BUILD_TO * u * u; // ease-in build, slow then quickening
    }
    var v = (t - SPIKE_BAM_AT) / (1 - SPIKE_BAM_AT);
    return BUILD_TO + (1 - BUILD_TO) * easeOutBack(v); // snap + overshoot
}

// Two expanding, fading rings from the impact point, the shockwave. globalAlpha
// (save/restore) so it works with any strokeStyle color format.
export function drawShockwave(ctx, cx, cy, t, color) {
    var eo = 1 - (1 - t) * (1 - t); // easeOut on the radius
    var r = SPIKE_SHOCKWAVE_MAX_R * eo;
    ctx.save();
    ctx.strokeStyle = color;
    ctx.globalAlpha = (1 - t) * 0.55;
    ctx.lineWidth = Math.max(1, 3 * (1 - t));
    ctx.beginPath();
    ctx.arc(cx, cy, r, 0, Math.PI * 2);
    ctx.stroke();
    ctx.globalAlpha = (1 - t) * 0.3;
    ctx.beginPath();
    ctx.arc(cx, cy, r * 0.62, 0, Math.PI * 2);
    ctx.stroke();
    ctx.restore();
}

// Kick off the harvest: the confirmed bricks (marked but left in place during the
// form beat) begin flying up into the spike from `now`. Kept in the sequencer (not
// pushHeartbeatBlocks) so the shatter is a distinct beat AFTER the spike appears.
function startRevealHarvest(r, now) {
    if (!r || !r.confirmed || r.harvested) return;
    r.harvested = true;
    if (r.oldSeg && r.confirmed.length > 0) {
        r.oldSeg._hasAbsorbing = true;
        if (!r.oldSeg._absorbingList) r.oldSeg._absorbingList = [];
    }
    for (var i = 0; i < r.confirmed.length; i++) {
        var blp = r.confirmed[i];
        if (!blp || blp._removed || blp.fadeStart !== 0) continue;
        blp.fadeStart = now;
        if (r.oldSeg && r.oldSeg._absorbingList) r.oldSeg._absorbingList.push(blp);
        if (r.oldSeg && r.oldSeg._colBlips && blp.gridX !== undefined) {
            var hCol = r.oldSeg._colBlips.get(blp.gridX);
            if (hCol) hCol._lod = null;
        }
        blp._confirmedHeight = r.height; // so a pinned/hovered tx shows "confirmed in block #N"
        blp.absorbTargetX = r.absorbX;
        blp.absorbOriginX = blp.x;
        blp.particles = [];
        for (var pi = 0; pi < r.maxParts; pi++) {
            blp.particles.push({
                offsetX: (Math.random() - 0.5) * 8,
                offsetY: Math.random() * (blp.height || 10) * 0.8,
                speed: 0.7 + Math.random() * 0.6,
                arcHeight: 20 + Math.random() * 60,
                delay: Math.random() * 0.3,
                size: 1.5 + Math.random() * 2.5
            });
        }
    }
}

// Detach the faded leftovers from the old segment (keep the shattering confirmed
// ones) and re-lay leftovers on the new flatline, staggered over `staggerSecs`.
// Compression of `r.oldSeg` is intentionally deferred until reveal completion
// (`return` end / `endBlockReveal`) so historical spikes never teleport onto the
// left half of the viewport mid-reveal while `unfurl` is playing.
function relayRevealLeftovers(_hb, r, staggerSecs) {
    if (r.laid) return;
    r.laid = true;
    if (r.leftovers) {
        r.leftovers = r.leftovers.filter(function(b) {
            return b && !b._removed && (!(_hb._removedTxids && b.txid && _hb._removedTxids.has(b.txid)));
        });
    }
    r._revealByTxid = null;
    if (r.oldSeg) {
        r.oldSeg.blips = r.oldSeg.blips.filter(function(b) { return b && !b._removed && b.fadeStart > 0; });
        r.oldSeg._revealFade = undefined;
    }
    if (r.leftovers && r.leftovers.length > 0 && window._hbPlaceCarried) {
        window._hbPlaceCarried(r.leftovers, staggerSecs);
    }
    // placeCarriedLeftovers sets _hb.virtualX = x_start + width SYNCHRONOUSLY (before
    // its RAF-chunked placement), so virtualX is already the final head here, that
    // synchronous commit is what makes this width read correct. Don't defer it there.
    r.width = Math.max(1, _hb.virtualX - (r.newSeg ? r.newSeg.x_start : 0));
}

function finalizeRevealCompression(_hb, r) {
    if (!r || !r.oldSeg || r.oldSeg._compressed) return;
    var spikeIdx = r.spikeSeg ? _hb.timeline.indexOf(r.spikeSeg) : (_hb.timeline.indexOf(r.oldSeg) + 1);
    compressSealedFlatline(_hb, r.oldSeg, spikeIdx, r.interBlock);
}

// End the reveal: make sure the harvest + leftover placement have actually
// happened (if we abort mid-beat), then clear it. Camera is left where it is, on
// a natural finish it's at the head; on a user takeover the user now owns it.
function endBlockReveal(_hb, restoreLiveCamera) {
    var r = _hb._reveal;
    if (!r) return;
    var now = Date.now() / 1000;
    // Fire a still-deferred strike so an aborted-mid-travel spike doesn't stay flat.
    if (r._deferStrike && r.spikeSeg && !r.spikeSeg._strikeStart) {
        r.spikeSeg._strikeStart = now;
        r.spikeSeg._strikePending = false;
    }
    startRevealHarvest(r, now);     // shatter confirmed if we hadn't yet
    relayRevealLeftovers(_hb, r, 0); // lay leftovers instantly if we hadn't yet
    if (r.newSeg) r.newSeg._revealLineEnd = undefined;
    finalizeRevealCompression(_hb, r);
    if (restoreLiveCamera && _hb.autoFollow && !_hb._pinnedTxid && r.entryZoom > 0 && _hb.width > 0) {
        _hb.zoom = r.entryZoom;
        _hb.viewOffset = _hb.virtualX - (_hb.width * HEAD_POSITION_FRAC) / _hb.zoom;
    }
    _hb._reveal = null;
    syncPixelGridLock(_hb);
    _hb._postRevealTrickleUntil = now + 2.5;
    maybeClearRemovedTxids(_hb);
}
window._hbEndReveal = function(restoreLiveCamera) { var s = getState(); if (s) endBlockReveal(s, !!restoreLiveCamera); };

// Exponential (geometric) zoom interpolation: constant perceptual zoom speed across
// wide ratios (e.g. 1.6x <-> 0.04x) without the slam/whip of linear zoom lerps.
function lerpZoomExp(fromZ, toZ, t) {
    var a = Math.max(0.001, fromZ);
    var b = Math.max(0.001, toZ);
    if (Math.abs(a - b) < 1e-6) return b;
    return a * Math.pow(b / a, t);
}

export function runBlockReveal(_hb, dt, now, w) {
    var r = _hb._reveal;
    // Abort the moment the user takes over. NOT gated on autoFollow, the reveal is
    // allowed to run when not head-following (play mode). Drag/pinch/pause are caught
    // here; a wheel-zoom doesn't flip any of these, so the wheel handler ends the
    // reveal explicitly (as do the control buttons).
    if (_hb.isDragging || _hb.paused || _hb._pinching) {
        endBlockReveal(_hb); // user took over — finalize + hand back
        return false;
    }
    var elapsed = now - r.start;
    // Frame the spike + shattering bricks at a crisp close-up working zoom (1.4x-2.2x)
    // whether the viewer started zoomed way out (0.05x) or zoomed way in (12x).
    var working = Math.min(_hb.maxZoom, Math.min(Math.max(r.entryZoom, 1.4), 2.2));
    if (r.fromZoom === undefined) { r.fromZoom = _hb.zoom; r.fromOffset = _hb.viewOffset; }
    // Offset that puts a virtual x at a given viewport fraction for zoom z.
    var liveFrac = _hb._liveHeadFrac || HEAD_POSITION_FRAC;
    var spikeFrac = Math.min(liveFrac, 0.62); // frame the spike near center-right so left absorption & right unfurl both shine
    function fracOff(vx, z, frac) { return vx - (w * frac) / z; }
    function headOff(vx, z) { return fracOff(vx, z, liveFrac); }

    if (r.phase === 'form') {
        // Keep the post-spike timeline cleanly hidden until unfurl eases it out.
        if (r.newSeg) r.newSeg._revealLineEnd = r.newSeg.x_start;
        // When already near the spike, give just enough time for the 0.75s strike + BAM
        // (0.9s) before immediately sucking confirmed bricks in; when traveling from far
        // zoom, glide smoothly onto the spike over 1.8s then fire the strike.
        var formSecs = r._deferStrike ? 1.8 : 0.9;
        // "Block #X found" banner, timed to fade out as the harvest ends (the unfurl
        // then swaps in the remaining-count banner). Set once, on the first frame.
        if (!r._bannerBlockSet) {
            r._bannerBlockSet = true;
            var feeBtc = (r.blockFees || 0) / 100000000;
            _hb._announcement = {
                title: 'Block #' + r.height.toLocaleString() + ' found',
                subtitle: (r.blockTxCount || 0).toLocaleString() + ' txs confirmed'
                    + (feeBtc > 0 ? ' \u00b7 ' + feeBtc.toFixed(4) + ' BTC fees' : ''),
                color: r.blockColor || COLORS.healthy,
                start: now,
                // Linger into the unfurl (by REVEAL_BANNER2_DELAY) so it fades out
                // right as the "remaining" banner appears: no gap, no rush.
                end: now + formSecs + REVEAL_HARVEST_SECS + REVEAL_BANNER2_DELAY
            };
        }
        // Exponential zoom + smooth glide onto the spike with zero camera swoop.
        var tf = smoothstep(elapsed / formSecs);
        _hb.zoom = lerpZoomExp(r.fromZoom, working, tf);
        var startFocusVX = r.fromOffset + (w * spikeFrac) / Math.max(0.001, r.fromZoom);
        var focusVX = startFocusVX + (r.spikeVX - startFocusVX) * tf;
        _hb.viewOffset = fracOff(focusVX, _hb.zoom, spikeFrac);
        if (elapsed >= formSecs) {
            // Camera has arrived at the spike. If the strike was deferred (we had to
            // travel here), fire it NOW so the spike pops on arrival, then harvest.
            if (r._deferStrike && r.spikeSeg && !r.spikeSeg._strikeStart) {
                r.spikeSeg._strikeStart = now;
                r.spikeSeg._strikePending = false;
            }
            startRevealHarvest(r, now); // the shatter begins as the harvest beat opens
            r.phase = 'harvest'; r.start = now; r.fromZoom = undefined;
        }
    } else if (r.phase === 'harvest') {
        if (r.newSeg) r.newSeg._revealLineEnd = r.newSeg.x_start;
        // Hold cleanly on the spike while confirmed bricks fly into it and the
        // leftover mempool fades out in place. If the block had 0 confirmed bricks
        // in our mempool (e.g. coinbase-only block), keep the beat crisp instead
        // of holding 2 full seconds over an empty fade.
        var harvestDur = (r.confirmed && r.confirmed.length > 0) ? REVEAL_HARVEST_SECS : 0.65;
        var th = smoothstep(elapsed / harvestDur);
        _hb.zoom = working;
        _hb.viewOffset = fracOff(r.spikeVX, working, spikeFrac);
        if (r.oldSeg) r.oldSeg._revealFade = 1 - th;
        if (elapsed >= harvestDur) {
            // Open the unfurl: re-lay the leftovers (staggered over a rate-based
            // duration) and compute the fit-zoom that frames the whole timeline.
            // If leftovers is empty, skip 'unfurl' cleanly and glide back to live head.
            var hasLeftovers = r.leftovers && r.leftovers.length > 0;
            var unfurlSecs = hasLeftovers
                ? Math.max(REVEAL_RELAY_MIN, Math.min(REVEAL_RELAY_MAX, r.leftovers.length / REVEAL_RELAY_RATE))
                : 0;
            relayRevealLeftovers(_hb, r, unfurlSecs); // lays leftovers, sets r.width, virtualX = head (oldSeg compression deferred to reveal end)
            if (!r.leftovers || r.leftovers.length === 0) {
                r.fitZoom = working;
                r.phase = 'return';
                r.start = now;
                r.fromZoom = undefined;
            } else {
                r.unfurlSecs = unfurlSecs;
                var span = Math.max(1, (r.newSeg.x_start + r.width) - r.spikeVX);
                r.fitZoom = Math.max(_hb.minZoom, Math.min(working, (w * REVEAL_FIT_MARGIN) / span));
                r.phase = 'unfurl'; r.start = now; r.fromZoom = undefined;
            }
        }
    } else if (r.phase === 'unfurl') {
        // Hold virtualX flush against the carried backlog while flushTxBatch() is
        // suppressed so unfurl/hold never carve an empty flatline gap ahead of live arrivals.
        // Follow the falling-brick FRONT rightward while exponentially zooming OUT
        // at constant perceptual speed to frame the spike + entire carried mempool.
        var tu = elapsed / r.unfurlSecs; if (tu > 1) tu = 1;
        var su = smootherstep(tu);
        // Ease the glowing flatline ribbon smoothly rightward from the spike just
        // ahead of the raining brick wave instead of popping it in on frame 0.
        if (r.newSeg) {
            var lineT = smootherstep(Math.min(1, tu * 1.06));
            r.newSeg._revealLineEnd = r.newSeg.x_start + (_hb.virtualX - r.newSeg.x_start) * lineT;
        }
        _hb.zoom = lerpZoomExp(working, r.fitZoom, su);
        var targetEndVX = _hb.virtualX;
        var frontVX = r.spikeVX + (targetEndVX - r.spikeVX) * su;
        var unfurlFrac = spikeFrac + (0.88 - spikeFrac) * su;
        _hb.viewOffset = fracOff(frontVX, _hb.zoom, unfurlFrac);
        // A bit into the unfurl, cross-fade to the remaining-count banner (same
        // style): the full live mempool remaining after the harvest (not just
        // r.leftovers, which on back-to-back blocks only holds the inter-block
        // gap's bricks while the bulk of the mempool already lives on r.newSeg).
        // Persists through the rest of the unfurl + hold, fades on return.
        if (!r._bannerRemainSet && elapsed >= REVEAL_BANNER2_DELAY) {
            r._bannerRemainSet = true;
            var confirmedBlockN = r.blockTxCount || (r.confirmed ? r.confirmed.length : 0);
            var clearedLocalN = (r.confirmed ? r.confirmed.length : 0) + (r.postClearedCount || 0);
            var remainN = countRemainingMempool(_hb, r.oldSeg, r.laid ? null : r.leftovers);
            if (remainN === 0 && r.leftovers && r.leftovers.length > 0 && typeof window._hbPlaceCarried !== 'function') {
                remainN = r.leftovers.length;
            }
            _hb._announcement = {
                title: confirmedBlockN.toLocaleString() + ' confirmed \u00b7 ' + remainN.toLocaleString() + ' remaining',
                subtitle: clearedLocalN > 0
                    ? clearedLocalN.toLocaleString() + ' cleared from my mempool'
                    : 'transactions remaining in my mempool',
                color: r.blockColor || COLORS.healthy,
                start: now,
                end: now + (r.unfurlSecs - elapsed) + REVEAL_HOLD_SECS + REVEAL_RETURN_SECS
            };
        }
        if (elapsed >= r.unfurlSecs) {
            if (r.newSeg) r.newSeg._revealLineEnd = undefined;
            r.phase = 'hold'; r.start = now; r.fromZoom = undefined;
        }
    } else if (r.phase === 'hold') {
        if (r.newSeg) r.newSeg._revealLineEnd = undefined;
        // Hold on the whole timeline: "here's the size of the mempool" without
        // drifting virtualX into empty space while flushTxBatch() is paused.
        _hb.zoom = r.fitZoom;
        _hb.viewOffset = fracOff(_hb.virtualX, r.fitZoom, 0.88);
        if (elapsed >= REVEAL_HOLD_SECS) { r.phase = 'return'; r.start = now; r.fromZoom = undefined; }
    } else { // return
        if (r.newSeg) r.newSeg._revealLineEnd = undefined;
        // virtualX advances smoothly via computeLiveAdvanceRate() in drawFrame
        // during `return` so queued post-block arrivals open fresh columns
        // continuously instead of piling into a single skyscraper at _carryEndX + 5.
        // Exponentially zoom back IN to the live tip at the ORIGINAL entry zoom.
        var tr = smootherstep(elapsed / REVEAL_RETURN_SECS);
        _hb.zoom = lerpZoomExp(r.fitZoom, r.entryZoom, tr);
        var retFrac = 0.88 + (liveFrac - 0.88) * tr;
        _hb.viewOffset = fracOff(_hb.virtualX, _hb.zoom, retFrac);
        if (elapsed >= REVEAL_RETURN_SECS) {
            // Now that the camera is back at entryZoom on the right-hand live head
            // (with oldSeg off-screen to the left), compress oldSeg silently so zero
            // pixels jump on screen while past live blocks keep progressive spacing.
            finalizeRevealCompression(_hb, r);
            _hb.zoom = r.entryZoom;
            _hb.viewOffset = headOff(_hb.virtualX, r.entryZoom);
            _hb._reveal = null;
            syncPixelGridLock(_hb);
            _hb._postRevealTrickleUntil = now + 2.5;
            maybeClearRemovedTxids(_hb);
            return false; // back at the head, entry zoom — normal follow resumes
        }
    }
    return true;
}

// ── First-load intro ──────────────────────────────────────────
// On first load, after placeHistoryTxs lays the whole mempool at fit-all, this
// gives a "load reveal": hold on the whole mempool a beat (bricks streaming in),
// then slow-zoom to a resting zoom on the head: a better first impression than a
// static fit-all view. Camera-only (live tx flow keeps running, unlike the block
// reveal). Armed by placeHistoryTxs (heartbeat-sse.js), runs from drawFrame, aborts
// on any user takeover (autoFollow drops / drag / pinch / control press).
var INTRO_HOLD_SECS = 3.2;    // let the raining brick cascade finish settling before zooming in
var INTRO_ZOOM_SECS = 3.2;    // smooth exponential zoom to the head across wide fit ratios
var INTRO_TARGET_ZOOM = 1.6;  // first-load resting zoom (5 * 1.6 = 8px exact column pitch)
export function runIntro(_hb, dt, now, w) {
    var it = _hb._intro;
    if (!_hb.autoFollow || _hb.isDragging || _hb.paused || _hb._pinching) {
        _hb._intro = null;
        _hb._introSweepEnd = 0;
        return false; // user took over
    }
    var elapsed = now - it.start;
    if (it.phase === 'hold') {
        // Keep the whole mempool framed while bricks stream in; wait until both
        // INTRO_HOLD_SECS has elapsed, any chunked snapshot placement has
        // finished, and the right-edge raining cascade has settled on mobile.
        _hb.viewOffset = _hb.virtualX - (w * HEAD_POSITION_FRAC) / _hb.zoom;
        var minZoomStart = _hb._introMinZoomStart || 0;
        if (elapsed >= INTRO_HOLD_SECS && !_hb._pendingSnapshot && now >= minZoomStart) {
            it.phase = 'zoom';
            it.start = now;
            it.fromZoom = _hb.zoom;
            _hb._introSweepEnd = 0;
        }
    } else { // zoom
        // Use exponential zoom interpolation (`lerpZoomExp`) + `smootherstep` so
        // wide mobile/desktop ratios (e.g. 0.04x -> 1.6x = 40x) glide smoothly
        // at constant perceptual speed instead of slamming/whipping into the tip.
        var t = smootherstep(elapsed / INTRO_ZOOM_SECS);
        var settledIntroZ = snapZoomClamped(INTRO_TARGET_ZOOM, _hb.dpr, 'nearest', _hb.minZoom, _hb.maxZoom).zoom;
        _hb.zoom = lerpZoomExp(it.fromZoom, settledIntroZ, t);
        _hb.viewOffset = _hb.virtualX - (w * HEAD_POSITION_FRAC) / _hb.zoom;
        if (elapsed >= INTRO_ZOOM_SECS) {
            _hb.zoom = settledIntroZ;
            _hb.viewOffset = _hb.virtualX - (w * HEAD_POSITION_FRAC) / settledIntroZ;
            _hb._intro = null;
            _hb._introSweepEnd = 0;
            syncPixelGridLock(_hb);
            return false; // at the head, resting zoom — normal follow resumes
        }
    }
    return true;
}

