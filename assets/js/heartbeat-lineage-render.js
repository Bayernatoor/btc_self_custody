// heartbeat-lineage-render.js: Pinned mempool lineage overlay (high-contrast
// multi-hop arcs, collision-skipped hop pills, zoomed-out beacons, off-screen
// hop edge badges, and optional Focus Chain elevated constellation layout).

import { brickHeightScale, PENDING_FEE_COLOR } from './heartbeat-timeline.js';
import { roundRect, _prefersReducedMotion } from './heartbeat-tooltips.js';

// High-luminance lineage hues chosen to stay orthogonal to the dimmed
// `< 1 sat/vB` (#2864a8) and `1-5 sat/vB` (#3b96c8 / #34b37a) skyline.
var ANC_HEX = '#38d9f5';
var ANC_RGB = '56, 217, 245';
var ANC_TEXT = '#cffafe';
var DESC_HEX = '#4ade80';
var DESC_RGB = '74, 222, 128';
var DESC_TEXT = '#dcfce7';
var PIN_HEX = '#f7931a';
var PIN_RGB = '247, 147, 26';

// Bounded text-width cache keyed by `font + '|' + text` to eliminate ~35
// `ctx.measureText()` calls per frame on 25-tx packages.
/** @type {Map<string, number>} */
var _textWidthCache = new Map();

function cachedMeasureText(ctx, font, txt) {
    var key = font + '|' + txt;
    var cached = _textWidthCache.get(key);
    if (cached !== undefined) return cached;
    var width = (ctx && typeof ctx.measureText === 'function')
        ? ctx.measureText(txt).width
        : (txt.length * 5.8);
    if (_textWidthCache.size >= 256) _textWidthCache.clear();
    _textWidthCache.set(key, width);
    return width;
}

/**
 * Collect the active tail flatlines that can still contain live mempool txs.
 * Capped to the last 8 flatlines to avoid scanning historical segments every frame.
 * @param {HeartbeatState} _hb
 * @returns {FlatlineSegment[]}
 */
function collectActiveFlatlines(_hb) {
    /** @type {FlatlineSegment[]} */
    var activeFlatlines = [];
    if (!_hb || !Array.isArray(_hb.timeline)) return activeFlatlines;
    for (var ti = _hb.timeline.length - 1; ti >= 0 && activeFlatlines.length < 8; ti--) {
        var tseg = _hb.timeline[ti];
        if (!tseg || tseg.type !== 'flatline') continue;
        if (tseg._blipsByTxid && tseg._blipsByTxid.size > 0) {
            activeFlatlines.push(tseg);
        }
        var isActiveTail = tseg.x_end === null
            || !!tseg._pendingForHash
            || (_hb._reveal && _hb._reveal.oldSeg === tseg)
            || (_hb._pendingReveal && _hb._pendingReveal.oldSeg === tseg);
        if (!isActiveTail && activeFlatlines.length > 0) break;
    }
    return activeFlatlines;
}

/**
 * Format compact hop pill text for a family member.
 * @param {string} txid
 * @param {PinnedLineage} lin
 * @param {boolean} multiParents
 * @param {boolean} multiChildren
 * @returns {string}
 */
function hopPillLabel(txid, lin, multiParents, multiChildren) {
    if (txid === lin.pinned) return 'THIS TX';
    if (lin.directParents && lin.directParents.has(txid)) {
        return multiParents ? '-1' : 'PARENT';
    }
    if (lin.directChildren && lin.directChildren.has(txid)) {
        return multiChildren ? '+1' : 'CHILD';
    }
    var depth = lin.hopDepth && lin.hopDepth.has(txid) ? lin.hopDepth.get(txid) : null;
    if (typeof depth === 'number' && depth !== 0) {
        return depth > 0 ? ('+' + depth) : String(depth);
    }
    return (lin.descendants && lin.descendants.has(txid)) ? 'DESC' : 'ANC';
}

/**
 * Check whether an axis-aligned rectangle overlaps any already-placed rect.
 * @param {number} x
 * @param {number} y
 * @param {number} w
 * @param {number} h
 * @param {Array<{x:number, y:number, w:number, h:number}>} boxes
 * @param {number=} padX
 * @param {number=} padY
 * @returns {boolean}
 */
function rectsCollide(x, y, w, h, boxes, padX, padY) {
    var px = typeof padX === 'number' ? padX : 3;
    var py = typeof padY === 'number' ? padY : 2;
    for (var i = 0; i < boxes.length; i++) {
        var r = boxes[i];
        if (x < r.x + r.w + px && x + w + px > r.x
            && y < r.y + r.h + py && y + h + py > r.y) {
            return true;
        }
    }
    return false;
}

/**
 * Two-pass hit-test for elevated Focus Chain tiles and zoomed-out lineage
 * beacons at canvas coordinates `(mx, my)`:
 *   1. Exact rendered tile/brick rect in reverse draw order (so clicking
 *      directly on any visible parent/child brick always picks it, never
 *      stolen by an adjacent pinned brick's padding).
 *   2. Nearest center within padded bounds (applying a 7px minimum beacon
 *      half-extent only to lifted tiles or tiny zoomed-out beacons).
 * @param {HeartbeatState | null} _hb
 * @param {number} mx
 * @param {number} my
 * @param {number=} pad
 * @returns {LineageHitNode | null}
 */
export function lineageNodeAtCanvasXY(_hb, mx, my, pad) {
    if (!_hb || _hb._viewMode === 'history') return null;
    var lin = _hb._pinnedLineage;
    if (!lin || !lin.hasRelatives || lin.pinned !== _hb._pinnedTxid) return null;
    var nodes = lin._hitNodes;
    if (!nodes || nodes.length === 0) return null;

    // Pass 1: exact rendered box hit (reverse draw order = highest visual priority on top)
    for (var i = nodes.length - 1; i >= 0; i--) {
        var n1 = nodes[i];
        if (!n1 || !n1.blip || n1.blip._removed || n1.blip.fadeStart > 0) continue;
        if (mx >= n1.x && mx <= n1.x + n1.w && my >= n1.y && my <= n1.y + n1.h) {
            return n1;
        }
    }

    // Pass 2: nearest node within padded bounds (prevents adjacent bricks from being masked)
    var extra = (typeof pad === 'number' && pad > 0) ? pad : 0;
    var bestNode = null;
    var bestDistSq = Infinity;
    for (var j = nodes.length - 1; j >= 0; j--) {
        var n2 = nodes[j];
        if (!n2 || !n2.blip || n2.blip._removed || n2.blip.fadeStart > 0) continue;
        var isSmallBeacon = n2.lifted || n2.w < 8 || n2.h < 8;
        var halfW = (isSmallBeacon ? Math.max(7, n2.w * 0.5) : (n2.w * 0.5)) + extra;
        var halfH = (isSmallBeacon ? Math.max(7, n2.h * 0.5) : (n2.h * 0.5)) + extra;
        if (mx >= n2.cx - halfW && mx <= n2.cx + halfW
            && my >= n2.cy - halfH && my <= n2.cy + halfH) {
            var ddx = mx - n2.cx;
            var ddy = my - n2.cy;
            var d2 = ddx * ddx + ddy * ddy;
            if (d2 < bestDistSq) {
                bestDistSq = d2;
                bestNode = n2;
            }
        }
    }
    return bestNode;
}

/**
 * Hit-test a clickable off-screen lineage edge indicator (`← N older hops` /
 * `N newer hops →`) at canvas coordinates `(mx, my)`.
 * @param {HeartbeatState | null} _hb
 * @param {number} mx
 * @param {number} my
 * @returns {LineageOffscreenPill | null}
 */
export function lineageOffscreenPillAtCanvasXY(_hb, mx, my) {
    if (!_hb || _hb._viewMode === 'history') return null;
    var lin = _hb._pinnedLineage;
    if (!lin || !lin.hasRelatives || lin.pinned !== _hb._pinnedTxid) return null;
    var pills = lin._offscreenPills;
    if (!pills || pills.length === 0) return null;
    for (var i = pills.length - 1; i >= 0; i--) {
        var p = pills[i];
        if (mx >= p.x - 2 && mx <= p.x + p.w + 2 && my >= p.y - 2 && my <= p.y + p.h + 2) {
            return p;
        }
    }
    return null;
}

// ── Pinned mempool lineage overlay (parents / children / directional arcs) ──
export function drawPinnedLineageOverlay(ctx, _hb, w, h, baseline, now) {
    var lin = _hb._pinnedLineage;
    if (!lin) return;
    if (!lin._hitNodes) lin._hitNodes = [];
    if (!lin._offscreenPills) lin._offscreenPills = [];
    lin._hitNodes.length = 0;
    lin._offscreenPills.length = 0;
    if (!lin.hasRelatives) return;

    var activeFlatlines = collectActiveFlatlines(_hb);
    var hs = brickHeightScale(_hb.zoom);
    var focusMode = !!lin.focusMode;

    var posMap = new Map();
    var allNodes = [];
    var minDepth = 0;
    var maxDepth = 0;
    lin.family.forEach(function(txid) {
        for (var ai = 0; ai < activeFlatlines.length; ai++) {
            var seg = activeFlatlines[ai];
            var bl = seg._blipsByTxid.get(txid);
            if (bl && !bl._removed && bl.fadeStart === 0 && (bl.timestamp == null || now >= bl.timestamp)) {
                var vx = bl.gridX !== undefined ? bl.gridX : bl.x;
                if (vx === undefined) break;
                var cx = (vx - _hb.viewOffset) * _hb.zoom;
                var bw = Math.max(4, (bl.brickW || 4) * _hb.zoom);
                var bh = Math.max(4, (bl.brickH || bl.height || 6) * hs);
                var sy = (bl.stackY || 0) * hs;
                var topY = baseline - sy - bh;
                var colH = (seg._colHeights && bl.gridX !== undefined && typeof seg._colHeights[bl.gridX] === 'number')
                    ? seg._colHeights[bl.gridX] * hs
                    : (sy + bh);
                var depth = lin.hopDepth && lin.hopDepth.has(txid) ? lin.hopDepth.get(txid) : 0;
                var node = {
                    txid: txid,
                    blip: bl,
                    vx: vx,
                    cx: cx,
                    cy: topY + bh * 0.5,
                    x: cx - bw * 0.5,
                    y: topY,
                    w: bw,
                    h: bh,
                    trueCx: cx,
                    trueCy: topY + bh * 0.5,
                    trueX: cx - bw * 0.5,
                    trueY: topY,
                    trueW: bw,
                    trueH: bh,
                    colTopY: baseline - colH,
                    depth: typeof depth === 'number' ? depth : 0,
                    lifted: false
                };
                posMap.set(txid, node);
                allNodes.push(node);
                if (node.depth < minDepth) minDepth = node.depth;
                if (node.depth > maxDepth) maxDepth = node.depth;
                break;
            }
        }
    });
    if (allNodes.length === 0) return;

    // Unified [-10, w + 10] screen visibility boundary so nodes are never
    // simultaneously counted as off-screen and drawn half-unlifted on-screen.
    var VIS_MARGIN = 10;
    var leftOffCount = 0;
    var rightOffCount = 0;
    var nearestLeft = null;
    var nearestRight = null;
    var visibleNodes = [];
    for (var ni = 0; ni < allNodes.length; ni++) {
        var nd = allNodes[ni];
        if (nd.trueCx < -VIS_MARGIN) {
            leftOffCount++;
            if (!nearestLeft || nd.trueCx > nearestLeft.trueCx) nearestLeft = nd;
        } else if (nd.trueCx > w + VIS_MARGIN) {
            rightOffCount++;
            if (!nearestRight || nd.trueCx < nearestRight.trueCx) nearestRight = nd;
        } else {
            visibleNodes.push(nd);
        }
    }

    // Focus Chain Pass 2: elevate visible family nodes into the open upper sky
    // and fan tight same-second burst clusters horizontally in topological hop
    // order (`depth` ascending) so rapid peel chains unfold cleanly without
    // crossing spaghetti arcs while well-spaced hops stay over their true X.
    var isCompactH = h < 340;
    var isCompactW = w < 640;
    var topSafe = isCompactH ? 38 : 54;
    var maxRibbonBottom = Math.max(topSafe + 44, Math.min(baseline - 46, h * 0.42));
    /** @type {Array<{x:number, y:number, w:number, h:number}>} */
    var liftedTileBoxes = [];
    if (focusMode && visibleNodes.length > 0) {
        var sortedByX = visibleNodes.slice().sort(function(a, b) {
            if (Math.abs(a.trueCx - b.trueCx) > 0.5) return a.trueCx - b.trueCx;
            if (a.depth !== b.depth) return a.depth - b.depth;
            return a.txid < b.txid ? -1 : 1;
        });

        var maxNodeH = 14;
        for (var di = 0; di < sortedByX.length; di++) {
            var dn = sortedByX[di];
            var isPinD = dn.txid === lin.pinned;
            dn.w = Math.max(isPinD ? 18 : 14, Math.min(26, dn.trueW));
            dn.h = Math.max(isPinD ? 14 : 11, Math.min(16, dn.trueH));
            if (dn.h > maxNodeH) maxNodeH = dn.h;
        }

        // 1. Group nearby visible hops into horizontal burst clusters.
        var clusterGap = isCompactW ? 30 : 44;
        /** @type {Array<{nodes: any[], anchorX: number, minTrueX: number, maxTrueX: number, rows: number, cols: number, pitch: number, width: number, left: number, right: number}>} */
        var clusters = [];
        for (var ci0 = 0; ci0 < sortedByX.length; ci0++) {
            var node0 = sortedByX[ci0];
            var prevCl = clusters.length > 0 ? clusters[clusters.length - 1] : null;
            if (prevCl && (node0.trueCx - prevCl.maxTrueX) <= clusterGap) {
                prevCl.nodes.push(node0);
                if (node0.trueCx > prevCl.maxTrueX) prevCl.maxTrueX = node0.trueCx;
            } else {
                clusters.push({
                    nodes: [node0],
                    anchorX: node0.trueCx,
                    minTrueX: node0.trueCx,
                    maxTrueX: node0.trueCx,
                    rows: 1,
                    cols: 1,
                    pitch: 0,
                    width: node0.w,
                    left: node0.trueCx - node0.w * 0.5,
                    right: node0.trueCx + node0.w * 0.5
                });
            }
        }

        // Order hops inside every multi-node burst strictly by topological hop
        // depth so parent -> child arcs flow cleanly left-to-right with zero crossings.
        for (var ci1 = 0; ci1 < clusters.length; ci1++) {
            var cl1 = clusters[ci1];
            cl1.anchorX = (cl1.minTrueX + cl1.maxTrueX) * 0.5;
            if (cl1.nodes.length >= 2) {
                cl1.nodes.sort(function(a, b) {
                    if (a.depth !== b.depth) return a.depth - b.depth;
                    if (Math.abs(a.trueCx - b.trueCx) > 0.5) return a.trueCx - b.trueCx;
                    return a.txid < b.txid ? -1 : 1;
                });
            }
            for (var cni = 0; cni < cl1.nodes.length; cni++) {
                cl1.nodes[cni]._burstSize = cl1.nodes.length;
            }
        }

        // 2. Size each cluster (prefer 1 airy horizontal row; split into 2-3
        //    clean rows only when horizontal corridor is tighter than minPitch).
        var leftSafe = isCompactW ? 22 : 44;
        var rightSafe = Math.max(leftSafe + 60, w - leftSafe);
        var usableW = rightSafe - leftSafe;
        var minPitch = isCompactW ? 26 : 42;
        var idealPitch = isCompactW ? 34 : 56;
        var minClusterGap = isCompactW ? 18 : 34;
        var availSkyH = Math.max(24, (maxRibbonBottom - maxNodeH) - topSafe);
        var minRowGap = isCompactH ? 24 : 44;
        var maxRows = Math.max(1, Math.min(3, Math.floor(availSkyH / minRowGap) + 1));

        for (var ci2 = 0; ci2 < clusters.length; ci2++) {
            var cl = clusters[ci2];
            var cnt = cl.nodes.length;
            if (cnt === 1) {
                var soloW = cl.nodes[0].w;
                var soloCx = Math.max(leftSafe, Math.min(rightSafe, cl.anchorX));
                cl.rows = 1;
                cl.cols = 1;
                cl.pitch = 0;
                cl.width = soloW;
                cl.left = soloCx - soloW * 0.5;
                cl.right = soloCx + soloW * 0.5;
                continue;
            }

            // Compute neighbor-aware horizontal corridor so a large burst can expand
            // freely into open sky without colliding with neighboring hops.
            var leftBound = leftSafe;
            var rightBound = rightSafe;
            if (ci2 > 0) {
                var prevC = clusters[ci2 - 1];
                var prevEstHalf = prevC.nodes.length === 1
                    ? (prevC.nodes[0].w * 0.5)
                    : Math.min(usableW * 0.25, ((Math.min(prevC.nodes.length, 8) - 1) * minPitch) * 0.5);
                leftBound = Math.max(leftSafe, Math.min(cl.anchorX - 40, prevC.anchorX + prevEstHalf + minClusterGap));
            }
            if (ci2 + 1 < clusters.length) {
                var nextC = clusters[ci2 + 1];
                var nextEstHalf = nextC.nodes.length === 1
                    ? (nextC.nodes[0].w * 0.5)
                    : Math.min(usableW * 0.25, ((Math.min(nextC.nodes.length, 8) - 1) * minPitch) * 0.5);
                rightBound = Math.min(rightSafe, Math.max(cl.anchorX + 40, nextC.anchorX - nextEstHalf - minClusterGap));
            }
            var corridor = clusters.length === 1
                ? (usableW * 0.86)
                : Math.max(minPitch * 2, rightBound - leftBound);

            var chosenRows = 1;
            var chosenCols = cnt;
            for (var rTry = 1; rTry <= maxRows; rTry++) {
                var colsTry = Math.ceil(cnt / rTry);
                if (colsTry <= 1 || (colsTry - 1) * minPitch <= corridor) {
                    chosenRows = rTry;
                    chosenCols = colsTry;
                    break;
                }
                chosenRows = rTry;
                chosenCols = colsTry;
            }

            var pitch = chosenCols > 1
                ? Math.min(idealPitch, corridor / (chosenCols - 1))
                : 0;
            if (chosenCols > 1) {
                pitch = Math.max(isCompactW ? 20 : 28, pitch);
            }
            var spanW = Math.max(20, (chosenCols - 1) * pitch + 20);
            var targetCenter = cl.anchorX;
            var clLeft = targetCenter - spanW * 0.5;
            var clRight = targetCenter + spanW * 0.5;
            if (clLeft < leftBound) {
                clLeft = leftBound;
                clRight = clLeft + spanW;
            }
            if (clRight > rightBound) {
                clRight = rightBound;
                clLeft = Math.max(leftSafe, clRight - spanW);
            }
            cl.rows = chosenRows;
            cl.cols = chosenCols;
            cl.pitch = pitch;
            cl.width = clRight - clLeft;
            cl.left = clLeft;
            cl.right = clRight;
        }

        // 3. Resolve any cluster-to-cluster horizontal overlaps cleanly within [leftSafe, rightSafe].
        for (var ci3 = 1; ci3 < clusters.length; ci3++) {
            var needLeft = clusters[ci3 - 1].right + minClusterGap;
            if (clusters[ci3].left < needLeft) {
                var pushR = needLeft - clusters[ci3].left;
                clusters[ci3].left += pushR;
                clusters[ci3].right += pushR;
            }
        }
        if (clusters.length > 0 && clusters[clusters.length - 1].right > rightSafe) {
            var pullOver = clusters[clusters.length - 1].right - rightSafe;
            clusters[clusters.length - 1].left -= pullOver;
            clusters[clusters.length - 1].right -= pullOver;
            for (var ci4 = clusters.length - 2; ci4 >= 0; ci4--) {
                var maxRight = clusters[ci4 + 1].left - minClusterGap;
                if (clusters[ci4].right > maxRight) {
                    var pushL = clusters[ci4].right - maxRight;
                    clusters[ci4].left -= pushL;
                    clusters[ci4].right -= pushL;
                }
            }
        }
        // If total span still overflows leftSafe on very narrow viewports, map
        // linearly into [leftSafe, rightSafe] so every cluster stays on-screen.
        if (clusters.length > 0 && clusters[0].left < leftSafe) {
            var spanMin = clusters[0].left;
            var spanMax = Math.max(spanMin + 1, clusters[clusters.length - 1].right);
            var scaleFit = usableW / (spanMax - spanMin);
            for (var ci5 = 0; ci5 < clusters.length; ci5++) {
                var cf = clusters[ci5];
                cf.left = leftSafe + (cf.left - spanMin) * scaleFit;
                cf.right = leftSafe + (cf.right - spanMin) * scaleFit;
                cf.width = cf.right - cf.left;
            }
        }

        // 4. Assign final lifted (cx, cy) coordinates for every visible node.
        // Keep solo hops aligned with the single-row constellation baseline and
        // apply one gentle unified arch across all single-row chains so long
        // peel chains read as one smooth ribbon instead of per-cluster humps
        // with jagged downward dips on isolated hops.
        var singleRowBaseY = topSafe + availSkyH * 0.44;
        var allSingleRow = true;
        for (var ciRow = 0; ciRow < clusters.length; ciRow++) {
            if (clusters[ciRow].rows > 1) { allSingleRow = false; break; }
        }
        var chainMinX = clusters.length > 0 ? clusters[0].left : leftSafe;
        var chainMaxX = clusters.length > 0 ? clusters[clusters.length - 1].right : rightSafe;
        var chainSpanX = Math.max(1, chainMaxX - chainMinX);
        var unifiedArchAmp = (allSingleRow && visibleNodes.length >= 4)
            ? Math.min(18, availSkyH * 0.16)
            : 0;
        for (var ci6 = 0; ci6 < clusters.length; ci6++) {
            var cFin = clusters[ci6];
            var cNodes = cFin.nodes;
            var nLen = cNodes.length;
            if (nLen === 1) {
                var soloN = cNodes[0];
                var sCx = Math.max(soloN.w * 0.5 + 8, Math.min(w - soloN.w * 0.5 - 8, (cFin.left + cFin.right) * 0.5));
                var sFrac = Math.max(0, Math.min(1, (sCx - chainMinX) / chainSpanX));
                var sArch = unifiedArchAmp > 0 ? (Math.sin(sFrac * Math.PI) * unifiedArchAmp) : 0;
                var sTop = Math.max(topSafe, Math.min(maxRibbonBottom - soloN.h, singleRowBaseY - sArch));
                soloN.x = sCx - soloN.w * 0.5;
                soloN.y = sTop;
                soloN.cx = sCx;
                soloN.cy = sTop + soloN.h * 0.5;
                soloN.lifted = true;
                liftedTileBoxes.push({ x: soloN.x - 2, y: soloN.y - 2, w: soloN.w + 4, h: soloN.h + 4 });
                continue;
            }

            var innerLeft = cFin.left + 10;
            var innerRight = Math.max(innerLeft, cFin.right - 10);
            var innerW = innerRight - innerLeft;
            var rCount = cFin.rows;
            var rowStep = rCount > 1
                ? Math.max(isCompactH ? 20 : 38, Math.min(56, availSkyH / (rCount - 1)))
                : 0;
            var multiSpanH = rowStep * Math.max(0, rCount - 1);
            var multiStartY = topSafe + Math.max(0, (availSkyH - multiSpanH) * 0.35);

            for (var ni2 = 0; ni2 < nLen; ni2++) {
                var fn = cNodes[ni2];
                var rowIdx = Math.min(rCount - 1, Math.floor(ni2 / cFin.cols));
                var colIdx = ni2 - rowIdx * cFin.cols;
                var rowLen = Math.min(cFin.cols, nLen - rowIdx * cFin.cols);
                var stepX = cFin.cols > 1 ? (innerW / (cFin.cols - 1)) : 0;
                var rowOffsetX = (cFin.cols - rowLen) * stepX * 0.5;
                var fCx = rowLen === 1
                    ? (innerLeft + innerW * 0.5)
                    : (innerLeft + rowOffsetX + colIdx * stepX);
                fCx = Math.max(fn.w * 0.5 + 8, Math.min(w - fn.w * 0.5 - 8, fCx));

                var fTop;
                if (rCount === 1) {
                    var archLift;
                    if (unifiedArchAmp > 0) {
                        var uFrac = Math.max(0, Math.min(1, (fCx - chainMinX) / chainSpanX));
                        archLift = Math.sin(uFrac * Math.PI) * unifiedArchAmp;
                    } else if (nLen >= 4) {
                        var frac = nLen > 1 ? (ni2 / (nLen - 1)) : 0.5;
                        archLift = Math.sin(frac * Math.PI) * Math.min(18, availSkyH * 0.16);
                    } else {
                        archLift = 0;
                    }
                    fTop = singleRowBaseY - archLift;
                } else {
                    fTop = multiStartY + rowIdx * rowStep;
                }
                fTop = Math.max(topSafe, Math.min(maxRibbonBottom - fn.h, fTop));
                fn.x = fCx - fn.w * 0.5;
                fn.y = fTop;
                fn.cx = fCx;
                fn.cy = fTop + fn.h * 0.5;
                fn.lifted = true;
                liftedTileBoxes.push({ x: fn.x - 2, y: fn.y - 2, w: fn.w + 4, h: fn.h + 4 });
            }
        }
    }

    var getPos = function(txid) {
        return posMap.get(txid) || null;
    };

    var hoveredTxid = (_hb.hoveredBlip && _hb.hoveredBlip.txid) ? _hb.hoveredBlip.txid : null;
    var pulsePhase = _prefersReducedMotion ? 0.52 : ((now * 0.42) % 1);

    ctx.save();

    // 0. Focus Chain bidirectional dotted tether stems down (or up at extreme zoom)
    // to each transaction's exact real arrival slot on the timeline.
    if (focusMode && visibleNodes.length > 0) {
        for (var ti2 = 0; ti2 < visibleNodes.length; ti2++) {
            var tn = visibleNodes[ti2];
            if (!tn.lifted) continue;
            var isPinT = tn.txid === lin.pinned;
            var isHovT = !!(hoveredTxid && tn.txid === hoveredTxid);
            var isDescT = !isPinT && !!(lin.descendants && lin.descendants.has(tn.txid));
            var stemRgb = isPinT ? PIN_RGB : (isDescT ? DESC_RGB : ANC_RGB);
            var isLargeBurstT = (tn._burstSize || 1) >= 6;
            var hasDownStem = tn.trueY > tn.y + tn.h + 4;
            var hasUpStem = tn.y > tn.trueY + tn.trueH + 4;
            if (hasDownStem || hasUpStem) {
                var startY = hasDownStem ? (tn.y + tn.h + 2) : (tn.y - 2);
                var endY = hasDownStem ? (tn.trueY - 2) : (tn.trueY + tn.trueH + 2);
                ctx.save();
                if (typeof ctx.setLineDash === 'function') ctx.setLineDash([2, 3]);
                var stemAlpha = (isPinT || isHovT) ? '0.72' : (isLargeBurstT ? '0.24' : '0.42');
                ctx.strokeStyle = 'rgba(' + stemRgb + ', ' + stemAlpha + ')';
                ctx.lineWidth = (isPinT || isHovT) ? 1.5 : (isLargeBurstT ? 0.9 : 1.0);
                ctx.beginPath();
                ctx.moveTo(tn.cx, startY);
                if (Math.abs(tn.cx - tn.trueCx) > 2) {
                    var ctrlY = startY + (endY - startY) * 0.56;
                    ctx.quadraticCurveTo(tn.cx, ctrlY, tn.trueCx, endY);
                } else {
                    ctx.lineTo(tn.trueCx, endY);
                }
                ctx.stroke();
                ctx.restore();
            }
            // Anchor marker directly on the real brick slot on the timeline
            ctx.fillStyle = 'rgba(' + stemRgb + ', 0.92)';
            ctx.beginPath();
            ctx.arc(tn.trueCx, tn.trueCy, isPinT ? 3.2 : 2.3, 0, Math.PI * 2);
            ctx.fill();
        }
    }

    // 1. Curved glowing directional arcs (parent -> child), drawn in two passes
    // so secondary deep-family arcs stay behind direct & hovered paths while
    // remaining clearly legible across 25-hop peel chains.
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
                var midX, midY;
                if (Math.abs(dx) < 18 && Math.abs(dy) > 8) {
                    var sideDir = (pPos.cx > w - 64) ? -1 : 1;
                    var sideBow = Math.min(34, Math.max(16, Math.abs(dy) * 0.48));
                    midX = Math.max(pPos.cx, cPos.cx) + sideDir * sideBow;
                    midY = (pPos.cy + cPos.cy) * 0.5;
                } else {
                    var lift = Math.min(focusMode ? 64 : 92, Math.max(20, dist * 0.24));
                    midX = (pPos.cx + cPos.cx) * 0.5;
                    midY = Math.max(12, Math.min(pPos.cy, cPos.cy) - lift);
                }

                var isDescEdge = isFromPinned || (lin.descendants && lin.descendants.has(toId) && !isToPinned);
                var edgeRgb = isDescEdge ? DESC_RGB : ANC_RGB;
                var edgeDepth = Math.max(Math.abs(pPos.depth || 0), Math.abs(cPos.depth || 0));
                var secAlpha = Math.max(0.55, (focusMode ? 0.80 : 0.72) - Math.max(0, edgeDepth - 2) * 0.02);
                var arcColor = isPrimary
                    ? ('rgba(' + edgeRgb + ', 0.96)')
                    : ('rgba(' + edgeRgb + ', ' + secAlpha.toFixed(2) + ')');

                // Crisp double-stroke glow (zero ctx.shadowBlur offscreen passes)
                ctx.beginPath();
                ctx.moveTo(pPos.cx, pPos.cy);
                ctx.quadraticCurveTo(midX, midY, cPos.cx, cPos.cy);
                if (isPrimary) {
                    ctx.strokeStyle = 'rgba(' + edgeRgb + ', 0.26)';
                    ctx.lineWidth = 6.2;
                    ctx.stroke();
                } else {
                    ctx.strokeStyle = 'rgba(' + edgeRgb + ', ' + (focusMode ? '0.20' : '0.16') + ')';
                    ctx.lineWidth = focusMode ? 4.2 : 3.6;
                    ctx.stroke();
                }
                ctx.strokeStyle = arcColor;
                ctx.lineWidth = isPrimary ? 2.3 : (focusMode ? 1.75 : 1.55);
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
                    ctx.fillStyle = 'rgba(' + edgeRgb + ', 0.30)';
                    ctx.beginPath();
                    ctx.arc(0, 0, 6.5, 0, Math.PI * 2);
                    ctx.fill();
                    ctx.fillStyle = isDescEdge ? DESC_TEXT : ANC_TEXT;
                    ctx.beginPath();
                    ctx.moveTo(5.5, 0);
                    ctx.lineTo(-3.5, -3.5);
                    ctx.lineTo(-1.5, 0);
                    ctx.lineTo(-3.5, 3.5);
                    ctx.closePath();
                    ctx.fill();
                    ctx.restore();
                } else if (!_prefersReducedMotion && dist > 18) {
                    ctx.fillStyle = isDescEdge ? 'rgba(220, 252, 231, 0.85)' : 'rgba(207, 250, 254, 0.85)';
                    ctx.beginPath();
                    ctx.arc(px, py, 2.0, 0, Math.PI * 2);
                    ctx.fill();
                }

                // Directional endpoint arrowhead on EVERY visible edge (primary & secondary)
                if (dist > 14 && cPos.cx >= -VIS_MARGIN && cPos.cx <= w + VIS_MARGIN) {
                    var endAng = Math.atan2(cPos.cy - midY, cPos.cx - midX);
                    var nodeR = Math.max(4, Math.max(cPos.w, cPos.h) * 0.5);
                    var pull = Math.min(dist * 0.28, nodeR + (isPrimary ? 4.5 : 3.5));
                    var ax = cPos.cx - pull * Math.cos(endAng);
                    var ay = cPos.cy - pull * Math.sin(endAng);
                    var arrLen = isPrimary ? 7.0 : 5.2;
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

    // 2. Family node rings, lifted Focus Chain tiles, zoomed-out beacons & hit-targets
    var drawNodeVisual = function(pos, strokeColor, glowRgb, lineW, blur, isPinnedNode, isHov) {
        if (!pos || pos.trueCx < -VIS_MARGIN || pos.trueCx > w + VIS_MARGIN) return;

        var rx = pos.x;
        var ry = pos.y;
        var rw = pos.w;
        var rh = pos.h;

        if (pos.lifted) {
            var fillPrefix = pos.blip.feePending ? PENDING_FEE_COLOR : (pos.blip.color || PENDING_FEE_COLOR);
            if (blur > 0) {
                ctx.save();
                ctx.globalAlpha = isHov ? 0.34 : 0.24;
                ctx.strokeStyle = 'rgba(' + glowRgb + ', 1)';
                ctx.lineWidth = lineW + Math.min(6, blur * 0.55);
                ctx.beginPath();
                roundRect(ctx, rx - 2, ry - 2, rw + 4, rh + 4, 3);
                ctx.stroke();
                ctx.restore();
            }
            ctx.fillStyle = 'rgba(7, 19, 32, 0.94)';
            ctx.beginPath();
            roundRect(ctx, rx - 2, ry - 2, rw + 4, rh + 4, 3);
            ctx.fill();

            ctx.fillStyle = fillPrefix + '0.96)';
            ctx.beginPath();
            roundRect(ctx, rx, ry, rw, rh, 2);
            ctx.fill();

            ctx.strokeStyle = strokeColor;
            ctx.lineWidth = lineW;
            ctx.beginPath();
            roundRect(ctx, rx - 1.5, ry - 1.5, rw + 3, rh + 3, 3);
            ctx.stroke();

            if (isPinnedNode || isHov) {
                ctx.strokeStyle = 'rgba(255, 255, 255, 0.72)';
                ctx.lineWidth = 1;
                ctx.strokeRect(rx + 0.5, ry + 0.5, Math.max(1, rw - 1), Math.max(1, rh - 1));
            }
        } else {
            var minSide = isPinnedNode ? 10 : 8;
            var isBeacon = rw < minSide || rh < minSide;
            var drawW = Math.max(rw, minSide);
            var drawH = Math.max(rh, minSide);
            var drawX = pos.cx - drawW * 0.5;
            var drawY = pos.cy - drawH * 0.5;

            if (blur > 0) {
                ctx.save();
                ctx.globalAlpha = 0.26;
                ctx.strokeStyle = 'rgba(' + glowRgb + ', 1)';
                ctx.lineWidth = lineW + Math.min(6, blur * 0.55);
                ctx.strokeRect(drawX - 2.5, drawY - 2.5, drawW + 5, drawH + 5);
                ctx.restore();
            }
            if (isBeacon) {
                ctx.fillStyle = 'rgba(7, 19, 32, 0.86)';
                ctx.fillRect(drawX - 1.5, drawY - 1.5, drawW + 3, drawH + 3);
                ctx.fillStyle = strokeColor;
                ctx.fillRect(pos.cx - 2.2, pos.cy - 2.2, 4.4, 4.4);
            }
            ctx.strokeStyle = strokeColor;
            ctx.lineWidth = lineW;
            ctx.strokeRect(drawX - 2.5, drawY - 2.5, drawW + 5, drawH + 5);
            if (isPinnedNode) {
                ctx.strokeStyle = 'rgba(255, 255, 255, 0.75)';
                ctx.lineWidth = 1;
                ctx.strokeRect(drawX - 0.5, drawY - 0.5, drawW + 1, drawH + 1);
            }
        }

        lin._hitNodes.push({
            txid: pos.txid,
            blip: pos.blip,
            x: rx,
            y: ry,
            w: rw,
            h: rh,
            cx: pos.cx,
            cy: pos.cy,
            lifted: pos.lifted
        });
    };

    if (!lin.directOnly) {
        lin.ancestors.forEach(function(txid) {
            if (lin.directParents && lin.directParents.has(txid)) return;
            var pos = getPos(txid);
            if (!pos) return;
            var isHov = hoveredTxid === txid;
            drawNodeVisual(pos, isHov ? '#ffffff' : ANC_HEX, ANC_RGB, isHov ? 2.4 : 1.7, isHov ? 10 : 6, false, isHov);
        });
        lin.descendants.forEach(function(txid) {
            if (lin.directChildren && lin.directChildren.has(txid)) return;
            var pos = getPos(txid);
            if (!pos) return;
            var isHov = hoveredTxid === txid;
            drawNodeVisual(pos, isHov ? '#ffffff' : DESC_HEX, DESC_RGB, isHov ? 2.4 : 1.7, isHov ? 10 : 6, false, isHov);
        });
    }

    var multiParents = !!(lin.directParents && lin.directParents.size > 2);
    if (lin.directParents) {
        lin.directParents.forEach(function(txid) {
            var pos = getPos(txid);
            if (!pos) return;
            var isHov = hoveredTxid === txid;
            drawNodeVisual(pos, isHov ? '#ffffff' : ANC_HEX, ANC_RGB, 2.3, 9, false, isHov);
        });
    }

    var multiChildren = !!(lin.directChildren && lin.directChildren.size > 2);
    if (lin.directChildren) {
        lin.directChildren.forEach(function(txid) {
            var pos = getPos(txid);
            if (!pos) return;
            var isHov = hoveredTxid === txid;
            drawNodeVisual(pos, isHov ? '#ffffff' : DESC_HEX, DESC_RGB, 2.3, 9, false, isHov);
        });
    }

    var pinnedPos = getPos(lin.pinned);
    if (pinnedPos) {
        drawNodeVisual(pinnedPos, PIN_HEX, PIN_RGB, 2.6, 11, true, hoveredTxid === lin.pinned);
    }

    // Pre-measure compact floating canvas legend (top-left empty sky, only while
    // lineage is active) so hop pills automatically dodge it instead of overlapping.
    var legFont = '10px "JetBrains Mono", ui-monospace, monospace';
    ctx.font = legFont;
    /** @type {Array<{ color: string | null, text: string, w: number }>} */
    var legItems = [
        { color: ANC_HEX, text: lin.directOnly ? 'Parent (-1)' : ('Ancestors (' + lin.ancestors.size + ')'), w: 0 },
        { color: PIN_HEX, text: 'This TX', w: 0 },
        { color: DESC_HEX, text: lin.directOnly ? 'Child (+1)' : ('Descendants (' + lin.descendants.size + ')'), w: 0 }
    ];
    if (w >= 520) {
        legItems.push({ color: null, text: focusMode ? 'Elevated \u00b7 Parent \u2192 Child' : 'Flow: Parent \u2192 Child', w: 0 });
    }
    var totalLegW = 14;
    for (var li = 0; li < legItems.length; li++) {
        legItems[li].w = cachedMeasureText(ctx, legFont, legItems[li].text);
        totalLegW += (legItems[li].color ? 11 : 0) + legItems[li].w + 12;
    }
    var legH = 22;
    var lx = 12;
    var ly = 10;
    var showLegend = w > totalLegW + 24;

    // 3. Always-visible, priority-ordered, collision-skipped compact hop pills
    // Checks BOTH placed pills AND lifted tile boxes (trying right/left/below
    // side-slots when lifted so hop labels never obscure adjacent lifted tiles).
    var pillFont = 'bold 9px "JetBrains Mono", ui-monospace, monospace';
    ctx.font = pillFont;

    var pillCandidates = [];
    for (var ci = 0; ci < visibleNodes.length; ci++) {
        var cn = visibleNodes[ci];
        if (cn.cx < 14 || cn.cx > w - 14) continue;
        var isPinC = cn.txid === lin.pinned;
        var isHovC = cn.txid === hoveredTxid;
        var isDirP = !!(lin.directParents && lin.directParents.has(cn.txid));
        var isDirC = !!(lin.directChildren && lin.directChildren.has(cn.txid));
        var isEndpoint = (cn.depth === minDepth && minDepth < -1) || (cn.depth === maxDepth && maxDepth > 1);
        var prio = isPinC ? 0 : (isHovC ? 1 : ((isDirP || isDirC) ? 2 : (isEndpoint ? 3 : 4)));
        var isDescC = isDirC || (!isPinC && !isDirP && !!(lin.descendants && lin.descendants.has(cn.txid)));
        pillCandidates.push({
            node: cn,
            prio: prio,
            absDepth: Math.abs(cn.depth || 0),
            label: hopPillLabel(cn.txid, lin, multiParents, multiChildren),
            bg: isPinC ? 'rgba(247, 147, 26, 0.96)' : 'rgba(7, 19, 32, 0.94)',
            border: isPinC ? '#fde68a' : (isDescC ? DESC_HEX : ANC_HEX),
            text: isPinC ? '#071320' : (isDescC ? DESC_TEXT : ANC_TEXT),
            mustShow: isPinC || isHovC
        });
    }
    pillCandidates.sort(function(a, b) {
        if (a.prio !== b.prio) return a.prio - b.prio;
        if (a.absDepth !== b.absDepth) return a.absDepth - b.absDepth;
        return a.node.cx - b.node.cx;
    });

    /** @type {Array<{x:number, y:number, w:number, h:number}>} */
    var placedPills = showLegend ? [{ x: lx, y: ly, w: totalLegW, h: legH }] : [];
    for (var pi2 = 0; pi2 < pillCandidates.length; pi2++) {
        var pc = pillCandidates[pi2];
        var tw = cachedMeasureText(ctx, pillFont, pc.label);
        var pw = tw + 10;
        var ph = 15;
        var beaconTop = pc.node.lifted ? pc.node.y : Math.min(pc.node.y, pc.node.cy - (pc.prio === 0 ? 5 : 4));
        var pxCenter = Math.max(6, Math.min(w - pw - 6, pc.node.cx - pw * 0.5));
        var pyAbove = Math.max(6, beaconTop - ph - 5);

        // Candidate slots: above -> right side -> left side -> below -> higher above
        /** @type {Array<[number, number]>} */
        var slots = [[pxCenter, pyAbove]];
        if (pc.node.lifted) {
            var sideY = Math.max(6, Math.min(h - ph - 14, pc.node.cy - ph * 0.5));
            var rxSide = pc.node.x + pc.node.w + 5;
            var lxSide = pc.node.x - pw - 5;
            if (rxSide + pw <= w - 6) slots.push([rxSide, sideY]);
            if (lxSide >= 6) slots.push([lxSide, sideY]);
            var pyBelow = pc.node.y + pc.node.h + 5;
            if (pyBelow + ph < h - 14) slots.push([pxCenter, pyBelow]);
        } else if (pc.prio <= 2) {
            var altUp = pyAbove - (ph + 4);
            if (altUp >= 6) slots.push([pxCenter, altUp]);
        }

        var chosenSlot = null;
        for (var sl = 0; sl < slots.length; sl++) {
            var sx = slots[sl][0];
            var sySlot = slots[sl][1];
            if (!rectsCollide(sx, sySlot, pw, ph, placedPills, 3, 2)
                && (liftedTileBoxes.length === 0 || !rectsCollide(sx, sySlot, pw, ph, liftedTileBoxes, 1, 1))) {
                chosenSlot = slots[sl];
                break;
            }
        }
        if (!chosenSlot) {
            if (pc.mustShow) {
                // Must-show pill falls back to non-pill-overlapping slot even if near a tile
                for (var sl2 = 0; sl2 < slots.length; sl2++) {
                    if (!rectsCollide(slots[sl2][0], slots[sl2][1], pw, ph, placedPills, 2, 1)) {
                        chosenSlot = slots[sl2];
                        break;
                    }
                }
                if (!chosenSlot) chosenSlot = slots[0];
            } else {
                continue;
            }
        }
        var pxPill = chosenSlot[0];
        var pyChosen = chosenSlot[1];
        placedPills.push({ x: pxPill, y: pyChosen, w: pw, h: ph });
        ctx.fillStyle = pc.bg;
        ctx.strokeStyle = pc.border;
        ctx.lineWidth = pc.prio === 0 ? 1.2 : 1;
        ctx.beginPath();
        roundRect(ctx, pxPill, pyChosen, pw, ph, 4);
        ctx.fill();
        ctx.stroke();
        ctx.fillStyle = pc.text;
        ctx.textAlign = 'center';
        ctx.textBaseline = 'middle';
        ctx.fillText(pc.label, pxPill + pw * 0.5, pyChosen + ph * 0.5 + 0.5);
    }

    // 4. Clickable off-screen hop indicators (`← N older hops` / `N newer hops →`)
    // Placed below the lifted ribbon in Focus Mode so mobile edge pills stay clear.
    var edgePillY = focusMode
        ? Math.max(topSafe + 4, Math.min(h - 34, maxRibbonBottom + 8))
        : Math.max(46, Math.min(h * 0.28, baseline - 86));
    var edgeFont = 'bold 10px "JetBrains Mono", ui-monospace, monospace';
    ctx.font = edgeFont;
    if (leftOffCount > 0 && nearestLeft && w > 260) {
        var lLabel = '\u2190 ' + leftOffCount + ' older ' + (leftOffCount === 1 ? 'hop' : 'hops');
        var lPw = cachedMeasureText(ctx, edgeFont, lLabel) + 16;
        var lPh = 22;
        var lPx = 14;
        ctx.fillStyle = 'rgba(7, 19, 32, 0.92)';
        ctx.strokeStyle = 'rgba(' + ANC_RGB + ', 0.78)';
        ctx.lineWidth = 1.2;
        ctx.beginPath();
        roundRect(ctx, lPx, edgePillY, lPw, lPh, 6);
        ctx.fill();
        ctx.stroke();
        ctx.fillStyle = ANC_TEXT;
        ctx.textAlign = 'center';
        ctx.textBaseline = 'middle';
        ctx.fillText(lLabel, lPx + lPw * 0.5, edgePillY + lPh * 0.5 + 0.5);
        lin._offscreenPills.push({
            side: 'left',
            x: lPx,
            y: edgePillY,
            w: lPw,
            h: lPh,
            count: leftOffCount,
            targetTxid: nearestLeft.txid,
            targetVx: nearestLeft.vx
        });
    }
    if (rightOffCount > 0 && nearestRight && w > 260) {
        var rLabel = rightOffCount + ' newer ' + (rightOffCount === 1 ? 'hop' : 'hops') + ' \u2192';
        var rPw = cachedMeasureText(ctx, edgeFont, rLabel) + 16;
        var rPh = 22;
        var rPx = w - rPw - 14;
        var rRgb = (lin.descendants && lin.descendants.has(nearestRight.txid)) ? DESC_RGB : ANC_RGB;
        var rTxt = (lin.descendants && lin.descendants.has(nearestRight.txid)) ? DESC_TEXT : ANC_TEXT;
        ctx.fillStyle = 'rgba(7, 19, 32, 0.92)';
        ctx.strokeStyle = 'rgba(' + rRgb + ', 0.78)';
        ctx.lineWidth = 1.2;
        ctx.beginPath();
        roundRect(ctx, rPx, edgePillY, rPw, rPh, 6);
        ctx.fill();
        ctx.stroke();
        ctx.fillStyle = rTxt;
        ctx.textAlign = 'center';
        ctx.textBaseline = 'middle';
        ctx.fillText(rLabel, rPx + rPw * 0.5, edgePillY + rPh * 0.5 + 0.5);
        lin._offscreenPills.push({
            side: 'right',
            x: rPx,
            y: edgePillY,
            w: rPw,
            h: rPh,
            count: rightOffCount,
            targetTxid: nearestRight.txid,
            targetVx: nearestRight.vx
        });
    }

    // 5. Compact floating canvas legend (top-left empty sky, only while lineage is active)
    if (showLegend) {
        ctx.font = legFont;
        ctx.fillStyle = 'rgba(7, 19, 32, 0.90)';
        ctx.strokeStyle = focusMode ? 'rgba(247, 147, 26, 0.45)' : 'rgba(' + ANC_RGB + ', 0.36)';
        ctx.lineWidth = 1;
        ctx.beginPath();
        roundRect(ctx, lx, ly, totalLegW, legH, 7);
        ctx.fill();
        ctx.stroke();
        var cxLeg = lx + 9;
        ctx.textAlign = 'left';
        ctx.textBaseline = 'middle';
        for (var lj = 0; lj < legItems.length; lj++) {
            var item = legItems[lj];
            if (item.color) {
                ctx.fillStyle = item.color;
                ctx.beginPath();
                ctx.arc(cxLeg + 3, ly + legH * 0.5, 3, 0, Math.PI * 2);
                ctx.fill();
                cxLeg += 10;
                ctx.fillStyle = 'rgba(255, 255, 255, 0.88)';
            } else {
                ctx.fillStyle = focusMode ? '#f4a949' : 'rgba(148, 163, 184, 0.92)';
            }
            ctx.fillText(item.text, cxLeg, ly + legH * 0.5 + 0.5);
            cxLeg += item.w + 12;
        }
    }
    ctx.restore();
}
