// heartbeat-nav.js: Heartbeat v2 camera focus, spotlight stepping,
// pinned TX/lineage state, and connection-state bridge entry points.

import { getState } from './heartbeat-state.js';
import { activeSpotlightBandMask, blipMatchesSpotlight } from './heartbeat-timeline.js';
import {
    getNextBlockProjection, activeSpotlightBlockMask
} from './heartbeat-projection.js';
import { getLiveFlatline } from './heartbeat-placement.js';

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

