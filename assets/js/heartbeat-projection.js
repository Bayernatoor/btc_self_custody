// heartbeat-projection.js: Pure client-side Block-1 next-block projection classifier.
//
// Evaluates the server-broadcast `NextBlockProjection` ("cutoff + exceptions")
// using exact integer cross-multiplication so JS canvas spotlights, tooltips,
// and stepping maintain 100.000% parity with Rust `block_projection.rs` at 60 FPS
// with zero per-frame allocations.

export var NEXT_BLOCK_ACCENT_RGB = [247, 147, 26]; // Bitcoin orange (#f7931a)

// Exact safe-integer threshold: 8e9 * 1e6 = 8e15 < Number.MAX_SAFE_INTEGER (9.007e15).
var SAFE_FEE_MAX = 8000000000;
var SAFE_VSIZE_MAX = 1000000;

/**
 * Compact 16-char (64-bit) suffix key matching Rust `block_projection::exception_key`.
 */
export function exceptionKey(txid) {
    if (typeof txid !== 'string') return '';
    return txid.length > 16 ? txid.slice(-16) : txid;
}

function buildKeySet(list) {
    var set = new Set();
    if (Array.isArray(list)) {
        for (var i = 0; i < list.length; i++) {
            var item = list[i];
            if (typeof item === 'string' && item.length > 0) set.add(exceptionKey(item));
        }
    }
    return set;
}

/**
 * Compile a raw JSON `NextBlockProjection` payload into an O(1) indexed object
 * with pre-built `Set`s and pre-converted `BigInt` cutoff terms.
 */
export function buildNextBlockIndex(raw) {
    if (!raw || typeof raw !== 'object') return null;
    var isFullBlock = !!raw.is_full_block;
    var cutoffFee = (typeof raw.cutoff_fee === 'number' && isFinite(raw.cutoff_fee) && raw.cutoff_fee >= 0)
        ? Math.trunc(raw.cutoff_fee)
        : 0;
    var cutoffVsize = (typeof raw.cutoff_vsize === 'number' && isFinite(raw.cutoff_vsize) && raw.cutoff_vsize >= 1)
        ? Math.trunc(raw.cutoff_vsize)
        : 1;
    var included = buildKeySet(raw.included_exceptions);
    var includedTail = buildKeySet(raw.included_tail_exceptions);
    var excluded = buildKeySet(raw.excluded_exceptions);
    var excludedTail = buildKeySet(raw.excluded_tail_exceptions);
    return {
        raw: raw,
        generation: typeof raw.generation === 'number' ? raw.generation : 0,
        computedAt: typeof raw.computed_at === 'number' ? raw.computed_at : 0,
        packageAware: !!raw.package_aware,
        isFullBlock: isFullBlock,
        cutoffFee: cutoffFee,
        cutoffVsize: cutoffVsize,
        cutoffFeeBig: BigInt(cutoffFee),
        cutoffVsizeBig: BigInt(cutoffVsize),
        cutoffRate: isFullBlock ? (cutoffFee / cutoffVsize) : 0,
        cutoffContested: !!raw.cutoff_contested,
        tiedAtCutoffCount: typeof raw.tied_at_cutoff_count === 'number' ? raw.tied_at_cutoff_count : 0,
        tiedSlotsRemainingVb: typeof raw.tied_slots_remaining_vb === 'number' ? raw.tied_slots_remaining_vb : 0,
        projectedTxCount: typeof raw.projected_tx_count === 'number' ? raw.projected_tx_count : 0,
        projectedVbytes: typeof raw.projected_vbytes === 'number' ? raw.projected_vbytes : 0,
        projectedWeight: typeof raw.projected_weight === 'number' ? raw.projected_weight : 0,
        projectedTotalFees: typeof raw.projected_total_fees === 'number' ? raw.projected_total_fees : 0,
        cpfpRescuedCount: typeof raw.cpfp_rescued_count === 'number' ? raw.cpfp_rescued_count : 0,
        parentBlockedCount: typeof raw.parent_blocked_count === 'number' ? raw.parent_blocked_count : 0,
        included: included,
        includedTail: includedTail,
        excluded: excluded,
        excludedTail: excludedTail
    };
}

/**
 * Install (or clear with `null`) the compiled `NextBlockProjection` on `_hb`.
 * Intentionally does NOT invalidate column LOD caches (`col._lod`) so 5s
 * projection ticks incur zero GC or rebuild spikes.
 */
export function installNextBlockProjection(_hb, raw) {
    if (!_hb) return null;
    var compiled = buildNextBlockIndex(raw);
    _hb._nextBlockProjection = compiled;
    return compiled;
}

export function getNextBlockProjection(_hb) {
    return (_hb && _hb._nextBlockProjection) ? _hb._nextBlockProjection : null;
}

/**
 * Exact integer comparison of `fee / vsize` vs `cutoffFee / cutoffVsize`,
 * returning `-1`, `0`, or `1`. Mirrors Rust `compare_fee_rate` (u128) 1:1.
 * Uses zero-alloc safe IEEE-754 integers for normal mainnet values and falls
 * back to `BigInt` for extreme values above `8e9` sats or `1e6` vB.
 */
export function compareFeeRateExact(fee, vsize, proj) {
    var f = Math.trunc(fee);
    var v = Math.trunc(vsize);
    if (f <= SAFE_FEE_MAX && proj.cutoffFee <= SAFE_FEE_MAX
        && v <= SAFE_VSIZE_MAX && proj.cutoffVsize <= SAFE_VSIZE_MAX) {
        var lhs = f * proj.cutoffVsize;
        var rhs = proj.cutoffFee * v;
        return lhs > rhs ? 1 : (lhs < rhs ? -1 : 0);
    }
    var lhsBig = BigInt(f) * proj.cutoffVsizeBig;
    var rhsBig = proj.cutoffFeeBig * BigInt(v);
    return lhsBig > rhsBig ? 1 : (lhsBig < rhsBig ? -1 : 0);
}

/**
 * Classify a canvas blip against a compiled `NextBlockProjection` index.
 *
 * Returns one of:
 *   - `'likely_in'`        : solidly inside projected Block 1
 *   - `'likely_in_cpfp'`   : pulled into projected Block 1 via CPFP/1P1C child
 *   - `'contested_floor'`  : tied at an overflowing exact cutoff fee rate
 *   - `'later_blocked'`    : solo rate > cutoff, held out by lower-fee ancestor
 *   - `'later'`            : below projected Block 1 cutoff
 *   - `'pending'`          : projection unavailable or tx fee/vsize unenriched
 */
export function classifyBlipNextBlock(blip, proj) {
    if (!proj || !blip) return 'pending';
    if (blip.feePending || blip.fee == null || blip.vsize == null
        || !isFinite(blip.fee) || !isFinite(blip.vsize) || blip.fee < 0 || blip.vsize <= 0) {
        return 'pending';
    }
    if (blip.txid) {
        var key = exceptionKey(blip.txid);
        if (proj.included.size > 0 && proj.included.has(key)) {
            return 'likely_in_cpfp';
        }
        if (proj.includedTail.size > 0 && proj.includedTail.has(key)) {
            return 'likely_in';
        }
        if (proj.excluded.size > 0 && proj.excluded.has(key)) {
            return 'later_blocked';
        }
        if (proj.excludedTail.size > 0 && proj.excludedTail.has(key)) {
            return 'later';
        }
    }
    if (!proj.isFullBlock) {
        return 'likely_in';
    }
    var cmp = compareFeeRateExact(blip.fee, blip.vsize, proj);
    if (cmp > 0) return 'likely_in';
    if (cmp === 0) return proj.cutoffContested ? 'contested_floor' : 'likely_in';
    return 'later';
}

/**
 * True when `blip` should be highlighted under the `Next Block` spotlight
 * filter (solid `likely_in`, `likely_in_cpfp`, and honest `contested_floor`).
 */
export function blipMatchesNextBlock(blip, proj) {
    var st = classifyBlipNextBlock(blip, proj);
    return st === 'likely_in' || st === 'likely_in_cpfp' || st === 'contested_floor';
}

function formatCutoffShort(proj) {
    if (!proj || !proj.isFullBlock) return '0.0';
    var r = proj.cutoffRate;
    if (!isFinite(r) || r <= 0) return '0.0';
    if (r < 1) return r.toFixed(2);
    return r.toFixed(1);
}

/**
 * Build a styled canvas hover tooltip line describing `blip`'s projected
 * Block-1 status, or `null` when pending / unavailable.
 */
export function formatNextBlockTooltipLine(blip, proj) {
    var st = classifyBlipNextBlock(blip, proj);
    if (st === 'likely_in_cpfp') {
        return { text: 'Next Block \u00b7 Pulled in via CPFP', color: '#f7931a' };
    }
    if (st === 'likely_in') {
        return { text: 'Next Block \u00b7 Likely in', color: '#f7931a' };
    }
    if (st === 'contested_floor') {
        return {
            text: 'Next Block \u00b7 Contested at floor (' + formatCutoffShort(proj) + ' sat/vB)',
            color: '#e5b83b'
        };
    }
    if (st === 'later_blocked') {
        return { text: 'Next Block \u00b7 Blocked by lower-fee parent', color: '#d96363' };
    }
    if (st === 'later') {
        return {
            text: 'Next Block \u00b7 Later block (< ' + formatCutoffShort(proj) + ' sat/vB)',
            color: '#cbd5e1'
        };
    }
    return null;
}
