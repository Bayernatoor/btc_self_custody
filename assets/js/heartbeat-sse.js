// heartbeat-sse.js: Heartbeat v2 state bridge, deterministic brick placement,
// keyed reconciliation, pending-fee grace buffer, and DOM-safe notable feed.
import { getState, FLATLINE_PX_PER_SEC, HEAD_POSITION_FRAC, POINT_WIDTH } from './heartbeat-state.js';
import { feeRateColor, formatFeeRate, fmtBtc, createFlatlineSegment, resolveInterBlockSeconds, historyFlatlineWidth, waitColor, UNKNOWN_INTERVAL_COLOR, effectiveBlockWallTime, activeSpotlightBandMask, blipMatchesSpotlight } from './heartbeat-timeline.js';
import { installNextBlockProjection, getNextBlockProjection } from './heartbeat-projection.js';
import { playBlockCue, playNotableCue } from './heartbeat-audio.js';

// Whether the viewer is currently watching the live tip (either auto-following OR
// unpaused & unpinned with the live tip visibly inside the viewport), so the
// cinematic block reveal triggers whenever you're watching live and never hijacks
// an inspecting/paused/pinned/off-screen-history viewer.
function isRevealEligible(_hb) {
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
var CULL_THRESHOLD = 220000;
var CULL_TARGET = 200000;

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
function notableFlags(tx) {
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

function anyNotable(f) {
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
function txidJitter(txid) {
    return (txidHash32(txid) & 0xffff) / 65536;
}

// Deterministic signed value in [-1, 1] using the upper hash bits (independent
// of txidJitter), used for reproducible per-brick drop-timing feathering.
export function txidSkylineOffset(txid) {
    var h = txidHash32(txid);
    var u = ((h >>> 16) & 0xffff) / 65536;
    return u * 2 - 1;
}

function nowPerfMs() {
    return typeof performance !== 'undefined' ? performance.now() : Date.now();
}

// Deterministic organic per-column target height scaled to `maxStack` (~36-100%
// of `maxStack`) with gentle rolling hills + per-column jitter so even sustained
// high-rate bursts keep a natural, jagged skyline across desktop and mobile heights.
function organicColCap(gx, maxStack) {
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
function findColumnWithRoom(_hb, seg, prefGx, minGx, maxGx, brickH, softCap, hardCap, searchCols, allowExtend, forwardFirst) {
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

function getLiveFlatline(_hb) {
    if (!_hb || !_hb.timeline || _hb.timeline.length === 0) return null;
    var seg = _hb.timeline[_hb.timeline.length - 1];
    if (!seg || seg.type !== 'flatline' || seg.x_end !== null) return null;
    ensureSegMaps(seg);
    return seg;
}

// Collect the open live flatline plus any flatlines sealed by an unresolved pending_block
// so tx_details, membership_remove, and block_inclusion stay live during slow block_details.
// O(1) tail scan: stops at the first confirmed block not preceded by an active pending slot.
function getActiveFlatlines(_hb) {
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

function findPendingBlockIndex(_hb, hash) {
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
    for (var i = 0; i < seg.blips.length; i++) {
        var b = seg.blips[i];
        if (!b || b._removed) continue;
        b.x = (b.x || 0) + deltaX;
        if (b.absorbOriginX !== undefined) b.absorbOriginX += deltaX;
        if (b.absorbTargetX !== undefined) b.absorbTargetX += deltaX;
        if (b.fadeStart > 0) {
            seg._hasAbsorbing = true;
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

function removeBlipFromArray(seg, blip) {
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
}

// Monotonic per-tab counter stamping brick arrival order so post-block carries
// preserve sub-second parent/child order when two txs share the same `first_seen`.
var _nextBlipOrderSeq = 1;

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
        outputCount: tx.output_count || 0
    };
}

// Update an existing brick's fee/vsize/notable metadata in place without moving its gridX.
// Returns true if brickH changed (requiring single-column vertical restack).
export function updateBlipMetadata(blip, tx) {
    var feePending = (tx.fee == null || tx.vsize == null || tx.vsize <= 0);
    var feeRate = feePending ? null : (tx.fee / tx.vsize);
    var flags = notableFlags(tx);
    var isNotable = anyNotable(flags);
    var notableType = notableTypeFromFlags(flags);
    var jitter = txidJitter(blip.txid || tx.txid || '');
    var newW = isNotable ? 4.4 : 4;
    var effVsize = tx.vsize != null ? tx.vsize : blip.vsize;
    var newH = computeBrickHeight(effVsize, isNotable, jitter);
    var oldH = blip.brickH;

    blip.fee = tx.fee != null ? tx.fee : null;
    blip.vsize = effVsize != null ? effVsize : null;
    if (tx.value != null) {
        blip.value = tx.value;
    }
    blip.feeRate = feeRate;
    blip.feePending = feePending;
    if (typeof tx.first_seen === 'number' && tx.first_seen > 0) {
        blip.firstSeen = tx.first_seen;
    }
    if (typeof tx.flags === 'number') {
        blip.flags = (blip.flags || 0) | tx.flags;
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

    return Math.abs(oldH - newH) > 0.001;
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
function findInFlightBlip(_hb, txid) {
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

// Clear the removal tombstone set once no chunked fill, carry, reveal, or hidden
// buffer can still resurrect a removed txid. Live _pendingAdds and _txBatchQueue
// are purged synchronously on every removal, so they must not pin _removedTxids
// forever under sustained >8 tx/s traffic.
export function maybeClearRemovedTxids(_hb, minSize) {
    if (!_hb || !_hb._removedTxids || _hb._removedTxids.size === 0) return;
    if (minSize && _hb._removedTxids.size <= minSize) return;
    if (_hb._historyRaf || _hb._carryRaf || _hb._reveal || _hb._pendingReveal) return;
    if (_hb._hiddenTxMap && _hb._hiddenTxMap.size > 0) return;
    _hb._removedTxids.clear();
}

// Mark matching in-flight bricks removed across pending carry, pending reveal,
// and active reveal, filtering reveal arrays once per batch.
function purgeInFlightTxids(_hb, txids) {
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
                var hChanged = updateBlipMetadata(existing, itx);
                if (hChanged) {
                    var sd = dirtyBySeg.get(existingSeg);
                    if (!sd) { sd = new Set(); dirtyBySeg.set(existingSeg, sd); }
                    sd.add(existing.gridX);
                } else if (existingSeg && existingSeg._colBlips) {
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
    if (!deferVirtualX) {
        if (isResync) {
            // Compact away any pre-resync empty void or bloated live flatline.
            _hb.virtualX = targetVirtualX;
            liveSeg._carryEndX = undefined;
            if (!_hb._suppressLiveVisuals && _hb.autoFollow && !_hb._pinnedTxid && _hb.width > 0 && _hb.zoom > 0) {
                _hb.viewOffset = _hb.virtualX - (_hb.width * HEAD_POSITION_FRAC) / _hb.zoom;
            }
        } else if (targetVirtualX > _hb.virtualX) {
            _hb.virtualX = targetVirtualX;
        }
        liveSeg._snapshotEndX = snapshotEndX;
        liveSeg._snapshotTailX = parsedCount > 0 ? (snapshotEndX - 5) : undefined;
        liveSeg._loadFillCount = parsedCount;
    }

    // Auto-fit zoom ONLY on initial load when auto-following and not pinned (never in history mode).
    // Re-arm the load fade veil so dismissing the loading overlay fades cleanly
    // into the already-framed mempool with zero zoomed-in spike flash.
    if (!isResync && !_hb._suppressLiveVisuals) {
        _hb._loadFadeStart = nowSec;
    }
    if (!isResync && !_hb._suppressLiveVisuals && _hb.autoFollow && !_hb._pinnedTxid && _hb.width && flatlineSpan > 10) {
        var fit = (_hb.width * 0.8) / flatlineSpan;
        _hb.zoom = Math.max(_hb.minZoom, Math.min(fit, 1.9));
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
    var softMaxStack = Math.min(maxStack, 160);
    var hardMaxStack = Math.min(maxStack, 185);
    var plannedCols = planOrderedSkylineColumns(parsedTxs, parsedHeights, parsedCount, usableCols, softMaxStack);
    var snapshotBaseSeq = _nextBlipOrderSeq;
    _nextBlipOrderSeq += Math.max(1, parsedCount);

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
            curSeg._maxColHeight = stSeg._maxColHeight;
            curSeg._hasAbsorbing = false;
            curSeg._sortedByX = false;
            curSeg._carryEndX = undefined;
            curSeg._snapshotTailX = parsedCount > 0 ? (finalSnapEndX - 5) : undefined;
            if (_hb.hoveredBlip && (!curSeg._blipsByTxid || !_hb.hoveredBlip.txid || !curSeg._blipsByTxid.has(_hb.hoveredBlip.txid))) {
                _hb.hoveredBlip = null;
            }
            if (deferVirtualX && curSeg.x_end === null) {
                _hb.virtualX = Math.max(finalTargetVirtualX, stageMaxGx + 0.01);
                if (!_hb._suppressLiveVisuals && _hb.autoFollow && !_hb._pinnedTxid && _hb.width > 0 && _hb.zoom > 0) {
                    _hb.viewOffset = _hb.virtualX - (_hb.width * HEAD_POSITION_FRAC) / _hb.zoom;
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
        if (rightSeg._hasAbsorbing) leftSeg._hasAbsorbing = true;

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
                }
            }
        }

        if (_hb._pendingSnapshot && _hb._pendingSnapshot.seg === rightSeg) {
            _hb._pendingSnapshot.seg = leftSeg;
        }
        if (_hb._pendingCarry && _hb._pendingCarry.seg === rightSeg) {
            _hb._pendingCarry.seg = leftSeg;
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

// ── Navigation & connection-state entry points (v2) ──────────────────────

function lookupBlipOnTimeline(_hb, rawTxid) {
    if (!_hb || !rawTxid || !_hb.timeline) return null;
    var needle = String(rawTxid).trim().toLowerCase();
    if (!needle) return null;

    // 1. Exact O(1) lookup in the live segment first.
    var liveSeg = getLiveFlatline(_hb);
    if (liveSeg && liveSeg._blipsByTxid) {
        var exact = liveSeg._blipsByTxid.get(needle);
        if (exact && !exact._removed) return exact;
        if (needle.length < 64) {
            var liveMatch = null;
            liveSeg._blipsByTxid.forEach(function(b, k) {
                if (!liveMatch && !b._removed && k.toLowerCase().indexOf(needle) === 0) {
                    liveMatch = b;
                }
            });
            if (liveMatch) return liveMatch;
        }
    }

    // 2. Fallback scan across all flatline segments (newest first).
    for (var si = _hb.timeline.length - 1; si >= 0; si--) {
        var seg = _hb.timeline[si];
        if (seg.type !== 'flatline') continue;
        if (seg._blipsByTxid && seg._blipsByTxid.has(needle)) {
            var hit = seg._blipsByTxid.get(needle);
            if (hit && !hit._removed) return hit;
        }
        if (!seg.blips) continue;
        for (var bi = 0; bi < seg.blips.length; bi++) {
            var blip = seg.blips[bi];
            if (!blip || blip._removed || !blip.txid) continue;
            var low = blip.txid.toLowerCase();
            if (needle.length >= 64 ? low === needle : low.indexOf(needle) === 0) {
                return blip;
            }
        }
    }
    return null;
}

export function hbV2FocusTx(txid) {
    var _hb = getState();
    if (!_hb || !txid) return false;
    if (_hb._viewMode === 'history' && typeof window.hbV2ExitHistoryMode === 'function') {
        window.hbV2ExitHistoryMode();
    }

    var blip = lookupBlipOnTimeline(_hb, txid);
    if (!blip) {
        if (_hb._historyRaf) {
            _hb._pendingFocusTxid = txid;
            _hb._pinnedTxid = txid;
            return true;
        }
        return false;
    }
    _hb._pendingFocusTxid = null;

    // End any active reveal/intro so the camera doesn't fight the focus target.
    if (_hb._reveal && window._hbEndReveal) {
        window._hbEndReveal();
        blip = lookupBlipOnTimeline(_hb, blip.txid) || blip;
    }
    _hb._intro = null;

    _hb.autoFollow = false;
    _hb.paused = false;
    _hb.zoom = Math.max(_hb.zoom || 1, 4.2);
    _hb.viewOffset = blip.x - ((_hb.width || 800) * 0.5) / _hb.zoom;
    _hb.viewOffsetY = 0;
    _hb.hoveredBlock = null;
    _hb._focusedBlock = null;
    _hb._pinnedTxid = blip.txid;
    _hb._pinnedBlip = blip;
    _hb._searchHighlight = {
        txid: blip.txid,
        blip: blip,
        x: blip.x,
        gridX: blip.gridX,
        start: Date.now() / 1000,
        duration: 5.0
    };
    return true;
}

// Compare two blips in deterministic visual left-to-right (x, stackY, txid) order.
function compareBlipOrder(a, b) {
    var ax = a.x || 0, bx = b.x || 0;
    if (ax !== bx) return ax < bx ? -1 : 1;
    var ay = a.stackY || 0, by = b.stackY || 0;
    if (ay !== by) return ay < by ? -1 : 1;
    var at = a.txid || '', bt = b.txid || '';
    return at < bt ? -1 : (at > bt ? 1 : 0);
}

// Step to the previous (`dir < 0`) or next (`dir > 0`) canvas brick matching
// the active Fee Band / X-Ray spotlight filter in left-to-right timeline order.
// O(N) single-pass with zero array allocations; focuses the target brick via
// `hbV2FocusTx` and returns JSON `{"txid":"...","index":1,"total":2}` or `""`.
export function hbV2StepSpotlight(dir) {
    var _hb = getState();
    if (!_hb || !_hb.timeline) return '';
    var spotBandMask = activeSpotlightBandMask(_hb);
    var spotXray = (typeof _hb._spotlightXray === 'number' && _hb._spotlightXray > 0) ? (_hb._spotlightXray | 0) : 0;
    var spotNextBlock = !!_hb._spotlightNextBlock;
    var nextBlockProj = spotNextBlock ? getNextBlockProjection(_hb) : null;
    if (spotBandMask === 0 && spotXray === 0 && !spotNextBlock) return '';

    var tl = (_hb._viewMode === 'history' && _hb._liveBackup) ? _hb._liveBackup.timeline : _hb.timeline;
    if (!tl || tl.length === 0) return '';

    var curTxid = _hb._spotlightCursorTxid || _hb._pinnedTxid || null;
    var curBlip = curTxid ? lookupBlipOnTimeline(_hb, curTxid) : null;
    if (curBlip && (curBlip._removed || curBlip.fadeStart > 0 || !blipMatchesSpotlight(curBlip, spotBandMask, spotXray, spotNextBlock, nextBlockProj))) {
        curBlip = null;
    }

    var total = 0;
    var minBlip = null;
    var maxBlip = null;
    var nextBlip = null;
    var prevBlip = null;

    for (var si = 0; si < tl.length; si++) {
        var seg = tl[si];
        if (!seg || seg.type !== 'flatline' || !seg.blips || seg.blips.length === 0) continue;
        var blips = seg.blips;
        for (var bi = 0; bi < blips.length; bi++) {
            var b = blips[bi];
            if (!b || b._removed || b.fadeStart > 0 || !b.txid) continue;
            if (!blipMatchesSpotlight(b, spotBandMask, spotXray, spotNextBlock, nextBlockProj)) continue;
            total++;
            if (!minBlip || compareBlipOrder(b, minBlip) < 0) minBlip = b;
            if (!maxBlip || compareBlipOrder(b, maxBlip) > 0) maxBlip = b;
            if (curBlip) {
                var cmp = compareBlipOrder(b, curBlip);
                if (cmp > 0 && (!nextBlip || compareBlipOrder(b, nextBlip) < 0)) {
                    nextBlip = b;
                } else if (cmp < 0 && (!prevBlip || compareBlipOrder(b, prevBlip) > 0)) {
                    prevBlip = b;
                }
            }
        }
    }

    if (total === 0 || !minBlip) return '';
    var stepFwd = !(dir < 0);
    var target;
    if (!curBlip) {
        target = stepFwd ? minBlip : maxBlip;
    } else if (stepFwd) {
        target = nextBlip || minBlip;
    } else {
        target = prevBlip || maxBlip;
    }
    if (!target || !target.txid) return '';

    // Compute exact 1-based visual index of `target` across all matching bricks.
    var beforeCount = 0;
    for (var si2 = 0; si2 < tl.length; si2++) {
        var seg2 = tl[si2];
        if (!seg2 || seg2.type !== 'flatline' || !seg2.blips || seg2.blips.length === 0) continue;
        var blips2 = seg2.blips;
        for (var bi2 = 0; bi2 < blips2.length; bi2++) {
            var b2 = blips2[bi2];
            if (!b2 || b2._removed || b2.fadeStart > 0 || !b2.txid) continue;
            if (!blipMatchesSpotlight(b2, spotBandMask, spotXray, spotNextBlock, nextBlockProj)) continue;
            if (compareBlipOrder(b2, target) < 0) beforeCount++;
        }
    }

    _hb._spotlightCursorTxid = target.txid;
    hbV2FocusTx(target.txid);
    return JSON.stringify({ txid: target.txid, index: beforeCount + 1, total: total });
}

export function hbV2SetPinnedTx(txidOrNull) {
    var _hb = getState();
    if (!_hb) return;
    _hb._pinnedTxid = txidOrNull || null;
    if (!_hb._pinnedTxid) {
        _hb._pinnedBlip = null;
        _hb._pendingFocusTxid = null;
        _hb._pinnedLineage = null;
        return;
    }
    _hb._pinnedBlip = lookupBlipOnTimeline(_hb, _hb._pinnedTxid);
    if (_hb._pinnedLineage && _hb._pinnedLineage.pinned !== _hb._pinnedTxid) {
        _hb._pinnedLineage = null;
    }
}

export function hbV2SetPinnedLineage(jsonOrNull) {
    var _hb = getState();
    if (!_hb) return;
    if (!jsonOrNull) {
        _hb._pinnedLineage = null;
        return;
    }
    try {
        var data = typeof jsonOrNull === 'string' ? JSON.parse(jsonOrNull) : jsonOrNull;
        if (!data || !data.pinned) {
            _hb._pinnedLineage = null;
            return;
        }
        var pinned = String(data.pinned);
        var ancSet = new Set(Array.isArray(data.ancestors) ? data.ancestors : []);
        var descSet = new Set(Array.isArray(data.descendants) ? data.descendants : []);
        var edges = Array.isArray(data.edges) ? data.edges : [];
        var directParents = new Set(Array.isArray(data.parents) ? data.parents : []);
        var directChildren = new Set(Array.isArray(data.children) ? data.children : []);
        // Fall back to deriving direct parents/children from edges if omitted
        for (var ei = 0; ei < edges.length; ei++) {
            var e = edges[ei];
            if (!Array.isArray(e) || e.length < 2) continue;
            if (e[1] === pinned) directParents.add(e[0]);
            if (e[0] === pinned) directChildren.add(e[1]);
        }

        // Compute signed hop depths from pinned via BFS over the DAG edges:
        // negative for ancestors (-1 = direct parent), positive for descendants (+1 = direct child).
        var parentsOf = new Map();
        var childrenOf = new Map();
        for (var k = 0; k < edges.length; k++) {
            var ed = edges[k];
            if (!Array.isArray(ed) || ed.length < 2) continue;
            var p = ed[0], c = ed[1];
            if (!parentsOf.has(c)) parentsOf.set(c, []);
            parentsOf.get(c).push(p);
            if (!childrenOf.has(p)) childrenOf.set(p, []);
            childrenOf.get(p).push(c);
        }
        var hopDepth = new Map();
        hopDepth.set(pinned, 0);
        // Upstream BFS (ancestors -> negative hops)
        var upQ = [pinned];
        for (var ui = 0; ui < upQ.length; ui++) {
            var cur = upQ[ui];
            var curD = hopDepth.get(cur);
            var ps = parentsOf.get(cur);
            if (!ps) continue;
            for (var pi = 0; pi < ps.length; pi++) {
                var par = ps[pi];
                if (!hopDepth.has(par)) {
                    hopDepth.set(par, curD - 1);
                    upQ.push(par);
                }
            }
        }
        // Downstream BFS (descendants -> positive hops)
        var dnQ = [pinned];
        for (var di = 0; di < dnQ.length; di++) {
            var cur2 = dnQ[di];
            var curD2 = hopDepth.get(cur2);
            var cs = childrenOf.get(cur2);
            if (!cs) continue;
            for (var ci = 0; ci < cs.length; ci++) {
                var ch = cs[ci];
                if (!hopDepth.has(ch)) {
                    hopDepth.set(ch, curD2 + 1);
                    dnQ.push(ch);
                }
            }
        }

        var directOnly = !!data.directOnly;
        var family = new Set([pinned]);
        if (directOnly) {
            directParents.forEach(function(txid) { family.add(txid); });
            directChildren.forEach(function(txid) { family.add(txid); });
        } else {
            ancSet.forEach(function(txid) { family.add(txid); });
            descSet.forEach(function(txid) { family.add(txid); });
            directParents.forEach(function(txid) { family.add(txid); });
            directChildren.forEach(function(txid) { family.add(txid); });
        }

        _hb._pinnedLineage = {
            pinned: pinned,
            ancestors: ancSet,
            descendants: descSet,
            directParents: directParents,
            directChildren: directChildren,
            hopDepth: hopDepth,
            family: family,
            edges: edges,
            directOnly: directOnly,
            hasRelatives: ancSet.size > 0 || descSet.size > 0 || directParents.size > 0 || directChildren.size > 0
        };
    } catch (_) {
        _hb._pinnedLineage = null;
    }
}

export function hbV2FocusBlockHeight(height) {
    var _hb = getState();
    if (!_hb || !_hb.timeline || height == null || height < 0) return false;
    var target = null;
    for (var i = _hb.timeline.length - 1; i >= 0; i--) {
        var seg = _hb.timeline[i];
        if (seg.type === 'block' && seg.height === height) {
            target = seg;
            break;
        }
    }
    if (!target) return false;

    if (_hb._reveal && window._hbEndReveal) window._hbEndReveal();
    _hb._intro = null;
    _hb.autoFollow = false;
    _hb.zoom = Math.max(_hb.zoom || 1, 1.5);
    var mid = (target.x_start + target.x_end) / 2;
    _hb.viewOffset = mid - ((_hb.width || 800) * 0.5) / _hb.zoom;
    _hb.viewOffsetY = 0;
    _hb.hoveredBlock = target;
    _hb._focusedBlock = target;
    return true;
}

export function hbV2FocusPendingSlot(hash) {
    var _hb = getState();
    if (!_hb) return false;
    if (_hb._viewMode === 'history' && typeof window.hbV2ExitHistoryMode === 'function') {
        window.hbV2ExitHistoryMode();
    }
    if (!_hb.timeline) return false;
    var target = null;
    for (var i = _hb.timeline.length - 1; i >= 0; i--) {
        var seg = _hb.timeline[i];
        if (seg.type === 'pending_block' && (!hash || seg.hash === hash)) {
            target = seg;
            break;
        }
    }
    if (!target) return false;

    if (_hb._reveal && window._hbEndReveal) window._hbEndReveal();
    _hb._intro = null;
    _hb.autoFollow = false;
    _hb.zoom = Math.max(_hb.zoom || 1, 1.5);
    var mid = (target.x_start + target.x_end) / 2;
    _hb.viewOffset = mid - ((_hb.width || 800) * 0.5) / _hb.zoom;
    _hb.viewOffsetY = 0;
    _hb.hoveredBlock = null;
    _hb._focusedBlock = null;
    _hb.hoveredPendingBlock = target;
    return true;
}

export function hbV2IsPendingSlotOffscreen(hash) {
    var _hb = getState();
    if (!_hb || !_hb.timeline || _hb._viewMode === 'history') return false;
    var viewLeft = _hb.viewOffset;
    var viewRight = viewLeft + (_hb.width || 800) / Math.max(_hb.zoom || 1, 0.01);
    for (var i = _hb.timeline.length - 1; i >= 0; i--) {
        var seg = _hb.timeline[i];
        if (seg.type === 'pending_block' && (!hash || seg.hash === hash)) {
            return seg.x_end < viewLeft || seg.x_start > viewRight;
        }
    }
    return false;
}

export function hbV2SetConnectionState(state) {
    var _hb = getState();
    if (!_hb) return;
    var next = state || 'live';
    _hb._v2ConnState = next;
    if (next === 'disconnected') {
        if (!_hb._sseDisconnected) {
            _hb._sseDisconnected = true;
            _hb._sseDisconnectedSince = Date.now() / 1000;
        }
    } else {
        _hb._sseDisconnected = false;
        _hb._sseDisconnectedSince = 0;
    }
}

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
function applyExactHarvest(r, blockSet) {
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
        var dropStamp = nowSec;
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
                    var stepSec = (prevTop.timestamp - nowSec) >= 0.30 ? 0.025 : 0.065;
                    var minNextTs = prevTop.timestamp + stepSec;
                    var maxCascadeTs = nowSec + 0.50;
                    if (blip.timestamp < minNextTs) {
                        blip.timestamp = Math.min(minNextTs, maxCascadeTs);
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

// ── Whale Watch Feed ──────────────────────────────────
var MAX_WHALE_ENTRIES = 100;

// Track seen txids to prevent duplicates when history replays + live arrives
window._seenNotableTxids = window._seenNotableTxids || new Set();

// One feed cell. The text is assigned as text and is never parsed as markup.
//
// This matters because `op_return_text` is bytes chosen by whoever broadcast
// the transaction: anyone willing to pay a fee decides what goes in it, and
// `notable.rs::extract_readable_text` admits anything 70% printable, which
// `<img src=x onerror=...>` satisfies comfortably. Building the row by string
// concatenation therefore turned a few hundred sats into script execution in
// every visitor's browser. The row is assembled from nodes so there is no
// markup for a payload to be part of.
function _feedSpan(className, text, title) {
    var el = document.createElement('span');
    el.className = className;
    el.textContent = text;
    if (title) el.title = title;
    return el;
}

// Build the feed row's cells and styling from a tx object.
// Accepts live booleans, persisted notable_type string, or CompactTx flags bitmask.
function _buildNotableRow(tx) {
    var flags = notableFlags(tx);
    var isWhale = flags.whale, isFeeOutlier = flags.feeOutlier,
        isConsolidation = flags.consolidation, isFanOut = flags.fanOut,
        isLargeInscription = flags.largeInscription,
        isOpReturnMsg = flags.opReturnMsg,
        isDormantCoin = flags.dormantCoin, isNonStandard = flags.nonStandard,
        isQuantumSafe = flags.quantumSafe, isTapscriptVm = flags.tapscriptVm;

    var btcVal = (tx.value || 0) / 100000000;
    var feeRate = tx.fee != null && tx.vsize ? formatFeeRate(tx.fee / tx.vsize) : '?';
    var timestamp = tx.first_seen || tx.timestamp || Math.floor(Date.now() / 1000);
    var time = new Date(timestamp * 1000).toLocaleTimeString('en-US', { hour: '2-digit', minute: '2-digit', second: '2-digit' });
    var txidShort = tx.txid ? tx.txid.substring(0, 12) + '...' : '?';
    var usdVal = Math.round(tx.value_usd || 0);
    var usdStr = usdVal > 0 ? '$' + usdVal.toLocaleString() : fmtBtc(btcVal) + ' BTC';
    var isConfirmed = !!tx.confirmed_height;
    var statusNode = isConfirmed
        ? _feedSpan('text-white/40 text-[10px] shrink-0', '\u2713', 'Confirmed')
        : null;

    var isNovelScript = flags.novelScript;
    var labelNodes, feedType;
    if (isQuantumSafe) {
        feedType = 'quantum_safe';
        labelNodes = isNovelScript
            ? [
                _feedSpan('px-1.5 py-0.5 rounded text-[10px] font-bold bg-safe-tint/10 text-safe-text border border-safe-tint/25 shrink-0', 'NEW SCRIPT', 'Rare or first-seen structural script template'),
                _feedSpan('text-info-text font-bold shrink-0', 'PQ SCRIPT'),
                _feedSpan('font-mono tabular-nums text-white/60 shrink-0', fmtBtc(btcVal) + ' BTC')
            ]
            : [
                _feedSpan('text-info-text font-bold shrink-0', 'PQ SCRIPT'),
                _feedSpan('font-mono tabular-nums text-white/60 shrink-0', fmtBtc(btcVal) + ' BTC')
            ];
    } else if (isTapscriptVm) {
        feedType = 'tapscript_vm';
        labelNodes = isNovelScript
            ? [
                _feedSpan('px-1.5 py-0.5 rounded text-[10px] font-bold bg-safe-tint/10 text-safe-text border border-safe-tint/25 shrink-0', 'NEW SCRIPT', 'Rare or first-seen structural script template'),
                _feedSpan('text-info-text font-bold shrink-0', 'BITVM / TAPSCRIPT'),
                _feedSpan('font-mono tabular-nums text-white/60 shrink-0', fmtBtc(btcVal) + ' BTC')
            ]
            : [
                _feedSpan('text-info-text font-bold shrink-0', 'BITVM / TAPSCRIPT'),
                _feedSpan('font-mono tabular-nums text-white/60 shrink-0', fmtBtc(btcVal) + ' BTC')
            ];
    } else if (isDormantCoin) {
        feedType = 'dormant_coin';
        labelNodes = [
            _feedSpan('text-caution-text font-bold shrink-0', 'DORMANT'),
            _feedSpan('font-mono tabular-nums text-caution-text shrink-0', fmtBtc(btcVal) + ' BTC')
        ];
    } else if (isNonStandard) {
        feedType = 'non_standard';
        labelNodes = [
            _feedSpan('text-alert-text font-bold shrink-0', 'NON-STD'),
            _feedSpan('font-mono tabular-nums text-white/60 shrink-0', fmtBtc(btcVal) + ' BTC')
        ];
    } else if (isWhale) {
        feedType = 'whale';
        labelNodes = [
            _feedSpan('text-[#f7931a] font-bold shrink-0', 'WHALE'),
            _feedSpan('font-mono tabular-nums text-[#f4a949] shrink-0', usdStr)
        ];
    } else if (isLargeInscription) {
        feedType = 'inscription';
        labelNodes = [
            _feedSpan('text-white/80 font-bold shrink-0', 'INSCRIPTION'),
            _feedSpan('font-mono tabular-nums text-white/50 shrink-0', fmtBtc(btcVal) + ' BTC')
        ];
    } else if (isConsolidation) {
        feedType = 'consolidation';
        var ioC = (tx.input_count || '?') + '->' + (tx.output_count || '?');
        labelNodes = [
            _feedSpan('text-white/80 font-bold shrink-0', 'CONSOL'),
            _feedSpan('font-mono tabular-nums text-white/50 shrink-0', ioC)
        ];
    } else if (isFanOut) {
        feedType = 'fan_out';
        var ioF = (tx.input_count || '?') + '->' + (tx.output_count || '?');
        labelNodes = [
            _feedSpan('text-info-text font-bold shrink-0', 'FAN-OUT'),
            _feedSpan('font-mono tabular-nums text-white/50 shrink-0', ioF)
        ];
    } else if (isFeeOutlier) {
        feedType = 'fee';
        labelNodes = [
            _feedSpan('text-alert-text font-bold shrink-0', 'FEE'),
            _feedSpan('font-mono tabular-nums text-white/50 shrink-0', feeRate + ' sat/vB')
        ];
    } else if (isOpReturnMsg) {
        feedType = 'op_return';
        // The only branch carrying bytes an outsider chose. The full message is
        // the title and the first 30 characters are the visible text; both are
        // set as text, so neither can introduce markup.
        var fullMsg = tx.op_return_text || '';
        labelNodes = [
            _feedSpan('text-caution-text font-bold shrink-0', 'MSG'),
            _feedSpan('text-white/75 min-w-0 truncate flex-1 sm:flex-none sm:max-w-[240px]',
                      fullMsg.substring(0, 30), fullMsg)
        ];
    } else {
        feedType = 'other';
        labelNodes = [_feedSpan('text-white/50 font-bold shrink-0', 'NOTABLE')];
    }

    return {
        labelNodes: labelNodes,
        feedType: feedType,
        txidShort: txidShort,
        time: time,
        statusNode: statusNode
    };
}

window._notableFeed = function(tx, opts) {
    var panel = document.getElementById('whale-feed-panel');
    var list = document.getElementById('whale-feed-list');
    if (!panel || !list) return;

    var txid = tx.txid || '';
    if (!txid) return;

    // Dedup: skip if we've already rendered this txid
    if (window._seenNotableTxids.has(txid)) return;
    window._seenNotableTxids.add(txid);

    // Show panel on first notable tx
    panel.classList.remove('hidden');

    // Remove placeholder (use explicit attribute, not fragile .italic class)
    var placeholder = list.querySelector('[data-placeholder]');
    if (placeholder) placeholder.remove();

    var built = _buildNotableRow(tx);

    var row = document.createElement('div');
    var appendMode = opts && opts.append;
    row.className = 'flex items-center gap-2 sm:gap-3 px-3 sm:px-4 py-2 border-b border-white/5 text-[11px] sm:text-xs min-w-0'
        + (appendMode ? '' : ' opacity-0');
    if (!appendMode) row.style.animation = 'fadeinone 0.5s ease forwards';
    row.dataset.type = built.feedType;
    row.dataset.txid = txid;

    for (var i = 0; i < built.labelNodes.length; i++) {
        row.appendChild(built.labelNodes[i]);
    }
    if (built.statusNode) row.appendChild(built.statusNode);

    // `txid` reaches the DOM through dataset rather than an attribute written
    // into a markup string, so a txid that is not the hex we expect cannot
    // break out of the attribute.
    var txSpan = _feedSpan(
        'font-mono text-white/30 hover:text-[#f7931a] transition-colors cursor-pointer',
        built.txidShort);
    txSpan.dataset.txidLink = txid;
    row.appendChild(txSpan);

    row.appendChild(_feedSpan('font-mono tabular-nums text-white/20 ml-auto shrink-0', built.time));

    // Click txid to open live PinnedTxPanel (or fallback detail modal)
    if (txSpan) {
        txSpan.addEventListener('click', function() {
            if (typeof window.__hbSelectTx === 'function') {
                window.__hbSelectTx(txid);
            } else if (window.showTxDetail) {
                window.showTxDetail(txid, {
                    fee: tx.fee != null ? tx.fee : null,
                    vsize: tx.vsize != null ? tx.vsize : null,
                    feeRate: tx.fee != null && tx.vsize ? tx.fee / tx.vsize : null,
                    value: tx.value != null ? tx.value : null,
                    firstSeen: tx.first_seen || tx.timestamp || null
                });
            }
        });
    }

    // Append mode for history (preserve chronological order),
    // prepend mode for live (newest first)
    if (appendMode) {
        list.appendChild(row);
    } else {
        list.insertBefore(row, list.firstChild);
    }

    // Cap entries
    while (list.children.length > MAX_WHALE_ENTRIES) {
        var removed = /** @type {HTMLElement} */ (list.lastChild);
        if (removed && removed.dataset && removed.dataset.txid) {
            window._seenNotableTxids.delete(removed.dataset.txid);
        }
        list.removeChild(removed);
    }

    // Apply active filter to new row
    var activeFilter = window._notableFilter || 'all';
    if (activeFilter !== 'all' && row.dataset.type !== activeFilter) {
        row.style.display = 'none';
    }
};

// Filter notable feed by type
window._notableFilter = 'all';
// Color map per filter type (matches blip colors)
var _filterColors = {
    'all': '255,255,255',
    'whale': '247,147,26',
    'dormant_coin': '229,184,59',
    'non_standard': '217,99,99',
    'quantum_safe': '59,150,200',
    'tapscript_vm': '155,109,224',
    'inscription': '209,107,156',
    'consolidation': '120,143,212',
    'fan_out': '91,160,207',
    'fee': '217,99,99',
    'op_return': '232,100,58'
};

window._filterNotable = function(filter) {
    window._notableFilter = filter;
    var list = document.getElementById('whale-feed-list');
    if (!list) return;

    // Update button styles: active uses type-colored background at 20% opacity
    var btns = document.querySelectorAll('[id^="whale-filter-"]');
    for (var bi = 0; bi < btns.length; bi++) {
        var btnEl = /** @type {HTMLElement} */ (btns[bi]);
        var btnFilter = btnEl.id.replace('whale-filter-', '');
        var rgb = _filterColors[btnFilter] || '255,255,255';
        if (btnFilter === filter) {
            btnEl.style.background = 'rgba(' + rgb + ',0.2)';
            btnEl.style.borderColor = 'rgba(' + rgb + ',0.5)';
            btnEl.style.opacity = '1';
        } else {
            btnEl.style.background = 'transparent';
            btnEl.style.borderColor = 'rgba(255,255,255,0.08)';
            btnEl.style.opacity = '0.7';
        }
    }

    // Show/hide rows
    var rows = /** @type {HTMLCollectionOf<HTMLElement>} */ (list.children);
    for (var i = 0; i < rows.length; i++) {
        var rowType = rows[i].dataset.type;
        if (!rowType) continue;
        rows[i].style.display = (filter === 'all' || rowType === filter) ? '' : 'none';
    }
};
