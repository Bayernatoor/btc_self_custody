// heartbeat-projection.js: Pure client-side Block-1 next-block projection classifier.
//
// Evaluates the server-broadcast `NextBlockProjection` ("cutoff + exceptions")
// using exact integer cross-multiplication so JS canvas spotlights, tooltips,
// and stepping maintain 100.000% parity with Rust `block_projection.rs` at 60 FPS
// with zero per-frame allocations.

export var NEXT_BLOCK_ACCENT_RGB = [247, 147, 26]; // Bitcoin orange (#f7931a)

// Smooth Next-Block spotlight transition timing (seconds).
// Bricks evicted from (or promoted into) Block 1 on a projection tick dissolve
// smoothly across 3 subtle pan-invariant ember waves over ~1.27s (well inside
// the 5s server recompute cadence) instead of snapping off abruptly.
export var NEXT_BLOCK_FADE_SECS = 0.95;
export var NEXT_BLOCK_WAVE_DELAY_SECS = 0.16;
export var NEXT_BLOCK_WAVE_COUNT = 3;
export var NEXT_BLOCK_TOTAL_FADE_SECS =
    NEXT_BLOCK_FADE_SECS + (NEXT_BLOCK_WAVE_COUNT - 1) * NEXT_BLOCK_WAVE_DELAY_SECS;

// Exact safe-integer threshold: 8e9 * 1e6 = 8e15 < Number.MAX_SAFE_INTEGER (9.007e15).
var SAFE_FEE_MAX = 8000000000;
var SAFE_VSIZE_MAX = 1000000;

/**
 * Compact 16-char (64-bit) suffix key matching Rust `block_projection::exception_key`.
 * @param {string} txid
 * @returns {string}
 */
export function exceptionKey(txid) {
    if (typeof txid !== 'string') return '';
    return txid.length > 16 ? txid.slice(-16) : txid;
}

/**
 * Return (and cache on `blip._nbKey`) the 16-char suffix key for a blip so
 * 60fps spotlight classification never allocates `txid.slice(-16)` repeatedly.
 * @param {Blip | null | undefined} blip
 * @returns {string}
 */
export function getBlipNbKey(blip) {
    if (!blip || typeof blip.txid !== 'string' || blip.txid.length === 0) return '';
    if (blip._nbKeyTxid === blip.txid && typeof blip._nbKey === 'string') {
        return blip._nbKey;
    }
    var k = exceptionKey(blip.txid);
    blip._nbKeyTxid = blip.txid;
    blip._nbKey = k;
    return k;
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
 * @param {NextBlockProjectionRaw | null | undefined} raw
 * @returns {NextBlockProjectionIndex | null}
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

// Cached MediaQueryList listener so `prefers-reduced-motion: reduce` is read
// in O(1) without calling `window.matchMedia(...)` every 60fps animation frame.
var _rmMatchMediaFn = null;
var _rmMql = null;
var _rmMatches = false;

function isReducedMotionPreferred() {
    if (typeof window === 'undefined' || typeof window.matchMedia !== 'function') {
        return false;
    }
    if (_rmMatchMediaFn !== window.matchMedia) {
        _rmMatchMediaFn = window.matchMedia;
        _rmMql = window.matchMedia('(prefers-reduced-motion: reduce)');
        _rmMatches = !!(_rmMql && _rmMql.matches);
        if (_rmMql && typeof _rmMql.addEventListener === 'function') {
            _rmMql.addEventListener('change', function(e) {
                _rmMatches = !!(e && e.matches);
            });
        }
    } else if (_rmMql) {
        _rmMatches = !!_rmMql.matches;
    }
    return _rmMatches;
}

function setsEqual(a, b) {
    if (a.size !== b.size) return false;
    if (a.size === 0) return true;
    var iter = a.values();
    for (var step = iter.next(); !step.done; step = iter.next()) {
        if (!b.has(step.value)) return false;
    }
    return true;
}

function sameProjectionCutoffAndSets(a, b) {
    if (!a || !b) return false;
    if (a.isFullBlock !== b.isFullBlock || a.cutoffContested !== b.cutoffContested) {
        return false;
    }
    if (a.isFullBlock && (a.cutoffFeeBig * b.cutoffVsizeBig !== b.cutoffFeeBig * a.cutoffVsizeBig)) {
        return false;
    }
    return setsEqual(a.included, b.included)
        && setsEqual(a.includedTail, b.includedTail)
        && setsEqual(a.excluded, b.excluded)
        && setsEqual(a.excludedTail, b.excludedTail);
}

function smoothstep01(t) {
    if (t <= 0) return 0;
    if (t >= 1) return 1;
    return t * t * (3 - 2 * t);
}

/**
 * Install (or clear with `null`) the compiled `NextBlockProjection` on `_hb`.
 * Intentionally does NOT invalidate column LOD caches (`col._lod`) so 5s
 * projection ticks incur zero GC or rebuild spikes. When a live tick changes
 * the cutoff or exception sets while the Next Block spotlight is active,
 * records a short-lived transition so evicted/promoted bricks fade smoothly
 * instead of snapping off in a single frame.
 * @param {HeartbeatState | null | undefined} _hb
 * @param {NextBlockProjectionRaw | null | undefined} raw
 * @param {{ animate?: boolean, nowSec?: number }=} opts
 * @returns {NextBlockProjectionIndex | null}
 */
export function installNextBlockProjection(_hb, raw, opts) {
    if (!_hb) return null;
    var prev = _hb._nextBlockProjection || null;
    var compiled = buildNextBlockIndex(raw);
    var animate = !opts || opts.animate !== false;
    if (animate && prev && compiled && sameProjectionCutoffAndSets(prev, compiled)) {
        // Cutoff and exception sets are identical: refresh metadata in place so
        // object identity (and `_excColsBySeg` WeakMap caches) stays intact
        // without triggering a spurious fade transition.
        prev.raw = compiled.raw;
        prev.generation = compiled.generation;
        prev.computedAt = compiled.computedAt;
        prev.packageAware = compiled.packageAware;
        prev.tiedAtCutoffCount = compiled.tiedAtCutoffCount;
        prev.tiedSlotsRemainingVb = compiled.tiedSlotsRemainingVb;
        prev.projectedTxCount = compiled.projectedTxCount;
        prev.projectedVbytes = compiled.projectedVbytes;
        prev.projectedWeight = compiled.projectedWeight;
        prev.projectedTotalFees = compiled.projectedTotalFees;
        prev.cpfpRescuedCount = compiled.cpfpRescuedCount;
        prev.parentBlockedCount = compiled.parentBlockedCount;
        return prev;
    }
    _hb._nextBlockProjection = compiled;

    if (!compiled || !animate) {
        _hb._nextBlockTransitions = null;
        return compiled;
    }
    if (!prev || !_hb._spotlightNextBlock || isReducedMotionPreferred()) {
        return compiled;
    }

    var nowSec = (opts && typeof opts.nowSec === 'number' && isFinite(opts.nowSec))
        ? opts.nowSec
        : (Date.now() / 1000);
    var prevList = _hb._nextBlockTransitions;
    var keptOlder = null;
    if (prevList && prevList.length > 0) {
        var last = prevList[prevList.length - 1];
        var lastAge = nowSec - last.startSec;
        if (lastAge >= 0 && lastAge < NEXT_BLOCK_TOTAL_FADE_SECS) {
            keptOlder = last;
        }
    }
    var entry = { prev: prev, next: compiled, startSec: nowSec };
    _hb._nextBlockTransitions = keptOlder ? [keptOlder, entry] : [entry];
    return compiled;
}

/**
 * Return per-frame smoothstep transition state for active Next-Block spotlight
 * fades, or `null` when idle/expired (auto-pruning expired entries with zero
 * per-frame allocations via a reusable frame object on `_hb`).
 * @param {HeartbeatState | null | undefined} _hb
 * @param {number} nowSec
 * @returns {NextBlockTransitionFrame | null}
 */
export function getActiveNextBlockTransition(_hb, nowSec) {
    if (!_hb || !_hb._nextBlockTransitions || _hb._nextBlockTransitions.length === 0) return null;
    if (isReducedMotionPreferred()) {
        _hb._nextBlockTransitions = null;
        return null;
    }
    var list = _hb._nextBlockTransitions;
    var writeIdx = 0;
    for (var i = 0; i < list.length; i++) {
        var tr = list[i];
        var age = nowSec - tr.startSec;
        if (age >= -1 && age < NEXT_BLOCK_TOTAL_FADE_SECS) {
            list[writeIdx++] = tr;
        }
    }
    list.length = writeIdx;
    if (writeIdx === 0) {
        _hb._nextBlockTransitions = null;
        return null;
    }

    var latest = list[writeIdx - 1];
    var elapsed = Math.max(0, nowSec - latest.startSec);
    var frame = _hb._nbTransFrame;
    if (!frame) {
        frame = {
            prev: null,
            w0: 1, w1: 1, w2: 1,
            olderPrev: null,
            olderW0: 1, olderW1: 1, olderW2: 1,
            olderEase: 1
        };
        _hb._nbTransFrame = frame;
    }
    frame.prev = latest.prev;
    frame.w0 = smoothstep01(elapsed / NEXT_BLOCK_FADE_SECS);
    frame.w1 = smoothstep01((elapsed - NEXT_BLOCK_WAVE_DELAY_SECS) / NEXT_BLOCK_FADE_SECS);
    frame.w2 = smoothstep01((elapsed - NEXT_BLOCK_WAVE_DELAY_SECS * 2) / NEXT_BLOCK_FADE_SECS);
    if (writeIdx >= 2) {
        var older = list[writeIdx - 2];
        var olderElapsed = Math.max(0, nowSec - older.startSec);
        frame.olderPrev = older.prev;
        frame.olderW0 = smoothstep01(olderElapsed / NEXT_BLOCK_FADE_SECS);
        frame.olderW1 = smoothstep01((olderElapsed - NEXT_BLOCK_WAVE_DELAY_SECS) / NEXT_BLOCK_FADE_SECS);
        frame.olderW2 = smoothstep01((olderElapsed - NEXT_BLOCK_WAVE_DELAY_SECS * 2) / NEXT_BLOCK_FADE_SECS);
        frame.olderEase = frame.olderW1;
    } else {
        frame.olderPrev = null;
        frame.olderW0 = 1;
        frame.olderW1 = 1;
        frame.olderW2 = 1;
        frame.olderEase = 1;
    }
    return frame;
}

/**
 * Deterministic pan-invariant ember wave index in `{0, 1, 2}` for staggered fades.
 */
export function nextBlockEmberWave(seedInt) {
    return ((((seedInt | 0) * 2654435761) >>> 0) % NEXT_BLOCK_WAVE_COUNT);
}

/**
 * Interpolate spotlight alpha smoothly between `fromTier` and `toTier` (`0`, `1`, `2`).
 */
export function evalNextBlockFadeAlpha(fromTier, toTier, ease, dimAlpha, midAlpha, highAlpha) {
    var fromA = fromTier === 2 ? highAlpha : (fromTier === 1 ? midAlpha : dimAlpha);
    var toA = toTier === 2 ? highAlpha : (toTier === 1 ? midAlpha : dimAlpha);
    return fromA + (toA - fromA) * ease;
}

/**
 * @param {HeartbeatState | null | undefined} _hb
 * @returns {NextBlockProjectionIndex | null}
 */
export function getNextBlockProjection(_hb) {
    return (_hb && _hb._nextBlockProjection) ? _hb._nextBlockProjection : null;
}

/**
 * Exact integer comparison of `fee / vsize` vs `cutoffFee / cutoffVsize`,
 * returning `-1`, `0`, or `1`. Mirrors Rust `compare_fee_rate` (u128) 1:1.
 * Uses zero-alloc safe IEEE-754 integers for normal mainnet values and falls
 * back to `BigInt` for extreme values above `8e9` sats or `1e6` vB.
 * @param {number} fee
 * @param {number} vsize
 * @param {NextBlockProjectionIndex} proj
 * @returns {-1 | 0 | 1}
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
 * @param {Blip | null | undefined} blip
 * @param {NextBlockProjectionIndex | null | undefined} proj
 * @returns {NextBlockClassification}
 */
export function classifyBlipNextBlock(blip, proj) {
    if (!proj || !blip) return 'pending';
    if (blip.feePending || blip.fee == null || blip.vsize == null
        || !isFinite(blip.fee) || !isFinite(blip.vsize) || blip.fee < 0 || blip.vsize <= 0) {
        return 'pending';
    }
    if (blip.txid) {
        var key = getBlipNbKey(blip);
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
 * @param {Blip | null | undefined} blip
 * @param {NextBlockProjectionIndex | null | undefined} proj
 * @returns {boolean}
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
 * @param {Blip | null | undefined} blip
 * @param {NextBlockProjectionIndex | null | undefined} proj
 * @returns {TooltipLineObject | null}
 */
export function formatNextBlockTooltipLine(blip, proj) {
    var st = classifyBlipNextBlock(blip, proj);
    if (st === 'likely_in_cpfp') {
        return { text: 'Next Block \u00b7 Pulled in via CPFP', color: '#9fd0b6' };
    }
    if (st === 'likely_in') {
        return { text: 'Next Block \u00b7 Likely in', color: '#9fd0b6' };
    }
    if (st === 'contested_floor') {
        return {
            text: 'Next Block \u00b7 Contested at floor (' + formatCutoffShort(proj) + ' sat/vB)',
            color: '#e5b83b'
        };
    }
    if (st === 'later_blocked') {
        return { text: 'Next Block \u00b7 Blocked by lower-fee parent', color: '#f7931a' };
    }
    if (st === 'later') {
        var key = blip && blip.txid ? getBlipNbKey(blip) : '';
        if (key && /** @type {NextBlockProjectionIndex} */ (proj).excludedTail.size > 0 && /** @type {NextBlockProjectionIndex} */ (proj).excludedTail.has(key)) {
            return {
                text: 'Next Block \u00b7 Later block (too large for remaining space)',
                color: '#cbd5e1'
            };
        }
        return {
            text: 'Next Block \u00b7 Later block (< ' + formatCutoffShort(proj) + ' sat/vB)',
            color: '#cbd5e1'
        };
    }
    return null;
}
