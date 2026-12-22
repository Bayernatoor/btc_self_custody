// heartbeat-timeline.js: PQRST waveform generation, color computation, grid drawing,
// and timeline segment construction for the Block Heartbeat engine.

import { getState, COLORS, GRID_COLOR, POINT_WIDTH, MAX_FLATLINE_WIDTH } from './heartbeat-state.js';
import { blipMatchesBlockMask } from './heartbeat-projection.js';

// ── Exact inter-block interval helper ──────────────────────
// Preserves 0s and negative MTP header deltas; returns null when unknown/missing.
export function resolveInterBlockSeconds(block) {
    if (!block || typeof block !== 'object') return null;
    var v = block.inter_block_seconds;
    return (typeof v === 'number' && isFinite(v)) ? v : null;
}

// ── PQRST waveform generation ──────────────────────────────
// Converts block data into an array of y-offset points (from baseline).
// Negative y = upward on canvas (screen coords).
export function generatePQRST(block) {
    var points = [];
    var txCount = block.tx_count || 1;
    var fees = block.total_fees || 0;
    var rawInter = resolveInterBlockSeconds(block);
    var waitNorm = rawInter === null ? 0 : Math.min(Math.max(0, rawInter) / 1800, 1.0); // 30 min cap
    var weight = block.weight || 0;

    // Normalize inputs (0-1 range)
    var txNorm = Math.min(txCount / 6000, 1.0);
    var fullNorm = Math.min(weight / 4000000, 1.0);

    // Fee normalization: shifted log scale so typical fee range (5M-50M sats)
    // spans the middle of the visual range. log10(5M)=6.7, log10(50M)=7.7
    // Subtract 5.5 to make low fees small and high fees tall:
    //   1M sats → 0.17, 5M → 0.40, 20M → 0.63, 50M → 0.73, 200M → 0.90, 1B → 1.0
    var feeNorm = fees > 0 ? Math.min(Math.max((Math.log10(fees) - 5.5) / 3.5, 0.05), 1.0) : 0;

    // Waveform amplitudes (pixels)
    var pAmp   = 6 + txNorm * 28;                               // P wave: 6-34px
    var qDepth = rawInter === null ? 4 : (8 + waitNorm * 60);   // Q dip: 4px unknown, 8-68px measured
    var rHeight = 20 + feeNorm * 280;                           // R spike: 20-300px
    var sDepth = rHeight * 0.45;                                // S dip: 45% of R
    var size = block.size || 0;
    // Normal full blocks (<= 2.2 MB raw bytes) stay strictly in 4-34px based on
    // whole-block weight; witness-heavy mega-blocks (> 2.2 MB up to 4.0 MB, like
    // #836,964 at 3.99 MB) swell the T-wave up to 78px so they stand out visually
    // without distorting any normal block's proportions.
    var megaSizeBoost = size > 2200000
        ? Math.min((size - 2200000) / 1800000, 1.0) * 44
        : 0;
    var tAmp   = 4 + fullNorm * 30 + megaSizeBoost;             // T wave: 4-34px normal, up to 78px mega-block

    // Baseline flat lead-in (2-4 points)
    points.push(0, 0, 0);

    // P wave (small upward bump)
    var pSteps = 8;
    for (var i = 0; i <= pSteps; i++) {
        var t = i / pSteps;
        points.push(-pAmp * Math.sin(t * Math.PI));
    }

    // Brief return to baseline
    points.push(0, 0);

    // Q dip (downward)
    var qSteps = 4;
    for (var i = 1; i <= qSteps; i++) {
        points.push(qDepth * (i / qSteps));
    }

    // R spike (sharp upward)
    var rSteps = 6;
    for (var i = 0; i <= rSteps; i++) {
        var t = i / rSteps;
        // Q bottom to R top
        var val = qDepth - (qDepth + rHeight) * t;
        points.push(val);
    }

    // S dip (sharp downward from R peak)
    var sSteps = 5;
    for (var i = 1; i <= sSteps; i++) {
        var t = i / sSteps;
        points.push(-rHeight + (rHeight + sDepth) * t);
    }

    // Return from S to baseline
    var retSteps = 4;
    for (var i = 1; i <= retSteps; i++) {
        var t = i / retSteps;
        points.push(sDepth * (1 - t));
    }

    // Brief baseline
    points.push(0, 0);

    // T wave (gentle upward bump)
    var tSteps = 10;
    for (var i = 0; i <= tSteps; i++) {
        var t = i / tSteps;
        points.push(-tAmp * Math.sin(t * Math.PI));
    }

    // Trailing baseline
    points.push(0, 0, 0, 0);

    return points;
}

// ── Progressive 7-stop wait color ramp ─────────────────────
// Continuous RGB interpolation across unmistakable milestones so 30m, 45m, 60m,
// and 90m+ droughts remain visually distinct.
var WAIT_COLOR_STOPS = [
    { sec: 300,  hex: '#34b37a', rgb: [52, 179, 122] },   // 0-5m: viridian
    { sec: 600,  hex: '#7ec259', rgb: [126, 194, 89] },   // 10m:  moss green
    { sec: 1200, hex: '#e5b83b', rgb: [229, 184, 59] },   // 20m:  warm gold
    { sec: 1800, hex: '#f7931a', rgb: [247, 147, 26] },   // 30m:  bitcoin orange
    { sec: 2700, hex: '#e8643a', rgb: [232, 100, 58] },   // 45m:  vermilion
    { sec: 3600, hex: '#d94f6b', rgb: [217, 79, 107] },   // 60m:  crimson-rose
    { sec: 5400, hex: '#9b6de0', rgb: [155, 109, 224] }   // 90m+: amethyst
];

function rgbToHex(r, g, b) {
    var cr = Math.max(0, Math.min(255, Math.round(r)));
    var cg = Math.max(0, Math.min(255, Math.round(g)));
    var cb = Math.max(0, Math.min(255, Math.round(b)));
    return '#'
        + (cr < 16 ? '0' : '') + cr.toString(16)
        + (cg < 16 ? '0' : '') + cg.toString(16)
        + (cb < 16 ? '0' : '') + cb.toString(16);
}

// Continuous 7-stop wait color ramp returning a 7-char #rrggbb hex string.
export function waitColor(waitSec) {
    if (waitSec == null || !isFinite(waitSec) || waitSec <= WAIT_COLOR_STOPS[0].sec) {
        return WAIT_COLOR_STOPS[0].hex;
    }
    var last = WAIT_COLOR_STOPS[WAIT_COLOR_STOPS.length - 1];
    if (waitSec >= last.sec) {
        return last.hex;
    }
    for (var i = 1; i < WAIT_COLOR_STOPS.length; i++) {
        var hi = WAIT_COLOR_STOPS[i];
        if (waitSec <= hi.sec) {
            var lo = WAIT_COLOR_STOPS[i - 1];
            var t = (waitSec - lo.sec) / (hi.sec - lo.sec);
            return rgbToHex(
                lo.rgb[0] + (hi.rgb[0] - lo.rgb[0]) * t,
                lo.rgb[1] + (hi.rgb[1] - lo.rgb[1]) * t,
                lo.rgb[2] + (hi.rgb[2] - lo.rgb[2]) * t
            );
        }
    }
    return last.hex;
}

// Horizontal linear gradient stepping smoothly through every wait milestone
// from 0s (#34b37a) up to waitSec (waitColor(waitSec)). Falls back to a solid
// hex color if the span is narrow or createLinearGradient is unavailable.
export function buildFlatlineGradient(ctx, x1, x2, waitSec) {
    var w = (typeof waitSec === 'number' && isFinite(waitSec)) ? Math.max(0, waitSec) : 0;
    var endColor = waitColor(w);
    if (!ctx || typeof ctx.createLinearGradient !== 'function'
        || !isFinite(x1) || !isFinite(x2) || (x2 - x1) < 4
        || w <= WAIT_COLOR_STOPS[0].sec) {
        return endColor;
    }
    var grad = ctx.createLinearGradient(x1, 0, x2, 0);
    grad.addColorStop(0, WAIT_COLOR_STOPS[0].hex);
    for (var i = 0; i < WAIT_COLOR_STOPS.length; i++) {
        var stopSec = WAIT_COLOR_STOPS[i].sec;
        if (stopSec > 0 && stopSec < w) {
            var pos = Math.max(0.001, Math.min(0.999, stopSec / w));
            grad.addColorStop(pos, WAIT_COLOR_STOPS[i].hex);
        }
    }
    grad.addColorStop(1, endColor);
    return grad;
}

// ── Color computation ──────────────────────────────────────
// Time alone freely drives the full 0m -> 90m+ ramp; high fees (>= 30 sat/vB)
// add a modest stress boost (up to +600s at 150+ sat/vB).
export function computeColor(elapsedSec, feeRate, mempoolMB) {
    var baseSec = (typeof elapsedSec === 'number' && isFinite(elapsedSec))
        ? Math.max(0, elapsedSec) : 0;
    var fee = (typeof feeRate === 'number' && isFinite(feeRate)) ? feeRate : 0;
    var feeBoostSec = fee >= 30 ? Math.min(600, ((fee - 30) / 120) * 600) : 0;
    return waitColor(baseSec + feeBoostSec);
}

export function lerp(a, b, t) { return a + (b - a) * t; }

export function hexToRgb(hex) {
    if (!hex || typeof hex !== 'string') return [0, 150, 255]; // fallback: blue
    if (hex.charAt(0) === '#') {
        var r = parseInt(hex.slice(1, 3), 16);
        var g = parseInt(hex.slice(3, 5), 16);
        var b = parseInt(hex.slice(5, 7), 16);
        if (isFinite(r) && isFinite(g) && isFinite(b)) return [r, g, b];
    }
    var m = hex.match(/(\d+)\D+(\d+)\D+(\d+)/);
    if (m) return [parseInt(m[1], 10), parseInt(m[2], 10), parseInt(m[3], 10)];
    return [59, 150, 200];
}

export function lerpColor(a, b, t) {
    var ar = hexToRgb(a || '#3b96c8'), br = hexToRgb(b || '#3b96c8');
    return rgbToHex(
        ar[0] + (br[0] - ar[0]) * t,
        ar[1] + (br[1] - ar[1]) * t,
        ar[2] + (br[2] - ar[2]) * t
    );
}

// Neutral slate color prefix for bricks whose fee metadata is still pending
export var PENDING_FEE_COLOR = 'rgba(100, 116, 139, ';

// Neutral slate hex for blocks and flatlines whose inter-block interval is unknown
export var UNKNOWN_INTERVAL_COLOR = '#64748b';

// Fixed 8-band + pending fee rate to RGBA color prefix (close with opacity + ')')
export function feeRateColor(feeRate) {
    if (feeRate == null || !isFinite(feeRate)) return PENDING_FEE_COLOR;
    if (feeRate < 1)   return 'rgba(40, 100, 168, ';  // #2864a8 deep cobalt (< 1 sat/vB)
    if (feeRate < 2)   return 'rgba(59, 150, 200, ';  // #3b96c8 cerulean (1-2 sat/vB)
    if (feeRate < 5)   return 'rgba(52, 179, 122, ';  // #34b37a viridian (2-5 sat/vB)
    if (feeRate < 15)  return 'rgba(229, 184, 59, ';  // #e5b83b warm gold (5-15 sat/vB)
    if (feeRate < 50)  return 'rgba(247, 147, 26, ';  // #f7931a bitcoin orange (15-50 sat/vB)
    if (feeRate < 100) return 'rgba(232, 100, 58, ';  // #e8643a vermilion (50-100 sat/vB)
    if (feeRate < 300) return 'rgba(217, 79, 107, ';  // #d94f6b crimson-rose (100-300 sat/vB)
    return 'rgba(155, 109, 224, ';                    // #9b6de0 amethyst (300+ sat/vB)
}

// Fixed 8-band + pending fee rate index (0..=8), matching Rust's
// `heartbeat_sync::fee_band_index` so legend spotlighting agrees 1:1.
export function feeBandIndex(feeRate, feePending) {
    if (feePending || feeRate == null || !isFinite(feeRate)) return 0;
    if (feeRate < 1)   return 1;
    if (feeRate < 2)   return 2;
    if (feeRate < 5)   return 3;
    if (feeRate < 15)  return 4;
    if (feeRate < 50)  return 5;
    if (feeRate < 100) return 6;
    if (feeRate < 300) return 7;
    return 8;
}

// TxFlags bit positions matching `src/stats/heartbeat_sync.rs::TxFlags` 1:1.
var TX_WHALE            = 1 << 0;
var TX_FEE_OUTLIER      = 1 << 1;
var TX_CONSOLIDATION    = 1 << 2;
var TX_FAN_OUT          = 1 << 3;
var TX_LARGE_INSCR      = 1 << 4;
var TX_OP_RETURN_MSG    = 1 << 6;
export var TX_DORMANT_COIN  = 1 << 20;
export var TX_NON_STANDARD  = 1 << 21;
export var TX_QUANTUM_SAFE  = 1 << 22;
export var TX_TAPSCRIPT_VM  = 1 << 26;
export var TX_NOVEL_SCRIPT  = 1 << 27;
var TX_NOTABLE_MASK = TX_WHALE | TX_FEE_OUTLIER | TX_CONSOLIDATION | TX_FAN_OUT | TX_LARGE_INSCR | TX_OP_RETURN_MSG | TX_DORMANT_COIN | TX_NON_STANDARD | TX_QUANTUM_SAFE | TX_TAPSCRIPT_VM; // bits 0..=4 + 6 + 20..=22 + 26 (excludes retired bit 5)
var TX_RBF          = 1 << 7;
var TX_SEGWIT       = 1 << 8;
var TX_META_KNOWN   = 1 << 9;
var TX_TAPROOT      = 1 << 11;
var TX_P2A          = 1 << 12;
var TX_V3_TRUC      = 1 << 13;
var TX_OP_RETURN    = 1 << 14;
var TX_RUNES        = 1 << 15;
var TX_INSCRIPTION  = 1 << 16;
var TX_MULTISIG     = 1 << 17;
export var TX_PACKAGE       = 1 << 18;
export var TX_PACKAGE_1P1C  = 1 << 19;
export var TX_PACKAGE_CPFP  = 1 << 23;
export var TX_PACKAGE_CHAIN = 1 << 24;
export var TX_COINJOIN      = 1 << 25;

// Contextual Notables sub-filter bits (16..=25), OR'd among themselves and
// AND'd with top-level X-Ray pills, matching `heartbeat_sync.rs` 1:1.
export var XRAY_NOTABLE_BIT_PQ          = 1 << 16;
export var XRAY_NOTABLE_BIT_TAPSCRIPT   = 1 << 17;
export var XRAY_NOTABLE_BIT_NOVEL       = 1 << 18;
export var XRAY_NOTABLE_BIT_WHALE       = 1 << 19;
export var XRAY_NOTABLE_BIT_DORMANT     = 1 << 20;
export var XRAY_NOTABLE_BIT_FEE_OUTLIER = 1 << 21;
export var XRAY_NOTABLE_BIT_CONSOL      = 1 << 22;
export var XRAY_NOTABLE_BIT_FAN_OUT     = 1 << 23;
export var XRAY_NOTABLE_BIT_OP_RET_MSG  = 1 << 24;
export var XRAY_NOTABLE_BIT_LARGE_INSCR = 1 << 25;
export var XRAY_NOTABLE_SUB_BITS =
    XRAY_NOTABLE_BIT_PQ | XRAY_NOTABLE_BIT_TAPSCRIPT | XRAY_NOTABLE_BIT_NOVEL |
    XRAY_NOTABLE_BIT_WHALE | XRAY_NOTABLE_BIT_DORMANT | XRAY_NOTABLE_BIT_FEE_OUTLIER |
    XRAY_NOTABLE_BIT_CONSOL | XRAY_NOTABLE_BIT_FAN_OUT | XRAY_NOTABLE_BIT_OP_RET_MSG |
    XRAY_NOTABLE_BIT_LARGE_INSCR;

function txNotableSubMask(f) {
    if (!(f & TX_NOTABLE_MASK)) return 0;
    var m = 0;
    if (f & TX_QUANTUM_SAFE) m |= XRAY_NOTABLE_BIT_PQ;
    if (f & TX_TAPSCRIPT_VM) m |= XRAY_NOTABLE_BIT_TAPSCRIPT;
    if (f & TX_NOVEL_SCRIPT) m |= XRAY_NOTABLE_BIT_NOVEL;
    if (f & TX_WHALE) m |= XRAY_NOTABLE_BIT_WHALE;
    if (f & TX_DORMANT_COIN) m |= XRAY_NOTABLE_BIT_DORMANT;
    if (f & TX_FEE_OUTLIER) m |= XRAY_NOTABLE_BIT_FEE_OUTLIER;
    if (f & TX_CONSOLIDATION) m |= XRAY_NOTABLE_BIT_CONSOL;
    if (f & TX_FAN_OUT) m |= XRAY_NOTABLE_BIT_FAN_OUT;
    if (f & TX_OP_RETURN_MSG) m |= XRAY_NOTABLE_BIT_OP_RET_MSG;
    if (f & TX_LARGE_INSCR) m |= XRAY_NOTABLE_BIT_LARGE_INSCR;
    return m;
}

// Map raw TxFlags bits into the 26-bit X-Ray filter bitmask (bits 0..=12 top
// pills + bits 13..=15 contextual Packages sub-filters + bits 16..=25
// contextual Notables sub-filters), matching `txMatchesXRayMask` 1:1 so column
// LOD summaries index the exact same space as `_hb._spotlightXray`.
export function txXRayPillMask(flags) {
    var f = flags || 0;
    if (!f) return 0;
    var m = 0;
    if (f & TX_RBF) m |= (1 << 0);
    if (f & TX_SEGWIT) m |= (1 << 1);
    if ((f & TX_META_KNOWN) && !(f & TX_SEGWIT)) m |= (1 << 2);
    if (f & TX_TAPROOT) m |= (1 << 3);
    if (f & TX_P2A) m |= (1 << 4);
    if (f & TX_V3_TRUC) m |= (1 << 5);
    if (f & TX_OP_RETURN) m |= (1 << 6);
    if (f & TX_RUNES) m |= (1 << 7);
    if (f & TX_INSCRIPTION) m |= (1 << 8);
    if (f & TX_MULTISIG) m |= (1 << 9);
    if (f & TX_NOTABLE_MASK) {
        m |= (1 << 10);
        m |= txNotableSubMask(f);
    }
    if (f & TX_PACKAGE) {
        m |= (1 << 11);
        if (f & TX_PACKAGE_1P1C) m |= (1 << 13);
        if (f & TX_PACKAGE_CPFP) m |= (1 << 14);
        if (f & TX_PACKAGE_CHAIN) m |= (1 << 15);
    }
    if (f & TX_COINJOIN) m |= (1 << 12);
    return m;
}

// Evaluate multi-select X-Ray pill bitmask (AND across top-level pills &
// Package sub-filters, OR across selected Notable sub-filters), matching
// Rust's `heartbeat_sync::xray_matches` 1:1.
export function txMatchesXRayMask(flags, xrayMask) {
    if (!xrayMask) return true;
    var f = flags || 0;
    if ((xrayMask & (1 << 0)) && !(f & TX_RBF)) return false;
    if ((xrayMask & (1 << 1)) && !(f & TX_SEGWIT)) return false;
    if ((xrayMask & (1 << 2)) && (!(f & TX_META_KNOWN) || (f & TX_SEGWIT))) return false;
    if ((xrayMask & (1 << 3)) && !(f & TX_TAPROOT)) return false;
    if ((xrayMask & (1 << 4)) && !(f & TX_P2A)) return false;
    if ((xrayMask & (1 << 5)) && !(f & TX_V3_TRUC)) return false;
    if ((xrayMask & (1 << 6)) && !(f & TX_OP_RETURN)) return false;
    if ((xrayMask & (1 << 7)) && !(f & TX_RUNES)) return false;
    if ((xrayMask & (1 << 8)) && !(f & TX_INSCRIPTION)) return false;
    if ((xrayMask & (1 << 9)) && !(f & TX_MULTISIG)) return false;
    if ((xrayMask & (1 << 10)) && !(f & TX_NOTABLE_MASK)) return false;
    var notableSub = xrayMask & XRAY_NOTABLE_SUB_BITS;
    if (notableSub && !(txNotableSubMask(f) & notableSub)) return false;
    if ((xrayMask & (1 << 11)) && !(f & TX_PACKAGE)) return false;
    if ((xrayMask & (1 << 12)) && !(f & TX_COINJOIN)) return false;
    if ((xrayMask & (1 << 13)) && ((f & (TX_PACKAGE | TX_PACKAGE_1P1C)) !== (TX_PACKAGE | TX_PACKAGE_1P1C))) return false;
    if ((xrayMask & (1 << 14)) && ((f & (TX_PACKAGE | TX_PACKAGE_CPFP)) !== (TX_PACKAGE | TX_PACKAGE_CPFP))) return false;
    if ((xrayMask & (1 << 15)) && ((f & (TX_PACKAGE | TX_PACKAGE_CHAIN)) !== (TX_PACKAGE | TX_PACKAGE_CHAIN))) return false;
    return true;
}

// 9-bit fee-band bitmask covering bands 0..=8 (`Pending`, `< 1`, ..., `300+`).
export var FEE_BAND_ALL_MASK = 0x1ff;

// Resolve the active 9-bit fee-band mask (OR union across toggled bands).
// Supports multi-select `_spotlightBandMask` while keeping legacy single-band
// `_spotlightBand` (`0..=8`) working for callers/tests.
export function activeSpotlightBandMask(_hb) {
    if (!_hb) return 0;
    if (typeof _hb._spotlightBandMask === 'number' && _hb._spotlightBandMask > 0) {
        return (_hb._spotlightBandMask & FEE_BAND_ALL_MASK) >>> 0;
    }
    if (typeof _hb._spotlightBand === 'number' && _hb._spotlightBand >= 0 && _hb._spotlightBand <= 8) {
        return (1 << _hb._spotlightBand) >>> 0;
    }
    return 0;
}

// Composable canvas spotlight predicate: optional Fee Band bitmask (OR union)
// AND optional X-Ray mask (AND intersection) AND optional projected-block mask
// (`0..=15`, also accepting legacy boolean `true -> 1, false -> 0`).
export function blipMatchesSpotlight(blip, spotBandMask, spotXray, spotBlockMask, nextBlockProj) {
    if (spotBandMask > 0 && ((spotBandMask & (1 << feeBandIndex(blip.feeRate, blip.feePending))) === 0)) return false;
    if (spotXray && !txMatchesXRayMask(blip.flags, spotXray)) return false;
    if (spotBlockMask && !blipMatchesBlockMask(blip, nextBlockProj, spotBlockMask)) return false;
    return true;
}

// Accent RGB colors matching `XRAY_PILL_META` in `heartbeat/xray_bar.rs` 1:1 (indices 0..=12).
var XRAY_PILL_RGB = [
    [247, 147, 26],  // 0: RBF (#f7931a)
    [59, 150, 200],  // 1: SegWit (#3b96c8)
    [148, 163, 184], // 2: Legacy (#94a3b8)
    [155, 109, 224], // 3: Taproot (#9b6de0)
    [45, 174, 168],  // 4: P2A (#2daea8)
    [120, 143, 212], // 5: v3 / TRUC (#788fd4)
    [232, 100, 58],  // 6: OP_RETURN (#e8643a)
    [217, 99, 99],   // 7: Runes (#d96363)
    [209, 107, 156], // 8: Inscriptions (#d16b9c)
    [229, 184, 59],  // 9: Multisig (#e5b83b)
    [237, 196, 116], // 10: Notables (#edc474)
    [91, 160, 207],  // 11: Packages (#5ba0cf)
    [52, 179, 122]   // 12: CoinJoin (#34b37a)
];

// Accent RGB colors matching `XRAY_NOTABLE_SUB_META` in `heartbeat/xray_bar.rs` 1:1 (bits 16..=25).
var XRAY_NOTABLE_SUB_RGB = [
    [59, 150, 200],  // 16: PQ Script (#3b96c8)
    [155, 109, 224], // 17: Tapscript VM (#9b6de0)
    [45, 174, 168],  // 18: New Script (#2daea8)
    [247, 147, 26],  // 19: Whale (#f7931a)
    [229, 184, 59],  // 20: Dormant (#e5b83b)
    [217, 99, 99],   // 21: Fee Outlier (#d96363)
    [120, 143, 212], // 22: Consolidation (#788fd4)
    [91, 160, 207],  // 23: Fan-out (#5ba0cf)
    [232, 100, 58],  // 24: OP_RETURN Msg (#e8643a)
    [209, 107, 156]  // 25: Large Inscription (#d16b9c)
];

// Return `[r, g, b]` accent for the active X-Ray spotlight halo: exact notable
// sub-filter color when isolating one notable type, exact top-level pill color
// when a single pill is active, or bright platinum white when combined.
export function xraySpotlightAccent(xrayMask) {
    var mask = xrayMask || 0;
    var topMask = mask & 0x1fff; // bits 0..=12
    if (topMask === (1 << 10)) {
        var subMask = mask & XRAY_NOTABLE_SUB_BITS;
        if (subMask !== 0 && (subMask & (subMask - 1)) === 0) {
            for (var si = 0; si < XRAY_NOTABLE_SUB_RGB.length; si++) {
                if ((subMask & (1 << (16 + si))) !== 0) return XRAY_NOTABLE_SUB_RGB[si];
            }
        }
        return XRAY_PILL_RGB[10];
    }
    if (topMask !== 0 && (topMask & (topMask - 1)) === 0) {
        for (var i = 0; i < XRAY_PILL_RGB.length; i++) {
            if ((topMask & (1 << i)) !== 0) return XRAY_PILL_RGB[i];
        }
    }
    return [248, 250, 252];
}

// Accent RGB colors matching `feeRateColor` bands (`0..=8`) for sparse fee-band halos.
var FEE_BAND_RGB = [
    [148, 163, 184], // 0: pending
    [40, 100, 168],  // 1: < 1 sat/vB (#2864a8)
    [59, 150, 200],  // 2: 1-2 sat/vB (#3b96c8)
    [52, 179, 122],  // 3: 2-5 sat/vB (#34b37a)
    [229, 184, 59],  // 4: 5-15 sat/vB (#e5b83b)
    [247, 147, 26],  // 5: 15-50 sat/vB (#f7931a)
    [232, 100, 58],  // 6: 50-100 sat/vB (#e8643a)
    [217, 79, 107],  // 7: 100-300 sat/vB (#d94f6b)
    [155, 109, 224]  // 8: 300+ sat/vB (#9b6de0)
];

export function feeBandAccent(band) {
    if (typeof band === 'number' && band >= 0 && band < FEE_BAND_RGB.length) {
        return FEE_BAND_RGB[band];
    }
    return [248, 250, 252];
}

// Accent RGB for a multi-select 9-bit fee-band mask: exact band color when a
// single band is isolated, or bright platinum white when multiple bands combine.
export function feeBandMaskAccent(bandMask) {
    var mask = (typeof bandMask === 'number' && bandMask > 0) ? (bandMask & FEE_BAND_ALL_MASK) : 0;
    if (mask !== 0 && (mask & (mask - 1)) === 0) {
        for (var i = 0; i < FEE_BAND_RGB.length; i++) {
            if ((mask & (1 << i)) !== 0) return FEE_BAND_RGB[i];
        }
    }
    return [248, 250, 252];
}

// Human-readable label for the fixed fee band
export function feeBandLabel(feeRate) {
    if (feeRate == null || !isFinite(feeRate)) return 'Fee pending';
    if (feeRate < 1)   return '< 1 sat/vB';
    if (feeRate < 2)   return '1-2 sat/vB';
    if (feeRate < 5)   return '2-5 sat/vB';
    if (feeRate < 15)  return '5-15 sat/vB';
    if (feeRate < 50)  return '15-50 sat/vB';
    if (feeRate < 100) return '50-100 sat/vB';
    if (feeRate < 300) return '100-300 sat/vB';
    return '300+ sat/vB';
}

// Relative fee overpayment threshold & multiple against the live next-block
// clearing fee, matching Rust `heartbeat_client::overpay_multiple` 1:1.
// Returns Infinity when `nextBlockFee` is unknown (<= 0) so no false overpay
// cues fire before the first live fee estimate arrives.
export function overpayThreshold(nextBlockFee) {
    if (typeof nextBlockFee !== 'number' || !isFinite(nextBlockFee) || nextBlockFee <= 0) {
        return Infinity;
    }
    return Math.max(15, Math.max(2, nextBlockFee) * 4);
}

export function overpayMultiple(feeRate, feePending, nextBlockFee) {
    if (feePending || feeRate == null || !isFinite(feeRate)) return 0;
    var thresh = overpayThreshold(nextBlockFee);
    if (feeRate < thresh) return 0;
    return feeRate / nextBlockFee;
}

export function formatOverpayBadge(mult) {
    if (!isFinite(mult) || mult <= 0) return '';
    return (mult >= 10 ? Math.round(mult).toString() : mult.toFixed(1)) + '\u00d7';
}

// Format fee rate preserving sub-1 precision (2dp for 0 < r < 1 sat/vB, 1dp for 0 or >= 1)
export function formatFeeRate(feeRate) {
    if (feeRate == null || !isFinite(feeRate)) return 'pending';
    if (feeRate === 0) return '0.0';
    if (feeRate > 0 && feeRate < 1) return feeRate.toFixed(2);
    return feeRate.toFixed(1);
}

// Shared vertical magnification above 4x zoom so bricks read as crisp proportional
// tiles instead of flat strips, used identically by rendering, 2D hit-testing,
// vertical pan bounds, and Locate Brick reticles.
export function brickHeightScale(zoom) {
    return zoom > 4 ? 1 + (zoom - 4) * 0.38 : 1;
}

// ── Crisp physical-pixel (M, K) brick lattice helpers ─────────
// Each 1:1 brick column is 5 virtual px wide, so its physical screen period is
// `P = 5 * zoom * dpr`. Locking settled zoom stops across the entire range to
// an exact integer physical pitch `K` on a power-of-2 column grouping `M`:
//   - `M = 1`, `K >= 2` (`P >= 2.0` phys px): 1:1 columns (at `K = 2`, a 1px
//     opaque brick pairs with a 1px tinted mortar strip to prevent dimming).
//   - `M = 2, 4, 8, ...`, `K in {2, 3}` (`P < 2.0` phys px): power-of-2
//     macro-brick mipmap octaves where `M * 5 * zoom * dpr === K`.
// Eliminates Nyquist Moire waves and horizontal edge blur from full Fit (0.012x)
// all the way through high-zoom inspection (50x) on 1x, 1.25x, 1.5x, 2x, 3x DPR.
export var MIN_CRISP_PHYS_COL = 2;
export var MAX_MACRO_GROUP = 128;

/**
 * Snap `zoom` to an exact `(M, K)` integer physical-pixel lattice stop where
 * `M * 5 * zoom * dpr === K`.
 * `mode` may be `'nearest'` (default, log-zoom midpoint), `'floor'` (never
 * zooms in, ideal for Fit/Focus), or `'ceil'` (never zooms out).
 * Returns `{ zoom, pitch, group }` or `null` for non-positive/non-finite inputs.
 * @param {number} zoom
 * @param {number} [dpr]
 * @param {'nearest' | 'floor' | 'ceil'} [mode]
 * @returns {{ zoom: number, pitch: number, group: number } | null}
 */
export function snapZoomToPhysicalPitch(zoom, dpr, mode) {
    if (!(zoom > 0) || !isFinite(zoom)) return null;
    var effDpr = (typeof dpr === 'number' && isFinite(dpr) && dpr > 0) ? dpr : 1;
    var physCol = 5 * zoom * effDpr;
    var eps = 1e-6;

    // 1:1 column regime (M = 1, K >= 2)
    if (physCol >= 2 - eps) {
        var k;
        if (mode === 'floor') {
            k = Math.floor(physCol + eps);
            if (k < 2) k = 2;
        } else if (mode === 'ceil') {
            k = Math.ceil(physCol - eps);
            if (k < 2) k = 2;
        } else {
            var kLo = Math.max(2, Math.floor(physCol));
            var kHi = kLo + 1;
            k = (Math.abs(Math.log(physCol / kLo)) <= Math.abs(Math.log(kHi / physCol))) ? kLo : kHi;
        }
        return { zoom: k / (5 * effDpr), pitch: k, group: 1 };
    }

    // Macro-brick octave regime (physCol < 2): M = 2^n in [2..MAX_MACRO_GROUP], K in {2, 3}.
    var m = 2;
    while (m < MAX_MACRO_GROUP && physCol * m < 2 - eps) {
        m *= 2;
    }
    var scaled = physCol * m;
    var loPitch, loGroup, hiPitch, hiGroup;
    if (scaled >= 3 - eps) {
        loPitch = 3;
        loGroup = m;
        hiPitch = 2;
        hiGroup = m >> 1;
    } else if (scaled >= 2 - eps) {
        loPitch = 2;
        loGroup = m;
        hiPitch = 3;
        hiGroup = m;
    } else {
        loPitch = 2;
        loGroup = MAX_MACRO_GROUP;
        hiPitch = 2;
        hiGroup = MAX_MACRO_GROUP;
    }
    var loZoom = loPitch / (5 * loGroup * effDpr);
    var hiZoom = hiPitch / (5 * hiGroup * effDpr);
    if (Math.abs(zoom - loZoom) / Math.max(loZoom, 1e-9) < 1e-5) {
        return { zoom: loZoom, pitch: loPitch, group: loGroup };
    }
    if (Math.abs(zoom - hiZoom) / Math.max(hiZoom, 1e-9) < 1e-5) {
        return { zoom: hiZoom, pitch: hiPitch, group: hiGroup };
    }
    if (mode === 'floor') {
        return { zoom: loZoom, pitch: loPitch, group: loGroup };
    }
    if (mode === 'ceil') {
        return { zoom: hiZoom, pitch: hiPitch, group: hiGroup };
    }
    return Math.abs(Math.log(zoom / loZoom)) <= Math.abs(Math.log(hiZoom / zoom))
        ? { zoom: loZoom, pitch: loPitch, group: loGroup }
        : { zoom: hiZoom, pitch: hiPitch, group: hiGroup };
}

/**
 * Return `{ pitch: K, group: M }` when `zoom` sits within `1e-4` physical px
 * of an exact `(M, K)` lattice stop (`M = 1, K >= 2` or `M = 2^n >= 2, K in {2, 3}`),
 * or `null` otherwise.
 * @param {number} zoom
 * @param {number} [dpr]
 * @returns {{ pitch: number, group: number } | null}
 */
export function crispLatticeForZoom(zoom, dpr) {
    if (!(zoom > 0) || !isFinite(zoom)) return null;
    var effDpr = (typeof dpr === 'number' && isFinite(dpr) && dpr > 0) ? dpr : 1;
    var physCol = 5 * zoom * effDpr;
    if (physCol >= 2 - 1e-4) {
        var k = Math.round(physCol);
        if (k >= 2 && Math.abs(physCol - k) < 1e-4) {
            return { pitch: k, group: 1 };
        }
        return null;
    }
    var m = 2;
    while (m <= MAX_MACRO_GROUP) {
        var scaled = physCol * m;
        if (scaled >= 2 - 1e-4) {
            var km = Math.round(scaled);
            if ((km === 2 || km === 3) && Math.abs(scaled - km) < 1e-4) {
                return { pitch: km, group: m };
            }
            return null;
        }
        m *= 2;
    }
    return null;
}

/**
 * Return the exact integer physical pitch `K >= 2` when `zoom` sits on an
 * exact 1:1 (`M = 1`) lattice stop (`|5 * zoom * dpr - K| < 1e-4`), or `0`.
 * @param {number} zoom
 * @param {number} [dpr]
 * @returns {number}
 */
export function crispPixelPitchForZoom(zoom, dpr) {
    var lat = crispLatticeForZoom(zoom, dpr);
    return (lat && lat.group === 1) ? lat.pitch : 0;
}

/**
 * Synchronize `_pixelGridPitch` and `_pixelGridGroup` on state from its
 * current `zoom` and `dpr`.
 * @param {HeartbeatState | null | undefined} s
 */
export function syncPixelGridLock(s) {
    if (!s) return;
    var lat = crispLatticeForZoom(s.zoom, s.dpr);
    s._pixelGridPitch = lat ? lat.pitch : 0;
    s._pixelGridGroup = lat ? lat.group : 0;
}

/**
 * Format a zoom multiplier cleanly for the dock pill and popover readout:
 * - `>= 1.0x`: 1 decimal (`1.0x`, `1.6x`, `25.0x`)
 * - `0.10x..0.99x`: 2 decimals (`0.80x`, `0.60x`, `0.40x`, `0.30x`, `0.10x`)
 * - `< 0.10x`: up to 3 decimals (`0.075x`, `0.05x`, `0.038x`, `0.025x`, `0.019x`, `0.013x`)
 *   so every macro-brick lattice stop renders accurately with zero duplicate labels.
 * @param {number} zoom
 * @returns {string}
 */
export function formatZoomLabel(zoom) {
    if (!(zoom > 0) || !isFinite(zoom)) return '1.0x';
    if (zoom >= 0.995) return zoom.toFixed(1) + 'x';
    if (zoom >= 0.0995) return zoom.toFixed(2) + 'x';
    var s3 = (Math.round(zoom * 1000) / 1000).toFixed(3);
    if (s3.charCodeAt(s3.length - 1) === 48) s3 = s3.slice(0, -1);
    return s3 + 'x';
}

/**
 * Snap `zoom` to an exact `(M, K)` lattice stop strictly inside `[minZoom, maxZoom]`.
 * Uses `ceil(minZoom)` / `floor(maxZoom)` when snapping at extremes so boundary
 * clamps (e.g. `minZoom = 0.012` or `maxZoom = 50` on fractional DPR) stay locked
 * on-lattice instead of falling off-grid.
 * @param {number} zoom
 * @param {number | undefined} dpr
 * @param {'nearest' | 'floor' | 'ceil'} [mode]
 * @param {number} [minZoom]
 * @param {number} [maxZoom]
 * @returns {{ zoom: number, pitch: number, group: number }}
 */
export function snapZoomClamped(zoom, dpr, mode, minZoom, maxZoom) {
    var effDpr = (typeof dpr === 'number' && isFinite(dpr) && dpr > 0) ? dpr : 1;
    var lo = (typeof minZoom === 'number' && isFinite(minZoom) && minZoom > 0) ? minZoom : 0.012;
    var hi = (typeof maxZoom === 'number' && isFinite(maxZoom) && maxZoom > lo) ? maxZoom : 50.0;
    var clampedIn = Math.max(lo, Math.min(hi, (zoom > 0 && isFinite(zoom)) ? zoom : lo));
    var snap = snapZoomToPhysicalPitch(clampedIn, effDpr, mode || 'nearest');
    if (!snap) return { zoom: clampedIn, pitch: 0, group: 0 };
    if (snap.zoom < lo) {
        var loSnap = snapZoomToPhysicalPitch(lo, effDpr, 'ceil');
        return (loSnap && loSnap.zoom <= hi) ? loSnap : { zoom: lo, pitch: 0, group: 0 };
    }
    if (snap.zoom > hi) {
        var hiSnap = snapZoomToPhysicalPitch(hi, effDpr, 'floor');
        return (hiSnap && hiSnap.zoom >= lo) ? hiSnap : { zoom: hi, pitch: 0, group: 0 };
    }
    return snap;
}

/**
 * Step one detent (or by optional `factorHint`, e.g. `1.5` for +/- buttons)
 * along the unified `(M, K)` physical-pixel lattice in direction `dir`
 * (`> 0` zoom in, `< 0` zoom out), clamped to `[minZoom, maxZoom]`.
 * @param {number} zoom
 * @param {number | undefined} dpr
 * @param {number} dir
 * @param {number} [minZoom]
 * @param {number} [maxZoom]
 * @param {number} [factorHint]
 * @returns {{ zoom: number, pitch: number, group: number }}
 */
export function stepBrickLattice(zoom, dpr, dir, minZoom, maxZoom, factorHint) {
    var effDpr = (typeof dpr === 'number' && isFinite(dpr) && dpr > 0) ? dpr : 1;
    var lo = (typeof minZoom === 'number' && isFinite(minZoom) && minZoom > 0) ? minZoom : 0.012;
    var hi = (typeof maxZoom === 'number' && isFinite(maxZoom) && maxZoom > lo) ? maxZoom : 50.0;
    var curZ = Math.max(lo, Math.min(hi, (zoom > 0 && isFinite(zoom)) ? zoom : 1));
    var up = dir > 0;

    var curLat = crispLatticeForZoom(curZ, effDpr);
    var target = null;

    if (typeof factorHint === 'number' && isFinite(factorHint) && factorHint > 1.01) {
        var raw = up ? Math.min(hi, curZ * factorHint) : Math.max(lo, curZ / factorHint);
        target = snapZoomToPhysicalPitch(raw, effDpr, 'nearest');
        if (target && (up ? target.zoom <= curZ * (1 + 1e-4) : target.zoom >= curZ * (1 - 1e-4))) {
            target = null;
        }
    }

    if (!target) {
        if (!curLat) {
            target = snapZoomToPhysicalPitch(curZ, effDpr, up ? 'ceil' : 'floor');
        } else if (curLat.group > 1) {
            if (up) {
                if (curLat.pitch === 2) {
                    target = { pitch: 3, group: curLat.group, zoom: 3 / (5 * curLat.group * effDpr) };
                } else {
                    var nextGUp = curLat.group >> 1;
                    target = { pitch: 2, group: nextGUp, zoom: 2 / (5 * nextGUp * effDpr) };
                }
            } else {
                if (curLat.pitch === 3) {
                    target = { pitch: 2, group: curLat.group, zoom: 2 / (5 * curLat.group * effDpr) };
                } else if (curLat.group >= MAX_MACRO_GROUP) {
                    target = { pitch: 2, group: MAX_MACRO_GROUP, zoom: 2 / (5 * MAX_MACRO_GROUP * effDpr) };
                } else {
                    var nextGDown = curLat.group * 2;
                    target = { pitch: 3, group: nextGDown, zoom: 3 / (5 * nextGDown * effDpr) };
                }
            }
        } else {
            var k = curLat.pitch;
            if (up) {
                var nextKUp = k < 10 ? (k + 1) : Math.max(k + 1, Math.round(k * 1.18));
                target = { pitch: nextKUp, group: 1, zoom: nextKUp / (5 * effDpr) };
            } else if (k > 2) {
                var nextKDown = k <= 10 ? (k - 1) : Math.min(k - 1, Math.max(10, Math.round(k / 1.18)));
                target = { pitch: nextKDown, group: 1, zoom: nextKDown / (5 * effDpr) };
            } else {
                target = { pitch: 3, group: 2, zoom: 3 / (5 * 2 * effDpr) };
            }
        }
    }

    if (!target) {
        target = snapZoomToPhysicalPitch(curZ, effDpr, 'nearest') || { zoom: curZ, pitch: 0, group: 0 };
    }

    if (target.zoom < lo) {
        var loSnap = snapZoomToPhysicalPitch(lo, effDpr, 'ceil');
        return (loSnap && loSnap.zoom <= hi) ? loSnap : { zoom: lo, pitch: 0, group: 0 };
    }
    if (target.zoom > hi) {
        var hiSnap = snapZoomToPhysicalPitch(hi, effDpr, 'floor');
        return (hiSnap && hiSnap.zoom >= lo) ? hiSnap : { zoom: hi, pitch: 0, group: 0 };
    }
    return target;
}

// Progressive flatline width in virtual pixels for a completed (history/sealed) flatline.
// Unknown/null uses a distinct neutral 60px width (never the 100px 10m measured width).
export function historyFlatlineWidth(interBlockSeconds) {
    if (interBlockSeconds == null || !isFinite(interBlockSeconds)) return 60;
    var m = Math.max(0, interBlockSeconds) / 60;
    if (m <= 10) return 10 + m * 9;
    if (m <= 20) return 100 + (m - 10) * 12;
    if (m <= 30) return 220 + (m - 20) * 16;
    if (m <= 45) return 380 + (m - 30) * 19.5;
    if (m <= 60) return 672.5 + (m - 45) * 23;
    return Math.min(MAX_FLATLINE_WIDTH, 1017.5 + (m - 60) * 16);
}

// ── Grid drawing ───────────────────────────────────────────
export function drawGrid(ctx, w, h) {
    ctx.beginPath();
    ctx.strokeStyle = GRID_COLOR;
    ctx.lineWidth = 0.5;
    var spacing = 40;
    for (var x = 0; x < w; x += spacing) {
        ctx.moveTo(x, 0);
        ctx.lineTo(x, h);
    }
    for (var y = 0; y < h; y += spacing) {
        ctx.moveTo(0, y);
        ctx.lineTo(w, y);
    }
    ctx.stroke();
}

// ── Timeline segment helpers ───────────────────────────────

// Resolve the wall-clock observation time for a block when sizing live wait
// elapsed time or flatlines: prefers the node's own `observed_at` over the
// miner's header `timestamp` (which consensus allows up to +2h in the future).
export function effectiveBlockWallTime(block, nowSec) {
    if (!block) return 0;
    if (block.observed_at && block.observed_at > 0) return block.observed_at;
    if (block.timestamp && block.timestamp > 0) {
        var cap = (typeof nowSec === 'number' && isFinite(nowSec) && nowSec > 0)
            ? nowSec
            : Math.floor(Date.now() / 1000);
        return Math.min(block.timestamp, cap);
    }
    return 0;
}

/**
 * Create a block segment from block data.
 * @param {any} block
 * @param {number} xStart
 * @returns {BlockSegment}
 */
export function createBlockSegment(block, xStart) {
    var _hb = getState();
    var points = generatePQRST(block);
    var width = points.length * POINT_WIDTH;
    var rawInter = resolveInterBlockSeconds(block);
    var blockVbytes = block.weight > 0 ? (block.weight / 4) : (block.size > 0 ? block.size : 1000000);
    var feeRate = block.total_fees ? (block.total_fees / blockVbytes) : 0;
    var color = rawInter === null
        ? UNKNOWN_INTERVAL_COLOR
        : computeColor(Math.max(0, rawInter), feeRate, _hb ? _hb.mempoolMB : 0);

    // Pre-compute simplified peak/trough summary once for zoomed-out LOD rendering
    var minY = 0, minYIdx = 0;
    var maxY = 0, maxYIdx = 0;
    for (var pi = 0; pi < points.length; pi++) {
        var py = points[pi];
        if (py < minY) { minY = py; minYIdx = pi; }
        if (py > maxY) { maxY = py; maxYIdx = pi; }
    }

    return {
        type: 'block',
        hash: block.hash || null,
        height: block.height || 0,
        timestamp: block.timestamp || 0,
        observed_at: block.observed_at || 0,
        tx_count: block.tx_count || 0,
        total_fees: block.total_fees || 0,
        size: block.size || 0,
        weight: block.weight || 0,
        miner: block.miner || null,
        inter_block_seconds: rawInter,
        points: points,
        _minY: minY,
        _minYIdx: minYIdx,
        _maxY: maxY,
        _maxYIdx: maxYIdx,
        x_start: xStart,
        x_end: xStart + width,
        color: color
    };
}

/**
 * Create a flatline segment.
 * @param {number} xStart
 * @param {number | null} xEnd
 * @returns {FlatlineSegment}
 */
export function createFlatlineSegment(xStart, xEnd) {
    return {
        type: 'flatline',
        x_start: xStart,
        x_end: xEnd,   // null for live (open-ended)
        color: null,    // set when closed (block arrives). null = use live color
        inter_block_seconds: null,
        blips: [],
        _blipsByTxid: new Map(),
        _colHeights: {},
        _colBlips: new Map()
    };
}

// ── Shared canvas baseline geometry ────────────────────────
// Default EKG baseline Y for a canvas of height `h` (CSS px):
//   - Compact/docked canvases (`h <= 350`): 0.78h leaves ~70px below for S-dips
//     and block #height tags while maximizing sky for stacks and Focus Chain.
//   - Tall canvases (`h >= 500`): 0.55h leaves room below for floating overlays.
//   - Intermediate laptop canvases (`350 < h < 500`): smooth linear ramp avoids
//     an abrupt vertical jump when docking/collapsing the Pinned TX panel.
/**
 * @param {number} h
 * @returns {number}
 */
export function defaultBaselineY(h) {
    if (h <= 350) return h * 0.78;
    if (h >= 500) return h * 0.55;
    var t = (h - 350) / 150;
    return h * (0.78 - 0.23 * t);
}

// ── Shared formatting helpers ──────────────────────────────

// Format BTC preserving precision: avoids 99.99998 showing as "100.0000"
// (a misleading round number). Shared by the canvas tooltips and the feed.
export function fmtBtc(btc) {
    if (btc >= 100) {
        // 6 decimals with trailing-zero trim (min 2 decimals shown)
        var s = btc.toFixed(6).replace(/0+$/, '');
        if (s.endsWith('.')) s += '00';
        var dot = s.indexOf('.');
        if (dot >= 0 && s.length - dot - 1 < 2) s = btc.toFixed(2);
        return s;
    }
    if (btc >= 1) return btc.toFixed(4);
    if (btc >= 0.01) return btc.toFixed(6);
    return btc.toFixed(8);
}

// Human-readable duration from seconds (e.g. "0s", "-12s (MTP)", "9m 42s", "1h 3m", "unknown").
export function formatDuration(sec) {
    if (sec == null || !isFinite(sec)) return 'unknown';
    if (sec < 0) return '-' + Math.abs(Math.round(sec)) + 's (MTP)';
    var rounded = Math.round(sec);
    if (rounded === 0) return '0s';
    if (rounded < 60) return rounded + 's';
    var m = Math.floor(rounded / 60);
    var s = rounded % 60;
    if (m < 60) return m + 'm ' + s + 's';
    var h = Math.floor(m / 60);
    m = m % 60;
    return h + 'h ' + m + 'm';
}
