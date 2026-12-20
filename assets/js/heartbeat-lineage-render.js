// heartbeat-lineage-render.js: Pinned mempool lineage overlay (parents, children, directional arcs).

import { brickHeightScale } from './heartbeat-timeline.js';
import { virtualToCanvas } from './heartbeat-blips.js';
import { roundRect, _prefersReducedMotion } from './heartbeat-tooltips.js';

// ── Pinned mempool lineage overlay (parents / children / directional arcs) ──
export function drawPinnedLineageOverlay(ctx, _hb, w, h, baseline, now) {
    var lin = _hb._pinnedLineage;
    if (!lin || !lin.hasRelatives) return;

    // Collect only the active tail flatlines once per frame (live + any pending/reveal
    // flatlines, capped to the last 8 flatlines) instead of scanning up to 12,000
    // historical segments per missing relative txid every frame.
    var activeFlatlines = [];
    for (var ti = _hb.timeline.length - 1; ti >= 0 && activeFlatlines.length < 8; ti--) {
        var tseg = _hb.timeline[ti];
        if (tseg.type !== 'flatline') continue;
        if (tseg._blipsByTxid && tseg._blipsByTxid.size > 0) {
            activeFlatlines.push(tseg);
        }
        // Once we've passed the open live flatline, any pending_block flatline,
        // and any active reveal's oldSeg, older sealed segments hold no live mempool txs.
        var isActiveTail = tseg.x_end === null
            || !!tseg._pendingForHash
            || (_hb._reveal && _hb._reveal.oldSeg === tseg)
            || (_hb._pendingReveal && _hb._pendingReveal.oldSeg === tseg);
        if (!isActiveTail && activeFlatlines.length > 0) break;
    }

    var hs = brickHeightScale(_hb.zoom);
    var findBlipPos = function(txid) {
        for (var ai = 0; ai < activeFlatlines.length; ai++) {
            var bl = activeFlatlines[ai]._blipsByTxid.get(txid);
            if (bl && !bl._removed && bl.fadeStart === 0 && (bl.timestamp == null || now >= bl.timestamp)) {
                var vx = bl.gridX !== undefined ? bl.gridX : bl.x;
                if (vx === undefined) return null;
                var cx = (vx - _hb.viewOffset) * _hb.zoom;
                var bw = Math.max(4, (bl.brickW || 4) * _hb.zoom);
                var bh = Math.max(4, (bl.brickH || bl.height || 6) * hs);
                var sy = (bl.stackY || 0) * hs;
                var topY = baseline - sy - bh;
                return { cx: cx, cy: topY + bh * 0.5, x: cx - bw * 0.5, y: topY, w: bw, h: bh };
            }
        }
        return null;
    };

    var posCache = new Map();
    var getPos = function(txid) {
        if (posCache.has(txid)) return posCache.get(txid);
        var p = findBlipPos(txid);
        posCache.set(txid, p);
        return p;
    };

    var hoveredTxid = (_hb.hoveredBlip && _hb.hoveredBlip.txid) ? _hb.hoveredBlip.txid : null;
    var pulsePhase = _prefersReducedMotion ? 0.52 : ((now * 0.42) % 1);

    ctx.save();
    // 1. Curved glowing directional arcs (parent -> child), drawn in two passes
    // so secondary deep-family arcs stay softly behind direct & hovered paths.
    if (Array.isArray(lin.edges) && lin.edges.length > 0) {
        var drawEdgePass = function(primaryPass) {
            for (var ei = 0; ei < lin.edges.length; ei++) {
                var edge = lin.edges[ei];
                if (!Array.isArray(edge) || edge.length < 2) continue;
                var fromId = edge[0], toId = edge[1];
                var isFromPinned = fromId === lin.pinned;
                var isToPinned = toId === lin.pinned;
                var isDirect = isFromPinned || isToPinned;
                if (lin.directOnly && !isDirect) continue;
                var isHoverLinked = !!(hoveredTxid && (fromId === hoveredTxid || toId === hoveredTxid));
                var isPrimary = isDirect || isHoverLinked;
                if (primaryPass !== isPrimary) continue;

                var pPos = getPos(fromId);
                var cPos = getPos(toId);
                if (!pPos || !cPos) continue;
                if ((pPos.cx < -80 && cPos.cx < -80) || (pPos.cx > w + 80 && cPos.cx > w + 80)) continue;

                var dx = cPos.cx - pPos.cx;
                var dy = cPos.cy - pPos.cy;
                var dist = Math.hypot(dx, dy);
                var lift = Math.min(96, Math.max(22, dist * 0.25));
                var midX = (pPos.cx + cPos.cx) * 0.5;
                var midY = Math.min(pPos.cy, cPos.cy) - lift;

                var isDescEdge = isFromPinned || (lin.descendants && lin.descendants.has(toId) && !isToPinned);
                var arcColor;
                if (isHoverLinked && !isDirect) {
                    arcColor = isDescEdge ? 'rgba(52, 179, 122, 0.92)' : 'rgba(59, 150, 200, 0.92)';
                } else if (isFromPinned) {
                    arcColor = 'rgba(52, 179, 122, 0.95)';
                } else if (isToPinned) {
                    arcColor = 'rgba(59, 150, 200, 0.95)';
                } else {
                    arcColor = isDescEdge ? 'rgba(52, 179, 122, 0.24)' : 'rgba(59, 150, 200, 0.24)';
                }

                // Crisp double-stroke glow (zero ctx.shadowBlur offscreen passes)
                ctx.beginPath();
                ctx.moveTo(pPos.cx, pPos.cy);
                ctx.quadraticCurveTo(midX, midY, cPos.cx, cPos.cy);
                if (isPrimary) {
                    ctx.strokeStyle = isDescEdge ? 'rgba(52, 179, 122, 0.22)' : 'rgba(59, 150, 200, 0.22)';
                    ctx.lineWidth = 6.0;
                    ctx.stroke();
                }
                ctx.strokeStyle = arcColor;
                ctx.lineWidth = isPrimary ? 2.2 : 1.0;
                ctx.stroke();

                // Animated directional pulse traveling parent (t=0) -> child (t=1)
                var t = (pulsePhase + (ei * 0.17)) % 1;
                var invT = 1 - t;
                var px = invT * invT * pPos.cx + 2 * invT * t * midX + t * t * cPos.cx;
                var py = invT * invT * pPos.cy + 2 * invT * t * midY + t * t * cPos.cy;
                var tx = 2 * invT * (midX - pPos.cx) + 2 * t * (cPos.cx - midX);
                var ty = 2 * invT * (midY - pPos.cy) + 2 * t * (cPos.cy - midY);
                var ang = Math.atan2(ty, tx);

                if (isPrimary) {
                    ctx.save();
                    ctx.translate(px, py);
                    ctx.rotate(ang);
                    ctx.fillStyle = isDescEdge ? 'rgba(52, 179, 122, 0.28)' : 'rgba(59, 150, 200, 0.28)';
                    ctx.beginPath();
                    ctx.arc(0, 0, 6.5, 0, Math.PI * 2);
                    ctx.fill();
                    ctx.fillStyle = isDescEdge ? '#7ed4ab' : '#8dc3e6';
                    ctx.beginPath();
                    ctx.moveTo(5.5, 0);
                    ctx.lineTo(-3.5, -3.5);
                    ctx.lineTo(-1.5, 0);
                    ctx.lineTo(-3.5, 3.5);
                    ctx.closePath();
                    ctx.fill();
                    ctx.restore();
                } else if (!_prefersReducedMotion) {
                    ctx.fillStyle = isDescEdge ? 'rgba(126, 212, 171, 0.55)' : 'rgba(141, 195, 230, 0.55)';
                    ctx.beginPath();
                    ctx.arc(px, py, 1.8, 0, Math.PI * 2);
                    ctx.fill();
                }

                // Endpoint arrowhead pulled slightly outside the child ring
                if (isPrimary && dist > 16) {
                    var endAng = Math.atan2(cPos.cy - midY, cPos.cx - midX);
                    var pull = Math.min(dist * 0.25, Math.max(cPos.w, cPos.h) * 0.5 + 4);
                    var ax = cPos.cx - pull * Math.cos(endAng);
                    var ay = cPos.cy - pull * Math.sin(endAng);
                    var arrLen = 6.5;
                    ctx.fillStyle = arcColor;
                    ctx.beginPath();
                    ctx.moveTo(ax, ay);
                    ctx.lineTo(ax - arrLen * Math.cos(endAng - 0.45), ay - arrLen * Math.sin(endAng - 0.45));
                    ctx.lineTo(ax - arrLen * Math.cos(endAng + 0.45), ay - arrLen * Math.sin(endAng + 0.45));
                    ctx.closePath();
                    ctx.fill();
                }
            }
        };
        drawEdgePass(false);
        drawEdgePass(true);
    }

    // 2. Highlight rings & role micro-pills around visible family members
    // Double-stroke halo avoids per-ring GPU shadowBlur passes across large packages.
    var drawRing = function(pos, strokeColor, glowColor, lineW, blur) {
        if (!pos || pos.cx < -20 || pos.cx > w + 20) return;
        if (blur > 0) {
            ctx.save();
            ctx.globalAlpha = 0.24;
            ctx.strokeStyle = glowColor;
            ctx.lineWidth = lineW + Math.min(6, blur * 0.55);
            ctx.strokeRect(pos.x - 2.5, pos.y - 2.5, pos.w + 5, pos.h + 5);
            ctx.restore();
        }
        ctx.strokeStyle = strokeColor;
        ctx.lineWidth = lineW;
        ctx.strokeRect(pos.x - 2.5, pos.y - 2.5, pos.w + 5, pos.h + 5);
    };
    var drawRolePill = function(pos, label, bgColor, borderColor, textColor) {
        if (!pos || pos.cx < 16 || pos.cx > w - 16) return;
        ctx.font = 'bold 9px "JetBrains Mono", ui-monospace, monospace';
        var tw = ctx.measureText(label).width;
        var pw = tw + 10;
        var ph = 15;
        var px = Math.max(6, Math.min(w - pw - 6, pos.cx - pw * 0.5));
        var py = Math.max(8, pos.y - ph - 7);
        ctx.fillStyle = bgColor;
        ctx.strokeStyle = borderColor;
        ctx.lineWidth = 1;
        ctx.beginPath();
        roundRect(ctx, px, py, pw, ph, 4);
        ctx.fill();
        ctx.stroke();
        ctx.fillStyle = textColor;
        ctx.textAlign = 'center';
        ctx.textBaseline = 'middle';
        ctx.fillText(label, px + pw * 0.5, py + ph * 0.5 + 0.5);
    };

    if (!lin.directOnly) {
        lin.ancestors.forEach(function(txid) {
            if (lin.directParents && lin.directParents.has(txid)) return;
            var pos = getPos(txid);
            var isHov = hoveredTxid === txid;
            drawRing(pos, isHov ? '#3b96c8' : 'rgba(59, 150, 200, 0.55)', 'rgba(59, 150, 200, 0.68)', isHov ? 2.2 : 1.3, isHov ? 9 : 4);
            if (isHov) {
                var hDepth = lin.hopDepth && lin.hopDepth.get(txid);
                drawRolePill(pos, typeof hDepth === 'number' ? String(hDepth) : 'ANC', 'rgba(10, 26, 46, 0.94)', '#3b96c8', '#8dc3e6');
            }
        });
        lin.descendants.forEach(function(txid) {
            if (lin.directChildren && lin.directChildren.has(txid)) return;
            var pos = getPos(txid);
            var isHov = hoveredTxid === txid;
            drawRing(pos, isHov ? '#34b37a' : 'rgba(52, 179, 122, 0.55)', 'rgba(52, 179, 122, 0.68)', isHov ? 2.2 : 1.3, isHov ? 9 : 4);
            if (isHov) {
                var dDepth = lin.hopDepth && lin.hopDepth.get(txid);
                drawRolePill(pos, typeof dDepth === 'number' ? ('+' + dDepth) : 'DESC', 'rgba(10, 26, 46, 0.94)', '#34b37a', '#7ed4ab');
            }
        });
    }

    var multiParents = lin.directParents && lin.directParents.size > 2;
    if (lin.directParents) {
        lin.directParents.forEach(function(txid) {
            var pos = getPos(txid);
            drawRing(pos, '#3b96c8', 'rgba(59, 150, 200, 0.9)', 2.2, 9);
            drawRolePill(pos, multiParents ? '-1' : 'PARENT', 'rgba(10, 26, 46, 0.94)', 'rgba(59, 150, 200, 0.85)', '#8dc3e6');
        });
    }

    var multiChildren = lin.directChildren && lin.directChildren.size > 2;
    if (lin.directChildren) {
        lin.directChildren.forEach(function(txid) {
            var pos = getPos(txid);
            drawRing(pos, '#34b37a', 'rgba(52, 179, 122, 0.9)', 2.2, 9);
            drawRolePill(pos, multiChildren ? '+1' : 'CHILD', 'rgba(10, 26, 46, 0.94)', 'rgba(52, 179, 122, 0.85)', '#7ed4ab');
        });
    }

    var pinnedPos = getPos(lin.pinned);
    drawRing(pinnedPos, '#f7931a', 'rgba(247, 147, 26, 0.95)', 2.5, 11);
    drawRolePill(pinnedPos, 'THIS TX', 'rgba(247, 147, 26, 0.95)', '#edc474', '#0a1929');

    // 3. Compact floating canvas legend (bottom-left, only while lineage is active)
    var legItems = [
        { color: '#3b96c8', text: lin.directOnly ? 'Parent (-1)' : ('Ancestors (' + lin.ancestors.size + ')') },
        { color: '#f7931a', text: 'This TX' },
        { color: '#34b37a', text: lin.directOnly ? 'Child (+1)' : ('Descendants (' + lin.descendants.size + ')') },
        { color: null, text: 'Flow: Parent \u2192 Child' }
    ];
    ctx.font = '10px "JetBrains Mono", ui-monospace, monospace';
    var totalLegW = 18;
    for (var li = 0; li < legItems.length; li++) {
        totalLegW += (legItems[li].color ? 12 : 0) + ctx.measureText(legItems[li].text).width + 14;
    }
    if (w > totalLegW + 32) {
        var lx = 14;
        var ly = h - 38;
        ctx.fillStyle = 'rgba(10, 25, 43, 0.88)';
        ctx.strokeStyle = 'rgba(59, 150, 200, 0.34)';
        ctx.lineWidth = 1;
        ctx.beginPath();
        roundRect(ctx, lx, ly, totalLegW, 24, 8);
        ctx.fill();
        ctx.stroke();
        var cxLeg = lx + 11;
        ctx.textAlign = 'left';
        ctx.textBaseline = 'middle';
        for (var lj = 0; lj < legItems.length; lj++) {
            var item = legItems[lj];
            if (item.color) {
                ctx.fillStyle = item.color;
                ctx.beginPath();
                ctx.arc(cxLeg + 3, ly + 12, 3.2, 0, Math.PI * 2);
                ctx.fill();
                cxLeg += 11;
                ctx.fillStyle = 'rgba(255, 255, 255, 0.86)';
            } else {
                ctx.fillStyle = 'rgba(148, 163, 184, 0.9)';
            }
            ctx.fillText(item.text, cxLeg, ly + 12.5);
            cxLeg += ctx.measureText(item.text).width + 14;
        }
    }
    ctx.restore();
}
