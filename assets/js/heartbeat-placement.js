// heartbeat-placement.js: Deterministic brick placement, skyline column
// planning, segment shifting, compression, and in-flight blip indexing.

import { getState, POINT_WIDTH } from './heartbeat-state.js';
import {
    feeRateColor, createFlatlineSegment, historyFlatlineWidth,
    waitColor, UNKNOWN_INTERVAL_COLOR
} from './heartbeat-timeline.js';

export function isRevealEligible(_hb) {
    if (!_hb || _hb._suppressLiveVisuals || _hb._revealEnabled === false) return false;
    if (_hb._pinnedTxid || _hb.paused || _hb.isDragging || _hb._pinching) return false;
    if (!(_hb.width > 0 && _hb.zoom > 0 && _hb.zoom <= REVEAL_MAX_ENTRY_ZOOM)) return false;
    if (_hb.autoFollow) return true;
    var headScreenX = (_hb.virtualX - _hb.viewOffset) * _hb.zoom;
    return headScreenX >= _hb.width * 0.1 && headScreenX <= _hb.width * 0.98;
}

// Run the SEQUENCED block reveal at any active LIVE zoom up to maxZoom (50x):
// form pulls out smoothly to 2.2x to frame the full spike + absorption, then
// return glides right back to the viewer's exact entryZoom at the live tip.
var REVEAL_MAX_ENTRY_ZOOM = 50.0;

// Grace window (ms) to hold a newly observed membership_add before dropping it as a
// pending-fee slate brick, giving tx_details a moment to arrive with its real fee.
export var PENDING_GRACE_MS = 120;

// Memory backstop for long-running sessions with huge mempools (aligned above 150k-200k congestion).
export var CULL_THRESHOLD = 220000;
export var CULL_TARGET = 200000;

// ── TxFlags bitmask & notable classification ───────────────────────────────
// Bit layout matches Rust `TxFlags`:
//   bit 0: whale, bit 1: feeOutlier, bit 2: consolidation, bit 3: fanOut,
//   bit 4: largeInscription, bit 5: (retired), bit 6: opReturnMsg,
//   bit 20: dormantCoin, bit 21: nonStandard, bit 22: quantumSafe, bit 26: tapscriptVm
export function decodeTxFlags(bits) {
    var b = bits | 0;
    return {
        whale: (b & 1) !== 0,
        feeOutlier: (b & 2) !== 0,
        consolidation: (b & 4) !== 0,
        fanOut: (b & 8) !== 0,
        largeInscription: (b & 16) !== 0,
        opReturnMsg: (b & 64) !== 0,
        dormantCoin: (b & (1 << 20)) !== 0,
        nonStandard: (b & (1 << 21)) !== 0,
        quantumSafe: (b & (1 << 22)) !== 0,
        tapscriptVm: (b & (1 << 26)) !== 0,
        novelScript: (b & (1 << 27)) !== 0
    };
}

// Accepts boolean flags, persisted notable_type string, or CompactTx flags bitmask.
export function notableFlags(tx) {
    var nt = tx.notable_type || null;
    var b = typeof tx.flags === 'number' ? (tx.flags | 0) : 0;
    return {
        whale: !!tx.whale || nt === 'whale' || (b & 1) !== 0,
        feeOutlier: !!tx.fee_outlier || nt === 'fee_outlier' || (b & 2) !== 0,
        consolidation: !!tx.consolidation || nt === 'consolidation' || (b & 4) !== 0,
        fanOut: !!tx.fan_out || nt === 'fan_out' || (b & 8) !== 0,
        largeInscription: !!tx.large_inscription || nt === 'large_inscription' || (b & 16) !== 0,
        opReturnMsg: !!tx.op_return_msg || nt === 'op_return_msg' || (b & 64) !== 0,
        dormantCoin: !!tx.dormant_coin || nt === 'dormant_coin' || (b & (1 << 20)) !== 0,
        nonStandard: !!tx.non_standard || nt === 'non_standard' || (b & (1 << 21)) !== 0,
        quantumSafe: !!tx.quantum_safe || nt === 'quantum_safe' || (b & (1 << 22)) !== 0,
        tapscriptVm: !!tx.tapscript_vm || nt === 'tapscript_vm' || (b & (1 << 26)) !== 0,
        novelScript: !!tx.novel_script || (b & (1 << 27)) !== 0
    };
}

export function anyNotable(f) {
    return f.whale || f.feeOutlier || f.consolidation || f.fanOut
        || f.largeInscription || f.opReturnMsg
        || f.dormantCoin || f.nonStandard || f.quantumSafe || f.tapscriptVm;
}

// Primary notableType label in priority order matching the backend
// (rare protocol anomalies > value > structural > fee > data). Brick fill
// color always stays strictly fee-rate driven (`feeRateColor`) so Notables
// never masquerade as high-fee bands; Notables stand out via a crisp bright
// frame + height floor instead.
function notableTypeFromFlags(f) {
    if (f.quantumSafe) return 'quantum_safe';
    if (f.tapscriptVm) return 'tapscript_vm';
    if (f.dormantCoin) return 'dormant_coin';
    if (f.nonStandard) return 'non_standard';
    if (f.whale) return 'whale';
    if (f.largeInscription) return 'large_inscription';
    if (f.consolidation) return 'consolidation';
    if (f.fanOut) return 'fan_out';
    if (f.feeOutlier) return 'fee_outlier';
    if (f.opReturnMsg) return 'op_return_msg';
    return null;
}

// Convex log-scaled brick height driven by transaction virtual size (`vsize`),
// so normal 110-250 vB spends stay compact (~3.2-5 px) while multi-input/output
// monsters (Whirlpool, JoinMarket, WabiSabi CoinJoins, consolidations, large
// inscriptions) tower visibly above the skyline — all well inside the 130-185 px
// column stack budget. Fill color stays strictly mapped to fee rate.
export function computeBrickHeight(vsize, isNotable, jitter) {
    var baseH;
    if (vsize == null || !isFinite(vsize) || vsize <= 0) {
        baseH = 4.5;
    } else {
        // log2(vsize / 110) normalized over [0, 9.8] (~110 vB -> ~98,000 vB)
        // raised to 1.65 so large txs separate dramatically from tiny transfers:
        //   110 vB ->  3.2 px   (minimal 1-in/1-out)
        //   140 vB ->  3.4 px   (typical 1-in/2-out SegWit)
        //   250 vB ->  4.8 px   (2-in/2-out)
        //   700 vB ->  9.3 px   (5-in/5-out Whirlpool CoinJoin)
        //  2500 vB -> 17.6 px   (JoinMarket / 20-in batch)
        // 10000 vB -> 29.7 px   (medium WabiSabi / consolidation)
        // 38000 vB -> 43.8 px   (large 338->434 WabiSabi CoinJoin)
        // 80000 vB -> 53.0 px   (giant inscription / consolidation)
        var sizeNorm = Math.max(0, Math.min(Math.log2(vsize / 110) / 9.8, 1.0));
        baseH = 3.2 + Math.pow(sizeNorm, 1.65) * 52.0;
    }
    var h = baseH + jitter * 0.9;
    // Lookout Notables keep a minimum height floor so a compact 140 vB Whale
    // still pops visually while huge 38-80 kB transactions tower well above it.
    if (isNotable && h < 11.5) {
        h = 11.5 + jitter * 0.9;
    }
    return h;
}

// Parse a CompactTx tuple:
// [txid, first_seen, fee?, vsize?, value?, flags?, op_return_text?, observed_order?]
export function compactTupleToTx(tuple) {
    if (!tuple) return null;
    if (!Array.isArray(tuple)) return tuple;
    return {
        txid: tuple[0] || '',
        first_seen: typeof tuple[1] === 'number' ? tuple[1] : 0,
        fee: typeof tuple[2] === 'number' ? tuple[2] : null,
        vsize: typeof tuple[3] === 'number' ? tuple[3] : null,
        value: typeof tuple[4] === 'number' ? tuple[4] : null,
        flags: typeof tuple[5] === 'number' ? tuple[5] : 0,
        op_return_text: typeof tuple[6] === 'string' ? tuple[6] : '',
        observed_order: typeof tuple[7] === 'number' ? tuple[7] : null
    };
}

// Deterministic 32-bit FNV-1a hash over full txid (stable across reloads/resyncs).
function txidHash32(txid) {
    if (!txid || txid.length === 0) return 2166136261;
    var h = 2166136261;
    for (var i = 0; i < txid.length; i++) {
        h ^= txid.charCodeAt(i);
        h = Math.imul(h, 16777619);
    }
    // Final avalanche mix so both low and high 16-bit halves have full entropy.
    h ^= h >>> 16;
    h = Math.imul(h, 2246822507);
    h ^= h >>> 13;
    h = Math.imul(h, 3266489909);
    h ^= h >>> 16;
    return h >>> 0;
}

// Deterministic [0, 1) jitter derived from txid so updates never shift brick height randomly.
export function txidJitter(txid) {
    return (txidHash32(txid) & 0xffff) / 65536;
}

// Deterministic signed value in [-1, 1] using the upper hash bits (independent
// of txidJitter), used for reproducible per-brick drop-timing feathering.
export function txidSkylineOffset(txid) {
    var h = txidHash32(txid);
    var u = ((h >>> 16) & 0xffff) / 65536;
    return u * 2 - 1;
}

export function nowPerfMs() {
    return typeof performance !== 'undefined' ? performance.now() : Date.now();
}

// Deterministic organic per-column target height scaled to `maxStack` (~36-100%
// of `maxStack`) with gentle rolling hills + per-column jitter so even sustained
// high-rate bursts keep a natural, jagged skyline across desktop and mobile heights.
export function organicColCap(gx, maxStack) {
    var col = (gx / 5) | 0;
    var h = Math.imul(col ^ 0x9e3779b9, 2654435761) >>> 0;
    var u = ((h >>> 16) & 0xffff) / 65536;
    var hill = Math.sin(col * 0.22) * 0.11;
    var frac = Math.max(0.36, Math.min(1.0, 0.48 + u * 0.50 + hill));
    return Math.min(maxStack, Math.max(Math.min(36, maxStack), maxStack * frac));
}

// Deterministic [0, 1) hash for integer column coordinates (no trig periodicity).
function skylineHash01(k, seed) {
    var h = Math.imul((k ^ seed) | 0, 2654435761) >>> 0;
    h ^= h >>> 16;
    h = Math.imul(h, 2246822507) >>> 0;
    h ^= h >>> 13;
    return ((h >>> 16) & 0xffff) / 65536;
}

// 1D smoothstep value noise in [-1, 1] at a given column wavelength `period`.
function skylineSmoothNoise(x, period, seed) {
    var u = x / period;
    var i0 = Math.floor(u);
    var f = u - i0;
    var t = f * f * (3 - 2 * f);
    var v0 = skylineHash01(i0, seed) * 2 - 1;
    var v1 = skylineHash01(i0 + 1, seed) * 2 - 1;
    return v0 + (v1 - v0) * t;
}

// Monotonic O(n) assignment of ordered items `[startIdx, endIdx)` into columns
// `[zoneStart, zoneStart + zoneCols)` whose height budgets follow `rawWeights`.
// Guarantees non-decreasing column indices (`outCols[i] <= outCols[i+1]`) so
// parents never land right of their children, while staying safely below `softMaxStack`.
function assignOrderedByCaps(outCols, heights, startIdx, endIdx, zoneStart, zoneCols, rawWeights, softMaxStack) {
    var n = endIdx - startIdx;
    if (n <= 0) return;
    if (zoneCols <= 1) {
        for (var z = startIdx; z < endIdx; z++) outCols[z] = zoneStart;
        return;
    }
    var zoneH = 0;
    for (var hi = startIdx; hi < endIdx; hi++) {
        var hv0 = heights[hi];
        zoneH += (hv0 > 0 && isFinite(hv0)) ? hv0 : 4.5;
    }
    var sumW = 0;
    for (var wi = 0; wi < zoneCols; wi++) {
        var wv = rawWeights[wi];
        sumW += (wv > 0 && isFinite(wv)) ? wv : 1;
    }
    if (sumW <= 0) sumW = 1;

    var effSoft = Math.max(18, (softMaxStack > 0 && isFinite(softMaxStack)) ? softMaxStack : 160);
    var capLimit = Math.min(effSoft, Math.max(Math.min(36, effSoft), effSoft - 12));
    var caps = new Float64Array(zoneCols);
    if ((zoneH / zoneCols) >= capLimit) {
        // Average height already meets/exceeds capLimit (e.g. ultra-short viewport):
        // distribute volume uniformly so organic weights never erect 2x spires.
        var uniCap = zoneH / zoneCols;
        for (var cu0 = 0; cu0 < zoneCols; cu0++) caps[cu0] = uniCap;
    } else {
        var scale0 = zoneH / sumW;
        for (var ci = 0; ci < zoneCols; ci++) {
            var wv1 = rawWeights[ci];
            caps[ci] = ((wv1 > 0 && isFinite(wv1)) ? wv1 : 1) * scale0;
        }

        // Exact mass-conserving water-fill: redistribute any cap exceeding `capLimit`
        // across shorter columns without clipping during boost so `sum(caps) === zoneH`
        // and no lost mass piles up on the final column.
        for (var pass = 0; pass < 10; pass++) {
            var excess = 0;
            var uncappedSum = 0;
            for (var c0 = 0; c0 < zoneCols; c0++) {
                if (caps[c0] > capLimit) {
                    excess += caps[c0] - capLimit;
                    caps[c0] = capLimit;
                } else if (caps[c0] < capLimit - 1e-6) {
                    uncappedSum += caps[c0];
                }
            }
            if (excess <= 1e-6 || uncappedSum <= 1e-6) break;
            var boost = 1 + excess / uncappedSum;
            for (var c1 = 0; c1 < zoneCols; c1++) {
                if (caps[c1] < capLimit - 1e-6) {
                    caps[c1] = caps[c1] * boost;
                }
            }
        }
        var remExcess = 0;
        var remRoom = 0;
        for (var cf = 0; cf < zoneCols; cf++) {
            if (caps[cf] > capLimit) {
                remExcess += caps[cf] - capLimit;
                caps[cf] = capLimit;
            } else {
                remRoom += capLimit - caps[cf];
            }
        }
        if (remExcess > 1e-6 && remRoom > 1e-6) {
            var fillFrac = Math.min(1, remExcess / remRoom);
            for (var cf2 = 0; cf2 < zoneCols; cf2++) {
                if (caps[cf2] < capLimit) {
                    caps[cf2] += (capLimit - caps[cf2]) * fillFrac;
                }
            }
        }
    }

    var cumCaps = new Float64Array(zoneCols);
    var acc = 0;
    for (var c2 = 0; c2 < zoneCols; c2++) {
        acc += caps[c2];
        cumCaps[c2] = acc;
    }
    cumCaps[zoneCols - 1] = zoneH + 1e9;

    var dense = n >= zoneCols && (zoneH / zoneCols) >= 8;
    var safeHeadroom = Math.min(effSoft, Math.max(Math.min(40, effSoft), effSoft - 10));
    var col = 0;
    var colFill = 0;
    var cumH = 0;
    for (var i = startIdx; i < endIdx; i++) {
        var hv = heights[i];
        var h = (hv > 0 && isFinite(hv)) ? hv : 4.5;
        var prevCol = col;
        var canEarlyAdvance = col < zoneCols - 1
            && colFill > 0
            && (colFill + h) > effSoft
            && (zoneH - cumH) <= (zoneCols - 1 - col) * safeHeadroom;
        if (dense) {
            // Advance at most one column per brick in dense zones (and only after
            // placing >= 1 brick in the current column) so a single 53px inscription
            // on a valley column never skips over it and leaves a 5px pinhole gap.
            if (col < zoneCols - 1 && colFill > 0 && ((cumH + 0.5 * h) >= cumCaps[col] || canEarlyAdvance)) {
                col++;
            }
        } else {
            var mid = cumH + 0.5 * h;
            while (col < zoneCols - 1 && mid >= cumCaps[col]) {
                col++;
            }
            if (col === prevCol && canEarlyAdvance) {
                col++;
            }
        }
        if (col !== prevCol) colFill = 0;
        outCols[i] = zoneStart + col;
        colFill += h;
        cumH += h;
    }
}

// Rate-modulated variable-capacity column planner (O(n), strictly monotonic).
//
// Input `items[0..count)` must be ordered with unknown-time (`first_seen == 0`)
// entries first, followed by known-time entries in ascending chronological order.
// Instead of uniform column heights plus wide horizontal X-jitter (which inverts
// parent/child order across hundreds of columns), each column receives a height
// budget shaped by:
//   1. Real local arrival-rate modulation via exact Jacobian width allocation
//      (`dCols[s] = sH[s] / targetH[s]`), so bursts rise as taller ridges on the
//      exact columns of the burst and quiet stretches dip into lower valleys.
//   2. Multi-octave smooth value noise + per-column micro-toothiness so uniform
//      or unknown-time spans still keep an organic, non-periodic skyline.
//   3. Sparse-time mode when `timeWidth` dominates a light recent mempool,
//      preserving actual `first_seen` arrival spacing monotonically.
export function planOrderedSkylineColumns(items, heights, count, usableCols, softMaxStack) {
    var outCols = new Int32Array(count);
    if (count <= 0) return outCols;
    if (usableCols <= 1) return outCols;

    var effSoft = Math.max(18, (softMaxStack > 0 && isFinite(softMaxStack)) ? softMaxStack : 160);
    var totalH = 0;
    var unknownEnd = 0;
    var unknownH = 0;
    var scanningUnknown = true;
    for (var i = 0; i < count; i++) {
        var hv = heights[i];
        var h = (hv > 0 && isFinite(hv)) ? hv : 4.5;
        totalH += h;
        var ts = (items[i] && (items[i].first_seen || items[i].firstSeen)) || 0;
        if (scanningUnknown && !(ts > 0)) {
            unknownEnd = i + 1;
            unknownH += h;
        } else {
            scanningUnknown = false;
        }
    }
    var denomH = Math.max(1, totalH);
    var knownCount = count - unknownEnd;
    var unknownCols = 0;
    if (unknownEnd > 0) {
        unknownCols = Math.max(1, Math.min(usableCols, Math.round((unknownH / denomH) * usableCols)));
        if (knownCount > 0 && usableCols > 1 && unknownCols >= usableCols) {
            unknownCols = usableCols - 1;
        }
    }
    var knownStartCol = (knownCount > 0 && usableCols > 1) ? unknownCols : 0;
    var knownCols = usableCols - knownStartCol;

    // 1. Unknown-time prefix [0, unknownCols): synthetic multi-octave skyline.
    if (unknownEnd > 0 && unknownCols > 0) {
        var wU = new Float64Array(unknownCols);
        for (var cu = 0; cu < unknownCols; cu++) {
            var uVal = 1.0
                + 0.28 * skylineSmoothNoise(cu, 28, 0x1337)
                + 0.20 * skylineSmoothNoise(cu, 8, 0x7331)
                + 0.34 * (skylineHash01(cu, 0x9e3779b9) * 2 - 1);
            wU[cu] = Math.max(0.32, Math.min(2.05, uVal));
        }
        assignOrderedByCaps(outCols, heights, 0, unknownEnd, 0, unknownCols, wU, effSoft);
    }

    if (knownCount <= 0 || knownCols <= 0) return outCols;
    if (knownCols === 1) {
        for (var k1 = unknownEnd; k1 < count; k1++) outCols[k1] = knownStartCol;
        return outCols;
    }

    var knownH = Math.max(1, totalH - unknownH);
    var avgH = knownH / knownCols;
    var minTs = (items[unknownEnd].first_seen || items[unknownEnd].firstSeen) || 0;
    var maxTs = (items[count - 1].first_seen || items[count - 1].firstSeen) || minTs;
    var tsSpan = maxTs > minTs ? (maxTs - minTs) : 0;

    // 2. Sparse-time regime: light recent mempool stretched by elapsed time since
    // last block — map known timestamps directly with suffix column reservations
    // and forward-only soft caps. Guard against heavily right-skewed outlier
    // spans (e.g. 1 old tx + 200 fresh txs) so sparse mode neither carves a
    // multi-hundred-column desert nor piles a right-edge skyscraper.
    var p10Idx = unknownEnd + Math.min(knownCount - 1, Math.floor(knownCount * 0.1));
    var p10Ts = (items[p10Idx].first_seen || items[p10Idx].firstSeen) || minTs;
    var skewedOutlier = knownCount >= 20 && tsSpan > 0 && (p10Ts - minTs) > tsSpan * 0.85;
    if (avgH < 8 && knownCount < knownCols * 1.5 && knownCols > 4 && tsSpan > 0 && tsSpan <= Math.max(600, knownCols * 15) && !skewedOutlier) {
        var suffixH = new Float64Array(knownCount + 1);
        for (var sk = knownCount - 1; sk >= 0; sk--) {
            var shv = heights[unknownEnd + sk];
            suffixH[sk] = suffixH[sk + 1] + ((shv > 0 && isFinite(shv)) ? shv : 4.5);
        }
        var sparseColH = new Float64Array(usableCols);
        var lastCol = knownStartCol;
        var sparseCapCeil = Math.min(effSoft, Math.max(Math.min(45, effSoft), effSoft - 10));
        var sparseFloor = Math.min(36, sparseCapCeil);
        var reservePerCol = Math.max(18, Math.min(55, sparseCapCeil * 0.6));
        for (var si = unknownEnd; si < count; si++) {
            var kOff = si - unknownEnd;
            var sts = (items[si].first_seen || items[si].firstSeen) || minTs;
            var frac = Math.max(0, Math.min(1, (sts - minTs) / tsSpan));
            var sc0 = knownStartCol + Math.min(knownCols - 1, Math.max(0, Math.round(frac * (knownCols - 1))));
            var colsNeededAfter = Math.max(0, Math.ceil(suffixH[kOff] / reservePerCol) - 1);
            var maxAllowedCol = Math.max(knownStartCol, (usableCols - 1) - colsNeededAfter);
            if (sc0 > maxAllowedCol) sc0 = maxAllowedCol;
            if (sc0 < lastCol) sc0 = lastCol;
            var shv2 = heights[si];
            var sh = (shv2 > 0 && isFinite(shv2)) ? shv2 : 4.5;
            var rawCap = Math.max(sparseFloor, Math.min(sparseCapCeil, 65 + 35 * (skylineHash01(sc0, 0x517cc1b7) * 2 - 1)));
            var capSc = sc0 >= maxAllowedCol ? sparseCapCeil : rawCap;
            while (sc0 < usableCols - 1 && sparseColH[sc0] > 0 && (sparseColH[sc0] + sh) > capSc) {
                sc0++;
                rawCap = Math.max(sparseFloor, Math.min(sparseCapCeil, 65 + 35 * (skylineHash01(sc0, 0x517cc1b7) * 2 - 1)));
                capSc = sc0 >= maxAllowedCol ? sparseCapCeil : rawCap;
            }
            lastCol = sc0;
            outCols[si] = sc0;
            sparseColH[sc0] += sh;
        }
        return outCols;
    }

    // 3. Dense / backlog regime: O(n) equal-volume preliminary slices to measure
    // real local arrival rate (px/s), followed by exact Jacobian column-width
    // allocation so real bursts rise on their exact columns with zero phase drift.
    var M = knownCols;
    var sMinTs = new Float64Array(M);
    var sMaxTs = new Float64Array(M);
    var sH = new Float64Array(M);
    var cumK = 0;
    for (var ki = unknownEnd; ki < count; ki++) {
        var sl = Math.min(M - 1, Math.floor((cumK * M) / knownH));
        var kts = (items[ki].first_seen || items[ki].firstSeen) || 0;
        if (sH[sl] === 0) {
            sMinTs[sl] = kts;
            sMaxTs[sl] = kts;
        } else {
            if (kts < sMinTs[sl]) sMinTs[sl] = kts;
            if (kts > sMaxTs[sl]) sMaxTs[sl] = kts;
        }
        var khv = heights[ki];
        var kh = (khv > 0 && isFinite(khv)) ? khv : 4.5;
        sH[sl] += kh;
        cumK += kh;
    }
    for (var sf = 1; sf < M; sf++) {
        if (sH[sf] === 0) {
            sMinTs[sf] = sMaxTs[sf - 1];
            sMaxTs[sf] = sMaxTs[sf - 1];
        }
    }
    for (var sb = M - 2; sb >= 0; sb--) {
        if (sH[sb] === 0 && sMaxTs[sb] === 0) {
            sMinTs[sb] = sMinTs[sb + 1];
            sMaxTs[sb] = sMinTs[sb + 1];
        }
    }

    var lr = new Float64Array(M);
    var pref = new Float64Array(M + 1);
    for (var r = 0; r < M; r++) {
        var rLo = r > 2 ? (r - 2) : 0;
        var rHi = (r + 2) < M ? (r + 2) : (M - 1);
        var wh = 0;
        for (var rk = rLo; rk <= rHi; rk++) wh += sH[rk];
        var dt = Math.max(1, sMaxTs[rHi] - sMinTs[rLo]);
        lr[r] = Math.log(Math.max(1e-4, wh / dt));
        pref[r + 1] = pref[r] + lr[r];
    }

    // O(1) 64-point median for medium-sized mempools so a wide burst does not
    // wash out its own local baseline; large multi-hour/day backlogs use a wide
    // local window (±120 cols) so old low-fee strata and recent minutes share
    // the same natural scale with no artificial step-cliff.
    var sampleCount = Math.min(64, M);
    var samples = new Array(sampleCount);
    var sampleDenom = Math.max(1, sampleCount - 1);
    for (var sm = 0; sm < sampleCount; sm++) {
        samples[sm] = lr[Math.floor((sm * (M - 1)) / sampleDenom)];
    }
    samples.sort(function(a, b) { return a - b; });
    var medLr = samples[sampleCount >> 1];
    var halfWin = Math.min(120, Math.max(16, Math.floor(M / 3)));

    var capLimit = Math.min(effSoft, Math.max(Math.min(36, effSoft), effSoft - 12));
    var targetHs = new Float64Array(M);
    var dCols = new Float64Array(M);
    var sumDc = 0;
    for (var s = 0; s < M; s++) {
        var bLo = s > halfWin ? (s - halfWin) : 0;
        var bHi = (s + halfWin + 1) < M ? (s + halfWin + 1) : M;
        var localLr = (pref[bHi] - pref[bLo]) / Math.max(1, bHi - bLo);
        var baseLr = M < 800 ? (0.55 * localLr + 0.45 * medLr) : localLr;
        var rateSig = Math.tanh(0.45 * (lr[s] - baseLr));
        var macroSig = 0.20 * skylineSmoothNoise(s, 30, 0x2468)
            + 0.14 * skylineSmoothNoise(s, 8, 0x8642);
        var mult = Math.max(0.38, Math.min(2.6, Math.exp(0.62 * rateSig + macroSig)));
        var targetH = Math.min(capLimit, Math.max(14, avgH * mult));
        targetHs[s] = targetH;
        var dc = sH[s] > 0 ? (sH[s] / targetH) : 0;
        dCols[s] = dc;
        sumDc += dc;
    }

    // Invert dCols CDF back to column space so column `c` receives the exact
    // rate-modulated height of the transactions that actually land in `c`,
    // then apply crisp per-column micro-toothiness in column space.
    var normDc = knownCols / Math.max(1e-9, sumDc);
    var cumDc = new Float64Array(M);
    var dcAcc = 0;
    for (var s2 = 0; s2 < M; s2++) {
        dcAcc += dCols[s2] * normDc;
        cumDc[s2] = dcAcc;
    }
    cumDc[M - 1] = knownCols + 1;

    var wCol = new Float64Array(knownCols);
    var sPtr = 0;
    for (var ck = 0; ck < knownCols; ck++) {
        while (sPtr < M - 1 && cumDc[sPtr] < (ck + 0.5)) {
            sPtr++;
        }
        var baseT = targetHs[sPtr] / Math.max(1e-9, normDc);
        var tooth = 1.0 + 0.30 * (skylineHash01(ck, 0x517cc1b7) * 2 - 1);
        wCol[ck] = Math.max(14, Math.min(capLimit, baseT * tooth));
    }

    assignOrderedByCaps(outCols, heights, unknownEnd, count, knownStartCol, knownCols, wCol, effSoft);
    return outCols;
}

// Find a column near `prefGx` (within `[minGx, maxGx]`) minimizing overflow above
// each column's own `organicColCap` (rather than raw height, which water-levels
// columns into a flat tabletop). Only extends `_hb.virtualX` when `allowExtend`
// is true (bulk resyncs, hidden-tab drains, or >200-tx wake dumps). When
// `forwardFirst` is true, exhausts rightward columns up to `maxGx` before probing
// leftward so catch-up bursts never jump backward over available rightward room.
export function findColumnWithRoom(_hb, seg, prefGx, minGx, maxGx, brickH, softCap, hardCap, searchCols, allowExtend, forwardFirst) {
    var gx = Math.max(minGx, Math.min(maxGx, prefGx));
    var sy = seg._colHeights[gx] || 0;
    var prefCap = Math.min(softCap, organicColCap(gx, softCap));
    if (sy === 0 || sy + brickH <= prefCap) {
        return { gx: gx, sy: sy, maxGx: maxGx };
    }
    var bestX = gx;
    var bestY = sy;
    var bestExcess = (sy + brickH) - prefCap;
    if (forwardFirst) {
        for (var stepR = 1; stepR <= searchCols; stepR++) {
            var cRightF = gx + stepR * 5;
            if (cRightF > maxGx) break;
            var hRightF = seg._colHeights[cRightF] || 0;
            var capRightF = Math.min(softCap, organicColCap(cRightF, softCap));
            if (hRightF + brickH <= capRightF) {
                return { gx: cRightF, sy: hRightF, maxGx: maxGx };
            }
            var exRightF = (hRightF + brickH) - capRightF;
            if (exRightF < bestExcess) { bestX = cRightF; bestY = hRightF; bestExcess = exRightF; }
        }
        for (var stepL = 1; stepL <= searchCols; stepL++) {
            var cLeftF = gx - stepL * 5;
            if (cLeftF < minGx) break;
            var hLeftF = seg._colHeights[cLeftF] || 0;
            var capLeftF = Math.min(softCap, organicColCap(cLeftF, softCap));
            if (hLeftF + brickH <= capLeftF) {
                return { gx: cLeftF, sy: hLeftF, maxGx: maxGx };
            }
            var exLeftF = (hLeftF + brickH) - capLeftF;
            if (exLeftF < bestExcess) { bestX = cLeftF; bestY = hLeftF; bestExcess = exLeftF; }
        }
    } else {
        for (var step = 1; step <= searchCols; step++) {
            var cLeft = gx - step * 5;
            if (cLeft >= minGx) {
                var hLeft = seg._colHeights[cLeft] || 0;
                var capLeft = Math.min(softCap, organicColCap(cLeft, softCap));
                if (hLeft + brickH <= capLeft) {
                    return { gx: cLeft, sy: hLeft, maxGx: maxGx };
                }
                var exLeft = (hLeft + brickH) - capLeft;
                if (exLeft < bestExcess) { bestX = cLeft; bestY = hLeft; bestExcess = exLeft; }
            }
            var cRight = gx + step * 5;
            if (cRight <= maxGx) {
                var hRight = seg._colHeights[cRight] || 0;
                var capRight = Math.min(softCap, organicColCap(cRight, softCap));
                if (hRight + brickH <= capRight) {
                    return { gx: cRight, sy: hRight, maxGx: maxGx };
                }
                var exRight = (hRight + brickH) - capRight;
                if (exRight < bestExcess) { bestX = cRight; bestY = hRight; bestExcess = exRight; }
            }
        }
    }
    if (allowExtend && bestY + brickH > hardCap) {
        var nextGx = maxGx + 5;
        if (_hb && nextGx + 5 > _hb.virtualX) {
            _hb.virtualX = nextGx + 5;
        }
        return { gx: nextGx, sy: seg._colHeights[nextGx] || 0, maxGx: nextGx };
    }
    return { gx: bestX, sy: bestY, maxGx: maxGx };
}

export function ensureSegMaps(seg) {
    if (!seg) return;
    if (!seg._blipsByTxid) seg._blipsByTxid = new Map();
    if (!seg._colHeights) seg._colHeights = {};
    if (!seg._colBlips) seg._colBlips = new Map();
}

export function getLiveFlatline(_hb) {
    if (!_hb || !_hb.timeline || _hb.timeline.length === 0) return null;
    var seg = _hb.timeline[_hb.timeline.length - 1];
    if (!seg || seg.type !== 'flatline' || seg.x_end !== null) return null;
    ensureSegMaps(seg);
    return seg;
}

// Collect the open live flatline plus any flatlines sealed by an unresolved pending_block
// so tx_details, membership_remove, and block_inclusion stay live during slow block_details.
// O(1) tail scan: stops at the first confirmed block not preceded by an active pending slot.
export function getActiveFlatlines(_hb) {
    var out = [];
    if (!_hb || !_hb.timeline) return out;
    var tl = _hb.timeline;
    for (var i = tl.length - 1; i >= 0; i--) {
        var seg = tl[i];
        if (seg.type === 'flatline' && (seg.x_end === null || seg._pendingForHash)) {
            ensureSegMaps(seg);
            out.push(seg);
        } else if (seg.type === 'block') {
            var prev1 = i > 0 ? tl[i - 1] : null;
            var prev2 = i > 1 ? tl[i - 2] : null;
            var hasPendingBefore = (prev1 && prev1.type === 'flatline' && !!prev1._pendingForHash)
                || (prev2 && prev2.type === 'pending_block');
            if (!hasPendingBefore) break;
        }
    }
    return out;
}

// Count the full live unconfirmed mempool remaining on the canvas after a block
// resolves: all active flatlines (open live flatline + any flatlines still waiting
// behind newer pending blocks, excluding `excludeSeg` which is the harvested
// pre-block segment), plus any carried bricks still draining in `_pendingCarryByTxid`,
// plus any `unlaidLeftovers` not yet handed to `placeCarriedLeftovers`.
// Prevents back-to-back blocks from reporting only the tiny inter-block gap's
// leftovers (e.g. "2,599 confirmed · 1 remaining" above a 74k-tx mempool).
export function countRemainingMempool(_hb, excludeSeg, unlaidLeftovers) {
    if (!_hb || !_hb.timeline) {
        return unlaidLeftovers ? unlaidLeftovers.length : 0;
    }
    var activeSegs = getActiveFlatlines(_hb);
    var activeMaps = [];
    var total = 0;
    for (var i = 0; i < activeSegs.length; i++) {
        var seg = activeSegs[i];
        if (!seg || seg === excludeSeg) continue;
        if (seg._blipsByTxid && seg._blipsByTxid.size > 0) {
            total += seg._blipsByTxid.size;
            activeMaps.push(seg._blipsByTxid);
        } else if (seg.blips && seg.blips.length > 0) {
            for (var bi = 0; bi < seg.blips.length; bi++) {
                var b = seg.blips[bi];
                if (b && !b._removed && b.fadeStart === 0) {
                    total += b.txCount || 1;
                }
            }
        }
    }
    var hasInActive = function(txid) {
        if (!txid) return false;
        for (var mi = 0; mi < activeMaps.length; mi++) {
            if (activeMaps[mi].has(txid)) return true;
        }
        return false;
    };
    if (_hb._pendingCarryByTxid && _hb._pendingCarryByTxid.size > 0) {
        _hb._pendingCarryByTxid.forEach(function(src, txid) {
            if (!src || src._removed) return;
            if (_hb._removedTxids && txid && _hb._removedTxids.has(txid)) return;
            if (hasInActive(txid)) return;
            total++;
        });
    }
    if (unlaidLeftovers && unlaidLeftovers.length > 0) {
        for (var li = 0; li < unlaidLeftovers.length; li++) {
            var lf = unlaidLeftovers[li];
            if (!lf || lf._removed) continue;
            if (_hb._removedTxids && lf.txid && _hb._removedTxids.has(lf.txid)) continue;
            if (hasInActive(lf.txid)) continue;
            if (_hb._pendingCarryByTxid && lf.txid && _hb._pendingCarryByTxid.has(lf.txid)) continue;
            total++;
        }
    }
    return total;
}

export function findPendingBlockIndex(_hb, hash) {
    if (!_hb || !_hb.timeline || !hash) return -1;
    for (var i = _hb.timeline.length - 1; i >= 0; i--) {
        var seg = _hb.timeline[i];
        if (seg.type === 'pending_block' && seg.hash === hash) return i;
    }
    return -1;
}

// Temporarily swap to the parked live timeline while in 'history' mode so live SSE
// snapshots, effects, and tab recovery keep the live timeline up to date without
// disturbing the historical timeline or camera.
export function withLiveTimeline(_hb, fn) {
    if (!_hb || _hb._viewMode !== 'history' || !_hb._liveBackup) {
        return fn();
    }
    var histTimeline = _hb.timeline;
    var histVirtualX = _hb.virtualX;
    var histViewOffset = _hb.viewOffset;
    var histZoom = _hb.zoom;
    var histAutoFollow = _hb.autoFollow;
    var histPaused = _hb.paused;
    var histViewOffsetY = _hb.viewOffsetY;
    var prevSuppress = _hb._suppressLiveVisuals;
    var prevSuppressAnn = _hb._suppressAnnounce;

    _hb.timeline = _hb._liveBackup.timeline;
    _hb.virtualX = _hb._liveBackup.virtualX;
    _hb.viewOffset = _hb._liveBackup.viewOffset;
    _hb.zoom = _hb._liveBackup.zoom;
    _hb.autoFollow = false;
    _hb._suppressLiveVisuals = true;
    _hb._suppressAnnounce = true;
    try {
        return fn();
    } finally {
        _hb._liveBackup.timeline = _hb.timeline;
        _hb._liveBackup.virtualX = _hb.virtualX;
        _hb._liveBackup.viewOffset = _hb.viewOffset;
        _hb._liveBackup.zoom = _hb.zoom;

        _hb.timeline = histTimeline;
        _hb.virtualX = histVirtualX;
        _hb.viewOffset = histViewOffset;
        _hb.zoom = histZoom;
        _hb.autoFollow = histAutoFollow;
        _hb.paused = histPaused;
        _hb.viewOffsetY = histViewOffsetY;
        _hb._suppressLiveVisuals = prevSuppress;
        _hb._suppressAnnounce = prevSuppressAnn;
    }
}

// Shift a segment's grid-aligned tail anchors (`_carryEndX`, `_snapshotEndX`,
// `_snapshotTailX`) by the exact 5px `gridDelta` applied to its blips so
// fractional flatline/block shifts never produce off-grid brick coordinates.
export function shiftSegmentAnchors(seg, deltaX) {
    if (!seg) return;
    var oldMinGx = Math.ceil((seg.x_start - deltaX) / 5) * 5;
    var minGx = Math.ceil(seg.x_start / 5) * 5;
    var gridDelta = minGx - oldMinGx;
    if (typeof seg._carryEndX === 'number') {
        seg._carryEndX = Math.max(minGx, Math.round((seg._carryEndX + gridDelta) / 5) * 5);
    }
    if (typeof seg._snapshotEndX === 'number') {
        seg._snapshotEndX = Math.max(minGx, Math.round((seg._snapshotEndX + gridDelta) / 5) * 5);
    }
    if (typeof seg._snapshotTailX === 'number') {
        seg._snapshotTailX = Math.max(minGx, Math.round((seg._snapshotTailX + gridDelta) / 5) * 5);
    }
}

// Rebuild a flatline segment's column height & blip maps after shifting its blips horizontally.
export function shiftSegmentBlips(seg, deltaX) {
    if (!seg || !seg.blips || seg.blips.length === 0) return;
    ensureSegMaps(seg);
    var oldMinGx = Math.ceil((seg.x_start - deltaX) / 5) * 5;
    var minGx = Math.ceil(seg.x_start / 5) * 5;
    var gridDelta = minGx - oldMinGx;
    seg._colHeights = {};
    seg._colBlips = new Map();
    seg._blipsByTxid = new Map();
    seg._maxColHeight = 0;
    seg._sortedByX = false;
    seg._colVersion = (seg._colVersion || 0) + 1;
    var shiftedAbsorbing = null;
    for (var i = 0; i < seg.blips.length; i++) {
        var b = seg.blips[i];
        if (!b || b._removed) continue;
        b.x = (b.x || 0) + deltaX;
        if (b.absorbOriginX !== undefined) b.absorbOriginX += deltaX;
        if (b.absorbTargetX !== undefined) b.absorbTargetX += deltaX;
        if (b.fadeStart > 0) {
            seg._hasAbsorbing = true;
            if (!shiftedAbsorbing) shiftedAbsorbing = [];
            shiftedAbsorbing.push(b);
            continue;
        }
        var newGx = (b.gridX !== undefined ? b.gridX : b.x) + gridDelta;
        if (newGx < minGx) newGx = minGx;
        b.gridX = newGx;
        b.x = newGx;
        if (b.txid) seg._blipsByTxid.set(b.txid, b);
        var col = seg._colBlips.get(newGx);
        if (!col) {
            col = [];
            seg._colBlips.set(newGx, col);
        }
        col.push(b);
        var sy = seg._colHeights[newGx] || 0;
        b.stackY = sy;
        b.height = sy + (b.brickH || 0);
        seg._colHeights[newGx] = b.height;
        if (b.height > seg._maxColHeight) seg._maxColHeight = b.height;
    }
    seg._absorbingList = shiftedAbsorbing;
}

// Compress a sealed pre-block flatline from its raw real-time width to
// historyFlatlineWidth(interBlock), shifting ONLY segments to its right
// (never anything to the left of preFlatline.x_start). Preserves an inspecting
// viewer's camera to the exact pixel unless they were looking past preFlatline.x_end.
export function compressSealedFlatline(_hb, preFlatline, blockSegIndex, interBlock) {
    if (!_hb || !preFlatline || preFlatline.type !== 'flatline' || preFlatline._compressed) return 0;
    preFlatline._compressed = true;
    var oldEnd = preFlatline.x_end !== null ? preFlatline.x_end : _hb.virtualX;
    var oldW = Math.max(0, oldEnd - preFlatline.x_start);
    var targetW = historyFlatlineWidth(interBlock);
    var newEnd = preFlatline.x_start + targetW;
    var deltaX = newEnd - oldEnd;

    preFlatline.x_end = newEnd;
    preFlatline.inter_block_seconds = interBlock;
    preFlatline.color = interBlock === null ? UNKNOWN_INTERVAL_COLOR : waitColor(Math.max(0, interBlock));
    preFlatline._sortedByX = false;
    preFlatline._carryEndX = undefined;
    preFlatline._snapshotEndX = undefined;
    preFlatline._snapshotTailX = undefined;

    // Remap any shattering confirmed bricks still animating on preFlatline so they
    // stay inside [x_start, newEnd] and fly into the shifted block spike.
    if (preFlatline.blips && preFlatline.blips.length > 0 && Math.abs(deltaX) > 0.001) {
        var ratio = oldW > 0 ? (targetW / oldW) : 1;
        for (var bi = 0; bi < preFlatline.blips.length; bi++) {
            var blp = preFlatline.blips[bi];
            if (!blp || blp._removed) continue;
            var mappedX = preFlatline.x_start + (blp.x - preFlatline.x_start) * ratio;
            blp.x = mappedX;
            blp.gridX = mappedX;
            if (blp.absorbOriginX !== undefined) {
                blp.absorbOriginX = preFlatline.x_start + (blp.absorbOriginX - preFlatline.x_start) * ratio;
            }
            if (blp.absorbTargetX !== undefined) {
                blp.absorbTargetX += deltaX;
            }
        }
    }

    if (Math.abs(deltaX) < 0.001) return 0;

    // Resolve blockSegIndex defensively if not provided or shifted
    var startIdx = typeof blockSegIndex === 'number' ? blockSegIndex : (_hb.timeline.indexOf(preFlatline) + 1);
    if (startIdx < 1) startIdx = _hb.timeline.indexOf(preFlatline) + 1;
    for (var si = startIdx; si < _hb.timeline.length; si++) {
        var s = _hb.timeline[si];
        s.x_start += deltaX;
        if (s.x_end !== null) s.x_end += deltaX;
        shiftSegmentAnchors(s, deltaX);
        if (s.type === 'flatline') {
            shiftSegmentBlips(s, deltaX);
        }
    }

    var tailSeg = _hb.timeline.length > 0 ? _hb.timeline[_hb.timeline.length - 1] : null;
    var minVirt = tailSeg ? tailSeg.x_start : 0;
    _hb.virtualX = Math.max(minVirt, _hb.virtualX + deltaX);

    if (_hb._searchHighlight && _hb._searchHighlight.x >= oldEnd) {
        _hb._searchHighlight.x += deltaX;
        if (_hb._searchHighlight.gridX !== undefined) _hb._searchHighlight.gridX += deltaX;
    }
    if (_hb._reveal) {
        _hb._reveal.spikeVX += deltaX;
        _hb._reveal.absorbX += deltaX;
        if (_hb._reveal.fromOffset !== undefined) _hb._reveal.fromOffset += deltaX;
    }

    // Camera invariance: never move an inspecting viewer looking at older history
    // to the left of preFlatline.x_end. During an active reveal or autoFollow, shift
    // viewOffset by deltaX so the spike/head stays locked on the exact same pixel.
    if (_hb._reveal || _hb.autoFollow) {
        _hb.viewOffset += deltaX;
    } else if (_hb.viewOffset >= oldEnd) {
        _hb.viewOffset += deltaX;
    }

    return deltaX;
}

// Reserve a pending_block slot on the live timeline when block_observed arrives so
// genuine post-block mempool admissions immediately land cleanly to its right.
export function reservePendingBlockSlot(_hb, hash, observedAt) {
    if (!_hb || !hash || !_hb.timeline) return null;

    // Dedupe against existing pending_block or confirmed block on the timeline
    for (var ti = _hb.timeline.length - 1; ti >= 0; ti--) {
        var existing = _hb.timeline[ti];
        if ((existing.type === 'pending_block' || existing.type === 'block') && existing.hash === hash) {
            return existing;
        }
    }

    // Finalize any active reveal for a previous block before sealing the live flatline
    if (_hb._reveal && window._hbEndReveal) {
        window._hbEndReveal(false);
    }

    var liveSeg = getLiveFlatline(_hb);
    if (!liveSeg) return null;

    var slotStart = Math.max(liveSeg.x_start, _hb.virtualX);
    var obsTs = observedAt || Math.floor(Date.now() / 1000);
    liveSeg.x_end = slotStart;
    liveSeg._pendingForHash = hash;
    if (_hb.lastBlockTime > 0 && obsTs >= _hb.lastBlockTime) {
        liveSeg.inter_block_seconds = obsTs - _hb.lastBlockTime;
        liveSeg.color = waitColor(liveSeg.inter_block_seconds);
    }

    var slotWidth = 51 * POINT_WIDTH;
    var pendingSeg = {
        type: 'pending_block',
        hash: hash,
        observed_at: obsTs,
        receivedWallMs: Date.now(),
        x_start: slotStart,
        x_end: slotStart + slotWidth,
        color: '#3b96c8'
    };
    _hb.timeline.push(pendingSeg);
    _hb.virtualX = pendingSeg.x_end;
    _hb.timeline.push(createFlatlineSegment(_hb.virtualX, null));
    return pendingSeg;
}

export function registerBlipInSeg(seg, blip) {
    ensureSegMaps(seg);
    blip._removed = false;
    blip._segIdx = seg.blips.length;
    seg.blips.push(blip);
    if (blip.txid) seg._blipsByTxid.set(blip.txid, blip);
    var gx = blip.gridX;
    var col = seg._colBlips.get(gx);
    if (!col) {
        col = [];
        seg._colBlips.set(gx, col);
    }
    col.push(blip);
    col._lod = null;
    seg._colVersion = (seg._colVersion || 0) + 1;
    var colH = (blip.stackY || 0) + (blip.brickH || 0);
    seg._colHeights[gx] = colH;
    if (colH > (seg._maxColHeight || 0)) {
        seg._maxColHeight = colH;
    }
    // Hard timeline invariant: on the open live flatline, no brick center may
    // ever sit past `_hb.virtualX` (the green live sweep head). Use strict `gx >`
    // (never `gx + 5 >`) because normal 60fps arrivals land at `Math.floor(virtualX / 5) * 5`,
    // which is already behind the smoothly advancing sweep head.
    if (seg.x_end === null && typeof gx === 'number' && isFinite(gx)) {
        var _hb = getState();
        if (_hb && _hb.timeline && _hb.timeline[_hb.timeline.length - 1] === seg && gx > _hb.virtualX) {
            _hb.virtualX = gx;
        }
    }
}

export function removeBlipFromArray(seg, blip) {
    var arr = seg.blips;
    if (!arr || arr.length === 0) return;
    var idx = blip._segIdx;
    if (idx === undefined || idx < 0 || idx >= arr.length || arr[idx] !== blip) {
        idx = arr.indexOf(blip);
    }
    if (idx >= 0) {
        var last = arr.pop();
        if (idx < arr.length) {
            arr[idx] = last;
            last._segIdx = idx;
        }
    }
    blip._segIdx = -1;
    seg._colVersion = (seg._colVersion || 0) + 1;
}

// Recompute vertical stackY and height ONLY for affected gridX columns, preserving
// each surviving brick's exact horizontal gridX and vertical bottom-to-top order.
export function restackColumns(liveSeg, dirtyGridXs) {
    if (!liveSeg || !dirtyGridXs) return;
    ensureSegMaps(liveSeg);
    var iter = Array.isArray(dirtyGridXs) ? dirtyGridXs : Array.from(dirtyGridXs);
    var maxRemoved = false;
    for (var di = 0; di < iter.length; di++) {
        var gx = iter[di];
        if (gx === undefined || gx === null) continue;
        var prevH = liveSeg._colHeights[gx] || 0;
        var col = liveSeg._colBlips.get(gx);
        if (!col) {
            if (prevH >= (liveSeg._maxColHeight || 0)) maxRemoved = true;
            delete liveSeg._colHeights[gx];
            continue;
        }
        var sy = 0;
        var kept = [];
        for (var i = 0; i < col.length; i++) {
            var b = col[i];
            if (!b || b._removed || b.fadeStart > 0) continue;
            b.stackY = sy;
            b.height = sy + (b.brickH || 0);
            sy += (b.brickH || 0);
            kept.push(b);
        }
        if (kept.length > 0) {
            liveSeg._colBlips.set(gx, kept);
            liveSeg._colHeights[gx] = sy;
            if (sy > (liveSeg._maxColHeight || 0)) liveSeg._maxColHeight = sy;
            else if (prevH >= (liveSeg._maxColHeight || 0) && sy < prevH) maxRemoved = true;
        } else {
            liveSeg._colBlips.delete(gx);
            delete liveSeg._colHeights[gx];
            if (prevH >= (liveSeg._maxColHeight || 0)) maxRemoved = true;
        }
    }
    if (maxRemoved) {
        var nextMax = 0;
        for (var rk in liveSeg._colHeights) {
            if (liveSeg._colHeights[rk] > nextMax) nextMax = liveSeg._colHeights[rk];
        }
        liveSeg._maxColHeight = nextMax;
    }
    liveSeg._colVersion = (liveSeg._colVersion || 0) + 1;
}

// Monotonic per-tab counter stamping brick arrival order so post-block carries
// preserve sub-second parent/child order when two txs share the same `first_seen`.
var _nextBlipOrderSeq = 1;
/**
 * Reserve a contiguous block of `count` monotonic blip order sequence numbers
 * and return the starting sequence number.
 * @param {number} count
 * @returns {number}
 */
export function reserveBlipOrderSeqRange(count) {
    var base = _nextBlipOrderSeq;
    _nextBlipOrderSeq += Math.max(1, count);
    return base;
}

// Construct a brick blip with exact fee color and log-vsize height.
export function buildBlip(tx, x, gridX, stackY, dropTimestamp, isDrop, orderSeqOverride) {
    var feePending = (tx.fee == null || tx.vsize == null || tx.vsize <= 0);
    var feeRate = feePending ? null : (tx.fee / tx.vsize);
    var flags = notableFlags(tx);
    var isNotable = anyNotable(flags);
    var notableType = notableTypeFromFlags(flags);
    var jitter = txidJitter(tx.txid || '');
    var brickW = isNotable ? 4.4 : 4;
    var brickH = computeBrickHeight(tx.vsize, isNotable, jitter);
    var blipColor = feeRateColor(feeRate);

    return {
        x: x,
        gridX: gridX,
        height: brickH + stackY,
        brickH: brickH,
        brickW: brickW,
        stackY: stackY,
        color: blipColor,
        opacity: isNotable ? 1.0 : (feePending ? 0.65 : 0.96),
        txCount: 1,
        txid: tx.txid || null,
        fee: tx.fee != null ? tx.fee : null,
        vsize: tx.vsize != null ? tx.vsize : null,
        value: tx.value != null ? tx.value : null,
        feeRate: feeRate,
        feePending: feePending,
        firstSeen: typeof tx.first_seen === 'number' ? tx.first_seen : 0,
        _orderSeq: orderSeqOverride !== undefined ? orderSeqOverride : (_nextBlipOrderSeq++),
        flags: typeof tx.flags === 'number' ? tx.flags : 0,
        timestamp: dropTimestamp,
        isDrop: !!isDrop,
        fadeStart: 0,
        bobPhase: jitter * Math.PI * 2,
        whale: flags.whale,
        feeOutlier: flags.feeOutlier,
        novelScript: flags.novelScript,
        notableType: notableType,
        valueUsd: tx.value_usd || 0,
        opReturnText: tx.op_return_text || '',
        inputCount: tx.input_count || 0,
        outputCount: tx.output_count || 0,
        _nbKey: '',
        _nbKeyTxid: '',
        _nbH1: -2,
        _nbH2: -2,
        _projTxid: '',
        _projFee: null,
        _projVsize: null,
        _projPend: false,
        _projEpoch: 0,
        _projPack: 0,
        _projPrevEpoch: 0,
        _projPrevPack: 0,
        _projOlderEpoch: 0,
        _projOlderPack: 0
    };
}

// Update an existing brick's fee/vsize/notable metadata in place without moving its gridX.
// Returns:
//   0 = completely unchanged (caller may preserve column LOD cache),
//   1 = visual/metadata changed without brickH change (invalidate column LOD only),
//   2 = brickH changed (requiring single-column vertical restack).
export function updateBlipMetadataDetailed(blip, tx) {
    var feePending = (tx.fee == null || tx.vsize == null || tx.vsize <= 0);
    var nextFee = tx.fee != null ? tx.fee : null;
    var effVsize = tx.vsize != null ? tx.vsize : blip.vsize;
    var nextVsize = effVsize != null ? effVsize : null;
    var nextFlags = typeof tx.flags === 'number' ? ((blip.flags || 0) | tx.flags) : (blip.flags || 0);
    var nextFirstSeen = (typeof tx.first_seen === 'number' && tx.first_seen > 0) ? tx.first_seen : blip.firstSeen;
    var nextValue = tx.value != null ? tx.value : blip.value;
    var nextOpRet = tx.op_return_text ? tx.op_return_text : blip.opReturnText;

    // Fast path for unchanged blips during in-place resyncs: avoids recomputing
    // heights/colors and preserves all 14k+ column LOD caches.
    if (blip.fee === nextFee
        && blip.vsize === nextVsize
        && blip.feePending === feePending
        && (blip.flags || 0) === nextFlags
        && blip.firstSeen === nextFirstSeen
        && blip.value === nextValue
        && blip.opReturnText === nextOpRet
        && !tx.value_usd && !tx.input_count && !tx.output_count) {
        return 0;
    }

    var feeRate = feePending ? null : (tx.fee / tx.vsize);
    var flags = notableFlags(tx);
    var isNotable = anyNotable(flags);
    var notableType = notableTypeFromFlags(flags);
    var jitter = txidJitter(blip.txid || tx.txid || '');
    var newW = isNotable ? 4.4 : 4;
    var newH = computeBrickHeight(effVsize, isNotable, jitter);
    var oldH = blip.brickH;

    blip.fee = nextFee;
    blip.vsize = nextVsize;
    if (tx.value != null) {
        blip.value = tx.value;
    }
    blip.feeRate = feeRate;
    blip.feePending = feePending;
    if (typeof tx.first_seen === 'number' && tx.first_seen > 0) {
        blip.firstSeen = tx.first_seen;
    }
    if (typeof tx.flags === 'number') {
        blip.flags = nextFlags;
    }
    blip.color = feeRateColor(feeRate);
    blip.opacity = isNotable ? 1.0 : (feePending ? 0.65 : 0.84);
    blip.brickW = newW;
    blip.brickH = newH;
    blip.height = (blip.stackY || 0) + newH;
    blip.whale = flags.whale;
    blip.feeOutlier = flags.feeOutlier;
    blip.novelScript = flags.novelScript || !!blip.novelScript;
    blip.notableType = notableType;
    if (tx.value_usd) blip.valueUsd = tx.value_usd;
    if (tx.op_return_text) blip.opReturnText = tx.op_return_text;
    if (tx.input_count) blip.inputCount = tx.input_count;
    if (tx.output_count) blip.outputCount = tx.output_count;

    return Math.abs(oldH - newH) > 0.001 ? 2 : 1;
}

// Compatibility boolean wrapper returning true iff brickH changed.
export function updateBlipMetadata(blip, tx) {
    return updateBlipMetadataDetailed(blip, tx) === 2;
}

// Build an O(1) txid -> blip index across a reveal (or pending-reveal) object's
// leftovers and confirmed arrays so mid-reveal removals, details, and inclusions
// never miss in-flight bricks.
export function rebuildRevealIndex(r) {
    if (!r) return;
    var m = new Map();
    if (r.leftovers) {
        for (var i = 0; i < r.leftovers.length; i++) {
            var b = r.leftovers[i];
            if (b && !b._removed && b.txid) m.set(b.txid, b);
        }
    }
    if (r.confirmed) {
        for (var j = 0; j < r.confirmed.length; j++) {
            var c = r.confirmed[j];
            if (c && !c._removed && c.txid) m.set(c.txid, c);
        }
    }
    r._revealByTxid = m;
}

// Look up an in-flight brick waiting in chunked post-block carry, pending reveal,
// or an active reveal before it has been re-registered on the live flatline.
export function findInFlightBlip(_hb, txid) {
    if (!_hb || !txid) return null;
    if (_hb._pendingCarryByTxid && _hb._pendingCarryByTxid.has(txid)) {
        return _hb._pendingCarryByTxid.get(txid);
    }
    if (_hb._pendingSnapshot && _hb._pendingSnapshot.stagingSeg && _hb._pendingSnapshot.stagingSeg._blipsByTxid
        && _hb._pendingSnapshot.stagingSeg._blipsByTxid.has(txid)) {
        return _hb._pendingSnapshot.stagingSeg._blipsByTxid.get(txid);
    }
    if (_hb._pendingReveal) {
        if (!_hb._pendingReveal._revealByTxid) rebuildRevealIndex(_hb._pendingReveal);
        if (_hb._pendingReveal._revealByTxid.has(txid)) {
            return _hb._pendingReveal._revealByTxid.get(txid);
        }
    }
    if (_hb._reveal && !_hb._reveal.laid) {
        if (!_hb._reveal._revealByTxid) rebuildRevealIndex(_hb._reveal);
        if (_hb._reveal._revealByTxid.has(txid)) {
            return _hb._reveal._revealByTxid.get(txid);
        }
    }
    return null;
}

// Clear the removal tombstone set once no chunked fill, carry, reveal, or staged
// snapshot can still resurrect a removed txid. Live _pendingAdds, _txBatchQueue,
// and _hiddenTxMap are purged synchronously on every removal, so they must not
// pin _removedTxids overnight while the tab is hidden (~30-50 MB/night).
export function maybeClearRemovedTxids(_hb, minSize) {
    if (!_hb || !_hb._removedTxids || _hb._removedTxids.size === 0) return;
    if (minSize && _hb._removedTxids.size <= minSize) return;
    if (_hb._historyRaf || _hb._carryRaf || _hb._reveal || _hb._pendingReveal || _hb._pendingSnapshot) return;
    _hb._removedTxids.clear();
}

// Mark matching in-flight bricks removed across pending carry, pending reveal,
// and active reveal, filtering reveal arrays once per batch.
export function purgeInFlightTxids(_hb, txids) {
    if (!_hb || !txids || txids.length === 0) return;
    var dirtyPendingReveal = false;
    var dirtyReveal = false;
    var stagingDirty = null;
    var stagingSeg = (_hb._pendingSnapshot && _hb._pendingSnapshot.stagingSeg) ? _hb._pendingSnapshot.stagingSeg : null;
    var pr = _hb._pendingReveal;
    var rv = (_hb._reveal && !_hb._reveal.laid) ? _hb._reveal : null;
    if (pr && !pr._revealByTxid) rebuildRevealIndex(pr);
    if (rv && !rv._revealByTxid) rebuildRevealIndex(rv);

    for (var i = 0; i < txids.length; i++) {
        var tid = txids[i];
        if (!tid) continue;
        if (_hb._pendingCarryByTxid && _hb._pendingCarryByTxid.has(tid)) {
            var cb = _hb._pendingCarryByTxid.get(tid);
            _hb._pendingCarryByTxid.delete(tid);
            if (cb) {
                cb._removed = true;
                if (_hb.hoveredBlip === cb) _hb.hoveredBlip = null;
                if (_hb._pinnedBlip === cb) _hb._pinnedBlip = null;
            }
        }
        if (stagingSeg && stagingSeg._blipsByTxid && stagingSeg._blipsByTxid.has(tid)) {
            var sb = stagingSeg._blipsByTxid.get(tid);
            stagingSeg._blipsByTxid.delete(tid);
            if (sb) {
                sb._removed = true;
                removeBlipFromArray(stagingSeg, sb);
                if (!stagingDirty) stagingDirty = new Set();
                if (sb.gridX !== undefined) stagingDirty.add(sb.gridX);
            }
        }
        if (pr && pr._revealByTxid && pr._revealByTxid.has(tid)) {
            var pb = pr._revealByTxid.get(tid);
            pr._revealByTxid.delete(tid);
            if (pb) {
                pb._removed = true;
                if (_hb.hoveredBlip === pb) _hb.hoveredBlip = null;
                if (_hb._pinnedBlip === pb) _hb._pinnedBlip = null;
            }
            dirtyPendingReveal = true;
        }
        if (rv && rv._revealByTxid && rv._revealByTxid.has(tid)) {
            var rb = rv._revealByTxid.get(tid);
            rv._revealByTxid.delete(tid);
            if (rb) {
                rb._removed = true;
                if (_hb.hoveredBlip === rb) _hb.hoveredBlip = null;
                if (_hb._pinnedBlip === rb) _hb._pinnedBlip = null;
            }
            dirtyReveal = true;
        }
    }

    if (dirtyPendingReveal && pr) {
        if (pr.leftovers) pr.leftovers = pr.leftovers.filter(function(b) { return b && !b._removed; });
        if (pr.confirmed) pr.confirmed = pr.confirmed.filter(function(b) { return b && !b._removed; });
    }
    if (dirtyReveal && rv) {
        if (rv.leftovers) rv.leftovers = rv.leftovers.filter(function(b) { return b && !b._removed; });
        if (rv.confirmed) rv.confirmed = rv.confirmed.filter(function(b) { return b && !b._removed; });
    }
    if (stagingSeg && stagingDirty && stagingDirty.size > 0) {
        restackColumns(stagingSeg, stagingDirty);
    }
}

