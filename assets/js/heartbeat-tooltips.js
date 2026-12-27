// heartbeat-tooltips.js: Canvas tooltips, control bar, and shared draw primitives.

import { getState, COLORS } from './heartbeat-state.js';
import {
    feeBandLabel, overpayMultiple,
    formatOverpayBadge, TX_PACKAGE, TX_PACKAGE_1P1C, TX_PACKAGE_CPFP,
    TX_PACKAGE_CHAIN, formatFeeRate, brickHeightScale, fmtBtc, formatDuration,
    resolveInterBlockSeconds
} from './heartbeat-timeline.js';
import { getNextBlockProjection, formatNextBlockTooltipLine } from './heartbeat-projection.js';

// ── Control bar constants ──────────────────────────────────────
var CTRL_BTNS = [
    { id: 'prev',    label: '\u23EE', tip: 'Previous block' },
    { id: 'pause',   label: '\u23F8', tip: 'Pause' },
    { id: 'zoomOut', label: '\u2212', tip: 'Zoom out' },
    { id: 'zoomIn',  label: '+',      tip: 'Zoom in' },
    { id: 'center',  label: '\u2316', tip: 'Center on live head' },
    { id: 'live',    label: '\u25C9', tip: 'Jump to Live' }
];
var CTRL_BTN_SIZE = 32;
var CTRL_BTN_GAP = 6;

// Crisp fee-neutral platinum frame for Lookout Notables at detailed zoom (> 4x)
// so brick fill always communicates true fee rate while overview zoom stays clean.
export var NOTABLE_FRAME_STROKE = 'rgba(248, 250, 252, ';
// Distinct warm ochre vertical left-edge stripe for live relative
// fee overpayments (>= 4x current next-block fee & >= 15 sat/vB) — orthogonal
// in both color and orientation to Notable platinum outer frames & top crowns.
export var OVERPAY_STRIPE_FILL = 'rgba(237, 196, 116, ';

// Cache prefers-reduced-motion once so the 60 FPS canvas loop never calls matchMedia every frame.
export var _prefersReducedMotion = false;
if (typeof window !== 'undefined' && typeof window.matchMedia === 'function') {
    var _prmMq = window.matchMedia('(prefers-reduced-motion: reduce)');
    _prefersReducedMotion = !!(_prmMq && _prmMq.matches);
    if (_prmMq && typeof _prmMq.addEventListener === 'function') {
        _prmMq.addEventListener('change', function(ev) { _prefersReducedMotion = !!ev.matches; });
    }
}

// Cache parsed [r, g, b] for RGBA prefix strings ("rgba(r, g, b, ") so zoom >= 5
// tile gradients never run regex matching on every visible brick each frame.
var _rgbPrefixCache = Object.create(null);
export function parseRgbPrefix(prefix) {
    if (!prefix) return null;
    var cached = _rgbPrefixCache[prefix];
    if (cached !== undefined) return cached;
    var m = prefix.match(/(\d+)\D+(\d+)\D+(\d+)/);
    var rgb = m ? [parseInt(m[1], 10), parseInt(m[2], 10), parseInt(m[3], 10)] : null;
    _rgbPrefixCache[prefix] = rgb;
    return rgb;
}

// ── Helper: rounded rectangle path ────────────────────────────
export function roundRect(ctx, x, y, w, h, r) {
    ctx.moveTo(x + r, y);
    ctx.lineTo(x + w - r, y);
    ctx.arcTo(x + w, y, x + w, y + r, r);
    ctx.lineTo(x + w, y + h - r);
    ctx.arcTo(x + w, y + h, x + w - r, y + h, r);
    ctx.lineTo(x + r, y + h);
    ctx.arcTo(x, y + h, x, y + h - r, r);
    ctx.lineTo(x, y + r);
    ctx.arcTo(x, y, x + r, y, r);
}

// ── Tooltip drawing ────────────────────────────────────────

// Responsive canvas tooltip typography: compact on phones/narrow panes,
// progressively clearer on desktop and ultrawide monitors without looking chunky.
function canvasTooltipMetrics(canvasW) {
    var w = canvasW || 800;
    var fontStack = 'ui-monospace, SFMono-Regular, Menlo, Monaco, Consolas, monospace';
    if (w >= 2000) {
        return { fontSize: '14px ' + fontStack, lineH: 21, padding: 12, radius: 8, baselineOffset: 5 };
    }
    if (w >= 1400) {
        return { fontSize: '13px ' + fontStack, lineH: 19, padding: 10, radius: 7, baselineOffset: 4 };
    }
    if (w >= 640) {
        return { fontSize: '12px ' + fontStack, lineH: 18, padding: 9, radius: 6, baselineOffset: 4 };
    }
    return { fontSize: '11.5px ' + fontStack, lineH: 16, padding: 8, radius: 6, baselineOffset: 3 };
}

// Generic tooltip box: draws a rounded rect with lines of text, with 4-sided
// and narrow-viewport clamping (truncating overly long lines cleanly with '...').
// `anchorY` is the y position to place the box above; `borderColor` sets the border.
export function drawTooltipBox(ctx, lines, canvasX, anchorY, borderColor, opts) {
    var _hb = getState();
    var canvasW = _hb ? _hb.width : 800;
    var canvasH = _hb ? _hb.height : 400;
    var metrics = canvasTooltipMetrics(canvasW);
    var padding = (opts && opts.padding) || metrics.padding;
    var lineH = (opts && opts.lineH) || metrics.lineH;
    var fontSize = (opts && opts.fontSize) || metrics.fontSize;
    var radius = (opts && opts.radius) || metrics.radius;
    var baselineOffset = (opts && opts.baselineOffset != null) ? opts.baselineOffset : metrics.baselineOffset;
    var maxBoxW = Math.max(120, canvasW - 12);
    var maxTextW = Math.max(40, maxBoxW - padding * 2);

    ctx.font = fontSize;
    var fittedLines = new Array(lines.length);
    var maxW = 0;
    for (var i = 0; i < lines.length; i++) {
        var rawEntry = lines[i];
        var isObj = rawEntry && typeof rawEntry === 'object';
        var line = String(isObj ? rawEntry.text : rawEntry);
        var lineBold = isObj && !!rawEntry.bold;
        ctx.font = lineBold ? ('bold ' + fontSize) : fontSize;
        var m = ctx.measureText(line).width;
        if (m > maxTextW) {
            var ellipsis = '...';
            var ellW = ctx.measureText(ellipsis).width;
            var lo = 0, hi = line.length;
            while (lo < hi) {
                var mid = (lo + hi + 1) >> 1;
                if (ctx.measureText(line.slice(0, mid)).width + ellW <= maxTextW) lo = mid;
                else hi = mid - 1;
            }
            line = line.slice(0, Math.max(1, lo)) + ellipsis;
            m = ctx.measureText(line).width;
        }
        fittedLines[i] = {
            text: line,
            color: (isObj && rawEntry.color) ? rawEntry.color : ((opts && opts.textColor) || 'rgba(255, 255, 255, 0.94)'),
            bold: lineBold
        };
        if (m > maxW) maxW = m;
    }

    var boxW = Math.min(maxBoxW, maxW + padding * 2);
    var boxH = fittedLines.length * lineH + padding * 2;
    var boxX = canvasX - boxW / 2;
    var boxY = anchorY - boxH;
    var hasBelow = !!(opts && typeof opts.belowY === 'number' && isFinite(opts.belowY));
    var hasAvoid = !!(opts && typeof opts.avoidTop === 'number' && isFinite(opts.avoidTop)
        && typeof opts.avoidBottom === 'number' && isFinite(opts.avoidBottom));
    if (boxY < 6) {
        if (hasBelow && /** @type {number} */ (opts.belowY) + boxH <= canvasH - 6) {
            boxY = /** @type {number} */ (opts.belowY);
        } else if (hasAvoid) {
            // Neither above nor below fits cleanly without overlapping the target
            // brick on a compact canvas: flip to whichever horizontal side has room.
            var avoidCenterX = (opts && typeof opts.avoidCenterX === 'number' && isFinite(opts.avoidCenterX))
                ? opts.avoidCenterX : canvasX;
            var avoidHalfW = (opts && typeof opts.avoidHalfW === 'number' && isFinite(opts.avoidHalfW))
                ? Math.max(4, opts.avoidHalfW) : 10;
            var rightX = avoidCenterX + avoidHalfW + 12;
            var leftX = avoidCenterX - avoidHalfW - 12 - boxW;
            var rightFits = rightX + boxW <= canvasW - 6;
            var leftFits = leftX >= 6;
            if (rightFits || leftFits) {
                if (leftFits && (!rightFits || (avoidCenterX >= canvasW * 0.5))) {
                    boxX = leftX;
                } else {
                    boxX = rightX;
                }
                boxY = (/** @type {number} */ (opts.avoidTop) + /** @type {number} */ (opts.avoidBottom)) * 0.5 - boxH * 0.5;
            } else if (hasBelow && (canvasH - 6 - /** @type {number} */ (opts.belowY)) >= (anchorY - 6)) {
                boxY = /** @type {number} */ (opts.belowY);
            }
        } else if (hasBelow) {
            boxY = /** @type {number} */ (opts.belowY);
        }
    }

    // 4-sided clamping within [6, canvasW/H - boxW/H - 6]
    var maxX = Math.max(6, canvasW - boxW - 6);
    var maxY = Math.max(6, canvasH - boxH - 6);
    if (boxX < 6) boxX = 6;
    if (boxX > maxX) boxX = maxX;
    if (boxY < 6) boxY = 6;
    if (boxY > maxY) boxY = maxY;

    // Background + subtle elevation shadow on larger screens
    ctx.save();
    if (canvasW >= 640) {
        ctx.shadowColor = 'rgba(0, 0, 0, 0.55)';
        ctx.shadowBlur = 16;
        ctx.shadowOffsetY = 4;
    }
    ctx.fillStyle = 'rgba(7, 19, 32, 0.96)';
    ctx.beginPath();
    roundRect(ctx, boxX, boxY, boxW, boxH, radius);
    ctx.fill();
    ctx.restore();

    // Border
    ctx.strokeStyle = borderColor;
    ctx.lineWidth = canvasW >= 1400 ? 1.25 : 1;
    ctx.beginPath();
    roundRect(ctx, boxX, boxY, boxW, boxH, radius);
    ctx.stroke();

    // Text: always left-aligned
    ctx.textAlign = 'left';
    for (var fi = 0; fi < fittedLines.length; fi++) {
        var fl = fittedLines[fi];
        ctx.font = fl.bold ? ('bold ' + fontSize) : fontSize;
        ctx.fillStyle = fl.color;
        ctx.fillText(fl.text, boxX + padding, boxY + padding + (fi + 1) * lineH - baselineOffset);
    }
}

// Wrap a plain-text description into at most `maxLines` lines of ~`maxChars`
// characters on word boundaries so landmark tooltips stay compact and readable.
function wrapTooltipText(text, maxChars, maxLines) {
    if (!text) return [];
    var words = String(text).trim().split(/\s+/);
    var out = [];
    var cur = '';
    for (var i = 0; i < words.length; i++) {
        var w = words[i];
        var cand = cur ? (cur + ' ' + w) : w;
        if (cand.length <= maxChars) {
            cur = cand;
        } else {
            if (cur) out.push(cur);
            cur = w;
            if (out.length >= maxLines - 1) {
                var rest = words.slice(i).join(' ');
                if (rest.length > maxChars) {
                    rest = rest.slice(0, Math.max(1, maxChars - 1)).replace(/\s+\S*$/, '') + '\u2026';
                }
                out.push(rest);
                return out;
            }
        }
    }
    if (cur && out.length < maxLines) out.push(cur);
    return out;
}

export function drawTooltip(ctx, seg, canvasX, canvasY, baseline) {
    var lmMap = (typeof window !== 'undefined' && window._hbLandmarks) ? window._hbLandmarks : null;
    var lm = lmMap && seg.height != null ? lmMap[String(seg.height)] : null;
    var heightLabel = seg.height != null ? seg.height.toLocaleString() : '?';

    /** @type {TooltipLine[]} */
    var lines = [
        { text: 'Block #' + heightLabel, color: '#ffffff', bold: true }
    ];
    if (lm) {
        lines.push({ text: '\u2605 ' + lm.title, color: lm.color || '#f7931a', bold: true });
        var descLines = wrapTooltipText(lm.description, 40, 2);
        for (var di = 0; di < descLines.length; di++) {
            lines.push({ text: descLines[di], color: 'rgba(255, 255, 255, 0.72)' });
        }
    }
    if (seg.miner && seg.miner !== 'Unknown') {
        lines.push({ text: 'Miner: ' + seg.miner, color: '#8dc3e6' });
    }
    lines.push('Txns: ' + (seg.tx_count != null ? seg.tx_count.toLocaleString() : '0'));
    if (seg.weight && seg.weight > 0) {
        var fullPct = Math.min(100, (seg.weight / 4000000) * 100);
        lines.push('Fullness: ' + fullPct.toFixed(1) + '%');
    }
    lines.push('Fees: ' + fmtBtc((seg.total_fees || 0) / 100000000) + ' BTC');
    lines.push('Wait: ' + formatDuration(resolveInterBlockSeconds(seg)));
    if (seg.timestamp) {
        var d = new Date(seg.timestamp * 1000);
        lines.push({ text: d.toISOString().replace('T', ' ').slice(0, 19) + ' UTC', color: 'rgba(255, 255, 255, 0.55)' });
    }
    var _hbt = getState();
    if (_hbt && _hbt._isTouch) {
        lines.push({ text: '\u2192 Tap again for full details', color: 'rgba(247, 147, 26, 0.85)' });
    } else if (lm) {
        lines.push({ text: 'Click spike for full story & details', color: 'rgba(247, 147, 26, 0.85)' });
    }
    drawTooltipBox(ctx, lines, canvasX, canvasY - 12, lm ? (lm.color || '#f7931a') : seg.color);
}

// Pending block reserved-slot tooltip
export function drawPendingBlockTooltip(ctx, seg, canvasX, canvasY) {
    var nowSec = Math.floor(Date.now() / 1000);
    var ago = seg && seg.observed_at ? Math.max(0, nowSec - seg.observed_at) : 0;
    var lines = [
        'Pending Block',
        'Observed ' + formatDuration(ago) + ' ago',
        'Fetching block details...'
    ];
    drawTooltipBox(ctx, lines, canvasX, canvasY - 12, (seg && seg.color) || '#3b96c8');
}

// Blip tooltip: shows fee rate and tx info for a single blip/brick
export function drawBlipTooltip(ctx, blip, canvasX, baseline) {
    var _hb = /** @type {HeartbeatState} */ (getState());
    /** @type {TooltipLine[]} */
    var lines = [];
    if (blip.txid) {
        lines.push({ text: 'TX: ' + blip.txid.substring(0, 16) + '...', color: '#ffffff', bold: true });
        // Show exact lineage relationship when inspecting an unconfirmed tx family
        var tipLin = _hb && _hb._pinnedLineage;
        if (tipLin && tipLin.hasRelatives && tipLin.pinned === _hb._pinnedTxid) {
            var hop = tipLin.hopDepth && tipLin.hopDepth.has(blip.txid) ? tipLin.hopDepth.get(blip.txid) : null;
            if (blip.txid === tipLin.pinned) {
                lines.push({ text: '\u2605 Selected transaction', color: '#f7931a' });
            } else if (tipLin.directParents && tipLin.directParents.has(blip.txid)) {
                lines.push({ text: '\u2191 Direct unconfirmed parent (-1) \u00b7 Click to trace', color: '#38d9f5' });
            } else if (tipLin.directChildren && tipLin.directChildren.has(blip.txid)) {
                lines.push({ text: '\u2193 Direct unconfirmed child (+1) \u00b7 Click to trace', color: '#4ade80' });
            } else if (tipLin.ancestors && tipLin.ancestors.has(blip.txid)) {
                var aHop = (typeof hop === 'number' && hop < 0) ? ' (' + hop + ' hops)' : '';
                lines.push({ text: '\u2191 Unconfirmed ancestor' + aHop + ' \u00b7 Click to trace', color: '#a5f3fc' });
            } else if (tipLin.descendants && tipLin.descendants.has(blip.txid)) {
                var dHop = (typeof hop === 'number' && hop > 0) ? ' (+' + hop + ' hops)' : '';
                lines.push({ text: '\u2193 Unconfirmed descendant' + dHop + ' \u00b7 Click to trace', color: '#bbf7d0' });
            }
        }
    } else {
        lines.push('~' + (blip.txCount || 1) + ' tx' + ((blip.txCount || 1) > 1 ? 's' : ''));
    }
    if (blip._confirmedHeight) {
        // This tx just got mined (harvested into the block) while pinned/hovered.
        lines.push('✓ Confirmed in block #' + blip._confirmedHeight);
    }
    if (blip.feePending || blip.feeRate == null || !isFinite(blip.feeRate)) {
        lines.push('Fee rate: Pending...');
    } else {
        lines.push('Fee rate: ' + formatFeeRate(blip.feeRate) + ' sat/vB (' + feeBandLabel(blip.feeRate) + ')');
        if (!blip._confirmedHeight && _hb && _hb.nextBlockFee > 0) {
            var opMult = overpayMultiple(blip.feeRate, blip.feePending, _hb.nextBlockFee);
            if (opMult > 0) {
                lines.push({
                    text: 'Overpay: ' + formatOverpayBadge(opMult) + ' next block (~' + formatFeeRate(_hb.nextBlockFee) + ' sat/vB)',
                    color: '#edc474'
                });
            }
        }
    }
    lines.push('Fee paid: ' + (blip.fee != null ? blip.fee.toLocaleString() + ' sats' : 'Pending...'));
    if (blip.vsize != null && blip.vsize > 0) {
        lines.push('Size: ' + Math.round(blip.vsize).toLocaleString() + ' vB');
    }
    if (blip.value != null && blip.value > 0) {
        var btcVal = blip.value / 100000000;
        lines.push('Value: ' + fmtBtc(btcVal) + ' BTC');
    }
    if (blip.notableType) {
        var typeLabels = {
            'quantum_safe': 'PQ SCRIPT SPEND',
            'tapscript_vm': 'BITVM / TAPSCRIPT',
            'dormant_coin': 'DORMANT COINS MOVED',
            'non_standard': 'NON-STANDARD TX',
            'whale': 'WHALE',
            'fee_outlier': 'FEE OUTLIER',
            'consolidation': 'CONSOLIDATION',
            'fan_out': 'FAN-OUT (BATCH PAYOUT)',
            'large_inscription': 'LARGE INSCRIPTION',
            'op_return_msg': 'OP_RETURN MESSAGE'
        };
        lines.push(typeLabels[blip.notableType] || blip.notableType.toUpperCase());
        if (blip.novelScript) {
            lines.push('NEW SCRIPT TEMPLATE (RARE)');
        }
        // Show USD value for value-centric types (not op_return or fee_outlier where USD is noise)
        if (blip.valueUsd && blip.valueUsd > 100
            && blip.notableType !== 'op_return_msg'
            && blip.notableType !== 'fee_outlier') {
            lines.push('~$' + Math.round(blip.valueUsd).toLocaleString() + ' USD');
        }
        // Show input/output structure for structural types
        if (blip.notableType === 'consolidation' || blip.notableType === 'fan_out') {
            if (blip.inputCount > 0 && blip.outputCount > 0) {
                lines.push(blip.inputCount + ' in -> ' + blip.outputCount + ' out');
            }
        }
        // Show message text for op_return_msg
        if (blip.notableType === 'op_return_msg' && blip.opReturnText) {
            var msg = blip.opReturnText.length > 60
                ? blip.opReturnText.substring(0, 57) + '...'
                : blip.opReturnText;
            lines.push('"' + msg + '"');
        }
    }
    if (blip.firstSeen && blip.firstSeen > 0) {
        var d = new Date(blip.firstSeen * 1000);
        var nowD = new Date();
        var sameDay = d.getFullYear() === nowD.getFullYear()
            && d.getMonth() === nowD.getMonth()
            && d.getDate() === nowD.getDate();
        if (sameDay) {
            lines.push('First seen: ' + d.toLocaleTimeString());
        } else {
            /** @type {Intl.DateTimeFormatOptions} */
            var dateOpts = d.getFullYear() === nowD.getFullYear()
                ? { month: 'short', day: 'numeric' }
                : { month: 'short', day: 'numeric', year: 'numeric' };
            lines.push('First seen: ' + d.toLocaleDateString(undefined, dateOpts) + ', ' + d.toLocaleTimeString());
        }
    } else {
        lines.push('First seen: Already waiting (time unknown)');
    }
    // Show package membership badge in hover tooltip so visitors can spot CPFP
    // boosts, multi-tx chains, and provable 0-fee 1P1C rescues immediately.
    var bFlags = blip.flags || 0;
    var nbProjTip = getNextBlockProjection(_hb);
    if (nbProjTip) {
        var nbLine = formatNextBlockTooltipLine(blip, nbProjTip);
        if (nbLine) lines.push(nbLine);
    }
    if (bFlags & TX_PACKAGE) {
        if (bFlags & TX_PACKAGE_1P1C) {
            lines.push({ text: 'Package: 0-fee 1P1C rescue (click to inspect tree)', color: '#8dc3e6' });
        } else if (bFlags & TX_PACKAGE_CPFP) {
            lines.push({ text: 'Package: CPFP fee boost (click to inspect tree)', color: '#7ed4ab' });
        } else if (bFlags & TX_PACKAGE_CHAIN) {
            lines.push({ text: 'Package: multi-tx chain 3+ (click to inspect tree)', color: '#cbd5e1' });
        } else {
            lines.push({ text: 'Package: unconfirmed parent/child (click to inspect tree)', color: '#8dc3e6' });
        }
    }
    // When a script-level X-Ray filter (bits 3..9, CoinJoin bit 12, or script
    // Notable sub-filters PQ/Tapscript/New Script/OP_RETURN Msg/Large Inscription)
    // is active on a cold-boot brick whose raw scripts were not yet parsed
    // (SCRIPT_PARSED = 1 << 10), say so honestly.
    var spotXrayTip = _hb && _hb._spotlightXray ? (_hb._spotlightXray | 0) : 0;
    if ((spotXrayTip & 0x030713f8) !== 0 && !(bFlags & (1 << 10))) {
        lines.push({ text: 'Script not inspected (predates restart)', color: '#cbd5e1' });
    }
    // Show the "open detail" hint only when the live PinnedTxPanel callback isn't wired.
    if (blip.txid && _hb._pinnedBlip === blip && typeof window.__hbSelectTx !== 'function') {
        lines.push(_hb._isTouch ? '\u2192 Tap again for details' : '\u2192 Click again to view on mempool.space');
    }
    var tooltipColors = {
        'quantum_safe': 'rgba(59,150,200,0.9)',
        'tapscript_vm': 'rgba(155,109,224,0.9)',
        'dormant_coin': 'rgba(229,184,59,0.85)',
        'non_standard': 'rgba(217,99,99,0.85)',
        'whale': 'rgba(247,147,26,0.85)',
        'fee_outlier': 'rgba(217,99,99,0.85)',
        'consolidation': 'rgba(120,143,212,0.85)',
        'fan_out': 'rgba(91,160,207,0.85)',
        'large_inscription': 'rgba(209,107,156,0.85)',
        'op_return_msg': 'rgba(232,100,58,0.85)'
    };
    var blipColor = (blip.notableType && tooltipColors[blip.notableType])
        ? tooltipColors[blip.notableType]
        : (blip.color ? blip.color + '0.6)' : 'rgba(52,179,122,0.6)');
    // Position tooltip above the lifted Focus Chain tile or timeline brick,
    // flipping cleanly below or to the side when near the top edge so the box
    // never drops directly onto the hovered brick on compact laptop canvases.
    var hoverLin = (_hb._hoverLineageNode && _hb._hoverLineageNode.blip === blip && _hb._hoverLineageNode.lifted)
        ? _hb._hoverLineageNode : null;
    var tipY;
    /** @type {{ textColor: string, belowY?: number, avoidTop?: number, avoidBottom?: number, avoidHalfW?: number, avoidCenterX?: number }} */
    var tipOpts = { textColor: 'rgba(255, 255, 255, 0.94)' };
    if (hoverLin) {
        tipY = hoverLin.y - 10;
        tipOpts.belowY = hoverLin.y + hoverLin.h + 10;
        tipOpts.avoidTop = hoverLin.y;
        tipOpts.avoidBottom = hoverLin.y + hoverLin.h;
        tipOpts.avoidHalfW = Math.max(10, hoverLin.w * 0.5);
        tipOpts.avoidCenterX = hoverLin.cx;
    } else {
        var heightScale = brickHeightScale(_hb.zoom);
        var bSyPx = (blip.stackY || 0) * heightScale;
        var bHPx = (blip.brickH || blip.height || 6) * heightScale;
        var brickTopY = baseline - bSyPx - bHPx;
        var brickBotY = baseline - bSyPx;
        var bVirtX = blip.gridX !== undefined ? blip.gridX : blip.x;
        tipY = brickTopY - 12;
        tipOpts.belowY = brickBotY + 12;
        tipOpts.avoidTop = brickTopY;
        tipOpts.avoidBottom = brickBotY;
        tipOpts.avoidHalfW = Math.max(8, (blip.brickW || 4) * (_hb.zoom || 1) * 0.5);
        if (typeof bVirtX === 'number' && isFinite(bVirtX)) {
            tipOpts.avoidCenterX = (bVirtX - _hb.viewOffset) * (_hb.zoom || 1);
        }
    }
    drawTooltipBox(ctx, lines, canvasX, tipY, blipColor, tipOpts);
}

// O(1) active-tx count for flatline tooltips (uses _blipsByTxid when maintained,
// falling back to a short-lived cached count on synthetic segments without an index).
function activeFlatlineTxCount(seg) {
    if (!seg) return 0;
    if (seg._blipsByTxid && seg._blipsByTxid.size > 0) {
        return seg._blipsByTxid.size;
    }
    if (!seg.blips || seg.blips.length === 0) return 0;
    var nowMs = Date.now();
    if (seg._tipCountCacheLen === seg.blips.length && seg._tipCountCacheTs && (nowMs - seg._tipCountCacheTs) < 500) {
        return seg._tipCountCacheVal;
    }
    var count = 0;
    for (var i = 0; i < seg.blips.length; i++) {
        var b = seg.blips[i];
        if (b && !b._removed && b.fadeStart === 0) {
            count += b.txCount || 1;
        }
    }
    seg._tipCountCacheLen = seg.blips.length;
    seg._tipCountCacheTs = nowMs;
    seg._tipCountCacheVal = count;
    return count;
}

// Flatline tooltip: shows interval between surrounding blocks
export function drawFlatlineTooltip(ctx, info, canvasX, baseline) {
    var lines = [];
    if (info.pendingNext) {
        if (info.prevBlock) {
            lines.push('After block #' + info.prevBlock.height);
        }
        lines.push('Pending block \u00b7 fetching details');
        var pendingTxs = activeFlatlineTxCount(info.segment);
        if (pendingTxs > 0) lines.push('~' + pendingTxs.toLocaleString() + ' txs in pre-block mempool');
    } else if (info.prevBlock && info.nextBlock) {
        var interval = (info.prevBlock.timestamp && info.nextBlock.timestamp)
            ? (info.nextBlock.timestamp - info.prevBlock.timestamp)
            : resolveInterBlockSeconds(info.nextBlock);
        lines.push('Block #' + info.prevBlock.height + ' \u2192 #' + info.nextBlock.height);
        lines.push('Interval: ' + formatDuration(interval));
    } else if (info.prevBlock && !info.nextBlock) {
        var elapsed = info.prevBlock.timestamp
            ? Math.max(0, Math.floor(Date.now() / 1000 - info.prevBlock.timestamp))
            : null;
        var totalTxs = activeFlatlineTxCount(info.segment);
        lines.push('After block #' + info.prevBlock.height);
        lines.push('Waiting: ' + formatDuration(elapsed));
        if (totalTxs > 0) lines.push('~' + totalTxs.toLocaleString() + ' txs in mempool');
    } else {
        var segInter = resolveInterBlockSeconds(info.segment);
        if (info.nextBlock && segInter !== null) {
            lines.push('Before block #' + info.nextBlock.height);
            lines.push('Interval: ' + formatDuration(segInter));
        } else {
            lines.push('Waiting for blocks...');
        }
    }
    lines = lines.filter(function(l) { return l.length > 0; });
    drawTooltipBox(ctx, lines, canvasX, baseline - 20, 'rgba(255, 255, 255, 0.15)', {
        textColor: 'rgba(255, 255, 255, 0.7)'
    });
}


// ── Control bar (bottom center) ──────────────────────────────
export function drawControlBar(ctx, w, h) {
    var _hb = /** @type {HeartbeatState} */ (getState());
    // Filter buttons: hide 'live' when already auto-following
    var btns = [];
    for (var fi = 0; fi < CTRL_BTNS.length; fi++) {
        var def = CTRL_BTNS[fi];
        if (def.id === 'live' && _hb.autoFollow) continue;
        btns.push(def);
    }
    var totalW = btns.length * CTRL_BTN_SIZE + (btns.length - 1) * CTRL_BTN_GAP;
    var startX = (w - totalW) / 2;
    var btnY = h - CTRL_BTN_SIZE - 2;
    _hb._ctrlBtns = [];

    for (var i = 0; i < btns.length; i++) {
        var def = btns[i];
        var bx = startX + i * (CTRL_BTN_SIZE + CTRL_BTN_GAP);

        // Highlight based on state
        var isActive = (def.id === 'pause' && _hb.paused) ||
                       (def.id === 'live' && !_hb.autoFollow);
        var bgAlpha = isActive ? 0.25 : 0.12;
        var borderColor = isActive ? (def.id === 'live' ? COLORS.healthy : COLORS.elevated)
                                   : 'rgba(255,255,255,0.3)';
        var textColor = isActive ? (def.id === 'live' ? COLORS.healthy : COLORS.elevated)
                                 : 'rgba(255,255,255,0.7)';

        // Dynamic label for pause/play
        var label = def.label;
        if (def.id === 'pause') {
            label = _hb.paused ? '\u25B6' : '\u23F8';
        }

        ctx.fillStyle = 'rgba(255,255,255,' + bgAlpha + ')';
        ctx.beginPath();
        roundRect(ctx, bx, btnY, CTRL_BTN_SIZE, CTRL_BTN_SIZE, 4);
        ctx.fill();

        ctx.strokeStyle = borderColor;
        ctx.lineWidth = 1;
        ctx.beginPath();
        roundRect(ctx, bx, btnY, CTRL_BTN_SIZE, CTRL_BTN_SIZE, 4);
        ctx.stroke();

        ctx.fillStyle = textColor;
        ctx.font = 'bold 16px sans-serif';
        ctx.textAlign = 'center';
        ctx.textBaseline = 'middle';
        ctx.fillText(label, bx + CTRL_BTN_SIZE / 2, btnY + CTRL_BTN_SIZE / 2);

        _hb._ctrlBtns.push({
            id: def.id, tip: def.tip,
            x: bx, y: btnY, w: CTRL_BTN_SIZE, h: CTRL_BTN_SIZE
        });
    }
    ctx.textAlign = 'left';
    ctx.textBaseline = 'alphabetic';

    // Draw tooltip if hovering a control button
    if (_hb._ctrlHover) {
        ctx.font = '11px monospace';
        ctx.fillStyle = 'rgba(255,255,255,0.6)';
        ctx.textAlign = 'center';
        ctx.fillText(_hb._ctrlHover.tip, _hb._ctrlHover.x + CTRL_BTN_SIZE / 2, btnY - 6);
        ctx.textAlign = 'left';
    }
}

