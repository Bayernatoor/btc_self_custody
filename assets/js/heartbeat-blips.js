// heartbeat-blips.js: Hit testing and coordinate conversion for blips and
// timeline segments in the Block Heartbeat engine.

import { getState } from './heartbeat-state.js';
import { brickHeightScale } from './heartbeat-timeline.js';

// Binary-search the first timeline segment whose effective end is >= vx.
// Segments are strictly ordered left-to-right by x_start/x_end.
function findFirstSegIndexAtX(tl, vx, virtualX) {
    var lo = 0, hi = tl.length;
    while (lo < hi) {
        var mid = (lo + hi) >> 1;
        var seg = tl[mid];
        var segEnd = seg.x_end !== null ? seg.x_end : virtualX;
        if (segEnd < vx) lo = mid + 1;
        else hi = mid;
    }
    return lo;
}

/**
 * Hit testing: find block segment under a virtual x position.
 * @param {number} vx
 * @returns {BlockSegment | null}
 */
export function blockAtVirtualX(vx) {
    var _hb = getState();
    if (!_hb || !_hb.timeline || _hb.timeline.length === 0) return null;
    var tl = _hb.timeline;
    var i = findFirstSegIndexAtX(tl, vx, _hb.virtualX);
    for (; i < tl.length; i++) {
        var seg = tl[i];
        if (seg.x_start > vx) break;
        if (seg.type === 'block' && vx >= seg.x_start && vx <= seg.x_end) {
            return seg;
        }
    }
    return null;
}

/**
 * 2D block hit test: requires cursor Y to sit within the block's rendered
 * PQRST spike envelope or its #height label below the baseline so clicking
 * empty sky or empty space far below the timeline does not trigger a tooltip.
 * @param {number} vx
 * @param {number} cy
 * @param {number} baseline
 * @param {number=} padPx
 * @returns {BlockSegment | null}
 */
export function blockAtCanvasXY(vx, cy, baseline, padPx) {
    var seg = blockAtVirtualX(vx);
    if (!seg) return null;
    var pad = /** @type {number} */ (padPx) > 0 ? /** @type {number} */ (padPx) : 0;
    var minY = -24;
    var maxY = 16;
    if (seg.points && seg.points.length > 0) {
        minY = 0;
        maxY = 0;
        for (var i = 0; i < seg.points.length; i++) {
            var p = seg.points[i];
            if (p < minY) minY = p;
            if (p > maxY) maxY = p;
        }
    }
    var topBound = baseline + minY - 12 - pad;
    var bottomBound = baseline + Math.max(26, maxY + 14) + 14 + pad;
    return (cy >= topBound && cy <= bottomBound) ? seg : null;
}

/**
 * Hit testing: find pending_block segment under a virtual x position.
 * @param {number} vx
 * @returns {PendingBlockSegment | null}
 */
export function pendingBlockAtVirtualX(vx) {
    var _hb = getState();
    if (!_hb || !_hb.timeline || _hb.timeline.length === 0) return null;
    var tl = _hb.timeline;
    var i = findFirstSegIndexAtX(tl, vx, _hb.virtualX);
    for (; i < tl.length; i++) {
        var seg = tl[i];
        if (seg.x_start > vx) break;
        if (seg.type === 'pending_block' && vx >= seg.x_start && vx <= seg.x_end) {
            return seg;
        }
    }
    return null;
}

/**
 * Find flatline segment under a virtual x position, with context.
 * @param {number} vx
 * @returns {FlatlineHoverContext | null}
 */
export function flatlineAtVirtualX(vx) {
    var _hb = getState();
    if (!_hb || !_hb.timeline || _hb.timeline.length === 0) return null;
    var tl = _hb.timeline;
    var i = findFirstSegIndexAtX(tl, vx, _hb.virtualX);
    for (; i < tl.length; i++) {
        var seg = tl[i];
        if (seg.x_start > vx) break;
        var xEnd = seg.x_end !== null ? seg.x_end : _hb.virtualX;
        if (seg.type === 'flatline' && vx >= seg.x_start && vx <= xEnd) {
            // Find surrounding blocks (or an immediately following pending_block) for interval display
            var prevBlock = null, nextBlock = null, pendingNext = null;
            if (i + 1 < tl.length && tl[i + 1].type === 'pending_block') {
                pendingNext = tl[i + 1];
            }
            for (var j = i - 1; j >= 0; j--) {
                if (tl[j].type === 'block') { prevBlock = tl[j]; break; }
            }
            for (var j = i + 1; j < tl.length; j++) {
                if (tl[j].type === 'block') { nextBlock = tl[j]; break; }
            }
            return { segment: seg, prevBlock: prevBlock, nextBlock: nextBlock, pendingNext: pendingNext };
        }
    }
    return null;
}

/**
 * Convert canvas pixel x to virtual x (zoom-aware).
 * @param {number} canvasX
 * @returns {number}
 */
export function canvasToVirtual(canvasX) {
    var _hb = getState();
    if (!_hb) return 0;
    return _hb.viewOffset + canvasX / _hb.zoom;
}

/**
 * Convert virtual x to canvas pixel x (zoom-aware).
 * @param {number} vx
 * @returns {number}
 */
export function virtualToCanvas(vx) {
    var _hb = getState();
    if (!_hb) return 0;
    return (vx - _hb.viewOffset) * _hb.zoom;
}

/**
 * Find nearest blip within hitRadius virtual pixels.
 * @param {number} vx
 * @param {number} hitRadius
 * @returns {Blip | null}
 */
export function blipAtVirtualX(vx, hitRadius) {
    var _hb = getState();
    if (!_hb || !_hb.timeline || _hb.timeline.length === 0) return null;
    var best = null, bestDist = hitRadius;
    var viewLeft = _hb.viewOffset;
    var viewRight = _hb.viewOffset + _hb.width / _hb.zoom;
    var nowSec = Date.now() / 1000;
    var tl = _hb.timeline;
    var startIdx = findFirstSegIndexAtX(tl, viewLeft, _hb.virtualX);
    var minCol = Math.floor((vx - hitRadius) / 5) * 5;
    var maxCol = Math.ceil((vx + hitRadius) / 5) * 5;
    var probeCols = Math.floor((maxCol - minCol) / 5) + 1;
    for (var i = startIdx; i < tl.length; i++) {
        var seg = tl[i];
        if (seg.x_start > viewRight) break;
        if (seg.type !== 'flatline' || !seg.blips) continue;
        var segEnd = seg.x_end !== null ? seg.x_end : _hb.virtualX;
        if (segEnd < viewLeft) continue;
        if (seg._colBlips && seg._colBlips.size > 0 && probeCols > 0 && probeCols <= 64) {
            for (var gx = minCol; gx <= maxCol; gx += 5) {
                var col = seg._colBlips.get(gx);
                if (!col) continue;
                for (var ci = 0; ci < col.length; ci++) {
                    var cBlip = col[ci];
                    if (!cBlip || cBlip._removed || cBlip.fadeStart > 0 || cBlip.timestamp > nowSec) continue;
                    var cDist = Math.abs(cBlip.x - vx);
                    if (cDist < bestDist) {
                        bestDist = cDist;
                        best = cBlip;
                    }
                }
            }
            continue;
        }
        for (var bi = 0; bi < seg.blips.length; bi++) {
            var blip = seg.blips[bi];
            if (!blip || blip._removed || blip.fadeStart > 0 || blip.timestamp > nowSec) continue;
            var dist = Math.abs(blip.x - vx);
            if (dist < bestDist) {
                bestDist = dist;
                best = blip;
            }
        }
    }
    return best;
}

/**
 * 2D hit test: find which brick the cursor is inside (canvas coords).
 * Optional `padPx` adds a tight pixel tolerance around each brick's actual
 * bounding box for lower-zoom hover or finger taps without ever matching
 * empty sky above a stack.
 * @param {number} cx
 * @param {number} cy
 * @param {number} baseline
 * @param {number=} padPx
 * @returns {Blip | null}
 */
export function blipAtCanvasXY(cx, cy, baseline, padPx) {
    var _hb = getState();
    if (!_hb || !_hb.timeline || _hb.timeline.length === 0) return null;
    var zoom = _hb.zoom;
    var pad = /** @type {number} */ (padPx) > 0 ? /** @type {number} */ (padPx) : 0;
    var heightScale = brickHeightScale(zoom);
    var viewLeft = _hb.viewOffset;
    var viewRight = _hb.viewOffset + _hb.width / zoom;
    var nowSec = Date.now() / 1000;
    var tl = _hb.timeline;
    var startIdx = findFirstSegIndexAtX(tl, viewLeft, _hb.virtualX);
    // Binary-search last segment with x_start <= viewRight
    var lo = startIdx, hi = tl.length;
    while (lo < hi) {
        var mid = (lo + hi) >> 1;
        if (tl[mid].x_start <= viewRight) lo = mid + 1;
        else hi = mid;
    }
    var endIdx = lo - 1;

    var cursorVx = canvasToVirtual(cx);
    var reachVx = Math.max(8, (pad + 4) / Math.max(zoom, 0.1));
    var minCol = Math.floor((cursorVx - reachVx) / 5) * 5;
    var maxCol = Math.ceil((cursorVx + reachVx) / 5) * 5;
    var probeCols = Math.floor((maxCol - minCol) / 5) + 1;

    var testBlip = function(blip) {
        if (!blip || blip._removed || blip.fadeStart > 0 || blip.timestamp > nowSec) return false;
        var bvx = blip.gridX !== undefined ? blip.gridX : blip.x;
        if (bvx < viewLeft || bvx > viewRight) return false;
        var bx = virtualToCanvas(bvx);
        if (Math.abs(bx - cx) > (blip.brickW || 8) * zoom + pad) return false;
        var bw = (blip.brickW || 4) * zoom;
        var bh = (blip.brickH || 10) * heightScale;
        var sy = (blip.stackY || 0) * heightScale;
        var left = bx - bw / 2;
        var top = baseline - sy - bh;
        return cx >= left - pad && cx <= left + bw + pad && cy >= top - pad && cy <= top + bh + pad;
    };

    for (var i = endIdx; i >= startIdx; i--) {
        var seg = tl[i];
        if (seg.type !== 'flatline' || !seg.blips) continue;
        var segEnd = seg.x_end !== null ? seg.x_end : _hb.virtualX;
        if (segEnd < viewLeft || seg.x_start > viewRight) continue;
        if (seg._colBlips && seg._colBlips.size > 0 && probeCols > 0 && probeCols <= 40) {
            for (var gx = maxCol; gx >= minCol; gx -= 5) {
                var col = seg._colBlips.get(gx);
                if (!col) continue;
                for (var ci = col.length - 1; ci >= 0; ci--) {
                    if (testBlip(col[ci])) return col[ci];
                }
            }
            continue;
        }
        for (var bi = seg.blips.length - 1; bi >= 0; bi--) {
            if (testBlip(seg.blips[bi])) return seg.blips[bi];
        }
    }
    return null;
}
