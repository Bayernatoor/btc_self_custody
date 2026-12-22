// heartbeat-nav.js: Heartbeat v2 camera focus, spotlight stepping,
// pinned TX/lineage state, and connection-state bridge entry points.

import { getState } from './heartbeat-state.js';
import { activeSpotlightBandMask, blipMatchesSpotlight, snapZoomClamped, syncPixelGridLock } from './heartbeat-timeline.js';
import {
    getNextBlockProjection, activeSpotlightBlockMask
} from './heartbeat-projection.js';
import { getLiveFlatline } from './heartbeat-placement.js';

function cancelActiveMotion(_hb) {
    if (!_hb) return;
    if (_hb._momentumId) {
        cancelAnimationFrame(_hb._momentumId);
        _hb._momentumId = null;
    }
    _hb._momentumVel = 0;
    if (_hb._zoomAnimRaf) {
        cancelAnimationFrame(_hb._zoomAnimRaf);
        _hb._zoomAnimRaf = null;
    }
    _hb._zoomAnimTarget = null;
    if (_hb._zoomHoldTimer) {
        clearTimeout(_hb._zoomHoldTimer);
        _hb._zoomHoldTimer = null;
    }
    if (_hb._zoomHoldRaf) {
        cancelAnimationFrame(_hb._zoomHoldRaf);
        _hb._zoomHoldRaf = null;
    }
    if (_hb._zoomSettleTimer) {
        clearTimeout(_hb._zoomSettleTimer);
        _hb._zoomSettleTimer = null;
    }
}

function buildPinnedLineageState(pinned, ancSet, descSet, edges, directParents, directChildren, directOnly, focusMode) {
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

    return {
        pinned: pinned,
        ancestors: ancSet,
        descendants: descSet,
        directParents: directParents,
        directChildren: directChildren,
        hopDepth: hopDepth,
        family: family,
        edges: edges,
        directOnly: directOnly,
        focusMode: focusMode,
        hasRelatives: ancSet.size > 0 || descSet.size > 0 || directParents.size > 0 || directChildren.size > 0,
        _hitNodes: [],
        _offscreenPills: []
    };
}

// Re-root an existing lineage graph onto a sibling hop inside the same package
// so clicking another hop while deep details load never flickers the constellation off.
function rerootPinnedLineage(prev, nextPinned) {
    var edges = Array.isArray(prev.edges) ? prev.edges : [];
    var directParents = new Set();
    var directChildren = new Set();
    var parentsOf = new Map();
    var childrenOf = new Map();
    for (var i = 0; i < edges.length; i++) {
        var e = edges[i];
        if (!Array.isArray(e) || e.length < 2) continue;
        var p = e[0], c = e[1];
        if (!parentsOf.has(c)) parentsOf.set(c, []);
        parentsOf.get(c).push(p);
        if (!childrenOf.has(p)) childrenOf.set(p, []);
        childrenOf.get(p).push(c);
        if (c === nextPinned) directParents.add(p);
        if (p === nextPinned) directChildren.add(c);
    }
    var ancSet = new Set();
    var upQ = [nextPinned];
    for (var ui = 0; ui < upQ.length; ui++) {
        var ps = parentsOf.get(upQ[ui]);
        if (!ps) continue;
        for (var pi = 0; pi < ps.length; pi++) {
            if (!ancSet.has(ps[pi]) && ps[pi] !== nextPinned) {
                ancSet.add(ps[pi]);
                upQ.push(ps[pi]);
            }
        }
    }
    var descSet = new Set();
    var dnQ = [nextPinned];
    for (var di = 0; di < dnQ.length; di++) {
        var cs = childrenOf.get(dnQ[di]);
        if (!cs) continue;
        for (var ci = 0; ci < cs.length; ci++) {
            if (!descSet.has(cs[ci]) && cs[ci] !== nextPinned) {
                descSet.add(cs[ci]);
                dnQ.push(cs[ci]);
            }
        }
    }
    return buildPinnedLineageState(
        nextPinned,
        ancSet,
        descSet,
        edges,
        directParents,
        directChildren,
        !!prev.directOnly,
        !!prev.focusMode
    );
}

// ── Navigation & connection-state entry points (v2) ──────────────────────

export function lookupBlipOnTimeline(_hb, rawTxid) {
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

    // End any active reveal/intro/motion so the camera doesn't fight the focus target.
    cancelActiveMotion(_hb);
    if (_hb._reveal && window._hbEndReveal) {
        window._hbEndReveal();
        blip = lookupBlipOnTimeline(_hb, blip.txid) || blip;
    }
    _hb._intro = null;

    _hb.autoFollow = false;
    _hb.paused = false;
    var rawTxZoom = Math.max(_hb.zoom || 1, 4.2);
    _hb.zoom = snapZoomClamped(rawTxZoom, _hb.dpr, 'nearest', _hb.minZoom, _hb.maxZoom).zoom;
    syncPixelGridLock(_hb);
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
    var spotBlockMask = activeSpotlightBlockMask(_hb);
    var nextBlockProj = spotBlockMask !== 0 ? getNextBlockProjection(_hb) : null;
    if (spotBandMask === 0 && spotXray === 0 && spotBlockMask === 0) return '';

    var tl = (_hb._viewMode === 'history' && _hb._liveBackup) ? _hb._liveBackup.timeline : _hb.timeline;
    if (!tl || tl.length === 0) return '';

    var curTxid = _hb._spotlightCursorTxid || _hb._pinnedTxid || null;
    var curBlip = curTxid ? lookupBlipOnTimeline(_hb, curTxid) : null;
    if (curBlip && (curBlip._removed || curBlip.fadeStart > 0 || !blipMatchesSpotlight(curBlip, spotBandMask, spotXray, spotBlockMask, nextBlockProj))) {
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
            if (!blipMatchesSpotlight(b, spotBandMask, spotXray, spotBlockMask, nextBlockProj)) continue;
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
            if (!blipMatchesSpotlight(b2, spotBandMask, spotXray, spotBlockMask, nextBlockProj)) continue;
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
        _hb._hoverLineageNode = null;
        return;
    }
    _hb._pinnedBlip = lookupBlipOnTimeline(_hb, _hb._pinnedTxid);
    if (_hb._pinnedLineage && _hb._pinnedLineage.pinned !== _hb._pinnedTxid) {
        if (_hb._pinnedLineage.family && _hb._pinnedLineage.family.has(_hb._pinnedTxid)) {
            _hb._pinnedLineage = rerootPinnedLineage(_hb._pinnedLineage, _hb._pinnedTxid);
        } else {
            _hb._pinnedLineage = null;
            _hb._hoverLineageNode = null;
        }
    }
}

export function hbV2SetPinnedLineage(jsonOrNull) {
    var _hb = getState();
    if (!_hb) return;
    if (!jsonOrNull) {
        _hb._pinnedLineage = null;
        _hb._hoverLineageNode = null;
        return;
    }
    try {
        var data = typeof jsonOrNull === 'string' ? JSON.parse(jsonOrNull) : jsonOrNull;
        if (!data || !data.pinned) {
            _hb._pinnedLineage = null;
            _hb._hoverLineageNode = null;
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

        _hb._pinnedLineage = buildPinnedLineageState(
            pinned,
            ancSet,
            descSet,
            edges,
            directParents,
            directChildren,
            !!data.directOnly,
            !!data.focusMode
        );
    } catch (_) {
        _hb._pinnedLineage = null;
        _hb._hoverLineageNode = null;
    }
}

/**
 * Pure helper: choose the camera framing window `[minVx, maxVx]` and target zoom
 * for a sorted array of `{ vx, absDepth }` family hops containing `pinnedIdx`.
 * If all hops fit at `>= minClusterZoom` (0.35x), frames the entire chain;
 * otherwise picks the largest contiguous cluster containing `pinnedIdx` whose
 * span fits at `>= minClusterZoom`, leaving distant outlier hops to the
 * clickable off-screen edge indicators.
 *
 * @param {Array<{vx: number, absDepth: number}>} sortedItems
 * @param {number} pinnedIdx
 * @param {number} usableW
 * @param {number=} minClusterZoom
 * @param {number=} maxFocusZoom
 */
export function computeLineageClusterWindow(sortedItems, pinnedIdx, usableW, minClusterZoom, maxFocusZoom) {
    var minZ = (typeof minClusterZoom === 'number' && minClusterZoom > 0) ? minClusterZoom : 0.35;
    var maxZ = (typeof maxFocusZoom === 'number' && maxFocusZoom > minZ) ? maxFocusZoom : 6.0;
    var w = Math.max(80, usableW || 600);
    if (!sortedItems || sortedItems.length === 0) return null;
    if (sortedItems.length === 1) {
        return {
            minVx: sortedItems[0].vx,
            maxVx: sortedItems[0].vx,
            centerVx: sortedItems[0].vx,
            zoom: Math.min(maxZ, 4.2),
            includedCount: 1,
            totalCount: 1,
            leftOutliers: 0,
            rightOutliers: 0
        };
    }

    var allMin = sortedItems[0].vx;
    var allMax = sortedItems[sortedItems.length - 1].vx;
    var allSpan = Math.max(40, allMax - allMin);
    var allZoom = w / allSpan;
    if (allZoom >= minZ) {
        return {
            minVx: allMin,
            maxVx: allMax,
            centerVx: (allMin + allMax) * 0.5,
            zoom: Math.max(minZ, Math.min(maxZ, allZoom)),
            includedCount: sortedItems.length,
            totalCount: sortedItems.length,
            leftOutliers: 0,
            rightOutliers: 0
        };
    }

    var pIdx = (pinnedIdx >= 0 && pinnedIdx < sortedItems.length) ? pinnedIdx : 0;
    var maxSpan = w / minZ;
    var bestL = pIdx;
    var bestR = pIdx;
    var bestCount = 1;
    var bestDepthSum = sortedItems[pIdx].absDepth || 0;
    var bestSpan = 0;

    var r = pIdx;
    for (var l = 0; l <= pIdx; l++) {
        if (sortedItems[pIdx].vx - sortedItems[l].vx > maxSpan) continue;
        if (r < pIdx) r = pIdx;
        while (r + 1 < sortedItems.length && (sortedItems[r + 1].vx - sortedItems[l].vx) <= maxSpan) {
            r++;
        }
        var count = r - l + 1;
        var span = sortedItems[r].vx - sortedItems[l].vx;
        var dSum = 0;
        for (var k = l; k <= r; k++) dSum += (sortedItems[k].absDepth || 0);
        if (count > bestCount
            || (count === bestCount && dSum < bestDepthSum)
            || (count === bestCount && dSum === bestDepthSum && span < bestSpan)) {
            bestL = l;
            bestR = r;
            bestCount = count;
            bestDepthSum = dSum;
            bestSpan = span;
        }
    }

    var cMin = sortedItems[bestL].vx;
    var cMax = sortedItems[bestR].vx;
    var cSpan = Math.max(40, cMax - cMin);
    return {
        minVx: cMin,
        maxVx: cMax,
        centerVx: (cMin + cMax) * 0.5,
        zoom: Math.max(minZ, Math.min(maxZ, w / cSpan)),
        includedCount: bestCount,
        totalCount: sortedItems.length,
        leftOutliers: bestL,
        rightOutliers: sortedItems.length - 1 - bestR
    };
}

function collectLineageFamilyBlips(_hb, lin) {
    var items = [];
    if (!_hb || !lin || !lin.family || !_hb.timeline) return items;
    var activeFlatlines = [];
    for (var ti = _hb.timeline.length - 1; ti >= 0 && activeFlatlines.length < 8; ti--) {
        var tseg = _hb.timeline[ti];
        if (!tseg || tseg.type !== 'flatline') continue;
        if (tseg._blipsByTxid && tseg._blipsByTxid.size > 0) activeFlatlines.push(tseg);
        var isActiveTail = tseg.x_end === null
            || !!tseg._pendingForHash
            || (_hb._reveal && _hb._reveal.oldSeg === tseg)
            || (_hb._pendingReveal && _hb._pendingReveal.oldSeg === tseg);
        if (!isActiveTail && activeFlatlines.length > 0) break;
    }
    lin.family.forEach(function(txid) {
        for (var ai = 0; ai < activeFlatlines.length; ai++) {
            var bl = activeFlatlines[ai]._blipsByTxid.get(txid);
            if (bl && !bl._removed && bl.fadeStart === 0) {
                var vx = bl.gridX !== undefined ? bl.gridX : bl.x;
                if (typeof vx === 'number' && isFinite(vx)) {
                    var depth = (lin.hopDepth && lin.hopDepth.has(txid)) ? Math.abs(lin.hopDepth.get(txid) || 0) : 1;
                    items.push({ txid: txid, blip: bl, vx: vx, absDepth: depth });
                    break;
                }
            }
        }
    });
    items.sort(function(a, b) {
        if (a.vx !== b.vx) return a.vx - b.vx;
        return a.txid < b.txid ? -1 : 1;
    });
    return items;
}

// Frame the active pinned lineage chain into the viewport using the >= 0.35x
// cluster rule and enable elevated Focus Chain rendering.
export function hbV2FocusLineageChain() {
    var _hb = getState();
    if (!_hb) return false;
    cancelActiveMotion(_hb);
    if (_hb._viewMode === 'history' && typeof window.hbV2ExitHistoryMode === 'function') {
        window.hbV2ExitHistoryMode();
    }
    var lin = _hb._pinnedLineage;
    if (!lin || !lin.hasRelatives) return false;

    if (_hb._reveal && window._hbEndReveal) {
        window._hbEndReveal();
    }
    _hb._intro = null;

    var items = collectLineageFamilyBlips(_hb, lin);
    if (items.length === 0) return false;
    var pinnedIdx = 0;
    for (var i = 0; i < items.length; i++) {
        if (items[i].txid === lin.pinned) { pinnedIdx = i; break; }
    }

    var viewW = _hb.width || 800;
    var usableW = Math.min(viewW * 0.84, Math.max(120, viewW * 0.78));
    var framed = computeLineageClusterWindow(items, pinnedIdx, usableW, 0.35, 6.0);
    if (!framed) return false;

    lin.focusMode = true;
    if (lin._hitNodes) lin._hitNodes.length = 0;
    if (lin._offscreenPills) lin._offscreenPills.length = 0;
    _hb.autoFollow = false;
    _hb.paused = false;
    var rawLinZoom = Math.max(_hb.minZoom || 0.012, Math.min(_hb.maxZoom || 50, framed.zoom));
    var targetZoom = snapZoomClamped(rawLinZoom, _hb.dpr, 'floor', _hb.minZoom, _hb.maxZoom).zoom;
    _hb.zoom = targetZoom;
    syncPixelGridLock(_hb);
    _hb.viewOffset = framed.centerVx - (viewW * 0.5) / targetZoom;
    _hb.viewOffsetY = 0;
    _hb.hoveredBlock = null;
    _hb._focusedBlock = null;
    _hb._hoverLineageNode = null;
    return true;
}

// Pan the viewport horizontally to the nearest off-screen family hop on the
// requested side ('left' = older hops, 'right' = newer hops).
export function hbV2PanToLineageSide(side) {
    var _hb = getState();
    if (!_hb || (side !== 'left' && side !== 'right')) return false;
    cancelActiveMotion(_hb);
    if (_hb._viewMode === 'history' && typeof window.hbV2ExitHistoryMode === 'function') {
        window.hbV2ExitHistoryMode();
    }
    var lin = _hb._pinnedLineage;
    if (!lin || !lin.hasRelatives) return false;

    // Finalize any active block reveal BEFORE computing target coordinates so
    // we never pan to stale pre-reveal flatline X positions.
    if (_hb._reveal && window._hbEndReveal) window._hbEndReveal();
    _hb._intro = null;

    var viewLeft = _hb.viewOffset;
    var viewRight = viewLeft + (_hb.width || 800) / Math.max(_hb.zoom || 1, 0.01);
    var items = collectLineageFamilyBlips(_hb, lin);
    var targetVx = null;
    for (var i = 0; i < items.length; i++) {
        var vx = items[i].vx;
        if (side === 'left' && vx < viewLeft) {
            if (targetVx === null || vx > targetVx) targetVx = vx;
        } else if (side === 'right' && vx > viewRight) {
            if (targetVx === null || vx < targetVx) targetVx = vx;
        }
    }
    if (targetVx === null) return false;

    if (lin._hitNodes) lin._hitNodes.length = 0;
    if (lin._offscreenPills) lin._offscreenPills.length = 0;
    _hb.autoFollow = false;
    _hb.paused = false;
    var z = Math.max(_hb.zoom || 1, 0.40);
    _hb.zoom = snapZoomClamped(z, _hb.dpr, 'nearest', _hb.minZoom, _hb.maxZoom).zoom;
    syncPixelGridLock(_hb);
    _hb.viewOffset = targetVx - ((_hb.width || 800) * 0.5) / _hb.zoom;
    _hb._hoverLineageNode = null;
    return true;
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

    cancelActiveMotion(_hb);
    if (_hb._reveal && window._hbEndReveal) window._hbEndReveal();
    _hb._intro = null;
    _hb.autoFollow = false;
    var rawBlkZ = Math.max(_hb.zoom || 1, 1.6);
    _hb.zoom = snapZoomClamped(rawBlkZ, _hb.dpr, 'nearest', _hb.minZoom, _hb.maxZoom).zoom;
    syncPixelGridLock(_hb);
    var mid = (target.x_start + target.x_end) / 2;
    _hb.viewOffset = mid - ((_hb.width || 800) * 0.5) / _hb.zoom;
    _hb.viewOffsetY = 0;
    _hb._histPanRightPx = 0;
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

    cancelActiveMotion(_hb);
    if (_hb._reveal && window._hbEndReveal) window._hbEndReveal();
    _hb._intro = null;
    _hb.autoFollow = false;
    var rawBlkZ = Math.max(_hb.zoom || 1, 1.6);
    _hb.zoom = snapZoomClamped(rawBlkZ, _hb.dpr, 'nearest', _hb.minZoom, _hb.maxZoom).zoom;
    syncPixelGridLock(_hb);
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

