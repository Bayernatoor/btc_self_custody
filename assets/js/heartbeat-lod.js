// heartbeat-lod.js: Zero-GC pooled Float32Array rect batcher, LOD column
// renderer, batched brick renderer, and Next-Block spotlight fade pools.

import { getState } from './heartbeat-state.js';
import {
    feeRateColor, PENDING_FEE_COLOR, feeBandIndex, txXRayPillMask,
    activeSpotlightBandMask, blipMatchesSpotlight, xraySpotlightAccent,
    feeBandMaskAccent, overpayThreshold, TX_PACKAGE_1P1C,
    XRAY_NOTABLE_SUB_BITS
} from './heartbeat-timeline.js';
import {
    getNextBlockProjection, getBlipNbKey, mayHitProjectionException,
    getActiveNextBlockTransition, spotlightTierToAlpha,
    nextBlockEmberWave, activeSpotlightBlockMask, normalizeBlockMask,
    blipBlockSpotlightTier, blipMatchedBlockOffset, blockOffsetColorPrefix,
    blockMaskAccent, minCutoffRateForBlockMask, PROJECTED_BLOCK_DEPTH_ALPHA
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
var _poolMortar = createColorPool();
var _poolLow = createColorPool();
var _poolBlock4 = createColorPool();
var _poolMid = createColorPool();
var _poolBlock2 = createColorPool();
var _poolSettled = createColorPool();
var _poolNotable = createColorPool();
var _poolOverpayTicks = createRectBucket();
var _poolPkg1p1cRings = createRectBucket();
export var _poolSpotHalos = createRectBucket();

// Zero-GC sparse 5x5 transition pool tables (75 slots = 5 fromTiers * 5 toTiers
// * 3 staggered ember waves, lazily populated on first use and reset/flushed
// ONLY across active slots). Eliminates 3-tier collapse snaps and flashes for
// all 20 non-trivial multi-block tier transitions (`0..=4`).
var NB_TRANS_SLOTS = 75;
var _nbTransCur = new Array(NB_TRANS_SLOTS);
var _nbTransOlder = new Array(NB_TRANS_SLOTS);
var _nbMarkCur = new Uint8Array(NB_TRANS_SLOTS);
var _nbMarkOlder = new Uint8Array(NB_TRANS_SLOTS);
/** @type {number[]} */
var _nbActiveCur = [];
/** @type {number[]} */
var _nbActiveOlder = [];

function resetNbTransitionPools(hasOlder) {
    for (var ci = 0; ci < _nbActiveCur.length; ci++) {
        var cs = _nbActiveCur[ci];
        resetColorPool(_nbTransCur[cs]);
        _nbMarkCur[cs] = 0;
    }
    _nbActiveCur.length = 0;
    if (hasOlder || _nbActiveOlder.length > 0) {
        for (var oi = 0; oi < _nbActiveOlder.length; oi++) {
            var os = _nbActiveOlder[oi];
            resetColorPool(_nbTransOlder[os]);
            _nbMarkOlder[os] = 0;
        }
        _nbActiveOlder.length = 0;
    }
}

export function releaseRenderPools() {
    _poolDimmed = createColorPool();
    _poolMortar = createColorPool();
    _poolLow = createColorPool();
    _poolBlock4 = createColorPool();
    _poolMid = createColorPool();
    _poolBlock2 = createColorPool();
    _poolSettled = createColorPool();
    _poolNotable = createColorPool();
    _poolOverpayTicks = createRectBucket();
    _poolPkg1p1cRings = createRectBucket();
    _poolSpotHalos = createRectBucket();
    _nbTransCur = new Array(NB_TRANS_SLOTS);
    _nbTransOlder = new Array(NB_TRANS_SLOTS);
    _nbMarkCur.fill(0);
    _nbMarkOlder.fill(0);
    _nbActiveCur.length = 0;
    _nbActiveOlder.length = 0;
    _poolAbsorbing.length = 0;
    for (var pi = 0; pi < _particlePools.length; pi++) {
        _particlePools[pi] = createColorPool();
    }
}

function getNbTransitionPoolBySlot(slot, isOlder) {
    var table = isOlder ? _nbTransOlder : _nbTransCur;
    var mark = isOlder ? _nbMarkOlder : _nbMarkCur;
    var active = isOlder ? _nbActiveOlder : _nbActiveCur;
    var pool = table[slot];
    if (!pool) {
        pool = createColorPool();
        table[slot] = pool;
    }
    if (mark[slot] === 0) {
        mark[slot] = 1;
        active.push(slot);
    }
    return pool;
}

function nbTransitionSlot(fromTier, toTier, waveIdx) {
    var ft = fromTier < 0 ? 0 : (fromTier > 4 ? 4 : fromTier);
    var tt = toTier < 0 ? 0 : (toTier > 4 ? 4 : toTier);
    // Use 3 staggered ember waves on evictions/promotions touching tier 0,
    // and 1 clean wave for internal depth-tier shifts (`1..4 <-> 1..4`).
    var w = (ft === 0 || tt === 0) ? (waveIdx % 3) : 0;
    return (ft * 5 + tt) * 3 + w;
}

function pickNbTransitionPool(fromTier, toTier, waveIdx, isOlder) {
    return getNbTransitionPoolBySlot(nbTransitionSlot(fromTier, toTier, waveIdx), isOlder);
}

function resolveTransitionPoolKey(poolKey) {
    if (poolKey < 100) return poolForSpotlightTier(poolKey);
    if (poolKey < 200) return getNbTransitionPoolBySlot(poolKey - 100, false);
    return getNbTransitionPoolBySlot(poolKey - 200, true);
}

function flushNbTransitionPoolList(ctx, active, table, nbTrans, rf, dimAlpha, highAlpha, isOlder) {
    for (var i = 0; i < active.length; i++) {
        var slot = active[i];
        var pool = table[slot];
        if (!pool) continue;
        var fromTier = (slot / 15) | 0;
        var rem = slot - fromTier * 15;
        var toTier = (rem / 3) | 0;
        var w = rem - toTier * 3;
        var ease = isOlder
            ? (w === 0 ? nbTrans.olderW0 : (w === 1 ? nbTrans.olderW1 : nbTrans.olderW2))
            : (w === 0 ? nbTrans.w0 : (w === 1 ? nbTrans.w1 : nbTrans.w2));
        var fromA = spotlightTierToAlpha(fromTier, dimAlpha, highAlpha);
        var toA = spotlightTierToAlpha(toTier, dimAlpha, highAlpha);
        var alpha = fromA + (toA - fromA) * ease;
        flushColorPool(ctx, pool, (alpha * rf).toFixed(3));
    }
}

function flushNbTransitionPools(ctx, nbTrans, rf, dimAlpha, highAlpha) {
    if (!nbTrans) return;
    if (nbTrans.olderPrev && _nbActiveOlder.length > 0) {
        flushNbTransitionPoolList(ctx, _nbActiveOlder, _nbTransOlder, nbTrans, rf, dimAlpha, highAlpha, true);
    }
    if (_nbActiveCur.length > 0) {
        flushNbTransitionPoolList(ctx, _nbActiveCur, _nbTransCur, nbTrans, rf, dimAlpha, highAlpha, false);
    }
}

function poolForSpotlightTier(tier) {
    if (tier >= 4) return _poolNotable;
    if (tier === 3) return _poolBlock2;
    if (tier === 2) return _poolMid;
    if (tier === 1) return _poolBlock4;
    return _poolDimmed;
}

// Single-pass spotlight tier classifier: evaluates Fee Band + X-Ray + multi-block
// projection mask (`0..=15` or legacy boolean) returning a 5-level depth tier
// (`0` = dimmed, `1` = 0.58, `2` = 0.70, `3` = 0.84, `4` = 1.00).
export function blipSpotlightTier(blip, spotBandMask, spotXray, spotBlockMask, proj) {
    if (!blipMatchesSpotlight(blip, spotBandMask, spotXray, 0, null)) return 0;
    var bm = normalizeBlockMask(spotBlockMask);
    if (bm === 0) return 4;
    return blipBlockSpotlightTier(blip, proj, bm);
}

// Resolve fill color prefix for a spotlighted brick: in multi-block mode (2+
// projected blocks selected together), color matched bricks by their projected
// block hue (+1 orange, +2 gold, +3 teal, +4 violet); otherwise keep fee color.
function resolveSpotlightBrickColor(blip, baseColor, multiBlock, spotBlockMask, curTier, curProj, nbTrans) {
    if (!multiBlock || !curProj) return baseColor;
    var blkOff = curTier > 0 ? blipMatchedBlockOffset(blip, curProj, spotBlockMask) : 0;
    if (blkOff === 0 && nbTrans) {
        blkOff = blipMatchedBlockOffset(blip, nbTrans.prev, spotBlockMask);
        if (blkOff === 0 && nbTrans.olderPrev) {
            blkOff = blipMatchedBlockOffset(blip, nbTrans.olderPrev, spotBlockMask);
        }
    }
    return blockOffsetColorPrefix(blkOff) || baseColor;
}

// Lazily check whether `col` contains any CPFP or tail-included exception for
// `proj`, cached in a 3-slot integer-epoch ring directly on `summary` (`col._lod`).
// Because `col._lod` is nulled ONLY on the single column a live tx mutates,
// live arrivals never rescan the full 60k-150k blip segment (eliminating the
// 10-45 ms/frame O(N) LOD rescan) and storing `proj.epoch` never pins old
// projection objects in memory.
function columnHasProjException(col, summary, proj) {
    if (!col || !summary || !proj || !proj.hasAnyExceptions) return false;
    var hasInc = proj.included.size > 0;
    var hasTail = proj.includedTail.size > 0;
    var upcoming = proj.upcoming || [];
    var hasAny = hasInc || hasTail;
    if (!hasAny) {
        for (var u0 = 0; u0 < upcoming.length; u0++) {
            if (upcoming[u0].included.size > 0 || upcoming[u0].includedTail.size > 0) {
                hasAny = true;
                break;
            }
        }
    }
    if (!hasAny) return false;

    var ep = proj.epoch || 0;
    if (ep > 0) {
        if (summary._excE0 === ep) return summary._excH0;
        if (summary._excE1 === ep) return summary._excH1;
        if (summary._excE2 === ep) return summary._excH2;
    }

    var hit = false;
    var inc = proj.included;
    var incTail = proj.includedTail;
    for (var i = 0; i < col.length; i++) {
        var b = col[i];
        if (!b || b._removed || b.fadeStart > 0 || !b.txid) continue;
        if (!mayHitProjectionException(b, b.txid, proj)) continue;
        var k = getBlipNbKey(b);
        if ((hasInc && inc.has(k)) || (hasTail && incTail.has(k))) {
            hit = true;
            break;
        }
        if (upcoming.length > 0) {
            for (var ui = 0; ui < upcoming.length; ui++) {
                var u = upcoming[ui];
                if ((u.included.size > 0 && u.included.has(k))
                    || (u.includedTail.size > 0 && u.includedTail.has(k))) {
                    hit = true;
                    break;
                }
            }
            if (hit) break;
        }
    }

    if (ep > 0) {
        summary._excE2 = summary._excE1;
        summary._excH2 = summary._excH1;
        summary._excE1 = summary._excE0;
        summary._excH1 = summary._excH0;
        summary._excE0 = ep;
        summary._excH0 = hit;
    }
    return hit;
}

var EMPTY_SPOT_RUNS = [];

// Build and cache exact per-column spotlight runs `[y0, y1, tier, colorKey, ...]`
// for projected-block spotlights in LOD mode. Keyed on `summary` object identity
// (automatically invalidated whenever `col._lod` rebuilds) + integer `proj.epoch`
// + masks, giving 100% mixed-block LOD parity, O(1) pan/zoom cost, and zero
// projection object retention across ticks.
function getColumnBlockSpotlightCache(col, summary, spotBandMask, spotXray, spotBlockMask, proj, minCutoffRate) {
    var projEpoch = proj ? (proj.epoch || 0) : 0;
    var cached = col._spotCache;
    if (cached
        && cached.summary === summary
        && cached.projEpoch === projEpoch
        && cached.bandMask === spotBandMask
        && cached.xrayMask === spotXray
        && cached.blockMask === spotBlockMask) {
        return cached;
    }
    var bandOk = spotBandMask === 0 || ((summary.bandsMask & spotBandMask) !== 0);
    var andXray = spotXray & ~XRAY_NOTABLE_SUB_BITS;
    var orNotable = spotXray & XRAY_NOTABLE_SUB_BITS;
    var xrayOk = spotXray === 0
        || (((summary.xrayMask & andXray) === andXray)
            && (orNotable === 0 || (summary.xrayMask & orNotable) !== 0));
    var nbQuickOk = spotBlockMask === 0 || (
        proj !== null
        && summary.maxFeeRate >= 0
        && (minCutoffRate <= 0
            || summary.maxFeeRate * (1 + 1e-12) + 1e-9 >= minCutoffRate
            || columnHasProjException(col, summary, proj))
    );
    if (!bandOk || !xrayOk || !nbQuickOk) {
        var emptyEntry = {
            summary: summary,
            projEpoch: projEpoch,
            bandMask: spotBandMask,
            xrayMask: spotXray,
            blockMask: spotBlockMask,
            maxTier: 0,
            matchCount: 0,
            runs: EMPTY_SPOT_RUNS
        };
        col._spotCache = emptyEntry;
        return emptyEntry;
    }
    var multiBlock = (spotBlockMask & (spotBlockMask - 1)) !== 0;
    var runs = [];
    var maxTier = 0;
    var matchCount = 0;
    var runY0 = 0, runY1 = 0, runTier = 0;
    var runColor = null;
    for (var si = 0; si < col.length; si++) {
        var sb = col[si];
        if (!sb || sb._removed || sb.fadeStart > 0) continue;
        var t = blipSpotlightTier(sb, spotBandMask, spotXray, spotBlockMask, proj);
        if (t > 0) matchCount++;
        if (t > maxTier) maxTier = t;
        var sy = sb.stackY || 0;
        var bh = sb.brickH || sb.height || 4;
        var y0 = sy;
        var y1 = sy + bh;
        var feeCol = sb.feePending ? PENDING_FEE_COLOR : (sb.color || PENDING_FEE_COLOR);
        var ck = (multiBlock && t > 0)
            ? (blockOffsetColorPrefix(blipMatchedBlockOffset(sb, proj, spotBlockMask)) || feeCol)
            : feeCol;
        if (runColor !== null && runTier === t && runColor === ck && Math.abs(y0 - runY1) <= 1.25) {
            if (y1 > runY1) runY1 = y1;
        } else {
            if (runColor !== null) {
                runs.push(runY0, runY1, runTier, runColor);
            }
            runY0 = y0;
            runY1 = y1;
            runTier = t;
            runColor = ck;
        }
    }
    if (runColor !== null) {
        runs.push(runY0, runY1, runTier, runColor);
    }
    var entry = {
        summary: summary,
        projEpoch: projEpoch,
        bandMask: spotBandMask,
        xrayMask: spotXray,
        blockMask: spotBlockMask,
        maxTier: maxTier,
        matchCount: matchCount,
        runs: maxTier > 0 ? runs : EMPTY_SPOT_RUNS
    };
    col._spotCache = entry;
    return entry;
}

function evalColumnSpotlightTier(col, summary, spotBandMask, spotXray, spotBlockMask, proj, minCutoffRate) {
    var bandOk = spotBandMask === 0 || ((summary.bandsMask & spotBandMask) !== 0);
    if (!bandOk) return 0;
    var andXray = spotXray & ~XRAY_NOTABLE_SUB_BITS;
    var orNotable = spotXray & XRAY_NOTABLE_SUB_BITS;
    var xrayOk = spotXray === 0
        || (((summary.xrayMask & andXray) === andXray)
            && (orNotable === 0 || (summary.xrayMask & orNotable) !== 0));
    if (!xrayOk) return 0;
    var nbQuickOk = spotBlockMask === 0 || (
        proj !== null
        && summary.maxFeeRate >= 0
        && (minCutoffRate <= 0
            || summary.maxFeeRate * (1 + 1e-12) + 1e-9 >= minCutoffRate
            || columnHasProjException(col, summary, proj))
    );
    if (!nbQuickOk) return 0;
    var multiAndXray = (andXray & (andXray - 1)) !== 0;
    var combinedNotable = orNotable !== 0 && (andXray & ~(1 << 10)) !== 0;
    if (spotBlockMask === 0 && (spotBandMask === 0 || spotXray === 0) && !multiAndXray && !combinedNotable) {
        return 4;
    }
    var tier = 0;
    for (var si = 0; si < col.length; si++) {
        var sb = col[si];
        if (!sb || sb._removed || sb.fadeStart > 0) continue;
        var t = blipSpotlightTier(sb, spotBandMask, spotXray, spotBlockMask, proj);
        if (t === 4) return 4;
        if (t > tier) tier = t;
    }
    return tier;
}

// True when sparse-needle beacon halos should be suppressed:
//  - During active block reveals, carry relays, or snapshot drop-ins (where the
//    first 1..40 bricks to cross `nowSec >= blip.timestamp` would briefly flash
//    bright orange halos before brick #41 turns them off).
//  - For dense solo projected-block spotlights (> 40 projected txs across the
//    selected blocks), so zooming tightly onto 20 bricks of a 5,400-tx block
//    never triggers false "sparse needle" halos.
export function shouldSuppressSpotlightHalos(_hb, spotBandMask, spotXray, spotBlockMask, nextBlockProj) {
    if (_hb && (_hb._reveal || _hb._pendingCarry || _hb._pendingSnapshot)) {
        return true;
    }
    var bm = normalizeBlockMask(spotBlockMask);
    if (bm !== 0 && spotBandMask === 0 && spotXray === 0 && nextBlockProj) {
        var totalProjTxs = 0;
        if ((bm & 1) !== 0) {
            totalProjTxs += nextBlockProj.projectedTxCount || 0;
        }
        var upcoming = nextBlockProj.upcoming;
        if (upcoming && upcoming.length > 0) {
            for (var i = 0; i < upcoming.length; i++) {
                var u = upcoming[i];
                if (u.blockOffset >= 2 && u.blockOffset <= 4 && ((bm & (1 << (u.blockOffset - 1))) !== 0)) {
                    totalProjTxs += u.txCount || 0;
                }
            }
        }
        if (totalProjTxs > 40) return true;
    }
    return false;
}

// Draw delicate two-pass beacon halos ONLY around truly sparse spotlight matches
// (<= maxCount, e.g. CoinJoin (2), 50+ sat/vB (5), v3/TRUC (16)) so rare needles
// pop on a 67k-tx canvas without turning denser 200+ brick spotlights into a pile
// of overlapping boxes at low zoom.
export function flushSpotlightHalos(ctx, pool, spotBandMask, spotXray, spotBlockMask, rf, maxCount) {
    var len = pool.len;
    if (len <= 0 || (len >> 2) > maxCount) return;
    var buf = pool.buf;
    var bm = normalizeBlockMask(spotBlockMask);
    var rgb = spotXray !== 0
        ? xraySpotlightAccent(spotXray)
        : (spotBandMask !== 0
            ? feeBandMaskAccent(spotBandMask)
            : (bm !== 0 ? blockMaskAccent(bm) : [248, 250, 252]));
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

// LOD engages as a sub-pixel safety valve when 5px columns drop below 1.2 CSS px
// (`zoom < 0.24x`) AND the segment exceeds the device threshold (`30k` desktop /
// `20k` mobile), keeping crisp individual bricks at `0.27x+` while holding 60 FPS
// across busy 60k-150k mempools when fully zoomed out.
/**
 * Per-column cached transition runs for 1.27s Next-Block spotlight fades so
 * LOD mode avoids rescanning every brick + calling `blipSpotlightTier` 2-3x
 * per brick on every frame during a fade transition.
 *
 * Each run stores `[y0, y1, poolKey, color]` where `poolKey` is a pure integer:
 * `0..=4` (static tier pool), `100 + slot` (current transition pool), or
 * `200 + slot` (older transition pool). Resolving via `resolveTransitionPoolKey`
 * activates `_nbMark*` / `_nbActive*` on every frame and avoids retaining pool
 * object references across `releaseRenderPools()`.
 */
function getColumnBlockTransitionCache(col, summary, vgx, spotBandMask, spotXray, spotBlockMask, nextBlockProj, nbTrans, multiBlock) {
    var curEpoch = nextBlockProj ? nextBlockProj.epoch : 0;
    var prevEpoch = nbTrans && nbTrans.prev ? nbTrans.prev.epoch : 0;
    var olderEpoch = nbTrans && nbTrans.olderPrev ? nbTrans.olderPrev.epoch : 0;
    var cached = col._transCache;
    if (cached
        && cached.summary === summary
        && cached.curEpoch === curEpoch
        && cached.prevEpoch === prevEpoch
        && cached.olderEpoch === olderEpoch
        && cached.bandMask === spotBandMask
        && cached.xrayMask === spotXray
        && cached.blockMask === spotBlockMask) {
        return cached;
    }
    var runs = [];
    var anyMatch = false;
    var matchCount = 0;
    var runY0 = 0, runY1 = 0, runPoolKey = -1, runColor = null;
    for (var tbi = 0; tbi < col.length; tbi++) {
        var tb = col[tbi];
        if (!tb || tb._removed || tb.fadeStart > 0) continue;
        var tCur = blipSpotlightTier(tb, spotBandMask, spotXray, spotBlockMask, nextBlockProj);
        var tPrev = blipSpotlightTier(tb, spotBandMask, spotXray, spotBlockMask, nbTrans.prev);
        var tPoolKey = -1;
        var tWave = nextBlockEmberWave(Math.round(vgx * 0.2) * 31 + Math.round(tb.stackY || 0));
        if (tPrev !== tCur) {
            tPoolKey = 100 + nbTransitionSlot(tPrev, tCur, tWave);
        } else if (nbTrans.olderPrev) {
            var tOlder = blipSpotlightTier(tb, spotBandMask, spotXray, spotBlockMask, nbTrans.olderPrev);
            if (tOlder !== tCur) {
                tPoolKey = 200 + nbTransitionSlot(tOlder, tCur, tWave);
            }
        }
        var tFeeCol = tb.feePending ? PENDING_FEE_COLOR : (tb.color || PENDING_FEE_COLOR);
        var tSy = tb.stackY || 0;
        var tBh = Math.max(1.0, tb.brickH || tb.height || 4);
        var y0 = tSy;
        var y1 = tSy + tBh;
        var dstPoolKey;
        var tColor;
        if (tPoolKey < 0 && tCur <= 0) {
            dstPoolKey = 0;
            tColor = tFeeCol;
        } else {
            if (tCur > 0) {
                anyMatch = true;
                matchCount++;
            }
            dstPoolKey = tPoolKey >= 0 ? tPoolKey : tCur;
            tColor = resolveSpotlightBrickColor(tb, tFeeCol, multiBlock, spotBlockMask, tCur, nextBlockProj, nbTrans);
        }
        if (runPoolKey === dstPoolKey && runColor === tColor && Math.abs(y0 - runY1) <= 1.25) {
            if (y1 > runY1) runY1 = y1;
        } else {
            if (runPoolKey >= 0) {
                runs.push(runY0, runY1, runPoolKey, runColor);
            }
            runY0 = y0;
            runY1 = y1;
            runPoolKey = dstPoolKey;
            runColor = tColor;
        }
    }
    if (runPoolKey >= 0) {
        runs.push(runY0, runY1, runPoolKey, runColor);
    }
    var entry = {
        summary: summary,
        curEpoch: curEpoch,
        prevEpoch: prevEpoch,
        olderEpoch: olderEpoch,
        bandMask: spotBandMask,
        xrayMask: spotXray,
        blockMask: spotBlockMask,
        anyMatch: anyMatch,
        matchCount: matchCount,
        runs: runs
    };
    col._transCache = entry;
    return entry;
}

// Zero-GC 1-CSS-px vertical slot buffer shared by `drawFlatlineMacroBricks` and
// `drawFlatlineBlipsLOD` to perform exact OR-union across columns sharing one
// macro group or screen pixel without alpha-stacking or dropping sibling matches.
var SPOT_SLOT_CAP = 512;
var _spotSlotRank = new Uint8Array(SPOT_SLOT_CAP);
var _spotSlotPool = new Int16Array(SPOT_SLOT_CAP);
var _spotSlotColor = new Array(SPOT_SLOT_CAP);
var _spotSlotHi = 0;

function resetSpotSlots() {
    var hi = _spotSlotHi;
    if (hi > 0) {
        for (var i = 0; i < hi; i++) {
            _spotSlotRank[i] = 0;
        }
        _spotSlotHi = 0;
    }
}

function transitionPoolRank(poolKey) {
    if (poolKey === 0) return 1;
    if (poolKey >= 1 && poolKey <= 4) return poolKey + 2;
    var slot = poolKey >= 200 ? (poolKey - 200) : (poolKey - 100);
    var rem = slot % 15;
    var toTier = (rem / 3) | 0;
    return toTier === 0 ? 2 : (toTier + 2);
}

function writeSpotSlots(y0, y1, rank, poolKey, colorKey) {
    var s0 = Math.round(y0);
    var s1 = Math.round(y1);
    if (s0 < 0) s0 = 0;
    if (s1 <= s0) s1 = s0 + 1;
    if (s0 >= SPOT_SLOT_CAP) return;
    if (s1 > SPOT_SLOT_CAP) s1 = SPOT_SLOT_CAP;
    for (var s = s0; s < s1; s++) {
        if (rank > _spotSlotRank[s]) {
            _spotSlotRank[s] = rank;
            _spotSlotPool[s] = poolKey;
            _spotSlotColor[s] = colorKey;
        }
    }
    if (s1 > _spotSlotHi) _spotSlotHi = s1;
}

function writeDimRunsToSpotSlots(runs) {
    for (var i = 0; i < runs.length; i += 3) {
        writeSpotSlots(runs[i], runs[i + 1], 1, 0, runs[i + 2]);
    }
}

function writeSpotRunsToSpotSlots(runs, isTransition) {
    var wrote = false;
    for (var i = 0; i < runs.length; i += 4) {
        var pk = runs[i + 2];
        if (pk === 0) continue;
        var rk = isTransition ? transitionPoolRank(pk) : (pk + 2);
        writeSpotSlots(runs[i], runs[i + 1], rk, pk, runs[i + 3]);
        wrote = true;
    }
    return wrote;
}

// Emit tight halo boxes around contiguous matched vertical spans (`rank >= 3`,
// i.e., active tier 1..4 matches — never dimmed background or evicting fades).
function pushMatchedSlotHalos(x, w, basePhys, baseline, effDprY, invDprY, snapPhys, maxFloats) {
    var hi = _spotSlotHi;
    var inSpan = false;
    var h0 = 0;
    for (var s = 0; s <= hi; s++) {
        var active = s < hi && _spotSlotRank[s] >= 3;
        if (active && !inSpan) {
            h0 = s;
            inSpan = true;
        } else if (!active && inSpan) {
            if (_poolSpotHalos.len < maxFloats) {
                var ry = snapPhys ? ((basePhys - Math.round(s * effDprY)) * invDprY) : (baseline - s);
                pushRect(_poolSpotHalos, x, ry, w, Math.max(2.0, s - h0));
            }
            inSpan = false;
        }
    }
}

// Uniform height-independent physical vertical mortar gap between stacked bricks.
// Scales smoothly with `heightScale` (1.0 at zoom <= 4 -> up to 1.90 CSS px at
// close zoom >= 8) so a 45px consolidation/CoinJoin brick gets the exact same
// crisp mortar line as the 4px normal bricks stacked directly above and below it.
export function verticalMortarPhys(spanPhys, heightScale, effDprY) {
    if (spanPhys < 2) return 0;
    var hs = (typeof heightScale === 'number' && isFinite(heightScale) && heightScale > 1) ? heightScale : 1;
    var targetCss = Math.min(1.90, 0.75 * hs);
    var gapPhys = Math.max(1, Math.round(targetCss * effDprY));
    return gapPhys < spanPhys ? gapPhys : (spanPhys - 1);
}

export var LOD_MIN_BLIPS_DESKTOP = 30000;
export var LOD_MIN_BLIPS_MOBILE = 20000;

// Smooth brick-separation & luminance-compensation constants for transient
// unlocked states (active pinch, slider drag, zoom glide, intro, block reveal).
// Settled views lock directly onto exact integer `(M, K)` physical pitches
// (`K >= 2`, with `K = 2` using a 34% tinted 1-phys-px mortar strip so bricks
// stay bright with 0% Nyquist Moire). During transient unlocked motion,
// horizontal separation completes by `2.0` phys px/col so handing off from
// continuous macro-bricks (`M = 2 -> 1`) into 1:1 `drawFlatlineBricksBatched`
// never melts into overlapped semi-transparent soup.
var SEAMLESS_SETTLED_ALPHA = 0.78;
export var SEPARATED_SETTLED_ALPHA = 0.96;
var K2_TINTED_MORTAR_ALPHA = 0.34;

function brickSeparationFactor(zoom, dpr) {
    var effDpr = (typeof dpr === 'number' && isFinite(dpr) && dpr > 0) ? dpr : 1;
    var physCol = 5 * zoom * effDpr;
    if (physCol <= 1.0) return 0;
    if (physCol >= 2.0) return 1;
    var u = (physCol - 1.0) / 1.0;
    return u * u * (3 - 2 * u);
}

// Smooth per-axis brick inset (zero step threshold and shared identically across
// zoom <= 4 batched and zoom > 4 detailed renderers).
// Note: bw = 4 * zoom already leaves a 1 * zoom horizontal gutter inside each
// 5 * zoom column, so hGap only adds extra breathing room once bricks exceed 8px wide.
export function computeBrickGaps(bw, bh, sepT, heightScale) {
    var hGap = (bw > 8 ? Math.min((bw - 8) * 0.08, 0.8) : 0) * sepT;
    var hs = (typeof heightScale === 'number' && isFinite(heightScale) && heightScale > 1) ? heightScale : 1;
    var rawVGap = Math.min(0.95, 0.375 * hs);
    if (bh < 2.6) {
        rawVGap *= bh > 1.5 ? (bh - 1.5) / 1.1 : 0;
    }
    return { h: hGap, v: rawVGap * sepT };
}

// Lazily build and cache a compressed vertical color-run summary on a 5px column
// array (`col._lod`). Invalidated in heartbeat-sse.js whenever that column mutates.
function getColumnLodSummary(col) {
    if (col._lod) return col._lod;
    col._spotCache = null;
    col._transCache = null;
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
        maxFeeRate: maxFeeRate,
        _excE0: 0,
        _excH0: false,
        _excE1: 0,
        _excH1: false,
        _excE2: 0,
        _excH2: false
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
    var spotBlockMask = activeSpotlightBlockMask(_hb);
    var nextBlockProj = spotBlockMask !== 0 ? getNextBlockProjection(_hb) : null;
    var nbTrans = (spotBlockMask !== 0 && nextBlockProj) ? getActiveNextBlockTransition(_hb, nowSec) : null;
    var spotActive = spotBandMask !== 0 || spotXray !== 0 || spotBlockMask !== 0;
    var linObjLod = (_hb._pinnedLineage && _hb._pinnedLineage.hasRelatives && _hb._pinnedLineage.pinned === _hb._pinnedTxid) ? _hb._pinnedLineage : null;
    var linFamilyLod = linObjLod ? linObjLod.family : null;
    var dimModeLod = spotActive || !!linFamilyLod;
    var revealEnd = typeof seg._revealLineEnd === 'number' ? seg._revealLineEnd : Infinity;

    resetColorPool(_poolDimmed);
    resetColorPool(_poolLow);
    resetColorPool(_poolBlock4);
    resetColorPool(_poolMid);
    resetColorPool(_poolBlock2);
    resetColorPool(_poolSettled);
    resetColorPool(_poolNotable);
    if (nbTrans && !linFamilyLod) resetNbTransitionPools(!!nbTrans.olderPrev);
    _poolSpotHalos.len = 0;
    var curMinCutoff = (spotBlockMask !== 0 && nextBlockProj) ? minCutoffRateForBlockMask(nextBlockProj, spotBlockMask) : Infinity;
    var prevMinCutoff = (nbTrans && nbTrans.prev) ? minCutoffRateForBlockMask(nbTrans.prev, spotBlockMask) : Infinity;
    var olderMinCutoff = (nbTrans && nbTrans.olderPrev) ? minCutoffRateForBlockMask(nbTrans.olderPrev, spotBlockMask) : Infinity;

    var multiBlockLod = (spotBlockMask & (spotBlockMask - 1)) !== 0;
    var baseDropLod = Math.min(145, Math.max(105, baseline * 0.36));
    var totalMatchedTxsLod = 0;
    var MAX_HALO_FLOATS_LOD = 164; // cap at 41 rects (flushSpotlightHalos skips > 40)

    if (rf > 0) {
        if (seg._colBlips && seg._colBlips.size > 0) {
            var segEndX = seg.x_end !== null ? seg.x_end : _hb.virtualX;
            var firstGx = Math.floor((Math.max(viewLeft, seg.x_start) - 5) / 5) * 5;
            var lastGx = Math.ceil((Math.min(viewRight, segEndX, revealEnd) + 5) / 5) * 5;
            var lastPxInt = -2147483648;
            var lastPxH = 0;

            // Per-pixel OR-union bucket for settled spotlight columns: eliminates
            // whole-column X-Ray/Fee highlights and sub-pixel alpha stacking.
            var useSpotBucketLod = spotActive && !linFamilyLod;
            var bktPxInt = -2147483648;
            var bktCx = 0;
            var bktTallH = 0;
            var bktTallRuns = null;
            var bktHasSpot = false;
            resetSpotSlots();

            var flushLodSpotBucket = function() {
                if (bktTallH <= 0 || !bktTallRuns) {
                    resetSpotSlots();
                    bktTallH = 0;
                    bktTallRuns = null;
                    bktHasSpot = false;
                    return;
                }
                var drawX = bktCx - colW * 0.5;
                if (!bktHasSpot) {
                    for (var dri = 0; dri < bktTallRuns.length; dri += 3) {
                        var dy0 = bktTallRuns[dri];
                        var dy1 = bktTallRuns[dri + 1];
                        pushColorRect(_poolDimmed, bktTallRuns[dri + 2], drawX, baseline - dy1, colW, Math.max(1.0, dy1 - dy0));
                    }
                } else {
                    writeDimRunsToSpotSlots(bktTallRuns);
                    var hi = _spotSlotHi;
                    var s = 0;
                    while (s < hi) {
                        var rk = _spotSlotRank[s];
                        if (rk === 0) { s++; continue; }
                        var pk = _spotSlotPool[s];
                        var ck = _spotSlotColor[s];
                        var startS = s++;
                        while (s < hi && _spotSlotRank[s] !== 0 && _spotSlotPool[s] === pk && _spotSlotColor[s] === ck) {
                            s++;
                        }
                        pushColorRect(resolveTransitionPoolKey(pk), ck, drawX, baseline - s, colW, Math.max(1.0, s - startS));
                    }
                    if (totalMatchedTxsLod <= 40 && _poolSpotHalos.len < MAX_HALO_FLOATS_LOD) {
                        pushMatchedSlotHalos(drawX, colW, 0, baseline, 1, 1, false, MAX_HALO_FLOATS_LOD);
                    }
                    resetSpotSlots();
                }
                bktTallH = 0;
                bktTallRuns = null;
                bktHasSpot = false;
            };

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

                if (useSpotBucketLod && !isEntering) {
                    if (pxInt !== bktPxInt) {
                        flushLodSpotBucket();
                        bktPxInt = pxInt;
                        bktCx = cx;
                    }
                    if (summary.h > bktTallH) {
                        bktTallH = summary.h;
                        bktTallRuns = summary.runs;
                    }
                    if (spotBlockMask !== 0 && nbTrans) {
                        var tCache = getColumnBlockTransitionCache(col, summary, vgx, spotBandMask, spotXray, spotBlockMask, nextBlockProj, nbTrans, multiBlockLod);
                        totalMatchedTxsLod += tCache.matchCount;
                        if (tCache.runs.length > 0 && writeSpotRunsToSpotSlots(tCache.runs, true)) {
                            bktHasSpot = true;
                        }
                    } else {
                        var colSpotCache = getColumnBlockSpotlightCache(col, summary, spotBandMask, spotXray, spotBlockMask, nextBlockProj, curMinCutoff);
                        if (colSpotCache.maxTier > 0 && colSpotCache.runs.length > 0) {
                            totalMatchedTxsLod += colSpotCache.matchCount;
                            if (writeSpotRunsToSpotSlots(colSpotCache.runs, false)) {
                                bktHasSpot = true;
                            }
                        }
                    }
                    continue;
                }

                // Determine spotlight match for entering columns or lineage dimming.
                var colSpotTier = 0;
                var colTransPool = null;
                if (!linFamilyLod && spotActive) {
                    colSpotTier = evalColumnSpotlightTier(col, summary, spotBandMask, spotXray, spotBlockMask, nextBlockProj, curMinCutoff);
                    if (colSpotTier > 0) totalMatchedTxsLod++;
                    if (nbTrans) {
                        var colWave = nextBlockEmberWave(vgx);
                        var prevColTier = evalColumnSpotlightTier(col, summary, spotBandMask, spotXray, spotBlockMask, nbTrans.prev, prevMinCutoff);
                        if (prevColTier !== colSpotTier) {
                            colTransPool = pickNbTransitionPool(prevColTier, colSpotTier, colWave, false);
                        } else if (nbTrans.olderPrev) {
                            var olderColTier = evalColumnSpotlightTier(col, summary, spotBandMask, spotXray, spotBlockMask, nbTrans.olderPrev, olderMinCutoff);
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
                var colHash = (Math.imul(vgx | 0, 0x9E3779B1) >>> 0);
                var colJitter = (colHash % 100) * 0.0018;
                var heightVar = 0.72 + ((colHash >>> 8) % 100) * 0.0056;
                var invSummaryH = 1 / Math.max(1, summary.h);

                if (!isEntering) {
                    var targetPool = dimModeLod
                        ? (colTransPool || poolForSpotlightTier(colSpotTier))
                        : _poolSettled;
                    for (var ri = 0; ri < runs.length; ri += 3) {
                        var y0 = runs[ri];
                        var y1 = runs[ri + 1];
                        var rh = Math.max(1.0, y1 - y0);
                        pushColorRect(targetPool, runs[ri + 2], cx - colW * 0.5, baseline - y1, colW, rh);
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
                            var rSky = Math.max(24, baseline - ey1 - 10);
                            runDropY = (rEase + rBounce) * Math.min(dropHeightCol, rSky);
                            if (dimModeLod) {
                                runPool = colTransPool || poolForSpotlightTier(colSpotTier);
                            } else if (rFade < 0.16) {
                                runPool = _poolLow;
                            } else if (rFade < 0.38) {
                                runPool = _poolMid;
                            } else {
                                runPool = _poolSettled;
                            }
                        } else {
                            runPool = dimModeLod
                                ? (colTransPool || poolForSpotlightTier(colSpotTier))
                                : _poolSettled;
                        }
                        if (runDropY > maxVisDropY) maxVisDropY = runDropY;
                        var erh = Math.max(1.0, ey1 - ey0);
                        pushColorRect(runPool, runs[eri + 2], cx - colW * 0.5, baseline - ey1 - runDropY, colW, erh);
                    }
                    if (anyRunShown && spotActive && colSpotMatch && totalMatchedTxsLod <= 40 && _poolSpotHalos.len < MAX_HALO_FLOATS_LOD) {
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
                                var nSkyLod = Math.max(24, baseline - eny1 - 10);
                                nDropY = Math.pow(nInv, 2.2) * Math.min(dropHeightCol * 1.15, nSkyLod);
                            }
                            var enrh = Math.max(2.0, eny1 - eny0);
                            pushColorRect(_poolNotable, enRuns[eni + 2], cx - colW * 0.5, baseline - eny1 - nDropY, colW, enrh);
                        }
                    }
                }
            }
            if (useSpotBucketLod) {
                flushLodSpotBucket();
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
                        : (/** @type {PinnedLineage} */ (linObjLod).descendants && /** @type {PinnedLineage} */ (linObjLod).descendants.has(ftxid) ? 'rgba(74, 222, 128, ' : 'rgba(56, 217, 245, ');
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
                        ? 4
                        : (!linFamilyLod && spotActive ? blipSpotlightTier(b, spotBandMask, spotXray, spotBlockMask, nextBlockProj) : 0);
                    var bTransPool = null;
                    if (!linFamilyLod && nbTrans) {
                        var bWave = nextBlockEmberWave(Math.round(vx * 0.2));
                        var bPrevTier = blipSpotlightTier(b, spotBandMask, spotXray, spotBlockMask, nbTrans.prev);
                        if (bPrevTier !== bCurTier) {
                            bTransPool = pickNbTransitionPool(bPrevTier, bCurTier, bWave, false);
                        } else if (nbTrans.olderPrev) {
                            var bOlderTier = blipSpotlightTier(b, spotBandMask, spotXray, spotBlockMask, nbTrans.olderPrev);
                            if (bOlderTier !== bCurTier) {
                                bTransPool = pickNbTransitionPool(bOlderTier, bCurTier, bWave, true);
                            }
                        }
                    }
                    if (!linFamilyLod && multiBlockLod && (bCurTier > 0 || bTransPool !== null)) {
                        bColor = resolveSpotlightBrickColor(b, bColor, true, spotBlockMask, bCurTier, nextBlockProj, nbTrans);
                    }
                    bPool = bTransPool || poolForSpotlightTier(bCurTier);
                } else if (b.notableType) {
                    bPool = _poolNotable;
                }
                pushColorRect(bPool, bColor, bCx - colW * 0.5, baseline - bSy - bH, colW, bH);
            }
        }

        if (dimModeLod) {
            var dimAlphaLod = linFamilyLod
                ? (/** @type {PinnedLineage} */ (linObjLod).focusMode ? 0.06 : 0.08)
                : 0.10;
            flushColorPool(ctx, _poolDimmed, (dimAlphaLod * rf).toFixed(2));
            if (nbTrans && !linFamilyLod) {
                flushNbTransitionPools(ctx, nbTrans, rf, 0.10, 1.00);
            }
            flushColorPool(ctx, _poolBlock4, (PROJECTED_BLOCK_DEPTH_ALPHA[3] * rf).toFixed(2));
            flushColorPool(ctx, _poolMid, (PROJECTED_BLOCK_DEPTH_ALPHA[2] * rf).toFixed(2));
            flushColorPool(ctx, _poolBlock2, (PROJECTED_BLOCK_DEPTH_ALPHA[1] * rf).toFixed(2));
        } else {
            flushColorPool(ctx, _poolLow, (0.20 * rf).toFixed(2));
            flushColorPool(ctx, _poolMid, (0.54 * rf).toFixed(2));
            flushColorPool(ctx, _poolSettled, (SEAMLESS_SETTLED_ALPHA * rf).toFixed(2));
        }
        flushColorPool(ctx, _poolNotable, (1.0 * rf).toFixed(2));
        if (spotActive && !linFamilyLod && totalMatchedTxsLod <= 40 && !shouldSuppressSpotlightHalos(_hb, spotBandMask, spotXray, spotBlockMask, nextBlockProj)) {
            flushSpotlightHalos(ctx, _poolSpotHalos, spotBandMask, spotXray, spotBlockMask, rf, 40);
        }
    }

    // Still draw absorbing shatter particles smoothly during zoomed-out reveals
    if (seg._hasAbsorbing && (seg._absorbingList || seg.blips)) {
        var absSrc = seg._absorbingList || seg.blips;
        var absCount = 0;
        for (var abi = 0; abi < absSrc.length; abi++) {
            var ab = absSrc[abi];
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
    if (_hb._pinnedTxid && _hb._pinnedBlip && !_hb._pinnedBlip._removed && _hb._pinnedBlip.fadeStart === 0
        && (!seg._blipsByTxid || seg._blipsByTxid.has(_hb._pinnedTxid))) {
        var pb = _hb._pinnedBlip;
        var pvx = pb.gridX !== undefined ? pb.gridX : pb.x;
        if (pvx >= viewLeft && pvx <= viewRight && pvx <= revealEnd) {
            var px = (pvx - viewOffset) * zoom;
            var pw = Math.max(colW, 4);
            var psy = pb.stackY || 0;
            var ph = Math.max(4, pb.brickH || pb.height || 6);
            ctx.save();
            ctx.strokeStyle = '#ffffff';
            ctx.lineWidth = 2;
            ctx.strokeRect(px - pw * 0.5 - 2, baseline - psy - ph - 2, pw + 4, ph + 4);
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
    var spotBlockMask = activeSpotlightBlockMask(_hb);
    var multiBlockBatch = (spotBlockMask & (spotBlockMask - 1)) !== 0;
    var nextBlockProj = spotBlockMask !== 0 ? getNextBlockProjection(_hb) : null;
    var nbTrans = (spotBlockMask !== 0 && nextBlockProj) ? getActiveNextBlockTransition(_hb, nowSec) : null;
    var spotActive = spotBandMask !== 0 || spotXray !== 0 || spotBlockMask !== 0;
    var linObj = (_hb._pinnedLineage && _hb._pinnedLineage.hasRelatives && _hb._pinnedLineage.pinned === pinnedTxid) ? _hb._pinnedLineage : null;
    var linFamily = linObj ? linObj.family : null;
    var revealEnd = typeof seg._revealLineEnd === 'number' ? seg._revealLineEnd : Infinity;

    resetColorPool(_poolDimmed);
    resetColorPool(_poolMortar);
    resetColorPool(_poolLow);
    resetColorPool(_poolBlock4);
    resetColorPool(_poolMid);
    resetColorPool(_poolBlock2);
    resetColorPool(_poolSettled);
    resetColorPool(_poolNotable);
    if (nbTrans && !linFamily) resetNbTransitionPools(!!nbTrans.olderPrev);
    _poolOverpayTicks.len = 0;
    _poolPkg1p1cRings.len = 0;
    _poolSpotHalos.len = 0;
    var absCount = 0;
    var overpayThresh = (seg.x_end === null) ? overpayThreshold(_hb.nextBlockFee) : Infinity;

    // Engage exact physical-pixel grid lock whenever zoom rests on an integer
    // 1:1 physical pitch (`_pixelGridPitch >= 2`, `_pixelGridGroup <= 1`).
    // Snap `originPhys` to integer physical pixels when still, dragging, coasting,
    // or at `K = 2` (Nyquist limit); use continuous phase during slow LIVE crawl
    // at `K >= 3` for silky 60 FPS forward motion with zero spatial moire.
    var effDpr = (_hb.dpr && _hb.dpr > 0) ? _hb.dpr : 1;
    var effDprY = (_hb._dprY && _hb._dprY > 0) ? _hb._dprY : effDpr;
    var colStep = 5 * zoom;
    var physCol = colStep * effDpr;
    var introZooming = !!(_hb._intro && _hb._intro.phase === 'zoom');
    var lockGroup = _hb._pixelGridGroup || 1;
    var lockK = (_hb._pixelGridPitch >= 2
        && lockGroup === 1
        && !_hb._zoomAnimRaf && !_hb._zoomHoldRaf
        && !_hb._pinching && !_hb._gestureActive
        && !_hb._zoomSliderDragging && !introZooming && !_hb._reveal
        && Math.abs(physCol - _hb._pixelGridPitch) < 1e-4)
        ? _hb._pixelGridPitch : 0;
    var sepT = lockK > 0 ? 1 : brickSeparationFactor(zoom, effDpr);
    var settledAlpha = lockK > 0
        ? (lockK <= 4 ? 1.0 : SEPARATED_SETTLED_ALPHA)
        : (SEAMLESS_SETTLED_ALPHA + (SEPARATED_SETTLED_ALPHA - SEAMLESS_SETTLED_ALPHA) * sepT);
    var invDpr = 1 / effDpr;
    var invDprY = 1 / effDprY;
    // Anchor pixel-lock to visible left reference column `refCol` instead of
    // `virtualX = 0` so cumulative error stays < 0.04 px after weeks of uptime.
    // Because `5 * zoom * effDpr === lockK` is an exact integer, every column
    // maintains exact `lockK` physical spacing (0% spatial moire, constant W/K
    // luminance). During slow LIVE auto-follow crawl at `lockK >= 3`, keep
    // `originPhys` continuous so the brick wall glides forward at 60 FPS instead
    // of freezing ~780ms and ticking 1px; keep `lockK === 2` (Nyquist limit),
    // paused/history views, and active drags/momentum integer-snapped so K=2
    // never hits a 0%-contrast half-pixel blur pulse and static views stay razor sharp.
    var isLiveCrawl = _hb._viewMode !== 'history'
        && !_hb.paused
        && !_hb.isDragging
        && !_hb._momentumId
        && !!(_hb._smoothedLiveRate && _hb._smoothedLiveRate > 0);
    var refCol = lockK > 0 ? Math.floor(viewLeft * 0.2) : 0;
    var refScreenPhys = lockK > 0 ? ((refCol * 5 - viewOffset) * zoom * effDpr) : 0;
    var originPhys = lockK > 0
        ? ((lockK >= 3 && isLiveCrawl) ? refScreenPhys : Math.round(refScreenPhys))
        : 0;
    var basePhys = Math.round(baseline * effDprY);
    var lockWPhys = lockK > 0
        ? (lockK <= 5 ? (lockK - 1) : Math.max(2, lockK - Math.max(2, Math.round(lockK * 0.2))))
        : 0;
    var lockHalfWPhys = lockWPhys >> 1;
    var lockRw = lockWPhys * invDpr;
    var useK2Mortar = lockK === 2;
    var subSeamW = colStep + 0.25 * Math.max(0, 1 - physCol);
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
    var useColIter = (!seg._hasAbsorbing || !!seg._absorbingList) && seg._colBlips && seg._colBlips.size > 0 && visColCount > 0 && visColCount * 8 < blips.length;
    if (useColIter && seg._hasAbsorbing && seg._absorbingList) {
        var al = seg._absorbingList;
        for (var ali = 0; ali < al.length; ali++) {
            var alb = al[ali];
            if (alb && !alb._removed && alb.fadeStart > 0 && alb.x >= viewLeft && alb.x <= viewRight && alb.x <= revealEnd) {
                _poolAbsorbing[absCount++] = alb;
            }
        }
    }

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
        var bxVirt = (blip.fadeStart > 0 || blip.gridX === undefined) ? blip.x : blip.gridX;
        if (bxVirt < viewLeft || bxVirt > viewRight || bxVirt > revealEnd) continue;

        if (blip.fadeStart > 0) {
            // When `useColIter` is active, visible absorbing blips were already
            // pushed once from `seg._absorbingList` above; skip duplicates here.
            if (!useColIter) _poolAbsorbing[absCount++] = blip;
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
            var skyRoomB = Math.max(24, baseline - sy - bh - 10);
            var dropHeight = Math.min(baseDrop * heightVar, skyRoomB);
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
            // integer brick width and exact integer physical mortar gaps.
            var colIdx = Math.round(bxVirt * 0.2);
            var bxPhys = Math.abs(bxVirt - colIdx * 5) < 0.01
                ? (originPhys + (colIdx - refCol) * lockK)
                : ((lockK >= 3 && isLiveCrawl) ? (bx * effDpr) : Math.round(bx * effDpr));
            rx = (bxPhys - lockHalfWPhys) * invDpr;
            rw = lockRw;
            var y0Phys = Math.round(sy * effDprY);
            var y1Phys = Math.round((sy + bh) * effDprY);
            var spanPhys = y1Phys - y0Phys;
            if (spanPhys < 1) spanPhys = 1;
            var vGapPhys = verticalMortarPhys(spanPhys, 1, effDprY);
            var hPhys = spanPhys - vGapPhys;
            if (hPhys < 1) hPhys = 1;
            rh = hPhys * invDprY;
            ry = (basePhys - y0Phys - hPhys) * invDprY - dropOffset;
        } else if (sepT === 0) {
            // Smoothly taper the sub-1px horizontal seam extension down to 0
            // at `physCol = 1.0` while keeping vertical brick mortar continuous
            // across the `physCol = 1.0` boundary (zero height/width step).
            rw = (isNotable && subSeamW < 1.0) ? 1.0 : subSeamW;
            rx = bx - rw * 0.5;
            if (effDprY >= 1.25) {
                var sy0Phys = Math.round(sy * effDprY);
                var sy1Phys = Math.round((sy + bh) * effDprY);
                var sSpanPhys = sy1Phys - sy0Phys;
                if (sSpanPhys < 1) sSpanPhys = 1;
                var sVGapPhys = verticalMortarPhys(sSpanPhys, 1, effDprY);
                var sHPhys = sSpanPhys - sVGapPhys;
                if (sHPhys < 1) sHPhys = 1;
                rh = sHPhys * invDprY;
                ry = (basePhys - sy0Phys - sHPhys) * invDprY - dropOffset;
            } else {
                var rawVGap0 = 0.375;
                if (bh < 2.6) {
                    rawVGap0 *= bh > 1.5 ? (bh - 1.5) / 1.1 : 0;
                }
                rh = bh - rawVGap0 * 2 > 0.5 ? bh - rawVGap0 * 2 : 0.5;
                ry = baseline - sy - bh + (bh - rh) * 0.5 - dropOffset;
            }
        } else if (effDprY >= 1.25) {
            // HiDPI unlocked smooth zoom: keep horizontal motion fluid (never
            // overlapping neighboring columns) while snapping vertical courses
            // to exact physical pixels (`heightScale === 1` below 4x).
            var hGapU = (bw > 8 ? Math.min((bw - 8) * 0.08, 0.8) : 0) * sepT;
            var targetWU = bw - hGapU * 2 > 0.5 ? bw - hGapU * 2 : 0.5;
            rw = sepT >= 1 ? targetWU : (colStep + (targetWU - colStep) * sepT);
            rx = bx - rw * 0.5;
            var uy0Phys = Math.round(sy * effDprY);
            var uy1Phys = Math.round((sy + bh) * effDprY);
            var uSpanPhys = uy1Phys - uy0Phys;
            if (uSpanPhys < 1) uSpanPhys = 1;
            var uVGapPhys = verticalMortarPhys(uSpanPhys, 1, effDprY);
            var uHPhys = uSpanPhys - uVGapPhys;
            if (uHPhys < 1) uHPhys = 1;
            rh = uHPhys * invDprY;
            ry = (basePhys - uy0Phys - uHPhys) * invDprY - dropOffset;
        } else {
            // 1x unlocked smooth zoom: keep vertical brick mortar constant so
            // stacks never melt vertically, and smoothly converge horizontal
            // width from `colStep` (no neighbor overlap) to `bw` over 1.0..2.0 phys px.
            var hGapB = (bw > 8 ? Math.min((bw - 8) * 0.08, 0.8) : 0) * sepT;
            var rawVGapB = 0.375;
            if (bh < 2.6) {
                rawVGapB *= bh > 1.5 ? (bh - 1.5) / 1.1 : 0;
            }
            var targetW = bw - hGapB * 2 > 0.5 ? bw - hGapB * 2 : 0.5;
            rw = sepT >= 1 ? targetW : (colStep + (targetW - colStep) * sepT);
            rh = bh - rawVGapB * 2 > 0.5 ? bh - rawVGapB * 2 : 0.5;
            rx = bx - rw * 0.5;
            ry = baseline - sy - bh + (bh - rh) * 0.5 - dropOffset;
        }

        var isPinnedHere = !!(pinnedTxid && blip.txid === pinnedTxid);
        var inLineageFamily = !!(linFamily && blip.txid && linFamily.has(blip.txid));
        var spotTierHere = spotActive ? blipSpotlightTier(blip, spotBandMask, spotXray, spotBlockMask, nextBlockProj) : 0;
        var spotMatchHere = spotTierHere > 0;
        var dimmedBySpot = (!!linFamily && !inLineageFamily)
            || (spotActive && !isPinnedHere && !inLineageFamily && !spotMatchHere);

        var curTierHere = dimmedBySpot ? 0 : spotTierHere;
        var nbPoolHere = null;
        if (nbTrans && !linFamily && !isPinnedHere) {
            var prevTierHere = blipSpotlightTier(blip, spotBandMask, spotXray, spotBlockMask, nbTrans.prev);
            var brickWave = nextBlockEmberWave(Math.round(bxVirt * 0.2) * 31 + Math.round(sy));
            if (prevTierHere !== curTierHere) {
                nbPoolHere = pickNbTransitionPool(prevTierHere, curTierHere, brickWave, false);
            } else if (nbTrans.olderPrev) {
                var olderTierHere = blipSpotlightTier(blip, spotBandMask, spotXray, spotBlockMask, nbTrans.olderPrev);
                if (olderTierHere !== curTierHere) {
                    nbPoolHere = pickNbTransitionPool(olderTierHere, curTierHere, brickWave, true);
                }
            }
        }

        var drawColorHere = (!linFamily && multiBlockBatch && (spotMatchHere || nbPoolHere !== null))
            ? resolveSpotlightBrickColor(blip, baseColor, true, spotBlockMask, curTierHere, nextBlockProj, nbTrans)
            : baseColor;

        if (nbPoolHere) {
            pushColorRect(nbPoolHere, drawColorHere, rx, ry, rw, rh);
        } else if (dimmedBySpot) {
            pushColorRect(_poolDimmed, baseColor, rx, ry, rw, rh);
        } else if (spotMatchHere && !isPinnedHere && !inLineageFamily) {
            pushColorRect(poolForSpotlightTier(spotTierHere), drawColorHere, rx, ry, rw, rh);
            if (useK2Mortar && enterTier === 0) {
                pushColorRect(_poolMortar, drawColorHere, rx + rw, ry, invDpr, rh);
            }
        } else if (isNotable || isPinnedHere || inLineageFamily) {
            var notableDrawCol = isPinnedHere ? drawColorHere : baseColor;
            pushColorRect(_poolNotable, notableDrawCol, rx, ry, rw, rh);
            if (useK2Mortar && enterTier === 0) {
                pushColorRect(_poolMortar, notableDrawCol, rx + rw, ry, invDpr, rh);
            }
        } else if (enterTier === 1) {
            pushColorRect(_poolLow, baseColor, rx, ry, rw, rh);
        } else if (enterTier === 2) {
            pushColorRect(_poolMid, baseColor, rx, ry, rw, rh);
        } else {
            pushColorRect(_poolSettled, baseColor, rx, ry, rw, rh);
            if (useK2Mortar) {
                pushColorRect(_poolMortar, baseColor, rx + rw, ry, invDpr, rh);
            }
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
        var dimAlphaBatch = linFamily
            ? (/** @type {PinnedLineage} */ (linObj).focusMode ? 0.06 : 0.08)
            : 0.10;
        flushColorPool(ctx, _poolDimmed, (dimAlphaBatch * rf).toFixed(2));
    }

    // 0b. Smooth Next-Block spotlight transition pools (evicted / promoted bricks)
    if (nbTrans && !linFamily) {
        flushNbTransitionPools(ctx, nbTrans, rf, 0.10, 1.00);
    }

    // 0c. Tinted 1-phys-px mortar strip at K = 2 (keeps 1+1 brightness equal to 2+1)
    if (useK2Mortar) {
        flushColorPool(ctx, _poolMortar, (K2_TINTED_MORTAR_ALPHA * rf).toFixed(2));
    }

    // 1. Batched normal bricks + multi-block stepped depth layers (0.58 / 0.70 / 0.84)
    flushColorPool(ctx, _poolLow, (0.20 * rf).toFixed(2));
    flushColorPool(ctx, _poolBlock4, (PROJECTED_BLOCK_DEPTH_ALPHA[3] * rf).toFixed(2));
    flushColorPool(ctx, _poolMid, (PROJECTED_BLOCK_DEPTH_ALPHA[2] * rf).toFixed(2));
    flushColorPool(ctx, _poolBlock2, (PROJECTED_BLOCK_DEPTH_ALPHA[1] * rf).toFixed(2));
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
    if (spotActive && !linFamily && !shouldSuppressSpotlightHalos(_hb, spotBandMask, spotXray, spotBlockMask, nextBlockProj)) {
        flushSpotlightHalos(ctx, _poolSpotHalos, spotBandMask, spotXray, spotBlockMask, rf, 40);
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

// Helper: push a vertical [y0, y1] span snapped to exact physical pixels into a
// color pool, optionally slicing tall multi-brick runs into crisp integer brick
// courses (`~4 CSS px` pitch) so macro-bricks never collapse into flat bars.
/**
 * @param {any} pool
 * @param {string} colorKey
 * @param {number} rx
 * @param {number} lockRw
 * @param {number} basePhys
 * @param {number} y0
 * @param {number} y1
 * @param {number} effDprY
 * @param {number} invDprY
 * @param {boolean} useK2Mortar
 * @param {number} invDpr
 * @param {boolean} sliceCourses
 * @param {number} [dropOffset]
 */
function pushMacroSpan(pool, colorKey, rx, lockRw, basePhys, y0, y1, effDprY, invDprY, useK2Mortar, invDpr, sliceCourses, dropOffset) {
    var dOff = dropOffset || 0;
    var y0p = Math.round(y0 * effDprY);
    var y1p = Math.round(y1 * effDprY);
    if (y1p <= y0p) y1p = y0p + 1;
    if (!sliceCourses) {
        var spanP = y1p - y0p;
        var vGapP = verticalMortarPhys(spanP, 1, effDprY);
        var hP = spanP - vGapP;
        if (hP < 1) hP = 1;
        var ry = (basePhys - y0p - hP) * invDprY - dOff;
        var rh = hP * invDprY;
        pushColorRect(pool, colorKey, rx, ry, lockRw, rh);
        if (useK2Mortar) {
            pushColorRect(_poolMortar, colorKey, rx + lockRw, ry, invDpr, rh);
        }
        return;
    }
    var courseP = Math.max(3, Math.round(4 * effDprY));
    var gapP = verticalMortarPhys(courseP, 1, effDprY);
    for (var curY = y0p; curY < y1p; curY += courseP) {
        var nextY = curY + courseP;
        if (nextY > y1p) nextY = y1p;
        var cSpan = nextY - curY;
        var cGap = cSpan >= 2 ? Math.min(gapP, cSpan - 1) : 0;
        var cH = cSpan - cGap;
        if (cH < 1) cH = 1;
        var cRy = (basePhys - curY - cH) * invDprY - dOff;
        var cRh = cH * invDprY;
        pushColorRect(pool, colorKey, rx, cRy, lockRw, cRh);
        if (useK2Mortar) {
            pushColorRect(_poolMortar, colorKey, rx + lockRw, cRy, invDpr, cRh);
        }
    }
}

// ── Power-of-2 Macro-Brick Mipmap Renderer (M = 2, 4, 8, ...; K in {2, 3}) ───
// Engages whenever settled zoom falls below the 1:1 Nyquist floor (`5*zoom*dpr < 2`),
// coalescing every world-anchored `lockM`-column octave into one crisp integer
// physical-pixel macro-brick column (`lockK = 2` with 34% tinted mortar, or
// `lockK = 3` as `2px brick + 1px mortar`). Preserves 100% data honesty across
// all `lockM` columns via OR-union of notables, X-Ray, Fee Band, and `+1..+4`
// projected block matches (highest tier always wins) with zero per-frame GC.
/**
 * @param {CanvasRenderingContext2D} ctx
 * @param {HeartbeatState} _hb
 * @param {FlatlineSegment} seg
 * @param {number} viewLeft
 * @param {number} viewRight
 * @param {number} baseline
 * @param {number} zoom
 * @param {number} nowSec
 * @param {number} lockM
 * @param {number} lockK
 * @param {number} [alphaScale]
 * @param {boolean} [skipOverlays]
 */
export function drawFlatlineMacroBricks(ctx, _hb, seg, viewLeft, viewRight, baseline, zoom, nowSec, lockM, lockK, alphaScale, skipOverlays) {
    var aScale = (typeof alphaScale === 'number' && isFinite(alphaScale) && alphaScale >= 0) ? alphaScale : 1;
    var rf = (seg._revealFade !== undefined ? seg._revealFade : 1) * aScale;
    var viewOffset = _hb.viewOffset;
    var pinnedTxid = _hb._pinnedTxid;
    var spotBandMask = activeSpotlightBandMask(_hb);
    var spotXray = (typeof _hb._spotlightXray === 'number' && _hb._spotlightXray > 0) ? (_hb._spotlightXray | 0) : 0;
    var spotBlockMask = activeSpotlightBlockMask(_hb);
    var multiBlock = (spotBlockMask & (spotBlockMask - 1)) !== 0;
    var nextBlockProj = spotBlockMask !== 0 ? getNextBlockProjection(_hb) : null;
    var nbTrans = (spotBlockMask !== 0 && nextBlockProj) ? getActiveNextBlockTransition(_hb, nowSec) : null;
    var spotActive = spotBandMask !== 0 || spotXray !== 0 || spotBlockMask !== 0;
    var linObj = (_hb._pinnedLineage && _hb._pinnedLineage.hasRelatives && _hb._pinnedLineage.pinned === pinnedTxid) ? _hb._pinnedLineage : null;
    var linFamily = linObj ? linObj.family : null;
    var dimMode = spotActive || !!linFamily;
    var revealEnd = typeof seg._revealLineEnd === 'number' ? seg._revealLineEnd : Infinity;

    resetColorPool(_poolDimmed);
    resetColorPool(_poolMortar);
    resetColorPool(_poolLow);
    resetColorPool(_poolBlock4);
    resetColorPool(_poolMid);
    resetColorPool(_poolBlock2);
    resetColorPool(_poolSettled);
    resetColorPool(_poolNotable);
    if (nbTrans && !linFamily) resetNbTransitionPools(!!nbTrans.olderPrev);
    _poolSpotHalos.len = 0;

    var curMinCutoff = (spotBlockMask !== 0 && nextBlockProj) ? minCutoffRateForBlockMask(nextBlockProj, spotBlockMask) : Infinity;
    var effDpr = (_hb.dpr && _hb.dpr > 0) ? _hb.dpr : 1;
    var effDprY = (_hb._dprY && _hb._dprY > 0) ? _hb._dprY : effDpr;
    var invDpr = 1 / effDpr;
    var invDprY = 1 / effDprY;
    var basePhys = Math.round(baseline * effDprY);
    var isContinuous = !(lockK >= 2);
    var groupPhys = lockM * 5 * zoom * effDpr;
    var lockWPhys, lockHalfWPhys, lockRw, useK2Mortar, k2MortarAlpha, mortarRw;
    if (isContinuous) {
        // World-anchored continuous macro-brick mode during transient smooth
        // zoom (`_intro.phase === 'zoom'`, pinch, slider drag, reveal): hold an
        // exact 80% horizontal duty cycle (`0.80 * groupStep`, matching 1:1
        // `bw = 4 * zoom`) across every octave so trilinear `M <-> M/2`
        // cross-fades have zero brightness sawtooth and hand off seamlessly
        // into `drawFlatlineBricksBatched` at `M = 1, physCol = 2.0`.
        var contWPhys = Math.max(0.5, groupPhys * 0.80);
        lockWPhys = contWPhys;
        lockHalfWPhys = contWPhys * 0.5;
        lockRw = contWPhys * invDpr;
        mortarRw = 0;
        useK2Mortar = false;
        k2MortarAlpha = 0;
    } else {
        lockWPhys = lockK <= 5 ? (lockK - 1) : Math.max(2, lockK - Math.max(1, Math.round(lockK * 0.2)));
        lockHalfWPhys = lockWPhys >> 1;
        lockRw = lockWPhys * invDpr;
        mortarRw = invDpr;
        useK2Mortar = lockK === 2;
        k2MortarAlpha = K2_TINTED_MORTAR_ALPHA;
    }
    var baseDropNotable = Math.min(200, Math.max(150, baseline * 0.50));
    var baseDropNorm = Math.min(145, Math.max(105, baseline * 0.36));

    var segEndX = seg.x_end !== null ? seg.x_end : _hb.virtualX;
    var firstColIdx = Math.floor((Math.max(viewLeft, seg.x_start) - 5) / 5);
    var lastColIdx = Math.ceil((Math.min(viewRight, segEndX, revealEnd) + 5) / 5);
    var firstGroup = Math.floor(firstColIdx / lockM);
    var lastGroup = Math.floor(lastColIdx / lockM);
    // Anchor to `firstGroup` midpoint so `refGroup + 1` shifts `refMacPhys`
    // by exact integer `lockK` (`lockM * 5 * zoom * effDpr === lockK`).
    // Always snap `originPhys` to integer physical pixels on settled macro stops
    // (`0.013x..0.30x` only crawl 0.03..0.65 px/s, so sub-pixel phase would sit
    // in the softer f=0.5 gamma-dimmed state for 1-6 seconds at a time).
    var refGroup = firstGroup;
    var refMidVirt = (refGroup * lockM + (lockM - 1) * 0.5) * 5;
    var originPhys = isContinuous ? 0 : Math.round((refMidVirt - viewOffset) * zoom * effDpr);

    var MAX_HALO_FLOATS = 164; // cap at 41 rects (flushSpotlightHalos skips > 40)
    var totalMatchedTxsMac = 0;

    if (rf > 0 && seg._colBlips && seg._colBlips.size > 0) {
        for (var g = firstGroup; g <= lastGroup; g++) {
            var baseColIdx = g * lockM;
            var tallCol = null;
            var tallSummary = null;

            // Pick `tallCol` strictly by settled column height `sum0.h` (ignoring
            // `minDropTs`) so a group's representative never swaps mid-rain as
            // the left-to-right drop wave crosses its `lockM` sibling columns.
            for (var m0 = 0; m0 < lockM; m0++) {
                var vgx0 = (baseColIdx + m0) * 5;
                if (vgx0 > revealEnd) break;
                var c0 = seg._colBlips.get(vgx0);
                if (!c0 || c0.length === 0) continue;
                var sum0 = getColumnLodSummary(c0);
                if (sum0.h <= 0) continue;
                if (!tallSummary || sum0.h > tallSummary.h) {
                    tallCol = c0;
                    tallSummary = sum0;
                }
            }
            if (!tallCol || !tallSummary) continue;

            var rx;
            if (isContinuous) {
                var gMidVirt = (baseColIdx + (lockM - 1) * 0.5) * 5;
                rx = (gMidVirt - viewOffset) * zoom - lockRw * 0.5;
            } else {
                var gxPhys = originPhys + (g - refGroup) * lockK - lockHalfWPhys;
                rx = gxPhys * invDpr;
            }
            var skipTallDrop = !tallSummary.hasSettled && tallSummary.minDropTs > 0 && nowSec < tallSummary.minDropTs;

            // Spotlight path (Fee Band / X-Ray / Next Block, without lineage focus):
            // True zero-overdraw OR-union across ALL `lockM` columns via the shared
            // 1-CSS-px vertical slot buffer so higher-tier matches in ANY sibling
            // column always appear at their true vertical height with zero alpha-
            // stacking, exact tx match counts, and tight `[y0, y1]` sparse halos.
            if (spotActive && !linFamily) {
                resetSpotSlots();
                var anyGroupSpot = false;
                for (var m2 = 0; m2 < lockM; m2++) {
                    var vgx2 = (baseColIdx + m2) * 5;
                    if (vgx2 > revealEnd) break;
                    var c2 = seg._colBlips.get(vgx2);
                    if (!c2 || c2.length === 0) continue;
                    var sum2 = getColumnLodSummary(c2);
                    if (sum2.h <= 0) continue;
                    if (!sum2.hasSettled && sum2.minDropTs > 0 && nowSec < sum2.minDropTs) continue;

                    if (spotBlockMask !== 0 && nbTrans) {
                        var tc = getColumnBlockTransitionCache(c2, sum2, vgx2, spotBandMask, spotXray, spotBlockMask, nextBlockProj, nbTrans, multiBlock);
                        totalMatchedTxsMac += tc.matchCount;
                        if (tc.runs.length > 0 && writeSpotRunsToSpotSlots(tc.runs, true)) {
                            anyGroupSpot = true;
                        }
                    } else {
                        var sc = getColumnBlockSpotlightCache(c2, sum2, spotBandMask, spotXray, spotBlockMask, nextBlockProj, curMinCutoff);
                        if (sc.maxTier > 0 && sc.runs.length > 0) {
                            totalMatchedTxsMac += sc.matchCount;
                            if (writeSpotRunsToSpotSlots(sc.runs, false)) {
                                anyGroupSpot = true;
                            }
                        }
                    }
                }

                if (!anyGroupSpot) {
                    if (skipTallDrop) continue;
                    var dimRunsMac = tallSummary.runs;
                    for (var dri0 = 0; dri0 < dimRunsMac.length; dri0 += 3) {
                        pushMacroSpan(
                            _poolDimmed, dimRunsMac[dri0 + 2], rx, lockRw, basePhys,
                            dimRunsMac[dri0], dimRunsMac[dri0 + 1], effDprY, invDprY,
                            false, invDpr, true
                        );
                    }
                } else {
                    if (!skipTallDrop) writeDimRunsToSpotSlots(tallSummary.runs);
                    var hiM = _spotSlotHi;
                    var sm = 0;
                    while (sm < hiM) {
                        var rkM = _spotSlotRank[sm];
                        if (rkM === 0) { sm++; continue; }
                        var pkM = _spotSlotPool[sm];
                        var ckM = _spotSlotColor[sm];
                        var startSm = sm++;
                        while (sm < hiM && _spotSlotRank[sm] !== 0 && _spotSlotPool[sm] === pkM && _spotSlotColor[sm] === ckM) {
                            sm++;
                        }
                        var spanMortar = useK2Mortar && pkM >= 1 && pkM <= 4;
                        pushMacroSpan(
                            resolveTransitionPoolKey(pkM), ckM, rx, lockRw, basePhys,
                            startSm, sm, effDprY, invDprY,
                            spanMortar, mortarRw, true
                        );
                    }
                    if (totalMatchedTxsMac <= 40 && _poolSpotHalos.len < MAX_HALO_FLOATS) {
                        pushMatchedSlotHalos(rx, lockRw, basePhys, baseline, effDprY, invDprY, true, MAX_HALO_FLOATS);
                    }
                    resetSpotSlots();
                }
                continue;
            }

            // Unfiltered / lineage-dimmed path:
            // Pass A: Render representative tallest column's crisp bricks.
            // - When `linFamily` is active, draw all background bricks into
            //   `_poolDimmed` (no mortar) and let the dedicated lineage overlay
            //   draw family members cleanly in their accent color without fighting
            //   bucket insertion order.
            // - Bounded at <= 80 blips/col for O(1) worst-case frame time.
            if (!skipTallDrop && tallCol.length <= 80) {
                for (var bi = 0; bi < tallCol.length; bi++) {
                    var blip = tallCol[bi];
                    if (!blip || blip._removed || blip.fadeStart > 0) continue;
                    var shouldDrop = blip.isDrop !== false;
                    var age = nowSec - blip.timestamp;
                    if (shouldDrop && age < 0) continue;

                    var isNotable = !!blip.notableType;
                    var fadeTime = isNotable ? 1.45 : 1.15;
                    var bh = blip.brickH || blip.height || 4;
                    var sy = blip.stackY || 0;
                    var baseColor = blip.feePending ? PENDING_FEE_COLOR : (blip.color || PENDING_FEE_COLOR);

                    var dropOffset = 0;
                    var enterTier = 0;
                    if (shouldDrop && age < fadeTime) {
                        var fadeIn = age / fadeTime;
                        var baseDrop = isNotable ? baseDropNotable : baseDropNorm;
                        var heightVar = 0.70 + ((blip.bobPhase || 0) / 6.2831853) * 0.60;
                        var skyRoomM = Math.max(24, baseline - sy - bh - 10);
                        var inv = 1 - fadeIn;
                        var dropEase = Math.pow(inv, 2.2);
                        var bounceAmt = isNotable ? 0.16 : 0.07;
                        var bounce = fadeIn > 0.80 ? Math.sin((fadeIn - 0.80) * (Math.PI / 0.20)) * bounceAmt * 0.05 : 0;
                        dropOffset = (dropEase + bounce) * Math.min(baseDrop * heightVar, skyRoomM);
                        if (fadeIn < 0.16) enterTier = 1;
                        else if (fadeIn < 0.38) enterTier = 2;
                    }

                    var y0Phys = Math.round(sy * effDprY);
                    var y1Phys = Math.round((sy + bh) * effDprY);
                    var spanPhys = y1Phys - y0Phys;
                    if (spanPhys < 1) spanPhys = 1;
                    var vGapPhys = verticalMortarPhys(spanPhys, 1, effDprY);
                    var hPhys = spanPhys - vGapPhys;
                    if (hPhys < 1) hPhys = 1;
                    var ry = (basePhys - y0Phys - hPhys) * invDprY - dropOffset;
                    var rh = hPhys * invDprY;

                    if (linFamily) {
                        pushColorRect(_poolDimmed, baseColor, rx, ry, lockRw, rh);
                        continue;
                    }

                    var isPinnedHere = !!(pinnedTxid && blip.txid === pinnedTxid);
                    if (isNotable || isPinnedHere) {
                        pushColorRect(_poolNotable, baseColor, rx, ry, lockRw, rh);
                        if (useK2Mortar && enterTier === 0) {
                            pushColorRect(_poolMortar, baseColor, rx + lockRw, ry, mortarRw, rh);
                        }
                    } else if (enterTier === 1) {
                        pushColorRect(_poolLow, baseColor, rx, ry, lockRw, rh);
                    } else if (enterTier === 2) {
                        pushColorRect(_poolMid, baseColor, rx, ry, lockRw, rh);
                    } else {
                        pushColorRect(_poolSettled, baseColor, rx, ry, lockRw, rh);
                        if (useK2Mortar) {
                            pushColorRect(_poolMortar, baseColor, rx + lockRw, ry, mortarRw, rh);
                        }
                    }
                }
            } else if (!skipTallDrop) {
                // Pathological >80-brick stack fallback: slice cached runs cleanly.
                var tallRuns = tallSummary.runs;
                var basePoolTall = dimMode ? _poolDimmed : _poolSettled;
                for (var tri0 = 0; tri0 < tallRuns.length; tri0 += 3) {
                    pushMacroSpan(
                        basePoolTall, tallRuns[tri0 + 2], rx, lockRw, basePhys,
                        tallRuns[tri0], tallRuns[tri0 + 1], effDprY, invDprY,
                        !dimMode && useK2Mortar, mortarRw, true
                    );
                }
            }

            // Pass B (normal mode): overlay opaque `notableRuns` from siblings
            // so no Whale/CoinJoin/Consolidation is hidden behind `tallCol`,
            // keeping sibling notables synchronized with the sky-drop cascade.
            if (!dimMode) {
                for (var m1 = 0; m1 < lockM; m1++) {
                    var vgx1 = (baseColIdx + m1) * 5;
                    if (vgx1 > revealEnd) break;
                    var c1 = seg._colBlips.get(vgx1);
                    if (!c1 || c1.length === 0) continue;
                    if (c1 === tallCol && tallCol.length <= 80) continue;
                    var sum1 = getColumnLodSummary(c1);
                    if (sum1.h <= 0 || sum1.notableRuns.length === 0) continue;
                    var sibEntering = !sum1.hasSettled && sum1.minDropTs > 0 && nowSec < sum1.minDropTs + 1.85;
                    if (sibEntering && nowSec < sum1.minDropTs) continue;
                    var nRuns1 = sum1.notableRuns;
                    var invSum1H = 1 / Math.max(1, sum1.h);
                    var sibHash = (Math.imul(vgx1 | 0, 0x9E3779B1) >>> 0);
                    var sibJitter = (sibHash % 100) * 0.0018;
                    var sibHeightVar = 0.72 + ((sibHash >>> 8) % 100) * 0.0056;
                    for (var ni1 = 0; ni1 < nRuns1.length; ni1 += 3) {
                        var ny0 = nRuns1[ni1];
                        var ny1 = nRuns1[ni1 + 1];
                        var nDropOff = 0;
                        if (sibEntering) {
                            var nDelay1 = (ny0 * invSum1H) * 0.42 + sibJitter;
                            var nAge1 = nowSec - (sum1.minDropTs + nDelay1);
                            if (nAge1 < 0) continue;
                            if (nAge1 < 1.45) {
                                var nFade1 = nAge1 / 1.45;
                                var nInv1 = 1 - nFade1;
                                var nSky = Math.max(24, baseline - ny1 - 10);
                                nDropOff = Math.min(baseDropNotable * sibHeightVar, nSky) * Math.pow(nInv1, 2.2);
                            }
                        }
                        var needMortar = useK2Mortar && nDropOff === 0 && ny1 > tallSummary.h;
                        pushMacroSpan(
                            _poolNotable, nRuns1[ni1 + 2], rx, lockRw, basePhys,
                            ny0, ny1, effDprY, invDprY,
                            needMortar, mortarRw, false, nDropOff
                        );
                    }
                }
            }
        }

        // Ensure pinned brick (when not using lineage overlay) is always painted
        // visibly at its macro column even if it lives in a shorter sibling column.
        if (pinnedTxid && !linFamily && _hb._pinnedBlip && !_hb._pinnedBlip._removed && _hb._pinnedBlip.fadeStart === 0
            && (!seg._blipsByTxid || seg._blipsByTxid.has(pinnedTxid))) {
            var pFill = _hb._pinnedBlip;
            var pFillVx = pFill.gridX !== undefined ? pFill.gridX : pFill.x;
            if (pFillVx >= viewLeft && pFillVx <= viewRight && pFillVx <= revealEnd) {
                var pFillG = Math.floor(Math.round(pFillVx * 0.2) / lockM);
                var pFillRx = isContinuous
                    ? (((pFillG * lockM + (lockM - 1) * 0.5) * 5 - viewOffset) * zoom - lockRw * 0.5)
                    : ((originPhys + (pFillG - refGroup) * lockK - lockHalfWPhys) * invDpr);
                var pFillSy = pFill.stackY || 0;
                var pFillBh = pFill.brickH || pFill.height || 4;
                var pFillBase = pFill.feePending ? PENDING_FEE_COLOR : (pFill.color || PENDING_FEE_COLOR);
                var pFillTier = spotActive ? blipSpotlightTier(pFill, spotBandMask, spotXray, spotBlockMask, nextBlockProj) : 0;
                var pFillColor = (multiBlock && pFillTier > 0)
                    ? resolveSpotlightBrickColor(pFill, pFillBase, true, spotBlockMask, pFillTier, nextBlockProj, nbTrans)
                    : pFillBase;
                pushMacroSpan(
                    _poolNotable, pFillColor, pFillRx, lockRw, basePhys,
                    pFillSy, pFillSy + pFillBh, effDprY, invDprY,
                    useK2Mortar, mortarRw, false
                );
            }
        }

        // O(family.size) lineage overlay highlights aligned onto macro columns
        if (linFamily && seg._blipsByTxid) {
            linFamily.forEach(function(ftxid) {
                var fb = seg._blipsByTxid.get(ftxid);
                if (!fb || fb._removed || fb.fadeStart > 0) return;
                var fvx = fb.gridX !== undefined ? fb.gridX : fb.x;
                if (fvx < viewLeft || fvx > viewRight || fvx > revealEnd) return;
                var fg = Math.floor(Math.round(fvx * 0.2) / lockM);
                var fRx = isContinuous
                    ? (((fg * lockM + (lockM - 1) * 0.5) * 5 - viewOffset) * zoom - lockRw * 0.5)
                    : ((originPhys + (fg - refGroup) * lockK - lockHalfWPhys) * invDpr);
                var fsy = fb.stackY || 0;
                var fbh = Math.max(3.0, fb.brickH || fb.height || 6);
                var fColor = (ftxid === /** @type {PinnedLineage} */ (linObj).pinned)
                    ? 'rgba(247, 147, 26, '
                    : (/** @type {PinnedLineage} */ (linObj).descendants && /** @type {PinnedLineage} */ (linObj).descendants.has(ftxid) ? 'rgba(74, 222, 128, ' : 'rgba(56, 217, 245, ');
                pushMacroSpan(
                    _poolNotable, fColor, fRx, Math.max(lockRw, 2 * invDpr), basePhys,
                    fsy, fsy + fbh, effDprY, invDprY,
                    false, invDpr, false
                );
            });
        }

        // Flush layers in strict priority order: dimmed -> transitions -> +4 -> +3 -> +2 -> settled -> +1/notables -> K=2 mortar (disjoint pixels)
        if (dimMode) {
            var dimAlphaMac = linFamily
                ? (/** @type {PinnedLineage} */ (linObj).focusMode ? 0.06 : 0.08)
                : 0.10;
            flushColorPool(ctx, _poolDimmed, (dimAlphaMac * rf).toFixed(2));
        }
        if (nbTrans && !linFamily) {
            flushNbTransitionPools(ctx, nbTrans, rf, 0.10, 1.00);
        }
        flushColorPool(ctx, _poolLow, (0.20 * rf).toFixed(2));
        flushColorPool(ctx, _poolBlock4, (PROJECTED_BLOCK_DEPTH_ALPHA[3] * rf).toFixed(2));
        flushColorPool(ctx, _poolMid, (PROJECTED_BLOCK_DEPTH_ALPHA[2] * rf).toFixed(2));
        flushColorPool(ctx, _poolBlock2, (PROJECTED_BLOCK_DEPTH_ALPHA[1] * rf).toFixed(2));
        flushColorPool(ctx, _poolSettled, (1.0 * rf).toFixed(2));
        flushColorPool(ctx, _poolNotable, (1.0 * rf).toFixed(2));
        if (useK2Mortar) {
            flushColorPool(ctx, _poolMortar, (k2MortarAlpha * rf).toFixed(2));
        }
        if (spotActive && !linFamily && totalMatchedTxsMac <= 40 && !shouldSuppressSpotlightHalos(_hb, spotBandMask, spotXray, spotBlockMask, nextBlockProj)) {
            flushSpotlightHalos(ctx, _poolSpotHalos, spotBandMask, spotXray, spotBlockMask, rf, 40);
        }
    }

    // Absorbing shatter particles during zoomed-out reveals
    if (!skipOverlays && seg._hasAbsorbing && (seg._absorbingList || seg.blips)) {
        var absSrcM = seg._absorbingList || seg.blips;
        var absCountM = 0;
        for (var abiM = 0; abiM < absSrcM.length; abiM++) {
            var abM = absSrcM[abiM];
            if (abM && !abM._removed && abM.fadeStart > 0 && abM.x >= viewLeft && abM.x <= viewRight) {
                _poolAbsorbing[absCountM++] = abM;
            }
        }
        if (absCountM > 0) {
            drawShatterParticlesBatched(ctx, _poolAbsorbing, absCountM, viewOffset, baseline, zoom, nowSec);
            _poolAbsorbing.length = 0;
        }
    }

    // Persistent highlight ring around the pinned brick (snapped to its macro column)
    if (!skipOverlays && pinnedTxid && _hb._pinnedBlip && !_hb._pinnedBlip._removed && _hb._pinnedBlip.fadeStart === 0
        && (!seg._blipsByTxid || seg._blipsByTxid.has(pinnedTxid))) {
        var pbM = _hb._pinnedBlip;
        var pvxM = pbM.gridX !== undefined ? pbM.gridX : pbM.x;
        if (pvxM >= viewLeft && pvxM <= viewRight && pvxM <= revealEnd) {
            var pgM = Math.floor(Math.round(pvxM * 0.2) / lockM);
            var pxM = isContinuous
                ? (((pgM * lockM + (lockM - 1) * 0.5) * 5 - viewOffset) * zoom - lockRw * 0.5)
                : ((originPhys + (pgM - refGroup) * lockK - lockHalfWPhys) * invDpr);
            var pwM = Math.max(lockRw, 4);
            var psyM = pbM.stackY || 0;
            var phM = Math.max(4, pbM.brickH || pbM.height || 6);
            ctx.save();
            ctx.strokeStyle = '#ffffff';
            ctx.lineWidth = 2;
            ctx.strokeRect(pxM + (lockRw - pwM) * 0.5 - 2, baseline - psyM - phM - 2, pwM + 4, phM + 4);
            ctx.restore();
        }
    }
}

// Draw a flatline segment (with optional blips)
