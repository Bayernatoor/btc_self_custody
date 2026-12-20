// heartbeat-lod.js: Zero-GC pooled Float32Array rect batcher, LOD column
// renderer, batched brick renderer, and Next-Block spotlight fade pools.

import { getState } from './heartbeat-state.js';
import {
    feeRateColor, PENDING_FEE_COLOR, feeBandIndex, txXRayPillMask,
    activeSpotlightBandMask, blipMatchesSpotlight, xraySpotlightAccent,
    feeBandMaskAccent, overpayThreshold, TX_PACKAGE_1P1C,
    XRAY_NOTABLE_SUB_BITS, crispPixelPitchForZoom
} from './heartbeat-timeline.js';
import {
    getNextBlockProjection, classifyBlipNextBlock, getBlipNbKey,
    getActiveNextBlockTransition, evalNextBlockFadeAlpha,
    nextBlockEmberWave, NEXT_BLOCK_ACCENT_RGB
} from './heartbeat-projection.js';
import { OVERPAY_STRIPE_FILL } from './heartbeat-tooltips.js';

// ── Zero-GC pooled Float32Array rect batcher ──────────────────
// Persistent growable Float32Array buckets reused across every 60 FPS frame so
// drawFlatlineBricksBatched, drawFlatlineBlipsLOD, and batched shatter particles
// allocate 0 bytes/frame in steady state (eliminating ~1.6 MB/frame GC churn).
function createRectBucket() {
    return { buf: new Float32Array(256), len: 0 };
}

export function pushRect(bucket, x, y, w, h) {
    var len = bucket.len;
    var buf = bucket.buf;
    if (len + 4 > buf.length) {
        var next = new Float32Array(buf.length * 2);
        next.set(buf);
        buf = bucket.buf = next;
    }
    buf[len] = x;
    buf[len + 1] = y;
    buf[len + 2] = w;
    buf[len + 3] = h;
    bucket.len = len + 4;
}

function createColorPool() {
    return { map: Object.create(null), keys: [] };
}

function resetColorPool(pool) {
    var keys = pool.keys;
    var map = pool.map;
    for (var i = 0; i < keys.length; i++) {
        map[keys[i]].len = 0;
    }
}

function pushColorRect(pool, colorKey, x, y, w, h) {
    var b = pool.map[colorKey];
    if (!b) {
        b = createRectBucket();
        pool.map[colorKey] = b;
        pool.keys.push(colorKey);
    }
    pushRect(b, x, y, w, h);
}

function flushColorPool(ctx, pool, alphaStr) {
    var keys = pool.keys;
    var map = pool.map;
    for (var i = 0; i < keys.length; i++) {
        var key = keys[i];
        var b = map[key];
        var len = b.len;
        if (len === 0) continue;
        var buf = b.buf;
        ctx.fillStyle = key + alphaStr + ')';
        ctx.beginPath();
        for (var j = 0; j < len; j += 4) {
            ctx.rect(buf[j], buf[j + 1], buf[j + 2], buf[j + 3]);
        }
        ctx.fill();
    }
}

// Reusable per-frame pools (never called recursively, reset at entry via len = 0).
var _poolDimmed = createColorPool();
var _poolLow = createColorPool();
var _poolMid = createColorPool();
var _poolSettled = createColorPool();
var _poolNotable = createColorPool();
var _poolOverpayTicks = createRectBucket();
var _poolPkg1p1cRings = createRectBucket();
export var _poolSpotHalos = createRectBucket();

// Reusable zero-GC pools for smooth Next-Block spotlight transitions (only
// reset and flushed during the ~1.27s window after a projection update).
var _poolNbOut20_0 = createColorPool();
var _poolNbOut20_1 = createColorPool();
var _poolNbOut20_2 = createColorPool();
var _poolNbOut10_0 = createColorPool();
var _poolNbOut10_1 = createColorPool();
var _poolNbMid21 = createColorPool();
var _poolNbIn02_0 = createColorPool();
var _poolNbIn02_1 = createColorPool();
var _poolNbIn01 = createColorPool();
var _poolNbIn12 = createColorPool();
// Exact-tier older carryout pools preserve (fromTier, toTier) alpha bounds and
// 3-wave phase so back-to-back ticks never flash or jump mid-fade bricks.
var _poolNbOlderOut20_0 = createColorPool();
var _poolNbOlderOut20_1 = createColorPool();
var _poolNbOlderOut20_2 = createColorPool();
var _poolNbOlderOut10 = createColorPool();
var _poolNbOlderMid21 = createColorPool();
var _poolNbOlderIn02 = createColorPool();
var _poolNbOlderIn01 = createColorPool();
var _poolNbOlderIn12 = createColorPool();

function resetNbTransitionPools(hasOlder) {
    resetColorPool(_poolNbOut20_0);
    resetColorPool(_poolNbOut20_1);
    resetColorPool(_poolNbOut20_2);
    resetColorPool(_poolNbOut10_0);
    resetColorPool(_poolNbOut10_1);
    resetColorPool(_poolNbMid21);
    resetColorPool(_poolNbIn02_0);
    resetColorPool(_poolNbIn02_1);
    resetColorPool(_poolNbIn01);
    resetColorPool(_poolNbIn12);
    if (hasOlder) {
        resetColorPool(_poolNbOlderOut20_0);
        resetColorPool(_poolNbOlderOut20_1);
        resetColorPool(_poolNbOlderOut20_2);
        resetColorPool(_poolNbOlderOut10);
        resetColorPool(_poolNbOlderMid21);
        resetColorPool(_poolNbOlderIn02);
        resetColorPool(_poolNbOlderIn01);
        resetColorPool(_poolNbOlderIn12);
    }
}

export function releaseRenderPools() {
    _poolDimmed = createColorPool();
    _poolLow = createColorPool();
    _poolMid = createColorPool();
    _poolSettled = createColorPool();
    _poolNotable = createColorPool();
    _poolOverpayTicks = createRectBucket();
    _poolPkg1p1cRings = createRectBucket();
    _poolSpotHalos = createRectBucket();
    _poolNbOut20_0 = createColorPool();
    _poolNbOut20_1 = createColorPool();
    _poolNbOut20_2 = createColorPool();
    _poolNbOut10_0 = createColorPool();
    _poolNbOut10_1 = createColorPool();
    _poolNbMid21 = createColorPool();
    _poolNbIn02_0 = createColorPool();
    _poolNbIn02_1 = createColorPool();
    _poolNbIn01 = createColorPool();
    _poolNbIn12 = createColorPool();
    _poolNbOlderOut20_0 = createColorPool();
    _poolNbOlderOut20_1 = createColorPool();
    _poolNbOlderOut20_2 = createColorPool();
    _poolNbOlderOut10 = createColorPool();
    _poolNbOlderMid21 = createColorPool();
    _poolNbOlderIn02 = createColorPool();
    _poolNbOlderIn01 = createColorPool();
    _poolNbOlderIn12 = createColorPool();
    _poolAbsorbing.length = 0;
    for (var pi = 0; pi < _particlePools.length; pi++) {
        _particlePools[pi] = createColorPool();
    }
}

function pickNbTransitionPool(fromTier, toTier, waveIdx, isOlder) {
    if (isOlder) {
        if (fromTier === 2 && toTier === 0) {
            return waveIdx === 0 ? _poolNbOlderOut20_0 : (waveIdx === 1 ? _poolNbOlderOut20_1 : _poolNbOlderOut20_2);
        }
        if (fromTier === 1 && toTier === 0) return _poolNbOlderOut10;
        if (fromTier === 2 && toTier === 1) return _poolNbOlderMid21;
        if (fromTier === 0 && toTier === 2) return _poolNbOlderIn02;
        if (fromTier === 0 && toTier === 1) return _poolNbOlderIn01;
        return _poolNbOlderIn12;
    }
    if (fromTier === 2 && toTier === 0) {
        return waveIdx === 0 ? _poolNbOut20_0 : (waveIdx === 1 ? _poolNbOut20_1 : _poolNbOut20_2);
    }
    if (fromTier === 1 && toTier === 0) {
        return waveIdx === 0 ? _poolNbOut10_0 : _poolNbOut10_1;
    }
    if (fromTier === 2 && toTier === 1) return _poolNbMid21;
    if (fromTier === 0 && toTier === 2) {
        return waveIdx === 0 ? _poolNbIn02_0 : _poolNbIn02_1;
    }
    if (fromTier === 0 && toTier === 1) return _poolNbIn01;
    return _poolNbIn12;
}

function flushNbTransitionPools(ctx, nbTrans, rf, dimAlpha, midAlpha, highAlpha) {
    if (!nbTrans) return;
    if (nbTrans.olderPrev) {
        flushColorPool(ctx, _poolNbOlderOut20_0, (evalNextBlockFadeAlpha(2, 0, nbTrans.olderW0, dimAlpha, midAlpha, highAlpha) * rf).toFixed(3));
        flushColorPool(ctx, _poolNbOlderOut20_1, (evalNextBlockFadeAlpha(2, 0, nbTrans.olderW1, dimAlpha, midAlpha, highAlpha) * rf).toFixed(3));
        flushColorPool(ctx, _poolNbOlderOut20_2, (evalNextBlockFadeAlpha(2, 0, nbTrans.olderW2, dimAlpha, midAlpha, highAlpha) * rf).toFixed(3));
        flushColorPool(ctx, _poolNbOlderOut10, (evalNextBlockFadeAlpha(1, 0, nbTrans.olderW1, dimAlpha, midAlpha, highAlpha) * rf).toFixed(3));
        flushColorPool(ctx, _poolNbOlderMid21, (evalNextBlockFadeAlpha(2, 1, nbTrans.olderW1, dimAlpha, midAlpha, highAlpha) * rf).toFixed(3));
        flushColorPool(ctx, _poolNbOlderIn01, (evalNextBlockFadeAlpha(0, 1, nbTrans.olderW0, dimAlpha, midAlpha, highAlpha) * rf).toFixed(3));
        flushColorPool(ctx, _poolNbOlderIn02, (evalNextBlockFadeAlpha(0, 2, nbTrans.olderW1, dimAlpha, midAlpha, highAlpha) * rf).toFixed(3));
        flushColorPool(ctx, _poolNbOlderIn12, (evalNextBlockFadeAlpha(1, 2, nbTrans.olderW0, dimAlpha, midAlpha, highAlpha) * rf).toFixed(3));
    }
    flushColorPool(ctx, _poolNbOut20_0, (evalNextBlockFadeAlpha(2, 0, nbTrans.w0, dimAlpha, midAlpha, highAlpha) * rf).toFixed(3));
    flushColorPool(ctx, _poolNbOut20_1, (evalNextBlockFadeAlpha(2, 0, nbTrans.w1, dimAlpha, midAlpha, highAlpha) * rf).toFixed(3));
    flushColorPool(ctx, _poolNbOut20_2, (evalNextBlockFadeAlpha(2, 0, nbTrans.w2, dimAlpha, midAlpha, highAlpha) * rf).toFixed(3));
    flushColorPool(ctx, _poolNbOut10_0, (evalNextBlockFadeAlpha(1, 0, nbTrans.w0, dimAlpha, midAlpha, highAlpha) * rf).toFixed(3));
    flushColorPool(ctx, _poolNbOut10_1, (evalNextBlockFadeAlpha(1, 0, nbTrans.w1, dimAlpha, midAlpha, highAlpha) * rf).toFixed(3));
    flushColorPool(ctx, _poolNbMid21, (evalNextBlockFadeAlpha(2, 1, nbTrans.w1, dimAlpha, midAlpha, highAlpha) * rf).toFixed(3));
    flushColorPool(ctx, _poolNbIn01, (evalNextBlockFadeAlpha(0, 1, nbTrans.w0, dimAlpha, midAlpha, highAlpha) * rf).toFixed(3));
    flushColorPool(ctx, _poolNbIn02_0, (evalNextBlockFadeAlpha(0, 2, nbTrans.w0, dimAlpha, midAlpha, highAlpha) * rf).toFixed(3));
    flushColorPool(ctx, _poolNbIn02_1, (evalNextBlockFadeAlpha(0, 2, nbTrans.w1, dimAlpha, midAlpha, highAlpha) * rf).toFixed(3));
    flushColorPool(ctx, _poolNbIn12, (evalNextBlockFadeAlpha(1, 2, nbTrans.w0, dimAlpha, midAlpha, highAlpha) * rf).toFixed(3));
}

// Single-pass spotlight tier classifier: evaluates Fee Band + X-Ray + Next Block
// calling `classifyBlipNextBlock` at most once per brick (`0` = dimmed,
// `1` = contested cutoff floor, `2` = solid match).
export function blipSpotlightTier(blip, spotBandMask, spotXray, spotNextBlock, proj) {
    if (!blipMatchesSpotlight(blip, spotBandMask, spotXray, false, null)) return 0;
    if (!spotNextBlock) return 2;
    var st = classifyBlipNextBlock(blip, proj);
    if (st === 'likely_in' || st === 'likely_in_cpfp') return 2;
    if (st === 'contested_floor') return 1;
    return 0;
}

// Cache the small Set of `gridX` columns containing CPFP or tail-included
// exceptions for `(seg, proj)` once per projection tick so LOD can O(1)-skip
// all below-cutoff columns that hold zero included exceptions.
function getProjExcColsForSeg(seg, proj) {
    if (!seg || !proj || (proj.included.size === 0 && proj.includedTail.size === 0)) {
        return null;
    }
    if (!proj._excColsBySeg) proj._excColsBySeg = new WeakMap();
    var blips = seg.blips || [];
    var curLen = blips.length;
    var cached = proj._excColsBySeg.get(seg);
    if (cached && cached.blipLen === curLen) {
        return cached.cols;
    }
    var cols = new Set();
    var inc = proj.included;
    var incTail = proj.includedTail;
    var hasInc = inc.size > 0;
    var hasTail = incTail.size > 0;
    for (var i = 0; i < curLen; i++) {
        var b = blips[i];
        if (!b || b._removed || b.fadeStart > 0 || !b.txid) continue;
        var k = getBlipNbKey(b);
        if ((hasInc && inc.has(k)) || (hasTail && incTail.has(k))) {
            var gx = b.gridX !== undefined ? b.gridX : Math.floor((b.x || 0) / 5) * 5;
            cols.add(gx);
        }
    }
    proj._excColsBySeg.set(seg, { blipLen: curLen, cols: cols });
    return cols;
}

function evalColumnSpotlightTier(col, vgx, summary, spotBandMask, spotXray, spotNextBlock, proj, excCols) {
    var bandOk = spotBandMask === 0 || ((summary.bandsMask & spotBandMask) !== 0);
    if (!bandOk) return 0;
    var andXray = spotXray & ~XRAY_NOTABLE_SUB_BITS;
    var orNotable = spotXray & XRAY_NOTABLE_SUB_BITS;
    var xrayOk = spotXray === 0
        || (((summary.xrayMask & andXray) === andXray)
            && (orNotable === 0 || (summary.xrayMask & orNotable) !== 0));
    if (!xrayOk) return 0;
    var nbQuickOk = !spotNextBlock || (
        proj !== null
        && summary.maxFeeRate >= 0
        && (!proj.isFullBlock
            || summary.maxFeeRate * (1 + 1e-12) + 1e-9 >= proj.cutoffRate
            || (excCols !== null && excCols.has(vgx)))
    );
    if (!nbQuickOk) return 0;
    var multiAndXray = (andXray & (andXray - 1)) !== 0;
    var combinedNotable = orNotable !== 0 && (andXray & ~(1 << 10)) !== 0;
    if (!spotNextBlock && (spotBandMask === 0 || spotXray === 0) && !multiAndXray && !combinedNotable) {
        return 2;
    }
    var tier = 0;
    for (var si = 0; si < col.length; si++) {
        var sb = col[si];
        if (!sb || sb._removed || sb.fadeStart > 0) continue;
        var t = blipSpotlightTier(sb, spotBandMask, spotXray, spotNextBlock, proj);
        if (t === 2) return 2;
        if (t > tier) tier = t;
    }
    return tier;
}

// Draw delicate two-pass beacon halos ONLY around truly sparse spotlight matches
// (<= maxCount, e.g. CoinJoin (2), 50+ sat/vB (5), v3/TRUC (16)) so rare needles
// pop on a 67k-tx canvas without turning denser 200+ brick spotlights into a pile
// of overlapping boxes at low zoom.
export function flushSpotlightHalos(ctx, pool, spotBandMask, spotXray, spotNextBlock, rf, maxCount) {
    var len = pool.len;
    if (len <= 0 || (len >> 2) > maxCount) return;
    var buf = pool.buf;
    var rgb = spotXray !== 0
        ? xraySpotlightAccent(spotXray)
        : (spotBandMask !== 0
            ? feeBandMaskAccent(spotBandMask)
            : (spotNextBlock ? NEXT_BLOCK_ACCENT_RGB : [248, 250, 252]));
    var r = rgb[0], g = rgb[1], b = rgb[2];
    var minBox = 5;

    // Pass A: subtle outer glow
    ctx.strokeStyle = 'rgba(' + r + ', ' + g + ', ' + b + ', ' + (0.26 * rf).toFixed(2) + ')';
    ctx.lineWidth = 2.0;
    ctx.beginPath();
    for (var i = 0; i < len; i += 4) {
        var rx = buf[i], ry = buf[i + 1], rw = buf[i + 2], rh = buf[i + 3];
        var hw = rw + 2.5 < minBox ? minBox : rw + 2.5;
        var hh = rh + 2.5 < minBox ? minBox : rh + 2.5;
        ctx.rect(rx + (rw - hw) * 0.5, ry + (rh - hh) * 0.5, hw, hh);
    }
    ctx.stroke();

    // Pass B: crisp hairline accent ring
    ctx.strokeStyle = 'rgba(' + r + ', ' + g + ', ' + b + ', ' + (0.88 * rf).toFixed(2) + ')';
    ctx.lineWidth = 1.0;
    ctx.beginPath();
    for (var j = 0; j < len; j += 4) {
        var x2 = buf[j], y2 = buf[j + 1], w2 = buf[j + 2], h2 = buf[j + 3];
        var hw2 = w2 + 1.5 < minBox ? minBox : w2 + 1.5;
        var hh2 = h2 + 1.5 < minBox ? minBox : h2 + 1.5;
        ctx.rect(x2 + (w2 - hw2) * 0.5, y2 + (h2 - hh2) * 0.5, hw2, hh2);
    }
    ctx.stroke();
}
var _poolAbsorbing = [];
// 4 quantized alpha tiers for shatter particles (turns ~6,000 CSS parses & fillRects
// during block confirmation into ~16-32 batched beginPath()+rect()+fill() calls).
var _particlePools = [
    createColorPool(), // tier 0: alpha ~0.25
    createColorPool(), // tier 1: alpha ~0.50
    createColorPool(), // tier 2: alpha ~0.75
    createColorPool()  // tier 3: alpha ~0.95
];
var _PARTICLE_ALPHAS = ['0.25', '0.50', '0.75', '0.95'];

function drawShatterParticlesBatched(ctx, absorbing, count, viewOffset, baseline, zoom, nowSec) {
    if (count <= 0) return;
    resetColorPool(_particlePools[0]);
    resetColorPool(_particlePools[1]);
    resetColorPool(_particlePools[2]);
    resetColorPool(_particlePools[3]);

    var spikeTopY = baseline - 80;
    var sizeScale = Math.min(zoom, 2);
    for (var ai = 0; ai < count; ai++) {
        var ab = absorbing[ai];
        var fadeDt = nowSec - ab.fadeStart;
        var parts = ab.particles;
        if (!parts || parts.length === 0) continue;
        var animDist = Math.abs(ab.absorbTargetX - ab.absorbOriginX);
        var animDuration = Math.max(1.5, Math.min(animDist / 40, 4.0));
        if (fadeDt >= animDuration / 0.7 + 0.3) continue;
        var aColor = ab.feePending ? PENDING_FEE_COLOR : (ab.color || PENDING_FEE_COLOR);
        for (var pi = 0; pi < parts.length; pi++) {
            var p = parts[pi];
            var pElapsed = fadeDt - p.delay;
            if (pElapsed < 0) {
                var sx = (ab.x - viewOffset) * zoom + p.offsetX * sizeScale;
                var sy0 = baseline - p.offsetY;
                var ps0 = p.size * sizeScale;
                var a0 = (ab.opacity || 0.85) * 0.85;
                var t0 = a0 < 0.35 ? 0 : (a0 < 0.62 ? 1 : (a0 < 0.85 ? 2 : 3));
                pushColorRect(_particlePools[t0], aColor, sx, sy0, ps0, ps0);
                continue;
            }
            var pt = Math.min(pElapsed / (animDuration / p.speed), 1.0);
            if (pt >= 1.0) continue;
            var ease = pt * pt * pt;
            var curVX = ab.absorbOriginX + (ab.absorbTargetX - ab.absorbOriginX) * ease;
            var px = (curVX - viewOffset) * zoom + p.offsetX * (1 - ease);
            var startY = baseline - p.offsetY;
            var targetY = spikeTopY + (baseline - spikeTopY) * 0.3;
            var arc = Math.sin(pt * Math.PI * 0.7) * p.arcHeight * 0.3;
            var py = startY + (targetY - startY) * ease - arc;
            var pSize = p.size * sizeScale * (pt > 0.6 ? 1 - (pt - 0.6) / 0.4 * 0.6 : 1);
            var pAlpha = (ab.opacity || 0.85) * (pt > 0.7 ? (1 - pt) / 0.3 : 1);
            if (pAlpha <= 0.02) continue;
            var tier = pAlpha < 0.35 ? 0 : (pAlpha < 0.62 ? 1 : (pAlpha < 0.85 ? 2 : 3));
            pushColorRect(_particlePools[tier], aColor, px - pSize * 0.5, py - pSize * 0.5, pSize, pSize);
        }
    }
    for (var ti = 0; ti < 4; ti++) {
        flushColorPool(ctx, _particlePools[ti], _PARTICLE_ALPHAS[ti]);
    }
}

// LOD engages only as a mega-congestion safety valve when bricks are sub-pixel
// (5 * zoom < 1.2) AND the segment exceeds the device threshold. With the zero-GC
// Float32Array pooled brick batcher (~14 draw calls total), desktop stays smooth
// with individual falling bricks through ~120k txs (no jarring mid-reveal switch
// to columns during busy 70k-100k mempools), while narrow mobile viewports switch
// earlier at 45k to protect tile-GPU frame time.
export var LOD_MIN_BLIPS_DESKTOP = 120000;
export var LOD_MIN_BLIPS_MOBILE = 45000;

// Smooth brick-separation & luminance-compensation constants across zoom.
// Below 1.8 physical px per 5px virtual column (<= 0.36x on 1x, <= 0.18x on 2x,
// <= 0.12x on 3x), columns pack edge-to-edge (100% pixel fill); from 1.8 -> 3.6
// physical px/col (0.36x -> 0.72x on 1x, 0.18x -> 0.36x on 2x, 0.12x -> 0.24x
// on 3x), mortar seams open smoothly while alpha rises in lockstep. On exact
// integer physical pitches (default 1.6x, +/- buttons, Fit, dblclick), settled
// pixel-grid lock snaps brick edges to integer physical pixels with zero Moiré.
var SEAMLESS_SETTLED_ALPHA = 0.74;
export var SEPARATED_SETTLED_ALPHA = 0.96;

function brickSeparationFactor(zoom, dpr) {
    var effDpr = (typeof dpr === 'number' && isFinite(dpr) && dpr > 0) ? dpr : 1;
    var physCol = 5 * zoom * effDpr;
    if (physCol <= 1.8) return 0;
    if (physCol >= 3.6) return 1;
    var u = (physCol - 1.8) / 1.8;
    return u * u * (3 - 2 * u);
}

// Smooth per-axis brick inset (zero step threshold and shared identically across
// zoom <= 4 batched and zoom > 4 detailed renderers).
// Note: bw = 4 * zoom already leaves a 1 * zoom horizontal gutter inside each
// 5 * zoom column, so hGap only adds extra breathing room once bricks exceed 8px wide.
export function computeBrickGaps(bw, bh, sepT) {
    var hGap = (bw > 8 ? Math.min((bw - 8) * 0.08, 0.8) : 0) * sepT;
    var rawVGap = Math.min(Math.max(bh * 0.095, 0.34), 0.95);
    if (bh < 2.6) {
        rawVGap *= bh > 1.5 ? (bh - 1.5) / 1.1 : 0;
    }
    return { h: hGap, v: rawVGap * sepT };
}

// Lazily build and cache a compressed vertical color-run summary on a 5px column
// array (`col._lod`). Invalidated in heartbeat-sse.js whenever that column mutates.
function getColumnLodSummary(col) {
    if (col._lod) return col._lod;
    var runs = [];
    var notableRuns = [];
    var h = 0;
    var minTs = Infinity;
    var minDropTs = Infinity;
    var hasSettled = false;
    var maxTs = 0;
    var bandsMask = 0;
    var xrayMask = 0;
    var maxFeeRate = -1;
    var curColor = null;
    var curY0 = 0;
    var curY1 = 0;

    for (var i = 0; i < col.length; i++) {
        var b = col[i];
        if (!b || b._removed || b.fadeStart > 0) continue;
        var ts = b.timestamp || 0;
        if (ts < minTs) minTs = ts;
        if (ts > maxTs) maxTs = ts;
        if (b.isDrop === false) {
            hasSettled = true;
        } else if (ts < minDropTs) {
            minDropTs = ts;
        }
        var sy = b.stackY || 0;
        var bh = b.brickH || b.height || 4;
        var top = sy + bh;
        if (top > h) h = top;
        var bi = feeBandIndex(b.feeRate, b.feePending);
        if (bi >= 0 && bi <= 8) bandsMask |= (1 << bi);
        if (!b.feePending && typeof b.feeRate === 'number' && isFinite(b.feeRate) && b.feeRate > maxFeeRate) {
            maxFeeRate = b.feeRate;
        }
        if (b.flags) xrayMask |= txXRayPillMask(b.flags);

        var colPrefix = b.feePending
            ? PENDING_FEE_COLOR
            : (b.color || feeRateColor(b.feeRate));

        if (b.notableType) {
            notableRuns.push(sy, top, colPrefix);
        }
        if (colPrefix === curColor && sy <= curY1 + 1) {
            if (top > curY1) curY1 = top;
        } else {
            if (curColor !== null) {
                runs.push(curY0, curY1, curColor);
            }
            curColor = colPrefix;
            curY0 = sy;
            curY1 = top;
        }
    }
    if (curColor !== null) {
        runs.push(curY0, curY1, curColor);
    }

    var summary = {
        h: h,
        minTs: minTs === Infinity ? 0 : minTs,
        minDropTs: minDropTs === Infinity ? 0 : minDropTs,
        hasSettled: hasSettled,
        maxTs: maxTs,
        runs: runs,
        notableRuns: notableRuns,
        bandsMask: bandsMask,
        xrayMask: xrayMask,
        maxFeeRate: maxFeeRate
    };
    col._lod = summary;
    return summary;
}

// ── P2: Column-cached multi-band LOD blip rendering ───────────
// When zoomed out so 5px columns are sub-pixel (< 1.2 CSS px), iterates ONLY
// visible 5px columns (cached vertical color runs in `col._lod`) instead of all
// 50k+ individual bricks, deduplicates overlapping sub-pixel columns per screen
// pixel, preserves vertical fee-band color strata & notables, and flushes all bars
// via the zero-GC pooled Float32Array color batcher (~14 draw calls total).
export function drawFlatlineBlipsLOD(ctx, seg, viewLeft, viewRight, baseline, zoom, nowSec) {
    var _hb = /** @type {HeartbeatState} */ (getState());
    var rf = seg._revealFade !== undefined ? seg._revealFade : 1;
    var viewOffset = _hb.viewOffset;
    var colW = Math.max(1.0, 5 * zoom + 0.35);
    var spotBandMask = activeSpotlightBandMask(_hb);
    var spotXray = (typeof _hb._spotlightXray === 'number' && _hb._spotlightXray > 0) ? (_hb._spotlightXray | 0) : 0;
    var spotNextBlock = !!_hb._spotlightNextBlock;
    var nextBlockProj = spotNextBlock ? getNextBlockProjection(_hb) : null;
    var nbTrans = (spotNextBlock && nextBlockProj) ? getActiveNextBlockTransition(_hb, nowSec) : null;
    var spotActive = spotBandMask !== 0 || spotXray !== 0 || spotNextBlock;
    var linObjLod = (_hb._pinnedLineage && _hb._pinnedLineage.hasRelatives && _hb._pinnedLineage.pinned === _hb._pinnedTxid) ? _hb._pinnedLineage : null;
    var linFamilyLod = linObjLod ? linObjLod.family : null;
    var dimModeLod = spotActive || !!linFamilyLod;
    var revealEnd = typeof seg._revealLineEnd === 'number' ? seg._revealLineEnd : Infinity;

    resetColorPool(_poolDimmed);
    resetColorPool(_poolLow);
    resetColorPool(_poolMid);
    resetColorPool(_poolSettled);
    resetColorPool(_poolNotable);
    if (nbTrans && !linFamilyLod) resetNbTransitionPools(!!nbTrans.olderPrev);
    _poolSpotHalos.len = 0;
    var curExcCols = (spotNextBlock && !linFamilyLod) ? getProjExcColsForSeg(seg, nextBlockProj) : null;
    var prevExcCols = (nbTrans && !linFamilyLod) ? getProjExcColsForSeg(seg, nbTrans.prev) : null;
    var olderExcCols = (nbTrans && nbTrans.olderPrev && !linFamilyLod) ? getProjExcColsForSeg(seg, nbTrans.olderPrev) : null;

    var baseDropLod = Math.min(145, Math.max(105, baseline * 0.36));

    if (rf > 0) {
        if (seg._colBlips && seg._colBlips.size > 0) {
            var segEndX = seg.x_end !== null ? seg.x_end : _hb.virtualX;
            var firstGx = Math.floor((Math.max(viewLeft, seg.x_start) - 5) / 5) * 5;
            var lastGx = Math.ceil((Math.min(viewRight, segEndX, revealEnd) + 5) / 5) * 5;
            var lastPxInt = -2147483648;
            var lastPxH = 0;

            for (var vgx = firstGx; vgx <= lastGx; vgx += 5) {
                if (vgx > revealEnd) break;
                var col = seg._colBlips.get(vgx);
                if (!col || col.length === 0) continue;
                var summary = getColumnLodSummary(col);
                if (summary.h <= 0) continue;

                // Staggered left-to-right raining cascade matching desktop's
                // drawFlatlineBricksBatched: columns stay hidden until their
                // minDropTs wave arrives, then each fee-band run feathers down
                // smoothly over 1.15s with soft 2-tier opacity fade-in and zero
                // mid-flight snap (max stagger 0.60s + 1.15s fall < 1.85s window).
                var isEntering = !summary.hasSettled
                    && summary.minDropTs > 0
                    && nowSec < summary.minDropTs + 1.85;
                if (isEntering && nowSec < summary.minDropTs) continue;

                var cx = (vgx - viewOffset) * zoom;
                var pxInt = Math.floor(cx);

                // Determine spotlight match in O(1) via column bitmasks (falling back to
                // exact per-blip check when multiple AND axes, Next Block, or fee-band + X-Ray combine).
                // `colSpotTier`: 0 = dimmed, 1 = contested floor (medium), 2 = solid match (bright).
                var colSpotTier = 0;
                var colTransPool = null;
                if (!linFamilyLod && spotActive) {
                    colSpotTier = evalColumnSpotlightTier(col, vgx, summary, spotBandMask, spotXray, spotNextBlock, nextBlockProj, curExcCols);
                    if (nbTrans) {
                        var colWave = nextBlockEmberWave(vgx);
                        var prevColTier = evalColumnSpotlightTier(col, vgx, summary, spotBandMask, spotXray, true, nbTrans.prev, prevExcCols);
                        if (prevColTier !== colSpotTier) {
                            colTransPool = pickNbTransitionPool(prevColTier, colSpotTier, colWave, false);
                        } else if (nbTrans.olderPrev) {
                            var olderColTier = evalColumnSpotlightTier(col, vgx, summary, spotBandMask, spotXray, true, nbTrans.olderPrev, olderExcCols);
                            if (olderColTier !== colSpotTier) {
                                colTransPool = pickNbTransitionPool(olderColTier, colSpotTier, colWave, true);
                            }
                        }
                    }
                }
                var colSpotMatch = colSpotTier > 0;
                var colTransitioning = colTransPool !== null;

                var hasNotable = summary.notableRuns.length > 0;
                var effH = summary.h;

                // Sub-pixel screen deduplication: if multiple 5px columns project onto
                // the same screen pixel, skip shorter non-notable, non-highlighted,
                // non-transitioning ones (preserving fading columns through dissolve).
                if (pxInt === lastPxInt && effH <= lastPxH && !hasNotable && !colSpotMatch && !colTransitioning) {
                    continue;
                }
                if (pxInt !== lastPxInt) {
                    lastPxInt = pxInt;
                    lastPxH = effH;
                } else if (effH > lastPxH) {
                    lastPxH = effH;
                }

                var runs = summary.runs;
                var colHash = ((vgx * 2654435761) >>> 0);
                var colJitter = (colHash % 100) * 0.0018;
                var heightVar = 0.72 + ((colHash >>> 8) % 100) * 0.0056;
                var invSummaryH = 1 / Math.max(1, summary.h);

                if (!isEntering) {
                    var targetPool = dimModeLod
                        ? (colTransPool || (colSpotTier === 2 ? _poolNotable : (colSpotTier === 1 ? _poolMid : _poolDimmed)))
                        : _poolSettled;
                    for (var ri = 0; ri < runs.length; ri += 3) {
                        var y0 = runs[ri];
                        var y1 = runs[ri + 1];
                        var rh = Math.max(1.0, y1 - y0);
                        pushColorRect(targetPool, runs[ri + 2], cx - colW * 0.5, baseline - y1, colW, rh);
                    }
                    if (spotActive && colSpotMatch) {
                        pushRect(_poolSpotHalos, cx - colW * 0.5, baseline - summary.h, colW, Math.max(2.0, summary.h));
                    }
                    if (!dimModeLod && hasNotable) {
                        var nRuns = summary.notableRuns;
                        for (var ni = 0; ni < nRuns.length; ni += 3) {
                            var ny0 = nRuns[ni];
                            var ny1 = nRuns[ni + 1];
                            var nrh = Math.max(2.0, ny1 - ny0);
                            pushColorRect(_poolNotable, nRuns[ni + 2], cx - colW * 0.5, baseline - ny1, colW, nrh);
                        }
                    }
                } else {
                    var dropHeightCol = baseDropLod * heightVar;
                    var maxVisDropY = 0;
                    var anyRunShown = false;
                    for (var eri = 0; eri < runs.length; eri += 3) {
                        var ey0 = runs[eri];
                        var ey1 = runs[eri + 1];
                        var runDelay = (ey0 * invSummaryH) * 0.42 + colJitter;
                        var runAge = nowSec - (summary.minDropTs + runDelay);
                        if (runAge < 0) continue;
                        anyRunShown = true;
                        var runDropY = 0;
                        var runPool;
                        if (runAge < 1.15) {
                            var rFade = runAge / 1.15;
                            var rInv = 1 - rFade;
                            var rEase = Math.pow(rInv, 2.2);
                            var rBounce = rFade > 0.80
                                ? Math.sin((rFade - 0.80) * (Math.PI / 0.20)) * 0.07 * 0.05
                                : 0;
                            runDropY = (rEase + rBounce) * dropHeightCol;
                            if (dimModeLod) {
                                runPool = colTransPool || (colSpotTier === 2 ? _poolNotable : (colSpotTier === 1 ? _poolMid : _poolDimmed));
                            } else if (rFade < 0.16) {
                                runPool = _poolLow;
                            } else if (rFade < 0.38) {
                                runPool = _poolMid;
                            } else {
                                runPool = _poolSettled;
                            }
                        } else {
                            runPool = dimModeLod
                                ? (colTransPool || (colSpotTier === 2 ? _poolNotable : (colSpotTier === 1 ? _poolMid : _poolDimmed)))
                                : _poolSettled;
                        }
                        if (runDropY > maxVisDropY) maxVisDropY = runDropY;
                        var erh = Math.max(1.0, ey1 - ey0);
                        pushColorRect(runPool, runs[eri + 2], cx - colW * 0.5, baseline - ey1 - runDropY, colW, erh);
                    }
                    if (anyRunShown && spotActive && colSpotMatch) {
                        pushRect(_poolSpotHalos, cx - colW * 0.5, baseline - summary.h - maxVisDropY, colW, Math.max(2.0, summary.h));
                    }
                    if (!dimModeLod && hasNotable) {
                        var enRuns = summary.notableRuns;
                        for (var eni = 0; eni < enRuns.length; eni += 3) {
                            var eny0 = enRuns[eni];
                            var eny1 = enRuns[eni + 1];
                            var nDelay = (eny0 * invSummaryH) * 0.42 + colJitter;
                            var nAge = nowSec - (summary.minDropTs + nDelay);
                            if (nAge < 0) continue;
                            var nDropY = 0;
                            if (nAge < 1.45) {
                                var nFade = nAge / 1.45;
                                var nInv = 1 - nFade;
                                nDropY = Math.pow(nInv, 2.2) * dropHeightCol * 1.15;
                            }
                            var enrh = Math.max(2.0, eny1 - eny0);
                            pushColorRect(_poolNotable, enRuns[eni + 2], cx - colW * 0.5, baseline - eny1 - nDropY, colW, enrh);
                        }
                    }
                }
            }

            // O(family.size) lineage overlay highlights when zoomed way out in LOD
            if (linFamilyLod && seg._blipsByTxid) {
                linFamilyLod.forEach(function(ftxid) {
                    var fb = seg._blipsByTxid.get(ftxid);
                    if (!fb || fb._removed || fb.fadeStart > 0) return;
                    var fvx = fb.gridX !== undefined ? fb.gridX : fb.x;
                    if (fvx < viewLeft || fvx > viewRight || fvx > revealEnd) return;
                    var fcx = (fvx - viewOffset) * zoom;
                    var fsy = fb.stackY || 0;
                    var fbh = Math.max(3.0, fb.brickH || fb.height || 6);
                    var fColor = (ftxid === /** @type {PinnedLineage} */ (linObjLod).pinned)
                        ? 'rgba(247, 147, 26, '
                        : (/** @type {PinnedLineage} */ (linObjLod).descendants && /** @type {PinnedLineage} */ (linObjLod).descendants.has(ftxid) ? 'rgba(52, 179, 122, ' : 'rgba(59, 150, 200, ');
                    pushColorRect(_poolNotable, fColor, fcx - Math.max(colW, 2.0) * 0.5, baseline - fsy - fbh, Math.max(colW, 2.0), fbh);
                });
            }
        } else {
            // Fallback for synthetic segments without _colBlips: single-pass batched bars
            var blips = seg.blips || [];
            for (var i = 0; i < blips.length; i++) {
                var b = blips[i];
                if (!b || b._removed || b.fadeStart > 0) continue;
                var vx = b.gridX !== undefined ? b.gridX : b.x;
                if (vx < viewLeft || vx > viewRight || vx > revealEnd) continue;
                var age = nowSec - (b.timestamp || 0);
                if (b.isDrop !== false && age < 0) continue;
                var fadeIn = (b.isDrop === false || age >= 0.6) ? 1 : age / 0.6;
                var bCx = (vx - viewOffset) * zoom;
                var bSy = (b.stackY || 0) * fadeIn;
                var bH = Math.max(1.0, (b.brickH || b.height || 4) * fadeIn);
                var bColor = b.feePending ? PENDING_FEE_COLOR : (b.color || feeRateColor(b.feeRate));
                var bPool = _poolSettled;
                if (dimModeLod) {
                    var bCurTier = (linFamilyLod && b.txid && linFamilyLod.has(b.txid))
                        ? 2
                        : (!linFamilyLod && spotActive ? blipSpotlightTier(b, spotBandMask, spotXray, spotNextBlock, nextBlockProj) : 0);
                    var bTransPool = null;
                    if (!linFamilyLod && nbTrans) {
                        var bWave = nextBlockEmberWave(Math.round(vx * 0.2));
                        var bPrevTier = blipSpotlightTier(b, spotBandMask, spotXray, true, nbTrans.prev);
                        if (bPrevTier !== bCurTier) {
                            bTransPool = pickNbTransitionPool(bPrevTier, bCurTier, bWave, false);
                        } else if (nbTrans.olderPrev) {
                            var bOlderTier = blipSpotlightTier(b, spotBandMask, spotXray, true, nbTrans.olderPrev);
                            if (bOlderTier !== bCurTier) {
                                bTransPool = pickNbTransitionPool(bOlderTier, bCurTier, bWave, true);
                            }
                        }
                    }
                    bPool = bTransPool || (bCurTier === 2 ? _poolNotable : (bCurTier === 1 ? _poolMid : _poolDimmed));
                } else if (b.notableType) {
                    bPool = _poolNotable;
                }
                pushColorRect(bPool, bColor, bCx - colW * 0.5, baseline - bSy - bH, colW, bH);
            }
        }

        if (dimModeLod) {
            flushColorPool(ctx, _poolDimmed, (0.10 * rf).toFixed(2));
            if (nbTrans && !linFamilyLod) {
                flushNbTransitionPools(ctx, nbTrans, rf, 0.10, 0.54, 1.00);
            }
            flushColorPool(ctx, _poolMid, (0.54 * rf).toFixed(2));
        } else {
            flushColorPool(ctx, _poolLow, (0.20 * rf).toFixed(2));
            flushColorPool(ctx, _poolMid, (0.54 * rf).toFixed(2));
            flushColorPool(ctx, _poolSettled, (SEAMLESS_SETTLED_ALPHA * rf).toFixed(2));
        }
        flushColorPool(ctx, _poolNotable, (1.0 * rf).toFixed(2));
        if (spotActive && !linFamilyLod) {
            flushSpotlightHalos(ctx, _poolSpotHalos, spotBandMask, spotXray, spotNextBlock, rf, 40);
        }
    }

    // Still draw absorbing shatter particles smoothly during zoomed-out reveals
    if (seg._hasAbsorbing && seg.blips) {
        var absCount = 0;
        for (var abi = 0; abi < seg.blips.length; abi++) {
            var ab = seg.blips[abi];
            if (ab && !ab._removed && ab.fadeStart > 0 && ab.x >= viewLeft && ab.x <= viewRight) {
                _poolAbsorbing[absCount++] = ab;
            }
        }
        if (absCount > 0) {
            drawShatterParticlesBatched(ctx, _poolAbsorbing, absCount, viewOffset, baseline, zoom, nowSec);
            _poolAbsorbing.length = 0;
        }
    }

    // Keep the pinned brick visibly marked even when LOD is active.
    if (_hb._pinnedTxid && _hb._pinnedBlip && !_hb._pinnedBlip._removed && _hb._pinnedBlip.fadeStart === 0) {
        var pb = _hb._pinnedBlip;
        var pvx = pb.gridX !== undefined ? pb.gridX : pb.x;
        if (pvx >= viewLeft && pvx <= viewRight) {
            var px = (pvx - viewOffset) * zoom;
            var ph = Math.max(6, pb.height || pb.brickH || 8);
            ctx.save();
            ctx.strokeStyle = '#ffffff';
            ctx.lineWidth = 2;
            ctx.strokeRect(px - 2, baseline - ph - 2, Math.max(colW, 4) + 4, ph + 4);
            ctx.restore();
        }
    }
}

// Color-batched zero-GC brick renderer for zoom <= 4 (plain solid rectangles,
// zero gradients/roundRects/text labels). Batches visible bricks into pooled
// Float32Array color buckets (~14 beginPath()+rect()+fill() calls) with zero
// per-frame array/object/closure allocations.
export function drawFlatlineBricksBatched(ctx, _hb, seg, viewLeft, viewRight, baseline, zoom, nowSec) {
    var blips = seg.blips;
    var rf = seg._revealFade !== undefined ? seg._revealFade : 1;
    var viewOffset = _hb.viewOffset;
    var pinnedTxid = _hb._pinnedTxid;
    var hasPinned = false;
    var pinnedRx = 0, pinnedRy = 0, pinnedRw = 0, pinnedRh = 0;
    var spotBandMask = activeSpotlightBandMask(_hb);
    var spotXray = (typeof _hb._spotlightXray === 'number' && _hb._spotlightXray > 0) ? (_hb._spotlightXray | 0) : 0;
    var spotNextBlock = !!_hb._spotlightNextBlock;
    var nextBlockProj = spotNextBlock ? getNextBlockProjection(_hb) : null;
    var nbTrans = (spotNextBlock && nextBlockProj) ? getActiveNextBlockTransition(_hb, nowSec) : null;
    var spotActive = spotBandMask !== 0 || spotXray !== 0 || spotNextBlock;
    var linObj = (_hb._pinnedLineage && _hb._pinnedLineage.hasRelatives && _hb._pinnedLineage.pinned === pinnedTxid) ? _hb._pinnedLineage : null;
    var linFamily = linObj ? linObj.family : null;
    var revealEnd = typeof seg._revealLineEnd === 'number' ? seg._revealLineEnd : Infinity;

    resetColorPool(_poolDimmed);
    resetColorPool(_poolLow);
    resetColorPool(_poolMid);
    resetColorPool(_poolSettled);
    resetColorPool(_poolNotable);
    if (nbTrans && !linFamily) resetNbTransitionPools(!!nbTrans.olderPrev);
    _poolOverpayTicks.len = 0;
    _poolPkg1p1cRings.len = 0;
    _poolSpotHalos.len = 0;
    var absCount = 0;
    var overpayThresh = (seg.x_end === null) ? overpayThreshold(_hb.nextBlockFee) : Infinity;

    // Engage exact physical-pixel grid lock whenever zoom rests on an integer
    // physical pitch (`_pixelGridPitch` in [3..12] physical px, e.g. initial
    // 1.6x, +/- buttons, Fit, or dblclick). Keep it locked during horizontal
    // pan/momentum so panning never blurs-then-pops; yield only during active
    // zoom animations or gestures.
    var effDpr = (_hb.dpr && _hb.dpr > 0) ? _hb.dpr : 1;
    var colStep = 5 * zoom;
    var lockK = (_hb._pixelGridPitch >= 3
        && !_hb._zoomAnimRaf && !_hb._zoomHoldRaf
        && !_hb._pinching && !_hb._gestureActive
        && !_hb._zoomSliderDragging && !_hb._intro && !_hb._reveal
        && Math.abs(colStep * effDpr - _hb._pixelGridPitch) < 1e-4)
        ? _hb._pixelGridPitch : 0;
    var sepT = lockK > 0 ? 1 : brickSeparationFactor(zoom, effDpr);
    var settledAlpha = lockK > 0
        ? (lockK <= 4 ? 1.0 : SEPARATED_SETTLED_ALPHA)
        : (SEAMLESS_SETTLED_ALPHA + (SEPARATED_SETTLED_ALPHA - SEAMLESS_SETTLED_ALPHA) * sepT);
    var invDpr = 1 / effDpr;
    // Anchor pixel-lock to the visible left reference column `refCol` instead
    // of `virtualX = 0` so cumulative error stays < 0.04 px even after weeks of
    // uptime, while keeping continuous sub-pixel phase during live scrolling.
    var isCameraStill = !_hb.isDragging && !_hb._momentumId
        && (_hb._viewMode === 'history' || _hb.paused || !(_hb._smoothedLiveRate > 0));
    var refCol = lockK > 0 ? Math.floor(viewLeft * 0.2) : 0;
    var refScreenPhys = lockK > 0 ? ((refCol * 5 - viewOffset) * zoom * effDpr) : 0;
    var originPhys = lockK > 0
        ? (isCameraStill ? Math.round(refScreenPhys) : refScreenPhys)
        : 0;
    var basePhys = lockK > 0 ? Math.round(baseline * effDpr) : 0;
    var lockWPhys = lockK > 0
        ? (lockK <= 5 ? (lockK - 1) : Math.max(2, lockK - Math.max(1, Math.round(lockK * 0.2))))
        : 0;
    var lockHalfWPhys = lockWPhys >> 1;
    var lockRw = lockWPhys * invDpr;
    var seamWBase = colStep + 0.25;
    var baseDropNotable = Math.min(200, Math.max(150, baseline * 0.50));
    var baseDropNorm = Math.min(145, Math.max(105, baseline * 0.36));

    var _wStart = 0;
    var _wSorted = false;
    var _isProtected = seg.x_end === null
        || !!seg._pendingForHash
        || (_hb._reveal && _hb._reveal.oldSeg === seg)
        || (_hb._pendingReveal && _hb._pendingReveal.oldSeg === seg);
    if (!_isProtected && blips.length > 512) {
        if (!seg._sortedByX) {
            blips.sort(function(a, b) { return (a.x || 0) - (b.x || 0); });
            seg._sortedByX = true;
        }
        _wSorted = true;
        var _lo = 0, _hi = blips.length;
        while (_lo < _hi) {
            var _mid = (_lo + _hi) >> 1;
            if ((blips[_mid].x || 0) < viewLeft) _lo = _mid + 1; else _hi = _mid;
        }
        _wStart = _lo;
    }

    // Fast path for dense live mempools at normal/close zoom: iterate ONLY the
    // visible 5px grid columns in `seg._colBlips` clamped to [seg.x_start, segEndX]
    // instead of scanning 50k+ off-screen bricks or empty viewport columns.
    var segEndB = seg.x_end !== null ? seg.x_end : _hb.virtualX;
    var firstVisGx = Math.floor((Math.max(viewLeft, seg.x_start) - 5) / 5) * 5;
    var lastVisGx = Math.ceil((Math.min(viewRight, segEndB, revealEnd) + 5) / 5) * 5;
    var visColCount = Math.floor((lastVisGx - firstVisGx) / 5) + 1;
    var useColIter = !seg._hasAbsorbing && seg._colBlips && seg._colBlips.size > 0 && visColCount > 0 && visColCount * 8 < blips.length;

    // Outer/inner iteration unified without allocating a per-frame processBlip closure.
    var outerGx = firstVisGx;
    var curList = useColIter ? null : blips;
    var curIdx = useColIter ? 0 : _wStart;
    var curLen = useColIter ? 0 : blips.length;

    for (;;) {
        var blip;
        if (useColIter) {
            while (curIdx >= curLen) {
                if (outerGx > lastVisGx) { curList = null; break; }
                curList = seg._colBlips.get(outerGx);
                outerGx += 5;
                curIdx = 0;
                curLen = curList ? curList.length : 0;
            }
            if (!curList) break;
            blip = curList[curIdx++];
        } else {
            if (curIdx >= curLen) break;
            blip = curList[curIdx++];
            if (_wSorted && blip && !blip._removed && blip.x > viewRight) break;
        }

        if (!blip || blip._removed) continue;
        var bxVirt = blip.x;
        if (bxVirt < viewLeft || bxVirt > viewRight || bxVirt > revealEnd) continue;

        if (blip.fadeStart > 0) {
            _poolAbsorbing[absCount++] = blip;
            continue;
        }
        if (rf <= 0) continue;

        var shouldDrop = blip.isDrop !== false;
        var age = nowSec - blip.timestamp;
        if (shouldDrop && age < 0) continue;

        var isNotable = !!blip.notableType;
        var fadeTime = isNotable ? 1.45 : 1.15;
        var bw = (blip.brickW || 4) * zoom;
        var bh = blip.brickH || blip.height;
        var sy = blip.stackY || 0;
        var bx = (bxVirt - viewOffset) * zoom;
        var baseColor = blip.feePending ? PENDING_FEE_COLOR : (blip.color || PENDING_FEE_COLOR);

        // Compute drop offset when falling: smooth sky-to-baseline glide with a
        // 2-tier soft opacity fade-in and gentle cushion settle (no abrupt pop).
        // Bricks placed with `isDrop === false` (resyncs, hidden-tab catch-up)
        // settle immediately on the baseline with zero sky-drop replay.
        var dropOffset = 0;
        var enterTier = 0; // 0 = settled, 1 = softest entry, 2 = mid fade-in
        if (shouldDrop && age < fadeTime) {
            var fadeIn = age / fadeTime;
            var baseDrop = isNotable ? baseDropNotable : baseDropNorm;
            var heightVar = 0.70 + ((blip.bobPhase || 0) / 6.2831853) * 0.60;
            var dropHeight = baseDrop * heightVar;
            var inv = 1 - fadeIn;
            var dropEase = Math.pow(inv, 2.2);
            var bounceAmt = isNotable ? 0.16 : 0.07;
            var bounce = fadeIn > 0.80 ? Math.sin((fadeIn - 0.80) * (Math.PI / 0.20)) * bounceAmt * 0.05 : 0;
            dropOffset = (dropEase + bounce) * dropHeight;
            if (fadeIn < 0.16) enterTier = 1;
            else if (fadeIn < 0.38) enterTier = 2;
        }

        var rx, ry, rw, rh;
        if (lockK > 0) {
            // Exact physical-pixel grid lock anchored to `refCol`: every visible
            // column lands on `originPhys + (colIdx - refCol) * lockK` with exact
            // `(K - 1)` brick width and exact 1-physical-pixel dark mortar gaps.
            var colIdx = Math.round(bxVirt * 0.2);
            var bxPhys = Math.abs(bxVirt - colIdx * 5) < 0.01
                ? (originPhys + (colIdx - refCol) * lockK)
                : (isCameraStill ? Math.round(bx * effDpr) : (bx * effDpr));
            rx = (bxPhys - lockHalfWPhys) * invDpr;
            rw = lockRw;
            var y0Phys = Math.round(sy * effDpr);
            var y1Phys = Math.round((sy + bh) * effDpr);
            var spanPhys = y1Phys - y0Phys;
            if (spanPhys < 1) spanPhys = 1;
            var vGapPhys = spanPhys >= 2 ? Math.max(1, Math.round(spanPhys * 0.16)) : 0;
            var hPhys = spanPhys - vGapPhys;
            if (hPhys < 1) hPhys = 1;
            rh = hPhys * invDpr;
            ry = (basePhys - y0Phys - hPhys) * invDpr - dropOffset;
        } else if (sepT === 0) {
            rw = (isNotable && seamWBase < 1.0) ? 1.0 : seamWBase;
            rh = bh + 0.15 > 1.0 ? bh + 0.15 : 1.0;
            rx = bx - rw * 0.5;
            ry = baseline - sy - bh - (rh - bh) * 0.5 - dropOffset;
        } else {
            var gaps = computeBrickGaps(bw, bh, sepT);
            var targetW = bw - gaps.h * 2 > 0.5 ? bw - gaps.h * 2 : 0.5;
            var targetH = bh - gaps.v * 2 > 0.5 ? bh - gaps.v * 2 : 0.5;
            if (sepT >= 1) {
                rw = targetW;
                rh = targetH;
            } else {
                var seamH = bh + 0.15 > 1.0 ? bh + 0.15 : 1.0;
                rw = seamWBase + (targetW - seamWBase) * sepT;
                rh = seamH + (targetH - seamH) * sepT;
            }
            rx = bx - rw * 0.5;
            ry = baseline - sy - bh + (bh - rh) * 0.5 - dropOffset;
        }

        var isPinnedHere = !!(pinnedTxid && blip.txid === pinnedTxid);
        var inLineageFamily = !!(linFamily && blip.txid && linFamily.has(blip.txid));
        var spotTierHere = spotActive ? blipSpotlightTier(blip, spotBandMask, spotXray, spotNextBlock, nextBlockProj) : 0;
        var spotMatchHere = spotTierHere > 0;
        var contestedFloorHere = spotTierHere === 1;
        var dimmedBySpot = (!!linFamily && !inLineageFamily)
            || (spotActive && !isPinnedHere && !inLineageFamily && !spotMatchHere);

        var nbPoolHere = null;
        if (nbTrans && !linFamily && !isPinnedHere) {
            var curTierHere = dimmedBySpot ? 0 : spotTierHere;
            var prevTierHere = blipSpotlightTier(blip, spotBandMask, spotXray, true, nbTrans.prev);
            var brickWave = nextBlockEmberWave(Math.round(bxVirt * 0.2) * 31 + Math.round(sy));
            if (prevTierHere !== curTierHere) {
                nbPoolHere = pickNbTransitionPool(prevTierHere, curTierHere, brickWave, false);
            } else if (nbTrans.olderPrev) {
                var olderTierHere = blipSpotlightTier(blip, spotBandMask, spotXray, true, nbTrans.olderPrev);
                if (olderTierHere !== curTierHere) {
                    nbPoolHere = pickNbTransitionPool(olderTierHere, curTierHere, brickWave, true);
                }
            }
        }

        if (nbPoolHere) {
            pushColorRect(nbPoolHere, baseColor, rx, ry, rw, rh);
        } else if (dimmedBySpot) {
            pushColorRect(_poolDimmed, baseColor, rx, ry, rw, rh);
        } else if (contestedFloorHere && !isPinnedHere && !inLineageFamily) {
            pushColorRect(_poolMid, baseColor, rx, ry, rw, rh);
        } else if (isNotable) {
            pushColorRect(_poolNotable, baseColor, rx, ry, rw, rh);
        } else if (spotMatchHere) {
            pushColorRect(_poolNotable, baseColor, rx, ry, rw, rh);
        } else if (enterTier === 1) {
            pushColorRect(_poolLow, baseColor, rx, ry, rw, rh);
        } else if (enterTier === 2) {
            pushColorRect(_poolMid, baseColor, rx, ry, rw, rh);
        } else {
            pushColorRect(_poolSettled, baseColor, rx, ry, rw, rh);
        }

        // Collect spotlight-matched bricks for crisp beacon halos when sparse.
        if (!dimmedBySpot && spotMatchHere && !linFamily) {
            pushRect(_poolSpotHalos, rx, ry, rw, rh);
        }

        // Collect live relative overpayments (>= 4x next-block fee & >= 15 sat/vB)
        // for a batched vertical left-edge stripe (distinct from Notable white frames).
        if (!dimmedBySpot && sepT > 0.05 && overpayThresh < Infinity
            && !blip.feePending && blip.feeRate != null && blip.feeRate >= overpayThresh
            && rw >= 2.2 && rh >= 3) {
            pushRect(_poolOverpayTicks, rx, ry, rw, rh);
        }

        // Highlight provable 0-fee 1P1C package-relayed rescues with a crisp cyan
        // accent ring when the Packages X-Ray pill (bit 11) is active.
        if (!dimmedBySpot && (spotXray & (1 << 11)) !== 0 && ((blip.flags || 0) & TX_PACKAGE_1P1C) !== 0 && rw >= 2 && rh >= 3) {
            pushRect(_poolPkg1p1cRings, rx, ry, rw, rh);
        }

        if (isPinnedHere) {
            hasPinned = true;
            pinnedRx = rx; pinnedRy = ry; pinnedRw = rw; pinnedRh = rh;
        }
    }

    // 0. Dimmed background bricks when a fee-band, X-Ray, or lineage spotlight is active
    if (spotActive || linFamily) {
        flushColorPool(ctx, _poolDimmed, (0.10 * rf).toFixed(2));
    }

    // 0b. Smooth Next-Block spotlight transition pools (evicted / promoted bricks)
    if (nbTrans && !linFamily) {
        flushNbTransitionPools(ctx, nbTrans, rf, 0.10, 0.54, 1.00);
    }

    // 1. Batched normal bricks (2-stage soft entry fade + luminance-balanced settled path)
    flushColorPool(ctx, _poolLow, (0.20 * rf).toFixed(2));
    flushColorPool(ctx, _poolMid, (0.54 * rf).toFixed(2));
    flushColorPool(ctx, _poolSettled, (settledAlpha * rf).toFixed(2));

    // 2. Batched notable & spotlight-matched fills (clean fee-truthful bricks at <= 4x;
    // crisp >= 2px platinum frame fades in only above 4x when inspecting detailed tiles).
    flushColorPool(ctx, _poolNotable, (1.0 * rf).toFixed(2));

    // 2a. Batched vertical left-edge accent stripe for live relative fee overpayments
    // (orthogonal in color & orientation to Notable platinum frames/top crowns).
    var opLen = _poolOverpayTicks.len;
    if (opLen > 0) {
        var opBuf = _poolOverpayTicks.buf;
        ctx.fillStyle = OVERPAY_STRIPE_FILL + (0.90 * sepT * rf).toFixed(2) + ')';
        ctx.beginPath();
        for (var oi = 0; oi < opLen; oi += 4) {
            var ow = opBuf[oi + 2];
            var oh = opBuf[oi + 3];
            var stripeW = Math.max(1.2, Math.min(2.2, ow * 0.16));
            var inset = ow >= 4 ? 0.6 : 0;
            ctx.rect(opBuf[oi] + inset, opBuf[oi + 1] + inset, stripeW, Math.max(1.5, oh - inset * 2));
        }
        ctx.fill();
    }

    // 2b. Delicate two-pass spotlight halos only for truly sparse matches (<= 40)
    if (spotActive && !linFamily) {
        flushSpotlightHalos(ctx, _poolSpotHalos, spotBandMask, spotXray, spotNextBlock, rf, 40);
    }

    // 3. Batched steel accent rings for provable 0-fee 1P1C package rescues
    var pkg1p1cLen = _poolPkg1p1cRings.len;
    if (pkg1p1cLen > 0) {
        var pkgBuf = _poolPkg1p1cRings.buf;
        ctx.strokeStyle = 'rgba(91, 160, 207, ' + (0.92 * rf).toFixed(2) + ')';
        ctx.lineWidth = Math.max(1.0, Math.min(1.8, zoom * 0.45));
        ctx.beginPath();
        for (var pi = 0; pi < pkg1p1cLen; pi += 4) {
            ctx.rect(pkgBuf[pi] - 0.5, pkgBuf[pi + 1] - 0.5, pkgBuf[pi + 2] + 1, pkgBuf[pi + 3] + 1);
        }
        ctx.stroke();
    }

    // 4. Alpha-bucketed batched block-inclusion shatter particles
    if (absCount > 0) {
        drawShatterParticlesBatched(ctx, _poolAbsorbing, absCount, viewOffset, baseline, zoom, nowSec);
        _poolAbsorbing.length = 0;
    }

    // 5. Persistent highlight ring around the pinned brick
    if (hasPinned) {
        ctx.save();
        ctx.strokeStyle = '#ffffff';
        ctx.lineWidth = Math.max(2, Math.min(3.5, zoom * 0.35));
        ctx.shadowColor = '#34b37a';
        ctx.shadowBlur = 10;
        ctx.strokeRect(pinnedRx - 2, pinnedRy - 2, pinnedRw + 4, pinnedRh + 4);
        ctx.restore();
    }
}

// Draw a flatline segment (with optional blips)
