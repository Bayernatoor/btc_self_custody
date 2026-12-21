// heartbeat-projection.js: Pure client-side multi-block (+1..+4) projection classifier.
//
// Evaluates the server-broadcast `NextBlockProjection` ("cutoff + exceptions"
// across Block +1 and optional `upcoming_blocks` +2..+4) using exact integer
// cross-multiplication so JS canvas spotlights, tooltips, and stepping maintain
// 100.000% parity with Rust `block_projection.rs` at 60 FPS with zero per-frame
// allocations.

export var NEXT_BLOCK_ACCENT_RGB = [247, 147, 26]; // Bitcoin orange (#f7931a)
export var BLOCK_SPOTLIGHT_ALL_MASK = 0x0f; // 4-bit mask covering Blocks +1..+4

// Depth-stepped accent RGBs & RGBA prefixes matching `PROJECTED_BLOCK_ACCENTS`
// in `xray_bar.rs` 1:1. True 4-quadrant tetrad: `+1` Bitcoin orange, `+2` sky
// cyan, `+3` electric lime, and `+4` soft violet (OKLab dE >= 22 across every
// adjacent pair in both normal and red-green colorblind vision).
export var PROJECTED_BLOCK_ACCENT_RGB = [
    [247, 147, 26],  // Block +1 (Next Block): #f7931a
    [56, 189, 248],  // Block +2: #38bdf8
    [163, 230, 53],  // Block +3: #a3e635
    [155, 130, 243]  // Block +4: #9b82f3
];

export var PROJECTED_BLOCK_COLOR_PREFIX = [
    'rgba(247, 147, 26, ',
    'rgba(56, 189, 248, ',
    'rgba(163, 230, 53, ',
    'rgba(155, 130, 243, '
];

// Relative-to-selection depth opacities for multi-block spotlights (rank 0..3:
// earliest selected block is always 1.00 so e.g. `+3 + +4` stays bright).
export var PROJECTED_BLOCK_DEPTH_ALPHA = [1.00, 0.84, 0.70, 0.58];

/**
 * Normalize a legacy boolean or 4-bit numeric projected-block mask into `0..=15`.
 * @param {number | boolean | null | undefined} val
 * @returns {number}
 */
export function normalizeBlockMask(val) {
    if (typeof val === 'number' && isFinite(val) && val > 0) {
        return (val & BLOCK_SPOTLIGHT_ALL_MASK) >>> 0;
    }
    return val === true ? 1 : 0;
}

/**
 * Resolve the active 4-bit projected-block spotlight mask from `_hb`.
 * Preserves legacy tests that toggle `_hb._spotlightNextBlock` directly.
 * @param {HeartbeatState | null | undefined} _hb
 * @returns {number}
 */
export function activeSpotlightBlockMask(_hb) {
    if (!_hb) return 0;
    if (typeof _hb._spotlightBlockMask === 'number' && _hb._spotlightBlockMask > 0) {
        return (_hb._spotlightBlockMask & BLOCK_SPOTLIGHT_ALL_MASK) >>> 0;
    }
    return _hb._spotlightNextBlock ? 1 : 0;
}

/**
 * Accent RGB color for the active 4-bit projected-block mask (lowest selected block).
 * @param {number} blockMask
 * @returns {number[]}
 */
export function blockMaskAccent(blockMask) {
    var m = normalizeBlockMask(blockMask);
    for (var i = 0; i < 4; i++) {
        if ((m & (1 << i)) !== 0) return PROJECTED_BLOCK_ACCENT_RGB[i];
    }
    return NEXT_BLOCK_ACCENT_RGB;
}

/**
 * Return the `rgba(r, g, b, ` fill prefix for projected block `1..=4`, or `null`.
 * @param {number} blockOffset
 * @returns {string | null}
 */
export function blockOffsetColorPrefix(blockOffset) {
    if (blockOffset >= 1 && blockOffset <= 4) {
        return PROJECTED_BLOCK_COLOR_PREFIX[blockOffset - 1];
    }
    return null;
}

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

// Monotonic integer epoch assigned to every compiled projection index so
// per-blip and per-column caches store integer epochs instead of object
// references (preventing old projection indices + 14 Sets from staying pinned
// in RAM across hours/days of live updates).
var _nextProjEpoch = 1;

/**
 * Compact 16-char (64-bit) suffix key matching Rust `block_projection::exception_key`
 * (lowercased to stay case-insensitive with Rust's `u64` hex parser).
 * @param {string} txid
 * @returns {string}
 */
export function exceptionKey(txid) {
    if (typeof txid !== 'string') return '';
    var s = txid.length > 16 ? txid.slice(-16) : txid;
    return s.toLowerCase();
}

// Zero-allocation 4-hex-char parser returning `0..=65535`, or `-1` if any char is non-hex.
function parseHex4(str, off) {
    var acc = 0;
    for (var i = 0; i < 4; i++) {
        var c = str.charCodeAt(off + i);
        var d;
        if (c >= 48 && c <= 57) d = c - 48;
        else if (c >= 97 && c <= 102) d = c - 87;
        else if (c >= 65 && c <= 70) d = c - 55;
        else return -1;
        acc = (acc << 4) | d;
    }
    return acc;
}

// Validate all 16 chars of an exception key as ASCII hex so the 64K-bit Bloom
// filter stays exact (case-insensitive) on mainnet/regtest while short synthetic
// test keys fall back seamlessly to the exact Set checks.
function isHex16(str) {
    if (str.length !== 16) return false;
    for (var i = 0; i < 16; i++) {
        var c = str.charCodeAt(i);
        if (!((c >= 48 && c <= 57) || (c >= 97 && c <= 102) || (c >= 65 && c <= 70))) {
            return false;
        }
    }
    return true;
}

/**
 * Return (and cache on `blip._nbKey`, `_nbH1`, `_nbH2`) the 16-char suffix key
 * and two independent 16-bit Bloom probes so 60fps classification never allocates
 * `txid.slice(-16)` or re-parses hex across 5-second projection ticks.
 * @param {Blip | null | undefined} blip
 * @returns {string}
 */
export function getBlipNbKey(blip) {
    if (!blip || typeof blip.txid !== 'string' || blip.txid.length === 0) return '';
    if (blip._nbKeyTxid === blip.txid && typeof blip._nbKey === 'string' && blip._nbKey.length > 0) {
        return blip._nbKey;
    }
    var txid = blip.txid;
    var k = exceptionKey(txid);
    blip._nbKeyTxid = txid;
    blip._nbKey = k;
    if (txid.length >= 16) {
        var h1 = parseHex4(txid, txid.length - 16);
        var h2 = parseHex4(txid, txid.length - 4);
        blip._nbH1 = (h1 >= 0 && h2 >= 0) ? h1 : -1;
        blip._nbH2 = (h1 >= 0 && h2 >= 0) ? h2 : -1;
    } else {
        blip._nbH1 = -1;
        blip._nbH2 = -1;
    }
    return k;
}

function buildKeySet(list, bloomState) {
    var set = new Set();
    if (Array.isArray(list) && list.length > 0) {
        for (var i = 0; i < list.length; i++) {
            var item = list[i];
            if (typeof item !== 'string' || item.length === 0) continue;
            var k = exceptionKey(item);
            set.add(k);
            if (bloomState) {
                bloomState.count++;
                if (bloomState.valid) {
                    if (isHex16(k)) {
                        if (!bloomState.bits) bloomState.bits = new Uint32Array(2048);
                        var h1 = parseHex4(k, 0);
                        var h2 = parseHex4(k, 12);
                        bloomState.bits[h1 >>> 5] |= (1 << (h1 & 31));
                        bloomState.bits[h2 >>> 5] |= (1 << (h2 & 31));
                    } else {
                        bloomState.valid = false;
                        bloomState.bits = null;
                    }
                }
            }
        }
    }
    return set;
}

/**
 * Compile a raw JSON `NextBlockProjection` payload into an O(1) indexed object
 * with pre-built `Set`s, a 64K-bit 2-probe Bloom filter (skipping all 14 Set
 * lookups for ~99.5% of non-exception transactions), and pre-converted `BigInt`
 * cutoff terms.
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
    var bloomState = { count: 0, valid: true, bits: /** @type {Uint32Array | null} */ (null) };
    var included = buildKeySet(raw.included_exceptions, bloomState);
    var includedTail = buildKeySet(raw.included_tail_exceptions, bloomState);
    var excluded = buildKeySet(raw.excluded_exceptions, bloomState);
    var excludedTail = buildKeySet(raw.excluded_tail_exceptions, bloomState);
    var laterParentBlocked = buildKeySet(raw.later_parent_blocked_exceptions, bloomState);
    var b1Through = (typeof raw.contested_through_block === 'number' && isFinite(raw.contested_through_block))
        ? Math.trunc(raw.contested_through_block)
        : 0;
    if (b1Through < 0 || b1Through > 4) b1Through = 0;
    var b1Dom = (typeof raw.contested_dominant_block === 'number' && isFinite(raw.contested_dominant_block))
        ? Math.trunc(raw.contested_dominant_block)
        : 0;
    if (b1Dom < 1 || b1Dom > 4) b1Dom = 0;
    /** @type {UpcomingBlockIndex[]} */
    var upcoming = [];
    var seenOffsets = 0;
    if (Array.isArray(raw.upcoming_blocks)) {
        for (var ui = 0; ui < raw.upcoming_blocks.length; ui++) {
            var uRaw = raw.upcoming_blocks[ui];
            if (!uRaw || typeof uRaw !== 'object') continue;
            var uOffset = (typeof uRaw.block_offset === 'number' && isFinite(uRaw.block_offset))
                ? Math.trunc(uRaw.block_offset)
                : 0;
            if (uOffset < 2 || uOffset > 4) continue;
            var uBit = 1 << uOffset;
            if ((seenOffsets & uBit) !== 0) continue;
            seenOffsets |= uBit;
            var uFull = !!uRaw.is_full_block;
            var uCf = (typeof uRaw.cutoff_fee === 'number' && isFinite(uRaw.cutoff_fee) && uRaw.cutoff_fee >= 0)
                ? Math.trunc(uRaw.cutoff_fee)
                : 0;
            var uCv = (typeof uRaw.cutoff_vsize === 'number' && isFinite(uRaw.cutoff_vsize) && uRaw.cutoff_vsize >= 1)
                ? Math.trunc(uRaw.cutoff_vsize)
                : 1;
            var uThrough = (typeof uRaw.contested_through_block === 'number' && isFinite(uRaw.contested_through_block))
                ? Math.trunc(uRaw.contested_through_block)
                : 0;
            if (uThrough < uOffset || uThrough > 4) uThrough = 0;
            var uDom = (typeof uRaw.contested_dominant_block === 'number' && isFinite(uRaw.contested_dominant_block))
                ? Math.trunc(uRaw.contested_dominant_block)
                : 0;
            if (uDom < uOffset || uDom > 4) uDom = 0;
            upcoming.push({
                blockOffset: uOffset,
                isFullBlock: uFull,
                cutoffFee: uCf,
                cutoffVsize: uCv,
                cutoffFeeBig: BigInt(uCf),
                cutoffVsizeBig: BigInt(uCv),
                cutoffRate: uFull ? (uCf / uCv) : 0,
                cutoffContested: !!uRaw.cutoff_contested,
                contestedThroughBlock: uThrough,
                contestedDominantBlock: uDom,
                tiedAtCutoffCount: typeof uRaw.tied_at_cutoff_count === 'number' ? uRaw.tied_at_cutoff_count : 0,
                tiedSlotsRemainingVb: typeof uRaw.tied_slots_remaining_vb === 'number' ? uRaw.tied_slots_remaining_vb : 0,
                txCount: typeof uRaw.tx_count === 'number' ? uRaw.tx_count : 0,
                vbytes: typeof uRaw.vbytes === 'number' ? uRaw.vbytes : 0,
                weight: typeof uRaw.weight === 'number' ? uRaw.weight : 0,
                totalFees: typeof uRaw.total_fees === 'number' ? uRaw.total_fees : 0,
                cpfpRescuedCount: typeof uRaw.cpfp_rescued_count === 'number' ? uRaw.cpfp_rescued_count : 0,
                included: buildKeySet(uRaw.included_exceptions, bloomState),
                includedTail: buildKeySet(uRaw.included_tail_exceptions, bloomState),
                excluded: buildKeySet(uRaw.excluded_exceptions, bloomState)
            });
        }
        if (upcoming.length > 1) {
            upcoming.sort(function(a, b) { return a.blockOffset - b.blockOffset; });
        }
    }
    return {
        epoch: _nextProjEpoch++,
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
        contestedThroughBlock: b1Through,
        contestedDominantBlock: b1Dom,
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
        excludedTail: excludedTail,
        laterParentBlocked: laterParentBlocked,
        upcoming: upcoming,
        hasAnyExceptions: bloomState.count > 0,
        excBloom: (bloomState.count > 0 && bloomState.valid) ? bloomState.bits : null,
        excBloomValid: bloomState.count > 0 && bloomState.valid && bloomState.bits !== null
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
    if (a.isFullBlock !== b.isFullBlock
        || a.cutoffContested !== b.cutoffContested
        || a.contestedThroughBlock !== b.contestedThroughBlock
        || a.contestedDominantBlock !== b.contestedDominantBlock) {
        return false;
    }
    if (a.isFullBlock && (a.cutoffFeeBig * b.cutoffVsizeBig !== b.cutoffFeeBig * a.cutoffVsizeBig)) {
        return false;
    }
    if (!setsEqual(a.included, b.included)
        || !setsEqual(a.includedTail, b.includedTail)
        || !setsEqual(a.excluded, b.excluded)
        || !setsEqual(a.excludedTail, b.excludedTail)
        || !setsEqual(a.laterParentBlocked, b.laterParentBlocked)) {
        return false;
    }
    var aUp = a.upcoming || [];
    var bUp = b.upcoming || [];
    if (aUp.length !== bUp.length) return false;
    for (var i = 0; i < aUp.length; i++) {
        var ua = aUp[i];
        var ub = bUp[i];
        if (ua.blockOffset !== ub.blockOffset
            || ua.isFullBlock !== ub.isFullBlock
            || ua.cutoffContested !== ub.cutoffContested
            || ua.contestedThroughBlock !== ub.contestedThroughBlock
            || ua.contestedDominantBlock !== ub.contestedDominantBlock) {
            return false;
        }
        if (ua.isFullBlock && (ua.cutoffFeeBig * ub.cutoffVsizeBig !== ub.cutoffFeeBig * ua.cutoffVsizeBig)) {
            return false;
        }
        if (!setsEqual(ua.included, ub.included)
            || !setsEqual(ua.includedTail, ub.includedTail)
            || !setsEqual(ua.excluded, ub.excluded)) {
            return false;
        }
    }
    return true;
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
        // `prev.epoch` (and per-blip/per-column epoch caches) stays intact
        // without triggering a spurious fade transition.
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
        if (prev.upcoming && compiled.upcoming) {
            for (var ui = 0; ui < prev.upcoming.length && ui < compiled.upcoming.length; ui++) {
                var pu = prev.upcoming[ui];
                var cu = compiled.upcoming[ui];
                pu.tiedAtCutoffCount = cu.tiedAtCutoffCount;
                pu.tiedSlotsRemainingVb = cu.tiedSlotsRemainingVb;
                pu.txCount = cu.txCount;
                pu.vbytes = cu.vbytes;
                pu.weight = cu.weight;
                pu.totalFees = cu.totalFees;
                pu.cpfpRescuedCount = cu.cpfpRescuedCount;
            }
        }
        return prev;
    }
    _hb._nextBlockProjection = compiled;

    if (!compiled || !animate) {
        _hb._nextBlockTransitions = null;
        if (_hb._nbTransFrame) {
            _hb._nbTransFrame.prev = null;
            _hb._nbTransFrame.olderPrev = null;
        }
        return compiled;
    }
    if (!prev || activeSpotlightBlockMask(_hb) === 0 || isReducedMotionPreferred()) {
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
    if (!_hb || !_hb._nextBlockTransitions || _hb._nextBlockTransitions.length === 0) {
        if (_hb && _hb._nbTransFrame && (_hb._nbTransFrame.prev || _hb._nbTransFrame.olderPrev)) {
            _hb._nbTransFrame.prev = null;
            _hb._nbTransFrame.olderPrev = null;
        }
        return null;
    }
    if (isReducedMotionPreferred()) {
        _hb._nextBlockTransitions = null;
        if (_hb._nbTransFrame) {
            _hb._nbTransFrame.prev = null;
            _hb._nbTransFrame.olderPrev = null;
        }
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
        if (_hb._nbTransFrame) {
            _hb._nbTransFrame.prev = null;
            _hb._nbTransFrame.olderPrev = null;
        }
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
    return ((Math.imul(seedInt | 0, 0x9E3779B1) >>> 0) % NEXT_BLOCK_WAVE_COUNT);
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
 * @param {NextBlockProjectionIndex | UpcomingBlockIndex} proj
 * @returns {-1 | 0 | 1}
 */
export function compareFeeRateExact(fee, vsize, proj) {
    if (typeof fee !== 'number' || typeof vsize !== 'number'
        || !isFinite(fee) || !isFinite(vsize) || fee < 0 || vsize < 1) {
        return -1;
    }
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
 * Compute the highest projected block (`startBlock..=4`) reached by overflow
 * from a contested fee-rate floor. Mirrors Rust `contested_through_block` 1:1.
 * @param {NextBlockProjectionIndex} proj
 * @param {number} startBlock
 * @param {NextBlockProjectionIndex | UpcomingBlockIndex} floorSrc
 * @returns {number}
 */
export function contestedThroughBlock(proj, startBlock, floorSrc) {
    var explicit = (floorSrc && typeof floorSrc.contestedThroughBlock === 'number')
        ? floorSrc.contestedThroughBlock
        : 0;
    if (explicit >= startBlock && explicit <= 4) {
        return explicit;
    }
    var through = startBlock;
    var upcoming = proj.upcoming;
    if (!upcoming || upcoming.length === 0) return through;
    for (var nextOff = startBlock + 1; nextOff <= 4; nextOff++) {
        var found = null;
        for (var i = 0; i < upcoming.length; i++) {
            if (upcoming[i].blockOffset === nextOff) {
                found = upcoming[i];
                break;
            }
        }
        if (!found) break;
        through = found.blockOffset;
        var sameFloor = found.isFullBlock
            && found.cutoffContested
            && compareFeeRateExact(floorSrc.cutoffFee, floorSrc.cutoffVsize, found) === 0;
        if (!sameFloor) break;
    }
    return through > 4 ? 4 : through;
}

// Reusable zero-GC classification result for 60fps per-blip rendering loops.
/** @type {BlockClassification} */
var _classifyOut = { block: 0, throughBlock: 0, state: 'pending' };

// Compact 9-bit SMI packing for `(block, through, state)` across 3 projection
// cache slots per blip, keeping every blip monomorphic in V8 with zero
// dictionary-mode shape transitions on 60k+ brick mempools.
/** @type {BlockClassificationState[]} */
var PROJ_STATES = ['pending', 'in', 'cpfp', 'contested', 'later', 'later_blocked'];

function packBlockClass(block, through, state) {
    var sc = state === 'in' ? 1
        : (state === 'cpfp' ? 2
            : (state === 'contested' ? 3
                : (state === 'later' ? 4
                    : (state === 'later_blocked' ? 5 : 0))));
    return (block & 7) | ((through & 7) << 3) | (sc << 6);
}

// Fast Bloom-filter probe: returns `false` when `blip.txid` is guaranteed NOT
// to appear in ANY of the 14 exception Sets on `proj`, avoiding all 14 Set.has()
// lookups for ~99.5% of mempool transactions on Frame 1 after a projection tick.
export function mayHitProjectionException(blip, txidVal, proj) {
    if (!proj.hasAnyExceptions || !txidVal) return false;
    if (!proj.excBloomValid || !proj.excBloom) return true;
    var h1 = blip._nbH1;
    if (blip._nbKeyTxid !== txidVal || h1 === undefined || h1 === -2) {
        if (txidVal.length >= 16) {
            h1 = parseHex4(txidVal, txidVal.length - 16);
            var h2Init = parseHex4(txidVal, txidVal.length - 4);
            blip._nbKeyTxid = txidVal;
            blip._nbKey = '';
            if (h1 >= 0 && h2Init >= 0) {
                blip._nbH1 = h1;
                blip._nbH2 = h2Init;
            } else {
                blip._nbH1 = -1;
                blip._nbH2 = -1;
                return true;
            }
        } else {
            blip._nbKeyTxid = txidVal;
            blip._nbKey = '';
            blip._nbH1 = -1;
            blip._nbH2 = -1;
            return true;
        }
    }
    if (h1 < 0) return true;
    var h2 = /** @type {number} */ (blip._nbH2);
    var bl = proj.excBloom;
    return ((bl[h1 >>> 5] & (1 << (h1 & 31))) !== 0)
        && ((bl[h2 >>> 5] & (1 << (h2 & 31))) !== 0);
}

/**
 * Classify a canvas blip across all projected blocks (`+1..=+4`, contested
 * floor span, `later`, or `pending`) with O(1) 3-slot monomorphic SMI caching,
 * a 64K-bit Bloom filter fast path (zero Set lookups for ~99.5% of bricks), and
 * zero per-call allocations when `out` is omitted.
 * Mirrors Rust `NextBlockIndex::classify_block` 1:1.
 * @param {Blip | null | undefined} blip
 * @param {NextBlockProjectionIndex | null | undefined} proj
 * @param {BlockClassification=} out
 * @returns {BlockClassification}
 */
export function classifyBlipBlock(blip, proj, out) {
    var res = out || _classifyOut;
    if (!proj || !blip) {
        res.block = 0;
        res.throughBlock = 0;
        res.state = 'pending';
        return res;
    }
    var pend = !!blip.feePending;
    var feeVal = blip.fee;
    var vsizeVal = blip.vsize;
    var txidVal = blip.txid;

    // 3-slot monomorphic SMI cache keyed by integer `proj.epoch` (never holds
    // projection object references, so stale generations GC immediately).
    var projEpoch = proj.epoch || 0;
    var metaValid = blip._projTxid === txidVal
        && blip._projFee === feeVal
        && blip._projVsize === vsizeVal
        && blip._projPend === pend;
    if (metaValid && projEpoch > 0) {
        var hitPack = -1;
        if (blip._projEpoch === projEpoch) {
            hitPack = /** @type {number} */ (blip._projPack);
        } else if (blip._projPrevEpoch === projEpoch) {
            hitPack = /** @type {number} */ (blip._projPrevPack);
        } else if (blip._projOlderEpoch === projEpoch) {
            hitPack = /** @type {number} */ (blip._projOlderPack);
        }
        if (hitPack >= 0) {
            res.block = hitPack & 7;
            res.throughBlock = (hitPack >>> 3) & 7;
            res.state = PROJ_STATES[hitPack >>> 6] || 'pending';
            return res;
        }
    } else if (!metaValid) {
        blip._projTxid = txidVal;
        blip._projFee = feeVal;
        blip._projVsize = vsizeVal;
        blip._projPend = pend;
        blip._projEpoch = 0;
        blip._projPrevEpoch = 0;
        blip._projOlderEpoch = 0;
    }

    var block = 0;
    var through = 0;
    /** @type {BlockClassificationState} */
    var state = 'pending';

    if (!pend && typeof feeVal === 'number' && typeof vsizeVal === 'number'
        && isFinite(feeVal) && isFinite(vsizeVal) && feeVal >= 0 && vsizeVal >= 1) {
        var checkExc = mayHitProjectionException(blip, txidVal, proj);
        if (!checkExc) {
            // Fast path (~99.5% of mempool bricks): guaranteed absent from all
            // 14 exception sets -> pure integer cross-multiplication only.
            if (!proj.isFullBlock) {
                block = 1;
                through = 1;
                state = 'in';
            } else {
                var cmp1 = compareFeeRateExact(feeVal, vsizeVal, proj);
                if (cmp1 > 0) {
                    block = 1;
                    through = 1;
                    state = 'in';
                } else if (cmp1 === 0) {
                    if (proj.cutoffContested) {
                        block = 1;
                        through = contestedThroughBlock(proj, 1, proj);
                        state = 'contested';
                    } else {
                        block = 1;
                        through = 1;
                        state = 'in';
                    }
                } else {
                    state = 'later';
                    var upFast = proj.upcoming;
                    if (upFast && upFast.length > 0) {
                        for (var fi = 0; fi < upFast.length; fi++) {
                            var uf = upFast[fi];
                            if (!uf.isFullBlock) {
                                block = uf.blockOffset;
                                through = uf.blockOffset;
                                state = 'in';
                                break;
                            }
                            var cmpF = compareFeeRateExact(feeVal, vsizeVal, uf);
                            if (cmpF > 0) {
                                block = uf.blockOffset;
                                through = uf.blockOffset;
                                state = 'in';
                                break;
                            }
                            if (cmpF === 0) {
                                if (uf.cutoffContested) {
                                    block = uf.blockOffset;
                                    through = contestedThroughBlock(proj, uf.blockOffset, uf);
                                    state = 'contested';
                                } else {
                                    block = uf.blockOffset;
                                    through = uf.blockOffset;
                                    state = 'in';
                                }
                                break;
                            }
                        }
                    }
                }
            }
        } else {
            var key = txidVal ? getBlipNbKey(blip) : '';
            if (key && proj.laterParentBlocked && proj.laterParentBlocked.size > 0 && proj.laterParentBlocked.has(key)) {
                state = 'later_blocked';
            } else {
                var b1 = classifyBlipNextBlock(blip, proj);
                if (b1 === 'pending') {
                    state = 'pending';
                } else if (b1 === 'likely_in') {
                    block = 1;
                    through = 1;
                    state = 'in';
                } else if (b1 === 'likely_in_cpfp') {
                    block = 1;
                    through = 1;
                    state = 'cpfp';
                } else if (b1 === 'contested_floor') {
                    block = 1;
                    through = contestedThroughBlock(proj, 1, proj);
                    state = 'contested';
                } else {
                    var upcoming = proj.upcoming;
                    if (!upcoming || upcoming.length === 0) {
                        state = (b1 === 'later_blocked') ? 'later_blocked' : 'later';
                    } else {
                        state = 'later';
                        for (var i = 0; i < upcoming.length; i++) {
                            var u = upcoming[i];
                            if (key) {
                                if (u.included.size > 0 && u.included.has(key)) {
                                    block = u.blockOffset;
                                    through = u.blockOffset;
                                    state = 'cpfp';
                                    break;
                                }
                                if (u.includedTail.size > 0 && u.includedTail.has(key)) {
                                    block = u.blockOffset;
                                    through = u.blockOffset;
                                    state = 'in';
                                    break;
                                }
                                if (u.excluded.size > 0 && u.excluded.has(key)) {
                                    continue;
                                }
                            }
                            if (!u.isFullBlock) {
                                block = u.blockOffset;
                                through = u.blockOffset;
                                state = 'in';
                                break;
                            }
                            var cmp = compareFeeRateExact(feeVal, vsizeVal, u);
                            if (cmp > 0) {
                                block = u.blockOffset;
                                through = u.blockOffset;
                                state = 'in';
                                break;
                            }
                            if (cmp === 0) {
                                if (u.cutoffContested) {
                                    block = u.blockOffset;
                                    through = contestedThroughBlock(proj, u.blockOffset, u);
                                    state = 'contested';
                                } else {
                                    block = u.blockOffset;
                                    through = u.blockOffset;
                                    state = 'in';
                                }
                                break;
                            }
                        }
                    }
                }
            }
        }
    }

    // Shift previous slots down only when storing a different projection epoch.
    if (projEpoch > 0) {
        if (blip._projEpoch && blip._projEpoch !== projEpoch) {
            if (blip._projPrevEpoch && blip._projPrevEpoch !== projEpoch) {
                blip._projOlderEpoch = blip._projPrevEpoch;
                blip._projOlderPack = blip._projPrevPack;
            }
            blip._projPrevEpoch = blip._projEpoch;
            blip._projPrevPack = blip._projPack;
        }
        blip._projEpoch = projEpoch;
        blip._projPack = packBlockClass(block, through, state);
    }

    res.block = block;
    res.throughBlock = through;
    res.state = state;
    return res;
}

/**
 * True when `blip` matches any active bit in the 4-bit `blockMask` (`0..=15`).
 * Zero allocations.
 * @param {Blip | null | undefined} blip
 * @param {NextBlockProjectionIndex | null | undefined} proj
 * @param {number | boolean} blockMaskOrBool
 * @returns {boolean}
 */
export function blipMatchesBlockMask(blip, proj, blockMaskOrBool) {
    var mask = normalizeBlockMask(blockMaskOrBool);
    if (mask === 0) return true;
    var c = classifyBlipBlock(blip, proj);
    if (c.state === 'in' || c.state === 'cpfp') {
        return c.block >= 1 && c.block <= 4 && ((mask & (1 << (c.block - 1))) !== 0);
    }
    if (c.state === 'contested') {
        for (var b = c.block; b <= c.throughBlock && b <= 4; b++) {
            if (b >= 1 && ((mask & (1 << (b - 1))) !== 0)) return true;
        }
    }
    return false;
}

// Resolve the server-reported dominant block (`startBlock..=throughBlock`)
// holding the largest vB share of a multi-block contested floor, or `0`.
function contestedDominantBlock(proj, startBlock, throughBlock) {
    if (!proj || throughBlock <= startBlock) return 0;
    var dom = 0;
    if (startBlock === 1) {
        dom = proj.contestedDominantBlock || 0;
    } else if (proj.upcoming) {
        for (var i = 0; i < proj.upcoming.length; i++) {
            if (proj.upcoming[i].blockOffset === startBlock) {
                dom = proj.upcoming[i].contestedDominantBlock || 0;
                break;
            }
        }
    }
    return (dom >= startBlock && dom <= throughBlock && dom <= 4) ? dom : 0;
}

/**
 * Return the representative selected block (`1..=4`) matched by `blip` under
 * `blockMask`, or `0` when not matched. For multi-block contested floors,
 * prefers the server-reported dominant block (largest vB share) when selected
 * so a small spillover in an earlier block does not visually hide the later
 * block that actually carries most of the wall. Zero allocations.
 * @param {Blip | null | undefined} blip
 * @param {NextBlockProjectionIndex | null | undefined} proj
 * @param {number | boolean} blockMask
 * @returns {number}
 */
export function blipMatchedBlockOffset(blip, proj, blockMask) {
    var mask = normalizeBlockMask(blockMask);
    if (mask === 0) return 0;
    var c = classifyBlipBlock(blip, proj);
    if (c.state === 'in' || c.state === 'cpfp') {
        return (c.block >= 1 && c.block <= 4 && ((mask & (1 << (c.block - 1))) !== 0)) ? c.block : 0;
    }
    if (c.state === 'contested') {
        var dom = contestedDominantBlock(proj, c.block, c.throughBlock);
        if (dom >= 1 && ((mask & (1 << (dom - 1))) !== 0)) {
            return dom;
        }
        for (var b = c.block; b <= c.throughBlock && b <= 4; b++) {
            if (b >= 1 && ((mask & (1 << (b - 1))) !== 0)) return b;
        }
    }
    return 0;
}

// Count how many selected bits strictly precede `blockOffset` (`1..=4`) inside `mask`,
// yielding relative selection rank `0..=3` so earliest selected block is always brightest.
function selectedBlockRank(mask, blockOffset) {
    var lower = mask & ((1 << (blockOffset - 1)) - 1);
    var rank = 0;
    while (lower !== 0) {
        rank += lower & 1;
        lower >>>= 1;
    }
    return rank;
}

/**
 * Return the stepped spotlight depth tier in `0..=4` for `blip` under `blockMask`:
 *   - Single block selected: solid -> `4` (1.00), contested -> `1` (0.58), miss -> `0` (0.10).
 *   - Multiple blocks selected: relative to the active selection so the earliest
 *     selected block is always `4` (1.00), followed by `3` (0.84), `2` (0.70), `1` (0.58).
 *     Contested matches step 1 level softer (`max(1, solidTier - 1)`).
 * Zero allocations.
 * @param {Blip | null | undefined} blip
 * @param {NextBlockProjectionIndex | null | undefined} proj
 * @param {number | boolean} blockMask
 * @returns {number}
 */
export function blipBlockSpotlightTier(blip, proj, blockMask) {
    var mask = normalizeBlockMask(blockMask);
    if (mask === 0) return 4;
    var c = classifyBlipBlock(blip, proj);
    var multi = (mask & (mask - 1)) !== 0;
    if (c.state === 'in' || c.state === 'cpfp') {
        if (c.block < 1 || c.block > 4 || ((mask & (1 << (c.block - 1))) === 0)) {
            return 0;
        }
        if (!multi) return 4;
        return 4 - selectedBlockRank(mask, c.block);
    }
    if (c.state === 'contested') {
        var matchedBlock = 0;
        var dom = contestedDominantBlock(proj, c.block, c.throughBlock);
        if (dom >= 1 && ((mask & (1 << (dom - 1))) !== 0)) {
            matchedBlock = dom;
        } else {
            for (var b = c.block; b <= c.throughBlock && b <= 4; b++) {
                if (b >= 1 && ((mask & (1 << (b - 1))) !== 0)) {
                    matchedBlock = b;
                    break;
                }
            }
        }
        if (matchedBlock === 0) return 0;
        if (!multi) return 1;
        var solidTier = 4 - selectedBlockRank(mask, matchedBlock);
        return solidTier > 1 ? (solidTier - 1) : 1;
    }
    return 0;
}

/**
 * Map a 5-level spotlight tier (`0..=4`) to its CSS alpha value, backed by
 * `PROJECTED_BLOCK_DEPTH_ALPHA` (`[1.00, 0.84, 0.70, 0.58]`).
 * @param {number} tier
 * @param {number} dimAlpha
 * @param {number} highAlpha
 * @returns {number}
 */
export function spotlightTierToAlpha(tier, dimAlpha, highAlpha) {
    if (tier >= 4) return highAlpha;
    if (tier === 3) return PROJECTED_BLOCK_DEPTH_ALPHA[1];
    if (tier === 2) return PROJECTED_BLOCK_DEPTH_ALPHA[2];
    if (tier === 1) return PROJECTED_BLOCK_DEPTH_ALPHA[3];
    return dimAlpha;
}

/**
 * Compute the lowest fee-rate cutoff across all selected blocks in `blockMask`
 * (including earlier contested floor spans that spill into any selected block),
 * or `0` if any selected block is not full (so LOD never skips valid columns).
 * @param {NextBlockProjectionIndex | null | undefined} proj
 * @param {number | boolean} blockMask
 * @returns {number}
 */
export function minCutoffRateForBlockMask(proj, blockMask) {
    if (!proj) return Infinity;
    var mask = normalizeBlockMask(blockMask);
    if (mask === 0) return Infinity;
    var minRate = Infinity;
    if ((mask & 1) !== 0) {
        if (!proj.isFullBlock) return 0;
        if (proj.cutoffRate < minRate) minRate = proj.cutoffRate;
    } else if (proj.isFullBlock && proj.cutoffContested) {
        var b1Through = contestedThroughBlock(proj, 1, proj);
        for (var b1 = 2; b1 <= b1Through && b1 <= 4; b1++) {
            if ((mask & (1 << (b1 - 1))) !== 0) {
                if (proj.cutoffRate < minRate) minRate = proj.cutoffRate;
                break;
            }
        }
    }
    var upcoming = proj.upcoming || [];
    for (var i = 0; i < upcoming.length; i++) {
        var u = upcoming[i];
        var uSelected = (mask & (1 << (u.blockOffset - 1))) !== 0;
        if (uSelected) {
            if (!u.isFullBlock) return 0;
            if (u.cutoffRate < minRate) minRate = u.cutoffRate;
        } else if (u.isFullBlock && u.cutoffContested) {
            var uThrough = contestedThroughBlock(proj, u.blockOffset, u);
            for (var ub = u.blockOffset + 1; ub <= uThrough && ub <= 4; ub++) {
                if ((mask & (1 << (ub - 1))) !== 0) {
                    if (u.cutoffRate < minRate) minRate = u.cutoffRate;
                    break;
                }
            }
        }
    }
    return minRate;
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
    if (blip.feePending || typeof blip.fee !== 'number' || typeof blip.vsize !== 'number'
        || !isFinite(blip.fee) || !isFinite(blip.vsize) || blip.fee < 0 || blip.vsize < 1) {
        return 'pending';
    }
    if (blip.txid && mayHitProjectionException(blip, blip.txid, proj)) {
        var key = getBlipNbKey(blip);
        if (proj.laterParentBlocked && proj.laterParentBlocked.size > 0 && proj.laterParentBlocked.has(key)) {
            if (!proj.isFullBlock || compareFeeRateExact(blip.fee, blip.vsize, proj) >= 0) {
                return 'later_blocked';
            }
            return 'later';
        }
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
 * multi-block (`+1..=+4`) status, or `null` when pending / unavailable.
 * @param {Blip | null | undefined} blip
 * @param {NextBlockProjectionIndex | null | undefined} proj
 * @returns {TooltipLineObject | null}
 */
export function formatNextBlockTooltipLine(blip, proj) {
    if (!proj || !blip) return null;
    var c = classifyBlipBlock(blip, proj);
    if (c.state === 'pending') return null;

    if (c.block === 1 && c.state === 'cpfp') {
        return { text: 'Next Block \u00b7 Pulled in via CPFP', color: '#9fd0b6' };
    }
    if (c.block === 1 && c.state === 'in') {
        return { text: 'Next Block \u00b7 Likely in', color: '#9fd0b6' };
    }
    if (c.block >= 2 && (c.state === 'in' || c.state === 'cpfp')) {
        var etaMins = c.block * 10;
        var color = c.block === 2 ? '#38bdf8' : (c.block === 3 ? '#a3e635' : '#b4a0ff');
        var b1Blocked = c.state === 'in' && blip.txid && proj.excluded && proj.excluded.size > 0
            && proj.excluded.has(getBlipNbKey(blip));
        var text = c.state === 'cpfp'
            ? ('In ~' + c.block + ' blocks (~' + etaMins + 'm) \u00b7 Pulled in via CPFP')
            : (b1Blocked
                ? ('In ~' + c.block + ' blocks (~' + etaMins + 'm) \u00b7 Blocked from +1 by parent')
                : ('In ~' + c.block + ' blocks (~' + etaMins + 'm)'));
        return {
            text: text,
            color: color
        };
    }
    if (c.state === 'contested') {
        var floorSrc = proj;
        if (c.block >= 2 && proj.upcoming) {
            for (var ui = 0; ui < proj.upcoming.length; ui++) {
                if (proj.upcoming[ui].blockOffset === c.block) {
                    floorSrc = /** @type {any} */ (proj.upcoming[ui]);
                    break;
                }
            }
        }
        var rateStr = formatCutoffShort(floorSrc);
        if (c.throughBlock > c.block) {
            return {
                text: 'In ~' + c.block + '\u2013' + c.throughBlock + ' blocks \u00b7 Contested at floor (' + rateStr + ' sat/vB)',
                color: '#e5b83b'
            };
        }
        if (c.block === 1) {
            return {
                text: 'Next Block \u00b7 Contested at floor (' + rateStr + ' sat/vB)',
                color: '#e5b83b'
            };
        }
        return {
            text: 'In ~' + c.block + ' blocks \u00b7 Contested at floor (' + rateStr + ' sat/vB)',
            color: '#e5b83b'
        };
    }
    if (c.state === 'later_blocked') {
        if (proj.upcoming && proj.upcoming.length > 0) {
            var maxUp = proj.upcoming[proj.upcoming.length - 1];
            return {
                text: 'In ' + (maxUp.blockOffset + 1) + '+ blocks \u00b7 Blocked by lower-fee parent',
                color: '#f7931a'
            };
        }
        return { text: 'Next Block \u00b7 Blocked by lower-fee parent', color: '#f7931a' };
    }
    if (c.state === 'later') {
        var key = blip.txid ? getBlipNbKey(blip) : '';
        if (proj.upcoming && proj.upcoming.length > 0) {
            var lastUp = proj.upcoming[proj.upcoming.length - 1];
            var nextBeyond = lastUp.blockOffset + 1;
            var notBelowFloor = !lastUp.isFullBlock
                || (key && lastUp.excluded.size > 0 && lastUp.excluded.has(key))
                || (blip.fee != null && blip.vsize != null && compareFeeRateExact(blip.fee, blip.vsize, lastUp) >= 0);
            if (notBelowFloor) {
                return {
                    text: 'In ' + nextBeyond + '+ blocks (too large for remaining space)',
                    color: '#cbd5e1'
                };
            }
            return {
                text: 'In ' + nextBeyond + '+ blocks (< ' + formatCutoffShort(lastUp) + ' sat/vB)',
                color: '#cbd5e1'
            };
        }
        if (key && proj.excludedTail.size > 0 && proj.excludedTail.has(key)) {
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
